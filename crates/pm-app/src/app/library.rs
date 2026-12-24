//! Keeps the library in step with the disk: imports, folders that have changed,
//! sidecars, backups and files that go to the bin.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pm_catalog::{
    ContentId, Edit, FolderId, Handling, ImportEvent, ImportJob, ImportPlan, Notes, PhotoId,
    Reader, Source, Write, find_photos, size_and_time, time,
};

use super::{App, Message};
use crate::model::{Action, Candidate, Dialog, ImportFolder};
use crate::sidecars::{Batch, Written};
use crate::{bin, folders};

/// Sidecars are written once things have been quiet for this long.
const QUIET: Duration = Duration::from_millis(1500);

/// An import that is under way.
pub(super) struct Running {
    job: ImportJob,
    done: usize,
    total: usize,
    new: Vec<PhotoId>,
    /// What did not come along.
    notes: Vec<String>,
}

/// What a background thread found in a folder.
pub(super) struct FolderRead {
    folder: PathBuf,
    /// Nothing if the folder is not there.
    photos: Option<Vec<PathBuf>>,
    /// The size and time of each.
    stamps: Vec<(u64, i64)>,
    others: usize,
    /// Opened by the user, who expects to see everything in it.
    opened: bool,
}

pub(super) struct SearchDone {
    round: i64,
    found: Vec<Candidate>,
    others: usize,
    problem: Option<String>,
}

fn photos(count: usize) -> String {
    if count == 1 { "1 photo".into() } else { format!("{count} photos") }
}

impl App {
    // Folders.

    /// Shows a folder, or the folder a photo is in. Photos that are new in it
    /// are added to the library where they are.
    pub fn open(&mut self, path: &Path, photo: Option<&Path>) {
        // Full paths, as the catalog knows folders by them.
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let (folder, photo) = if path.is_dir() {
            (path.as_path(), photo)
        } else {
            (path.parent().unwrap_or(&path), Some(path.as_path()))
        };
        if !folder.is_dir() {
            return self.say(format!("“{}” could not be opened", folders::name(folder)), true);
        }
        {
            let mut model = self.model.borrow_mut();
            let known = photo.and_then(|p| model.library.at(p));
            self.awaited = photo.filter(|_| known.is_none()).map(Path::to_owned);
            let shown = Source::Folder(folder.to_owned());
            model.browse_source(shown, known);
            // The folder is about to be read anyway, and more thoroughly.
            model.actions.retain(|a| !matches!(a, Action::CheckFolder(_)));
        }
        self.read_folder(folder, true);
        self.save_session();
    }

    /// Looks what is in a folder, in the background.
    pub(super) fn read_folder(&mut self, folder: &Path, opened: bool) {
        self.reading.insert(folder.to_owned());
        self.checked_at = Instant::now();
        let (send, folder) = (self.send.clone(), folder.to_owned());
        std::thread::spawn(move || {
            let read = find_photos(&folder, &|| false).ok();
            let (photos, others) = read.map_or((None, 0), |(p, o)| (Some(p), o));
            let stamp = |p: &PathBuf| size_and_time(p).unwrap_or_default();
            let stamps = photos.iter().flatten().map(stamp).collect();
            let read = FolderRead { folder, photos, stamps, others, opened };
            send(Message::FolderRead(Box::new(read)));
        });
    }

