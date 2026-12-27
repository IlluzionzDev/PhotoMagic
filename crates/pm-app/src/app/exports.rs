//! Exports photos in the background, and says how that went.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use anyhow::ensure;
use pm_ai::needed;
use pm_catalog::{Notes, PhotoId, Stamp, is_same_file, open_either, sidecar_of};
use pm_engine::{Develop, Photo};
use pm_export::{
    Afterwards, Check, Complete, Existing, ExportOptions, Exporter, Job, Made, Outcome, Output,
    Sidecar, wanted_path,
};

use pm_raw::RawPhoto;

use super::actions::choose_folder;
use super::jobs::EXPORTS;
use super::{App, Message, Status};
use crate::flow::Picture;
use crate::folders;
use crate::helpers::Helped;
use crate::model::{
    Again, ExportBatch, ExportFile, ExportScope, Offer, Planned, Report, Run, Spared, Wish,
    made_with,
};

/// Files that were made since the app was started, with the photo that each shows and by
/// what to recognise it. Noted before the next one is made, which may take its place.
#[derive(Clone, Default)]
pub(super) struct Written(Arc<Mutex<HashMap<PathBuf, (PhotoId, Stamp)>>>);

impl Written {
    fn note(&self, outcome: &Outcome) {
        if let Ok(Made::File(path)) = &outcome.result {
            let stamp = Stamp::of(path, outcome.beside.as_deref());
            let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            all.insert(path.clone(), (PhotoId(outcome.tag), stamp));
        }
    }

    fn get(&self, path: &Path) -> Option<(PhotoId, Stamp)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).get(path).copied()
    }
}

/// How the current batch of exports is going. Counted in files, of which there
/// can be several from each photo.
#[derive(Default)]
pub(super) struct Exports {
    pub total: usize,
    pub done: usize,
    failures: Vec<String>,
    /// The photos that they are about.
    failed: Vec<PhotoId>,
    spared: Spared,
    skipped: usize,
    /// They have a number, as what was there had to stay.
    numbered: usize,
    /// Copies of photos without their edit, as somebody else's is there.
    bare: usize,
    several: bool,
    /// Made from smart previews.
    reduced: usize,
    /// The user has stopped them.
    stopped: bool,
    /// What to do with new files once all are there.
    to_show: Option<PathBuf>,
    to_open: Vec<(PathBuf, Vec<PathBuf>)>,
    /// When the first of them was begun, put off by however long they waited.
    began: Option<Instant>,
    paused: Option<Instant>,
    due: Vec<Due>,
    /// Something went wrong that nobody has been told of yet.
    unsaid: bool,
}

/// Something that was to be exported, and what is still to come of it.
struct Due {
    batch: Arc<ExportBatch>,
    /// The workflow that asked for it.
    run: Option<Arc<Run>>,
    photos: Vec<PhotoId>,
    /// Which of its files each photo is without, also if that is because they could
    /// not be made.
    left: HashMap<PhotoId, Vec<usize>>,
    /// How each photo looked when it was sent off.
    looks: HashMap<PhotoId, u64>,
    /// Rejected photos are not wanted.
    skip_rejected: bool,
}

impl Due {
    fn new(
        batch: Arc<ExportBatch>,
        photos: &[PhotoId],
        run: Option<Arc<Run>>,
        skip_rejected: bool,
    ) -> Self {
        let photos: Vec<_> =
            photos.iter().copied().filter(|id| batch.names.contains_key(id)).collect();
        let all: Vec<usize> = (0..batch.outputs.len()).collect();
        let left = photos.iter().map(|id| (*id, all.clone())).collect();
        Self { batch, run, photos, left, looks: HashMap::new(), skip_rejected }
    }

