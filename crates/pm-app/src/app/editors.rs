//! Hands photos to other apps, and takes back what they make of them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pm_catalog::{Arrival, Edit, Facts, PhotoId, facts_of, size_and_time};
use pm_edit::HistoryRecord;
use pm_export::{Afterwards, ColourSpace, Existing, ExportOptions, Format};

use super::{App, Message};
use crate::crash::guard;
use crate::folders;
use crate::model::{Action, ExportFile, ExportScope};

/// A copy that is being made for another app.
pub(super) struct Handed {
    options: Arc<ExportOptions>,
    photo: PhotoId,
}

/// A copy with everything that was done to the photo, next to it.
fn copy_for(app: &Path, photo: &Path) -> ExportOptions {
    ExportOptions {
        folder: photo.parent().map(Path::to_owned),
        subfolder: String::new(),
        format: Format::Tiff,
        deep: true,
        space: ColourSpace::DisplayP3,
        naming: "{name}-Edit".into(),
        existing: Existing::Rename,
        without_place: false,
        without_people: false,
        afterwards: Afterwards::OpenIn(app.to_owned()),
        ..ExportOptions::default()
    }
}

impl App {
    /// Opens the chosen photos in another app. Pictures without changes go there
    /// themselves, and everything else as a new TIFF, stacked with the photo.
    pub(super) fn edit_in(&mut self) {
        if self.model.borrow().editor.as_ref().is_none_or(|app| !app.exists()) {
            self.choose_export_file(ExportFile::Editor);
        }
        let Some(app) = self.model.borrow().editor.clone().filter(|app| app.exists()) else {
            return;
        };
        let (mut ready, mut copies, mut away) = (Vec::new(), Vec::new(), 0);
        {
            let model = self.model.borrow();
            for id in model.photos_of(ExportScope::Targets) {
                match model.library.path(id).filter(|p| p.is_file()) {
                    None => away += 1,
                    Some(path) if model.library.is_finished(id) && !model.is_edited(id) => {
                        ready.push(path);
                    }
                    Some(path) => copies.push((id, path)),
                }
            }
        }
        let name = app.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if away > 0 {
            self.say("Photos whose files are not there cannot be opened in another app", true);
        } else if !copies.is_empty() {
            let what = if copies.len() == 1 { "a copy" } else { "copies" };
            self.say(format!("Making {what} for {name}…"), false);
        }
        if !ready.is_empty() {
            self.watched.extend(ready.iter().filter_map(|p| Some((p.clone(), stamp(p)?))));
            match folders::open_in(&app, &ready) {
                Ok(()) if copies.is_empty() => self.say(format!("Opened in {name}"), false),
                Ok(()) => {}
                Err(e) => self.say(format!("{e:#}"), true),
            }
        }
        if copies.is_empty() {
            return;
        }
        self.start_batch();
        for (photo, path) in copies {
            let batch = self.model.borrow().export_batch(&[photo], vec![copy_for(&app, &path)]);
            self.handed.push(Handed { options: batch.outputs[0].clone(), photo });
            // Someone is waiting for this one.
            self.export_photo(photo, &batch, true);
        }
    }

    /// The photo that a copy for another app was made from.
    pub(super) fn handed(&mut self, options: &Arc<ExportOptions>) -> Option<PhotoId> {
        let at = self.handed.iter().position(|h| Arc::ptr_eq(&h.options, options))?;
        Some(self.handed.swap_remove(at).photo)
    }

    /// Adds a picture that was made from photos, stacked on top of them, and shows it.
    pub(super) fn add_made(&mut self, path: &Path, from: &[PhotoId], edit: Option<Edit>) {
        let facts = match facts_of(path) {
            Ok(facts) => facts,
            Err(e) => return self.say(format!("{e:#}"), true),
        };
        self.watched.extend(stamp(path).map(|s| (path.to_owned(), s)));
        let edit = edit.map(|edit| Box::new((edit, HistoryRecord::default())));
        let notes = from.first().and_then(|id| self.notes(*id)).unwrap_or_default();
        // It came with the photo, so it is listed wherever the photo is.
        let with =
            from.first().and_then(|id| self.model.borrow().library.file_of(*id).map(|f| f.import));
        let import = with.unwrap_or_else(|| self.new_import());
        {
            let mut model = self.model.borrow_mut();
            let arrival = Arrival { path: path.to_owned(), facts, edit, notes };
            let Some(added) = model.library.add_file(&arrival, import) else { return };
            let new = added.photo();
            let all: Vec<PhotoId> = std::iter::once(new).chain(from.iter().copied()).collect();
            model.library.make_stack(&all);
            model.shelf += 1;
            model.relist();
            if let Some(at) = model.photos.iter().position(|p| *p == new) {
                model.actions.push(Action::Show(at));
            }
        }
        self.flush(false);
    }

    /// Looks whether other apps have saved any of the files that were given to them.
    pub(super) fn check_watched(&mut self) {
        let mut changed = Vec::new();
        for (path, old) in &mut self.watched {
            if let Some(now) = stamp(path).filter(|now| now != old) {
                *old = now;
                changed.push(path.clone());
            }
        }
        self.read_again(changed);
    }

    /// Finds out in the background what is new about files that have changed.
    pub(super) fn read_again(&self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        let send = self.send.clone();
        std::thread::spawn(move || {
            // A file that is only half written is read next time.
            let read = files.into_iter().filter_map(|p| Some((guard(|| facts_of(&p)).ok()?, p)));
            send(Message::Changed(read.map(|(facts, path)| (path, facts)).collect()));
        });
    }

    pub(super) fn files_changed(&mut self, files: Vec<(PathBuf, Facts)>) {
        let mut seen = false;
        {
            let mut model = self.model.borrow_mut();
            for (path, facts) in files {
                let Some(old) = model.library.at(&path).and_then(|id| {
                    let removed = model.library.photo(id)?.removed;
                    model.library.file_of(id).filter(|_| !removed).cloned()
                }) else {
                    continue;
                };
                let same = old.facts.content == facts.content;
                let arrival = Arrival { path, facts, edit: None, notes: Default::default() };
                model.library.add_file(&arrival, old.import);
                if !same {
                    seen = true;
                    self.entries.remove(&old.id);
                    for id in model.library.versions(old.id) {
                        self.thumbs.forget(id.0);
                    }
                }
            }
            if seen {
                model.actions.push(Action::ViewChanged);
                model.dirty = true;
            }
        }
        self.flush(false);
    }
}

fn stamp(path: &Path) -> Option<(u64, i64)> {
    size_and_time(path).ok()
}