    /// Adds what is new in a folder, and marks what is no longer there.
    pub(super) fn folder_read(&mut self, read: FolderRead) {
        let FolderRead { folder, photos, stamps, others, opened } = read;
        self.reading.remove(&folder);
        let Some(photos) = photos else {
            let name = folders::name(&folder);
            let is_known = {
                let mut model = self.model.borrow_mut();
                let mut missing = model.missing_folders.clone();
                missing.push(folder.clone());
                missing.dedup();
                model.folders_checked(missing);
                model.library.folders().any(|(_, p)| p.starts_with(&folder))
            };
            let text = if is_known {
                format!("“{name}” is not there. It may be on a drive that is not connected.")
            } else {
                format!("“{name}” could not be opened")
            };
            self.describe();
            return self.say(text, true);
        };
        let new: Vec<PathBuf> = {
            let mut model = self.model.borrow_mut();
            let model = &mut *model;
            model.missing_folders.retain(|m| !folder.starts_with(m) && !m.starts_with(&folder));
            let inside: HashMap<FolderId, PathBuf> = model
                .library
                .folders()
                .filter(|(_, p)| p.starts_with(&folder))
                .map(|(id, p)| (id, p.to_owned()))
                .collect();
            let there: HashSet<&PathBuf> = photos.iter().collect();
            let (mut found, mut lost) = (Vec::new(), Vec::new());
            for (_, file) in model.library.live() {
                if let Some(parent) = inside.get(&file.folder) {
                    let is_there = there.contains(&parent.join(&*file.name));
                    if is_there { &mut found } else { &mut lost }.push(file.id);
                }
            }
            model.library.set_missing(found, false);
            model.library.set_missing(lost, true);
            model.shelf += 1;
            let changed = photos.iter().zip(&stamps).filter(|(path, now)| {
                let file = model.library.at(path).and_then(|id| model.library.file_of(id));
                now.0 > 0 && file.is_some_and(|f| (f.facts.size, f.facts.modified) != **now)
            });
            self.read_again(changed.map(|(path, _)| path.clone()).collect());
            // What was taken out of the library stays out, unless its folder is
            // opened by hand.
            let library = &model.library;
            let is_new = |path: &PathBuf| match library.at(path) {
                Some(id) => opened && library.photo(id).is_some_and(|p| p.removed),
                None => opened || !library.is_export(path),
            };
            photos.iter().filter(|p| is_new(p)).cloned().collect()
        };
        if new.is_empty() {
            if opened && photos.is_empty() && others > 0 {
                self.say("There are only pictures and videos here, which cannot be opened.", true);
            }
            return self.describe();
        }
        let plan = ImportPlan {
            id: self.new_import(),
            files: new,
            from: Some(folder),
            handling: Handling::Add,
            quiet: true,
            ..ImportPlan::default()
        };
        self.start_import(plan);
    }

    /// Looks whether the folders of the library are still where they were.
    pub fn check_folders(&mut self) {
        self.checked_at = Instant::now();
        self.check_watched();
        let model = self.model.borrow();
        let known: Vec<PathBuf> = model.library.folders().map(|(_, p)| p.to_owned()).collect();
        let shown = match &model.query.source {
            Source::Folder(folder) => Some(folder.clone()),
            _ => None,
        };
        drop(model);
        let send = self.send.clone();
        std::thread::spawn(move || {
            let mut missing: Vec<PathBuf> = Vec::new();
            for folder in known {
                // Whatever is inside a missing folder is missing too.
                if !missing.iter().any(|m| folder.starts_with(m)) && !folder.is_dir() {
                    missing.push(folder);
                }
            }
            send(Message::FoldersChecked(missing));
        });
        if let Some(folder) = shown.filter(|f| f.is_dir() && !self.reading.contains(f)) {
            self.read_folder(&folder, false);
        }
    }

    /// Asks where a folder has gone.
    pub(super) fn find_folder(&mut self, folder: &Path) {
        let title = format!("Where is “{}” now?", folders::name(folder));
        let start = folder.ancestors().find(|p| p.is_dir());
        let Some(place) = super::actions::choose_folder(&title, start) else { return };
        {
            let mut model = self.model.borrow_mut();
            model.library.move_folder(folder, &place);
            model.missing_folders.retain(|m| !m.starts_with(folder));
            if model.query.source == Source::Folder(folder.to_owned()) {
                model.browse_source(Source::Folder(place.clone()), None);
            }
        }
        self.read_folder(&place, false);
    }

    // Importing.

    pub(super) fn new_import(&mut self) -> i64 {
        self.imports_made += 1;
        time::now() * 1000 + self.imports_made % 1000
    }

    pub(super) fn find_card(&mut self) {
        if let Some(card) = folders::memory_cards().into_iter().next() {
            self.model.borrow_mut().look_in(card);
        }
    }

    pub(super) fn choose_import_folder(&mut self, which: ImportFolder) {
        let start = {
            let plan = &self.model.borrow().import.plan;
            match which {
                ImportFolder::From => plan.from.clone(),
                ImportFolder::Into => Some(plan.into.clone()),
                ImportFolder::Backup => plan.backup.clone(),
            }
        };
        let title = match which {
            ImportFolder::From => "Import from",
            ImportFolder::Into => "Copy photos to",
            ImportFolder::Backup => "Make a second copy in",
        };
        let start = start.filter(|p| p.is_dir());
        let Some(folder) = super::actions::choose_folder(title, start.as_deref()) else { return };
        let mut model = self.model.borrow_mut();
        match which {
            ImportFolder::From => model.look_in(folder),
            ImportFolder::Into => model.import.plan.into = folder,
            ImportFolder::Backup => model.import.plan.backup = Some(folder),
        }
    }