    /// What it takes to make the files that are missing. Photos that are without the
    /// same ones go together.
    fn rest(&self) -> Vec<Again> {
        let mut groups: Vec<(&Vec<usize>, Vec<PhotoId>)> = Vec::new();
        for id in &self.photos {
            let Some(left) = self.left.get(id) else { continue };
            match groups.iter_mut().find(|(l, _)| *l == left) {
                Some((_, photos)) => photos.push(*id),
                None => groups.push((left, vec![*id])),
            }
        }
        let again = |(left, photos): (&Vec<usize>, Vec<PhotoId>)| {
            let names = |id: &PhotoId| {
                let names = &self.batch.names[id];
                (*id, left.iter().map(|at| names[*at].clone()).collect())
            };
            let planned = Planned {
                outputs: left.iter().map(|at| (*self.batch.outputs[*at]).clone()).collect(),
                names: photos.iter().map(names).collect(),
                updates: self.batch.updates,
            };
            let run = self.run.as_ref();
            let name = run.map_or("Export".into(), |run| run.name.clone());
            let seals = run.map_or(Vec::new(), |run| run.seals.clone());
            let wish = Wish {
                goes_on: run.map(|run| run.batch).filter(|batch| *batch != 0),
                skip_rejected: self.skip_rejected,
                ..Wish::of_rest(name, seals, planned)
            };
            Again { wish, photos, ..Again::default() }
        };
        groups.into_iter().map(again).collect()
    }
}

impl Exports {
    /// It was undone, so nothing more is to come of it.
    pub fn forget_run(&mut self, batch: u64) {
        for due in &mut self.due {
            due.run.take_if(|run| run.batch == batch);
        }
    }

    /// What it takes to make all files that are missing.
    pub fn rest(&self) -> Vec<Again> {
        self.due.iter().flat_map(Due::rest).collect()
    }

    /// What asked for files like this, and which of its files they are.
    fn due_of(&mut self, options: &Arc<ExportOptions>) -> Option<(&mut Due, usize)> {
        self.due.iter_mut().find_map(|due| {
            let at = due.batch.outputs.iter().position(|o| Arc::ptr_eq(o, options))?;
            Some((due, at))
        })
    }

    /// A file is there. Returns the photo's workflow once that was the last of its
    /// files, if it still has something to do then.
    fn arrived(&mut self, photo: PhotoId, options: &Arc<ExportOptions>) -> Option<Arc<Run>> {
        let (due, at) = self.due_of(options)?;
        let left = due.left.get_mut(&photo)?;
        left.retain(|o| *o != at);
        if !left.is_empty() {
            return None;
        }
        due.left.remove(&photo);
        due.run.clone().filter(|run| !run.seals.is_empty())
    }
}

fn photos(n: usize) -> String {
    if n == 1 { "1 photo".into() } else { format!("{n} photos") }
}

fn files(n: usize) -> String {
    if n == 1 { "1 file".into() } else { format!("{n} files") }
}

/// Shows where the system keeps its apps.
fn apps(dialog: rfd::FileDialog) -> rfd::FileDialog {
    if cfg!(target_os = "macos") {
        dialog.set_directory("/Applications")
    } else if cfg!(windows) {
        dialog.add_filter("Programs", &["exe"])
    } else {
        dialog
    }
}

impl App {
    pub(super) fn choose_export_folder(&mut self) -> bool {
        let start = {
            let model = self.model.borrow();
            model.export.folder.clone().or_else(|| model.folder())
        };
        let chosen = choose_folder("Export to", start.as_deref());
        let ok = chosen.is_some();
        if ok {
            self.model.borrow_mut().export.folder = chosen;
        }
        ok
    }

    pub(super) fn choose_export_file(&mut self, which: ExportFile) {
        let dialog = rfd::FileDialog::new();
        let dialog = match which {
            ExportFile::Profile | ExportFile::ProofProfile => {
                dialog.set_title("Colour profile").add_filter("ICC profiles", &["icc", "icm"])
            }
            ExportFile::Logo => dialog
                .set_title("Picture for the watermark")
                .add_filter("Pictures", &["png", "jpg", "jpeg", "tif", "tiff"]),
            ExportFile::App => apps(dialog.set_title("Open exported photos in")),
            ExportFile::Editor => apps(dialog.set_title("App to edit photos in")),
        };
        let chosen = dialog.pick_file();
        self.model.borrow_mut().export_file_chosen(which, chosen);
    }