    /// Finds what could be imported from a folder, and what is known already.
    pub(super) fn look_in(&mut self, folder: PathBuf) {
        let (round, known) = {
            let model = self.model.borrow();
            let contents = model.library.live().map(|(_, f)| f.facts.content);
            (model.import.round, contents.collect::<HashSet<ContentId>>())
        };
        let send = self.send.clone();
        self.searching.store(round, std::sync::atomic::Ordering::Relaxed);
        let current = self.searching.clone();
        std::thread::spawn(move || {
            let stop = || current.load(std::sync::atomic::Ordering::Relaxed) != round;
            let done = match find_photos(&folder, &stop) {
                Ok((paths, others)) => {
                    let candidate = |path: PathBuf| {
                        let is_known = |id| known.contains(&id);
                        let known = !stop() && ContentId::of(&path).is_ok_and(is_known);
                        Candidate { path, known }
                    };
                    let found = paths.into_iter().map(candidate).collect();
                    SearchDone { round, found, others, problem: None }
                }
                Err(e) => {
                    let problem = Some(format!("{e:#}"));
                    SearchDone { round, found: Vec::new(), others: 0, problem }
                }
            };
            send(Message::SearchDone(Box::new(done)));
        });
    }

    pub(super) fn search_done(&mut self, done: SearchDone) {
        let mut model = self.model.borrow_mut();
        if model.import.round != done.round {
            return;
        }
        model.import_found(done.found, done.others);
        drop(model);
        if let Some(problem) = done.problem {
            self.say(problem, true);
        }
        self.describe();
    }

    pub(super) fn begin_import(&mut self, mut plan: ImportPlan) {
        plan.id = self.new_import();
        self.save_session();
        self.start_import(plan);
    }

    pub(super) fn start_import(&mut self, plan: ImportPlan) {
        let total = plan.files.len();
        let (id, quiet, is_other) = (plan.id, plan.quiet, plan.lightroom.is_some());
        let known = self.model.borrow().library.known();
        let reader = Reader { old: self.old.clone() };
        let send = self.send.clone();
        let report = move |event| send(Message::Import(id, event));
        match ImportJob::start(plan, &self.data, known, reader, report) {
            Ok(job) => {
                self.imports.push(Running {
                    job,
                    done: 0,
                    total,
                    new: Vec::new(),
                    notes: Vec::new(),
                });
                if is_other {
                    self.say("Importing from Lightroom…", false);
                } else if !quiet {
                    self.say(format!("Importing {}…", photos(total)), false);
                }
            }
            Err(e) => self.say(format!("The import could not start: {e:#}"), true),
        }
        self.describe();
    }

    /// Carries on with imports that were cut short last time.
    pub(super) fn resume_imports(&mut self) {
        for plan in pm_catalog::unfinished(&self.data) {
            let left = match &plan.lightroom {
                Some(from) => folders::name(&from.catalog),
                None => photos(plan.files.len()),
            };
            self.start_import(plan);
            self.say(format!("Carrying on with an import that was cut short: {left}"), false);
        }
    }

    pub(super) fn import_event(&mut self, id: i64, event: ImportEvent) {
        let Some(at) = self.imports.iter().position(|r| r.job.plan.id == id) else { return };
        match event {
            ImportEvent::Progress { done, total } => {
                (self.imports[at].done, self.imports[at].total) = (done, total);
            }
            ImportEvent::Arrived(arrivals, saved) => {
                let plan = self.imports[at].job.plan.clone();
                let mut fresh = Vec::new();
                let awaited = {
                    let mut model = self.model.borrow_mut();
                    let new = model.arrived(&arrivals, &plan);
                    fresh.extend(&new);
                    let is_first = self.imports[at].new.is_empty() && !new.is_empty();
                    self.imports[at].new.extend(new);
                    if is_first && !plan.quiet {
                        model.library.set_setting("last_import", plan.id.to_string());
                        model.browse_source(Source::LastImport, None);
                    }
                    let awaited = self.awaited.as_ref();
                    awaited.and_then(|p| model.library.at(p)).filter(|_| !arrivals.is_empty())
                };
                self.prepare_thumbnails(Some(&fresh));
                // Straight to disk. These came from the disk, so there is nothing
                // to put in sidecars.
                self.flush(false);
                if let (Some(catalog), Some(saved)) = (&self.catalog, saved) {
                    catalog.write(vec![Write::Sync(saved)]);
                }
                if let Some(photo) = awaited {
                    self.awaited = None;
                    let mut model = self.model.borrow_mut();
                    model.relist();
                    if let Some(at) = model.photos.iter().position(|p| *p == photo) {
                        model.actions.push(Action::Show(at));
                    }
                }
            }
            ImportEvent::Arranged(mut all) => {
                self.imports[at].notes.append(&mut all.notes);
                {
                    let mut model = self.model.borrow_mut();
                    model.library.arrange(&all);
                    model.relist();
                    model.shelf += 1;
                }
                self.flush(false);
            }
            ImportEvent::Finished { added, known, mut problems, cancelled } => {
                let mut running = self.imports.remove(at);
                // The same way as what could not be read, but not as failures.
                let failed = problems.len();
                let notes = running.notes.drain(..).map(|note| (PathBuf::new(), note));
                problems.extend(notes);
                let plan = &running.job.plan;
                if plan.smart_previews {
                    self.make_smart_previews(&running.new);
                }
                self.model.borrow_mut().relist();
                self.import_finished(plan, added, known, &problems, failed, cancelled);
            }
        }
    }

    fn import_finished(
        &mut self,
        plan: &ImportPlan,
        added: usize,
        known: usize,
        problems: &[(PathBuf, String)],
        failed: usize,
        cancelled: bool,
    ) {
        let line = |(path, why): &(PathBuf, String)| match path.file_name() {
            Some(name) => format!("{}: {why}", name.to_string_lossy()),
            None => why.clone(),
        };
        let lines: Vec<String> = problems.iter().map(line).collect();
        if plan.quiet {
            // Nobody asked for this, so only say what could not be read.
            if let Some(first) = lines.first() {
                let more = lines.len() - 1;
                let more = if more == 0 { String::new() } else { format!(" (and {more} more)") };
                self.say(format!("Could not be read: {first}{more}"), true);
            }
            return self.describe();
        }
        let mut text = format!("{} imported", photos(added));
        if cancelled {
            text += " before it was stopped";
        }
        if known > 0 {
            text += &format!(", {known} already in the library");
        }
        if lines.is_empty() {
            self.say(text, false);
        } else {
            match failed {
                0 => text += ", but not everything came along",
                n => text += &format!(", {n} failed"),
            }
            self.status = None;
            self.model.borrow_mut().dialog = Some(Dialog::Report(text, lines));
        }
        self.describe();
    }

    pub fn is_importing(&self) -> bool {
        self.imports.iter().any(|r| !r.job.plan.quiet)
    }

    /// Whether anything is still being read into the library.
    pub fn is_reading(&self) -> bool {
        !self.imports.is_empty() || !self.reading.is_empty()
    }

    /// What is going on in the background, how far it is, and whether it can be
    /// stopped.
    pub(super) fn activity(&self) -> Option<(String, f32)> {
        let mut parts = Vec::new();
        let (mut done, mut total) = (0.0, 0.0);
        for running in &self.imports {
            let verb = if running.job.plan.quiet { "Reading" } else { "Importing" };
            parts.push(format!("{verb} {} of {}", running.done, running.total));
            done += running.done as f32;
            total += running.total as f32;
        }
        if self.is_exporting() {
            let all = self.exports.total + self.model.borrow().exports_pending();
            let verb = if self.is_export_paused() { "Paused at" } else { "Exporting" };
            parts.push(format!("{verb} {} of {all}", (self.exports.done + 1).min(all)));
            done += self.exports.done as f32 + self.assist.export;
            total += all as f32;
        }
        if let Some((verb, share)) = self.merge_activity() {
            parts.push(verb.into());
            done += share;
            total += 1.0;
        }
        for (what, share) in self.cull_activity().into_iter().chain(self.assist_activity()) {
            parts.push(what);
            done += share;
            total += 1.0;
        }
        if self.smart_left > 0 {
            parts.push(format!("Smart previews: {} left", self.smart_left));
        }
        // A few are ready before anyone has read this.
        if self.ahead_left > 100 {
            parts.push(format!("Thumbnails: {} left", self.ahead_left));
        }
        let share = if total == 0.0 { 0.0 } else { done / total };
        (!parts.is_empty()).then(|| (parts.join("   "), share))
    }