    /// Whether to go on, and what to do with files that are there already.
    fn ask_about_existing(&self, batch: &mut ExportBatch) -> bool {
        let there = self.model.borrow().in_the_way(batch);
        let others = self.model.borrow().made_otherwise(batch);
        let mut answer = Existing::Rename;
        // Nobody is there to answer in a self-test.
        if there > 0 && !self.is_tested {
            const BOTH: &str = "Keep both";
            const REPLACE: &str = "Replace";
            const CANCEL: &str = "Cancel";
            let others = match others {
                None => String::new(),
                Some((n, kind)) if n == there => format!("They were made differently: {kind}. "),
                Some((n, kind)) => format!("{n} of them were made differently: {kind}. "),
            };
            let result = rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Warning)
                .set_title(format!("{} there already", files(there)))
                .set_description(format!(
                    "{others}Keep both by adding a number to the new names, or replace the old \
                     files? Files that were made from other photos are never replaced. \
                     To skip these photos, cancel and choose so under “If it exists”."
                ))
                .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
                    BOTH.into(),
                    REPLACE.into(),
                    CANCEL.into(),
                ))
                .show();
            use rfd::MessageDialogResult as Answer;
            answer = match result {
                Answer::Yes => Existing::Rename,
                Answer::No => Existing::Overwrite,
                Answer::Custom(name) if name == BOTH => Existing::Rename,
                Answer::Custom(name) if name == REPLACE => Existing::Overwrite,
                _ => return false,
            };
        }
        for options in &mut batch.outputs {
            if options.existing == Existing::Ask {
                Arc::make_mut(options).existing = answer;
            }
        }
        true
    }

    /// Makes files again that show their photos as they were before they changed.
    fn update_old_files(&mut self) {
        let (batches, rejected) = {
            let model = self.model.borrow();
            if let Err(problem) = model.export_example() {
                drop(model);
                return self.say(problem, true);
            }
            let all = model.photos_of(ExportScope::ChangedSince).len();
            let wanted = model.photos_to_export(ExportScope::ChangedSince).len();
            (model.old_files_again(), all - wanted)
        };
        if batches.is_empty() {
            return;
        }
        self.model.borrow_mut().update_ticked();
        self.start_batch();
        self.exports.spared.rejected += rejected;
        self.exports.several |= batches.len() > 1;
        self.model.borrow_mut().close_dialog();
        for (photos, batch) in batches {
            let batch = Arc::new(batch);
            let skips = !photos.iter().any(|id| self.model.borrow().is_rejected(*id));
            self.exports.due.push(Due::new(batch.clone(), &photos, None, skips));
            self.model.borrow_mut().export_photos(&photos, batch);
        }
        self.work_changed();
        self.save_session();
    }

    pub(super) fn export(&mut self, scope: ExportScope) {
        if scope == ExportScope::ChangedSince {
            return self.update_old_files();
        }
        if self.model.borrow().export.folder.is_none() {
            let needed = self.model.borrow().export_outputs().iter().any(|o| o.folder.is_none());
            if needed && !self.choose_export_folder() {
                return;
            }
        }
        let (photos, mut batch, rejected) = {
            let model = self.model.borrow();
            if let Err(problem) = model.export_example() {
                drop(model);
                return self.say(problem, true);
            }
            let photos = model.photos_to_export(scope);
            let batch = model.export_batch(&photos, model.export_outputs());
            let rejected = model.photos_of(scope).len() - photos.len();
            (photos, batch, rejected)
        };
        if photos.is_empty() || !self.ask_about_existing(&mut batch) {
            return;
        }
        self.start_batch();
        self.exports.spared.rejected += rejected;
        let batch = Arc::new(batch);
        let skips = !photos.iter().any(|id| self.model.borrow().is_rejected(*id));
        self.exports.due.push(Due::new(batch.clone(), &photos, None, skips));
        self.work_changed();
        {
            let mut model = self.model.borrow_mut();
            model.close_dialog();
            model.export_photos(&photos, batch);
        }
        self.save_session();
    }

    /// Names the files that a workflow makes, and asks what is still open. Nothing
    /// if the user would rather not.
    pub(super) fn plan_export(
        &mut self,
        photos: &[PhotoId],
        mut outputs: Vec<ExportOptions>,
    ) -> Option<Arc<ExportBatch>> {
        if outputs.iter().any(|o| o.folder.is_none()) {
            if self.model.borrow().export.folder.is_none() && !self.choose_export_folder() {
                return None;
            }
            for options in outputs.iter_mut().filter(|o| o.folder.is_none()) {
                options.folder.clone_from(&self.model.borrow().export.folder);
            }
        }
        let mut batch = self.model.borrow().export_batch(photos, outputs);
        self.ask_about_existing(&mut batch).then(|| Arc::new(batch))
    }

    pub(super) fn export_planned(
        &mut self,
        photos: &[PhotoId],
        batch: Arc<ExportBatch>,
        run: &Arc<Run>,
    ) {
        self.start_batch();
        self.exports.spared.rejected += run.spared.rejected;
        self.exports.spared.edited += run.spared.edited;
        let skips = run.wish.skip_rejected;
        self.exports.due.push(Due::new(batch.clone(), photos, Some(run.clone()), skips));
        self.work_changed();
        self.model.borrow_mut().export_photos(photos, batch);
    }

    /// Files that are done, all of them, and how many seconds are left if anyone
    /// can tell.
    pub(super) fn export_progress(&self) -> (usize, usize, Option<f32>) {
        let (done, total) = (self.exports.done, self.exports.total);
        let all = total + self.model.borrow().exports_pending();
        let spent = self.exports.began.map(|t| t.elapsed().as_secs_f32());
        let left = spent.filter(|_| done > 0).map(|s| s / done as f32 * (all - done) as f32);
        (done, all, left)
    }

    /// Starts counting afresh, unless there is still something to do.
    pub(super) fn start_batch(&mut self) {
        if !self.is_exporting() {
            self.exports = Exports::default();
        }
    }

    pub(super) fn export_photo(&mut self, photo: PhotoId, batch: &ExportBatch, first: bool) {
        let model = self.model.borrow();
        let Some(names) = batch.names.get(&photo) else { return };
        let content = model.library.file_of(photo).map(|f| f.facts.content);
        let (Some(source), Some(content)) = (model.library.path(photo), content) else {
            drop(model);
            return self.not_exported(photo, names.len(), "it is not in the library any more");
        };
        // It may take a while until it is their turn, and somebody may change them until then.
        let updates = batch.updates;
        let check = |options: &ExportOptions, name: &str| -> Option<Check> {
            let file = wanted_path(&source, name, options)?;
            let made = model.library.made_as(&file).map(|made| (made.photo, made.stamp));
            let (written, source) = (self.written.clone(), source.clone());
            Some(Arc::new(move |place| {
                let now = written.get(&file);
                // What shows another photo is never replaced.
                if now.or(made).is_some_and(|(of, _)| of != photo) {
                    return false;
                }
                let mut all = made.into_iter().chain(now).filter(|(of, _)| *of == photo);
                all.any(|(_, stamp)| stamp.may_replace(&file, place, &source))
                    || !updates && !is_same_file(place, &sidecar_of(&source))
            }))
        };
        let output = |(options, name): (&Arc<ExportOptions>, &String)| {
            let check = check(options, name);
            Output { name: name.clone(), options: options.clone(), check }
        };
        let outputs: Vec<_> = batch.outputs.iter().zip(names).map(output).collect();
        let about = model.about(photo);
        let look = model.library.photo(photo).map_or(0, |p| p.look);
        drop(model);
        let settings = self.model.borrow_mut().settings_for(photo);
        let Some(settings) = settings else {
            return self.not_exported(photo, names.len(), "its edit cannot be read");
        };
        // Only copies of the photo itself have their edit next to them.
        let copied = outputs.iter().find(|o| !o.options.format.is_drawn());
        let sidecar = copied.and_then(|output| {
            let notes = self.notes(photo)?;
            let allowed = about.allowed(&output.options).unwrap_or_default();
            let words = pm_catalog::Words {
                title: allowed.title.into(),
                caption: allowed.caption.into(),
                creator: allowed.creator.into(),
                copyright: allowed.copyright.into(),
                copy_name: Default::default(),
            };
            let notes = Notes { words, keywords: allowed.keywords, ..notes };
            Some(Sidecar { text: notes.write_into(None).ok()?, name: sidecar_of })
        });
        let (path, smart) = (source.clone(), self.smart.clone());
        let read = Box::new(move || {
            let (raw, is_smart) = open_either(&path, content, &smart)?;
            // A smaller file must not take the place of a better one.
            ensure!(!(updates && is_smart), "the photo itself is not there");
            Ok(raw)
        });
        self.exports.total += outputs.len();
        if let Some((due, _)) = batch.outputs.first().and_then(|o| self.exports.due_of(o)) {
            due.looks.insert(photo, look);
        }
        self.exports.began.get_or_insert_with(Instant::now);
        self.exports.several |= outputs.len() > 1;
        let exporter = self.exporter.get_or_insert_with(|| {
            let send = self.send.clone();
            let written = self.written.clone();
            let done = move |outcome| {
                written.note(&outcome);
                send(Message::Exported(outcome));
            };
            Exporter::new(&self.gpu, self.develop.clone(), done)
        });
        let complete = (!needed(&settings).is_empty()).then(|| {
            let (assistant, send) = (self.helpers.assistant.clone(), self.send.clone());
            let (stop, wanted) = (self.assist.exports.clone(), settings.clone());
            let now = stop.load(Ordering::Relaxed);
            Box::new(move |develop: &Develop, raw: &RawPhoto, photo: Photo| {
                let report = |share: f32| {
                    ensure!(stop.load(Ordering::Relaxed) == now, "it was stopped");
                    send(Message::Helped(Helped::Export(share)));
                    Ok(())
                };
                assistant.complete(develop, &content.0, raw, photo, &wanted, &report)
            }) as Complete
        });
        let tag = photo.0;
        let job = Job { tag, source, read, complete, settings, about, sidecar, outputs };
        if first { exporter.add_first(job) } else { exporter.add(job) }
    }

    /// Counts the files of a photo that cannot even be begun.
    fn not_exported(&mut self, photo: PhotoId, files: usize, why: &str) {
        let name = self.model.borrow().name_of(photo);
        self.exports.failures.extend((0..files).map(|_| format!("{name}: {why}")));
        self.exports.failed.push(photo);
        self.exports.total += files;
        self.exports.done += files;
        self.exports.several |= files > 1;
        // The others are still to be handed over, and count as well.
        self.exports.unsaid = true;
    }

    /// The same as [`Self::finish_exports`], if some of them could not be begun.
    pub(super) fn tell_of_exports(&mut self) {
        if std::mem::take(&mut self.exports.unsaid) {
            self.finish_exports();
        }
    }

    pub(super) fn exported(&mut self, outcome: Outcome) {
        self.exports.done += 1;
        self.assist.export = 0.0;
        self.work_changed();
        let photo = PhotoId(outcome.tag);
        let done = outcome.result.is_ok().then(|| self.exports.arrived(photo, &outcome.options));
        if let Some(run) = done.flatten() {
            self.model.borrow_mut().mark_exported(&run, photo);
        }
        let handed = self.handed(&outcome.options);
        match outcome.result {
            Ok(Made::File(path)) => {
                self.exports.reduced += usize::from(outcome.reduced);
                let replaces = outcome.options.existing == Existing::Overwrite;
                self.exports.numbered += usize::from(replaces && outcome.is_numbered);
                match handed {
                    Some(photo) => self.add_made(&path, &[photo], None),
                    None => {
                        let due = self.exports.due_of(&outcome.options);
                        let look = due.and_then(|(due, _)| due.looks.get(&photo).copied());
                        let look = look.unwrap_or_default();
                        // Next to the photo itself, both have the same edit, which is kept up
                        // to date if that is asked for.
                        let is_original = {
                            let model = self.model.borrow();
                            model.library.photo(photo).is_some_and(|photo| photo.copy == 0)
                        };
                        let is_bare = !outcome.options.format.is_drawn()
                            && outcome.beside.is_none()
                            && !(is_original
                                && self.writes_sidecars()
                                && is_same_file(&sidecar_of(&path), &sidecar_of(&outcome.source)));
                        self.exports.bare += usize::from(is_bare);
                        let library = &mut self.model.borrow_mut().library;
                        // So that it is not taken for a new photo in the library.
                        library.note_export(&path);
                        let (naming, kind, options) = made_with(&outcome.options);
                        library.note_made(&path, photo, look, (&naming, &kind, &options));
                        if let Some((_, stamp)) = self.written.get(&path) {
                            library.note_stamp(&path, stamp);
                        }
                    }
                }
                match &outcome.options.afterwards {
                    Afterwards::Nothing => {}
                    Afterwards::Show => self.exports.to_show = Some(path.clone()),
                    Afterwards::OpenIn(app) => {
                        let open = &mut self.exports.to_open;
                        match open.iter_mut().find(|(a, _)| a == app) {
                            Some((_, files)) => files.push(path.clone()),
                            None => open.push((app.clone(), vec![path.clone()])),
                        }
                    }
                }
                self.last_export = Some(path);
            }
            Ok(Made::Skipped(_)) => self.exports.skipped += 1,
            // That is what was asked for, and no failure.
            Err(_) if self.exports.stopped => {
                self.exports.done -= 1;
                self.exports.total -= 1;
            }
            Err(e) => {
                self.exports.failures.push(format!("{}: {e:#}", folders::name(&outcome.source)));
                if self.exports.failed.last() != Some(&photo) {
                    self.exports.failed.push(photo);
                }
            }
        }
        self.finish_exports();
    }

    pub fn is_exporting(&self) -> bool {
        self.exports.done < self.exports.total || self.model.borrow().exports_pending() > 0
    }

    pub(super) fn is_export_paused(&self) -> bool {
        self.exporter.as_ref().is_some_and(Exporter::is_paused)
    }

    /// How many files are done, for the self-test.
    pub fn exported_files(&self) -> usize {
        self.exports.done
    }

    pub fn pause_exports(&mut self) {
        if let Some(exporter) = &self.exporter {
            exporter.pause(!exporter.is_paused());
            let exports = &mut self.exports;
            match exports.paused.take() {
                Some(since) => {
                    exports.began = exports.began.map(|began| began + since.elapsed());
                }
                None => exports.paused = Some(Instant::now()),
            }
        }
    }

    /// The photo in progress still finishes, and reports as usual.
    pub(super) fn cancel_exports(&mut self) {
        if !self.is_exporting() {
            return;
        }
        self.exports.stopped = true;
        self.model.borrow_mut().drop_pending_exports();
        if let Some(exporter) = &self.exporter {
            self.assist.exports.fetch_add(1, Ordering::Relaxed);
            self.exports.total -= exporter.cancel_waiting();
            exporter.pause(false);
        }
        self.finish_exports();
    }

    /// Says how it went, once nothing is left to do.
    fn finish_exports(&mut self) {
        if self.is_exporting() {
            return;
        }
        self.work_changed();
        self.model.borrow_mut().updating.clear();
        let Exports { done, failures, skipped, reduced, numbered, bare, .. } = &self.exports;
        let (done, skipped, reduced) = (*done, *skipped, *reduced);
        let made = done - failures.len() - skipped;
        let mut there = match skipped {
            0 => String::new(),
            n => format!(", {n} skipped as they were there already"),
        };
        if *numbered > 0 {
            there += &format!(", {numbered} got a number to keep what was there");
        }
        if *bare > 0 {
            there += &format!(", {bare} without the edit, as another XMP file is there");
        }
        there += &self.exports.spared.text();
        // With several files from each photo, those are what was counted.
        let what = if self.exports.several { files } else { photos };
        let rest = self.exports.rest();
        let stopped = if self.exports.stopped { "Stopped. " } else { "" };
        if let Some(first) = failures.first() {
            let failed = failures.len();
            let about = format!("{stopped}{} exported, {failed} failed{there}", what(made));
            let text = format!("{about}. {first}");
            let title = format!("{failed} of {} could not be exported", files(done));
            let photos = self.exports.failed.clone();
            let stopped =
                self.exports.stopped && rest.iter().map(Again::count).sum::<usize>() > photos.len();
            let again = Report { photos, again: rest, ..Report::new(title, failures.clone()) };
            let report = Report { stopped, ..again };
            let offer = Some(Offer::Report(report.clone()));
            self.ended(EXPORTS, Picture::Export, "Export".into(), about, true, offer.clone());
            self.status = Some(Status { text, is_problem: true, until: None, offer });
            if failed > 1 {
                self.model.borrow_mut().report(report);
            }
        } else if self.exports.stopped && !rest.is_empty() {
            let missing = |a: &Again| {
                let each = a.wish.planned.as_ref().map_or(1, |p| p.outputs.len());
                a.photos.len() * if self.exports.several { each } else { 1 }
            };
            let left: usize = rest.iter().map(missing).sum();
            let text = match made {
                0 => format!("Stopped before anything was exported, {left} left"),
                _ => format!("Stopped. {} exported, {left} left{there}", what(made)),
            };
            let offer = Offer::DoRest(rest);
            self.ended(
                EXPORTS,
                Picture::Export,
                "Export".into(),
                text.clone(),
                false,
                Some(offer.clone()),
            );
            self.offer(text, offer);
        } else if done > 0 {
            let offer = (made > 0).then_some(Offer::ShowExported);
            let smart = match reduced {
                0 => String::new(),
                1 if made == 1 => " from its smart preview, as the file is not there".into(),
                n if n == made => " from smart previews, as the files are not there".into(),
                n => format!(", {n} of them from smart previews, as those files are not there"),
            };
            let text = format!("{stopped}{} exported{smart}{there}", what(made));
            self.say(text.clone(), false);
            if let Some(status) = &mut self.status {
                status.offer.clone_from(&offer);
            }
            self.ended(EXPORTS, Picture::Export, "Export".into(), text, false, offer);
        }
        if self.is_tested {
            return;
        }
        let mut results = Vec::new();
        let to_show = self.exports.to_show.take();
        results.extend(to_show.as_deref().map(folders::reveal));
        let open = std::mem::take(&mut self.exports.to_open);
        results.extend(open.iter().map(|(app, files)| folders::open_in(app, files)));
        if let Some(Err(e)) = results.into_iter().find(Result::is_err) {
            self.say(format!("{e:#}"), true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three photos that each become two files.
    fn exports() -> (Exports, Arc<ExportBatch>) {
        let photos = [1, 2, 3].map(PhotoId);
        let names = |id: &PhotoId| (*id, vec![format!("{}-web", id.0), format!("{}-print", id.0)]);
        let batch = Arc::new(ExportBatch {
            outputs: vec![Arc::default(), Arc::default()],
            names: photos.iter().map(names).collect(),
            updates: true,
        });
        let due = vec![Due::new(batch.clone(), &photos, None, true)];
        (Exports { due, ..Exports::default() }, batch)
    }

    #[test]
    fn the_rest_of_an_export_is_what_no_file_was_made_of() {
        let (mut exports, batch) = exports();
        assert_eq!(exports.rest().iter().map(Again::count).sum::<usize>(), 3);
        exports.arrived(PhotoId(1), &batch.outputs[0]);
        exports.arrived(PhotoId(1), &batch.outputs[1]);
        exports.arrived(PhotoId(2), &batch.outputs[0]);
        let rest = exports.rest();
        let planned: Vec<_> = rest.iter().map(|a| a.wish.planned.clone().unwrap().names).collect();
        assert_eq!(
            planned,
            [
                vec![(PhotoId(2), vec!["2-print".to_owned()])],
                vec![(PhotoId(3), vec!["3-web".to_owned(), "3-print".to_owned()])],
            ]
        );
        exports.arrived(PhotoId(2), &batch.outputs[1]);
        exports.arrived(PhotoId(3), &batch.outputs[1]);
        exports.arrived(PhotoId(3), &batch.outputs[0]);
        assert!(exports.rest().is_empty());
    }
}