    /// Whether something is going on that should not stop when nobody is there.
    pub(super) fn needs_time(&self) -> bool {
        self.is_importing()
            || (self.is_exporting() && !self.is_export_paused())
            || self.merge_activity().is_some()
            || self.is_culling()
            || self.smart_left > 0
            || !self.assist_activity().is_empty()
    }

    pub(super) fn stop_activity(&mut self) {
        for running in &self.imports {
            running.job.cancel();
        }
        self.cancel_exports();
        self.stop_merge();
        self.stop_culling();
        self.stop_assist();
        // Thumbnails are made when they are needed, or the next time.
        self.loader.stop();
        (self.smart_left, self.ahead_left) = (0, 0);
    }

    /// Makes thumbnails of these photos, or of all that have none, before
    /// anyone scrolls to them.
    pub(super) fn prepare_thumbnails(&mut self, photos: Option<&[PhotoId]>) {
        let model = self.model.borrow();
        let job = |id: PhotoId| {
            let file = model.library.file_of(id).filter(|f| !f.missing)?;
            Some((id, model.library.file_path(file.id)?))
        };
        let jobs: Vec<_> = match photos {
            Some(photos) => photos.iter().filter_map(|id| job(*id)).collect(),
            None => {
                let ready = self.cache.with_small();
                let all = model.library.live().map(|(p, _)| p.id);
                all.filter(|id| !ready.contains(id)).filter_map(job).collect()
            }
        };
        self.loader.prepare(jobs);
    }

    pub(super) fn make_smart_previews(&mut self, photos: &[PhotoId]) {
        let model = self.model.borrow();
        let job = |id: &PhotoId| {
            let file = model.library.file_of(*id).filter(|f| !f.missing)?;
            Some((model.library.file_path(file.id)?, file.facts.content))
        };
        let jobs: Vec<_> = photos.iter().filter_map(job).collect();
        self.smart_left += jobs.len();
        self.loader.make_smart(jobs);
    }

    // Writing.

    /// Hands everything that has changed to the thread that writes the catalog.
    pub(super) fn flush(&mut self, into_sidecars: bool) {
        let writes = std::mem::take(&mut self.model.borrow_mut().library.writes);
        if writes.is_empty() {
            return;
        }
        if into_sidecars && self.writes_sidecars() {
            for write in &writes {
                let id = match write {
                    Write::Photo(photo) => photo.id,
                    Write::Edit(id, _) => *id,
                    _ => continue,
                };
                self.unwritten.insert(id);
                self.sidecars_due = Some(Instant::now() + QUIET);
            }
        }
        if let Some(catalog) = &self.catalog {
            catalog.write(writes);
        }
    }

    pub(super) fn writes_sidecars(&self) -> bool {
        self.model.borrow().library.setting("sidecars") == Some("on")
    }

    /// Everything to write about a photo. Virtual copies have no file of their
    /// own to write it next to.
    fn notes_of(&self, id: PhotoId) -> Option<(PathBuf, Notes)> {
        let path = {
            let model = self.model.borrow();
            model.library.photo(id).filter(|p| p.copy == 0)?;
            model.library.path(id)?
        };
        Some((path, self.notes(id)?))
    }

    pub(super) fn notes(&self, id: PhotoId) -> Option<Notes> {
        let mut model = self.model.borrow_mut();
        let photo = model.library.photo(id)?.clone();
        let edit = if photo.saved && model.load_document(id) {
            let document = model.documents.get(&id)?;
            let (settings, snapshots) = (document.history.now.clone(), document.snapshots.clone());
            Some(Box::new(Edit { settings, snapshots }))
        } else {
            None
        };
        let library = &model.library;
        let path = |k: &pm_catalog::KeywordId| {
            library.keyword_path(*k).iter().map(|k| k.name.clone()).collect()
        };
        Some(Notes {
            rating: Some(photo.rating),
            flag: photo.flag,
            label: photo.label,
            words: photo.words.clone(),
            keywords: photo.keywords.iter().map(path).collect(),
            edit,
        })
    }

    pub(super) fn save_metadata(&mut self, targets: &[PhotoId], tell: bool) {
        let photos: Vec<_> = targets.iter().filter_map(|id| self.notes_of(*id)).collect();
        if photos.is_empty() {
            if tell {
                self.say("Virtual copies are only kept in the catalog.", false);
            }
            return;
        }
        for id in targets {
            self.unwritten.remove(id);
        }
        if let Some(sidecars) = &self.sidecars {
            sidecars.write(Batch { photos, tell });
        }
    }

    /// Writes sidecars once nothing has changed for a moment. Returns how long
    /// that is still.
    pub(super) fn write_sidecars(&mut self) -> Option<Duration> {
        let left = self.sidecars_due?.saturating_duration_since(Instant::now());
        if !left.is_zero() {
            return Some(left);
        }
        self.sidecars_due = None;
        let photos: Vec<PhotoId> = std::mem::take(&mut self.unwritten).into_iter().collect();
        self.save_metadata(&photos, false);
        None
    }

    pub(super) fn sidecars_written(&mut self, written: Written) {
        match written.problem {
            Some((first, 1)) => self.say(format!("Not saved to an XMP file: {first}"), true),
            Some((first, count)) => {
                self.say(format!("{count} XMP files could not be saved: {first}"), true);
            }
            None if written.tell => {
                let files = match written.count {
                    1 => "Saved to an XMP file next to the photo".into(),
                    n => format!("Saved to {n} XMP files next to the photos"),
                };
                self.say(files, false);
            }
            None => {}
        }
    }

    // Deleting files.

    /// Moves files to the bin, along with their sidecars. Every version of a
    /// photo goes, as they share the file.
    pub(super) fn delete_files(&mut self, targets: &[PhotoId]) {
        let mut files: Vec<_> = {
            let model = self.model.borrow();
            targets.iter().filter_map(|id| Some(model.library.photo(*id)?.file)).collect()
        };
        files.sort_unstable();
        files.dedup();
        let (mut gone, mut problem) = (0, None);
        for file in files {
            let Some(path) = self.model.borrow().library.file_path(file) else { continue };
            // A file that is gone already only has to leave the library.
            if path.exists()
                && let Err(e) = bin::throw_away(&path)
            {
                problem = Some(format!("{}: {e:#}", folders::name(&path)));
                continue;
            }
            for sidecar in pm_catalog::xmp::sidecars(&path) {
                let _ = bin::throw_away(&sidecar);
            }
            gone += 1;
            let mut model = self.model.borrow_mut();
            let versions = model.library.versions(file);
            model.library.change_all(&versions, |p| p.removed = true);
            model.library.set_missing([file], true);
        }
        self.model.borrow_mut().relist();
        match problem {
            Some(problem) => self.say(format!("Not moved to the bin: {problem}"), true),
            None => self.say(format!("{} moved to the bin", photos(gone)), false),
        }
    }

    // Looking after the catalog.

    /// Makes a backup if it is time for one, and keeps the cache within bounds.
    pub(super) fn look_after(&self, at_once: bool) {
        let Some(catalog) = self.catalog.as_ref().map(|c| c.path().to_owned()) else { return };
        let (cache, most, send) = (self.cache.clone(), self.cache_limit(), self.send.clone());
        std::thread::spawn(move || {
            match pm_catalog::back_up(&catalog, at_once) {
                Ok(Some(_)) if at_once => send(Message::Note("Backup made".into())),
                Ok(_) => {}
                Err(e) => send(Message::Problem(format!("No backup could be made: {e:#}"))),
            }
            let _ = cache.trim(most);
        });
    }

    fn cache_limit(&self) -> u64 {
        let model = self.model.borrow();
        let chosen = model.library.setting("cache_gb").and_then(|v| v.parse::<u64>().ok());
        chosen.unwrap_or(CACHE_GB).max(1) << 30
    }

    /// The reader for old edits, shared with imports.
    pub(super) fn old_edits(data: &Path) -> Arc<pm_catalog::OldEdits> {
        Arc::new(pm_catalog::OldEdits::open(data.join("edits")))
    }
}

/// Room for pictures of photos, unless something else was chosen.
pub const CACHE_GB: u64 = 10;
