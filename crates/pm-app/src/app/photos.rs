//! Keeps the photo on screen and its neighbours in memory.

use std::time::{Duration, Instant};

use pm_catalog::{FileId, PhotoId, Source};
use pm_engine::needs_detail;
use slint::ComponentHandle;

use super::App;
use crate::flow::count;
use crate::loader::{Loaded, RawJob};
use crate::model::{Compare, Model, Screen};
use crate::{folders, ui};

/// Why there is nothing to see, if something can be done about it.
#[derive(Clone, Copy)]
enum Empty {
    Not = 0,
    Library = 1,
    Import = 2,
    Filtered = 3,
    Source = 4,
}

/// GPU memory for decoded photos. The current photo always gets what it needs;
/// its neighbours are only loaded ahead if they fit as well.
const PHOTO_BUDGET: u64 = 800 << 20;

/// How long a photo is kept in the grid, in case the user goes straight back.
const KEEP: Duration = Duration::from_secs(8);

fn file(model: &Model, id: PhotoId) -> Option<FileId> {
    model.library.photo(id).map(|p| p.file)
}

impl App {
    /// The decoded photo on screen.
    pub(super) fn open_file(&self, model: &Model) -> Option<FileId> {
        file(model, model.current()?)
    }

    pub(super) fn show_photo(&mut self, index: usize) {
        self.model.borrow_mut().show(index);
        self.shown_at = Instant::now();
        self.arrange();
        self.model.borrow_mut().shown_now();
        self.photo_changed();
    }

    /// Decides which photos stay in memory and which to load next.
    pub(super) fn arrange(&mut self) {
        let model_cell = self.model.clone();
        let mut model = model_cell.borrow_mut();
        let current = self.open_file(&model);
        if !model.screen.shows_photo() && self.second.is_none() {
            // One is kept for a moment, and the rest makes room for thumbnails.
            self.entries.retain(|f, e| Some(*f) == current && e.photo.is_some());
            for entry in self.entries.values_mut() {
                entry.photo.as_mut().and_then(|p| p.take_detail());
                entry.noisy = None;
            }
            self.spare_detail = None;
            self.pictures.forget();
            self.left_photo = Some(Instant::now());
            return self.loader.photos(Vec::new(), Vec::new());
        }
        self.left_photo = None;
        if model.screen.shows_photo() {
            (self.thumbs.survey, self.thumbs.stands_in) = (None, None);
        }
        // Which version of a file is shown, as virtual copies share theirs.
        let mut wanted: Vec<(FileId, PhotoId)> = Vec::new();
        let add = |id: Option<PhotoId>, wanted: &mut Vec<(FileId, PhotoId)>| {
            if let Some((id, file)) = id.and_then(|id| Some((id, file(&model, id)?)))
                && !wanted.iter().any(|(f, _)| *f == file)
            {
                wanted.push((file, id));
            }
        };
        add(model.current(), &mut wanted);
        if let Compare::Reference(other) = model.compare {
            // Compared photos both need their full resolution.
            add(Some(other), &mut wanted);
        }
        let sharp: Vec<FileId> = wanted.iter().map(|(f, _)| *f).collect();
        let open = current.and_then(|f| self.entries.get(&f)).and_then(|e| e.photo.as_ref());
        let room = open.map_or(2, |photo| {
            let used = photo.bytes(true) * wanted.len() as u64;
            PHOTO_BUDGET.saturating_sub(used) / photo.bytes(false)
        });
        for by in [model.direction, -model.direction].into_iter().take(room as usize) {
            add(model.neighbour(by).map(|i| model.photos[i]), &mut wanted);
        }
        for (file, entry) in &mut self.entries {
            if !sharp.contains(file)
                && let Some(detail) = entry.photo.as_mut().and_then(|p| p.take_detail())
            {
                self.spare_detail = Some(detail);
            }
        }
        self.entries.retain(|f, _| wanted.iter().any(|(w, _)| w == f));
        let mut jobs = Vec::new();
        for (file, id) in &wanted {
            let entry = self.entries.entry(*file).or_default();
            if entry.photo.is_none() && entry.failure.is_none() {
                let settings = model.settings_for(*id).unwrap_or_default();
                let known = model.library.file(*file).map(|f| f.facts.content);
                if let (Some(path), Some(content)) = (model.library.file_path(*file), known) {
                    let shown = (*id, model.look(*id));
                    jobs.push(RawJob { file: *file, path, content, shown, settings });
                }
            }
        }
        self.loader.photos(wanted.into_iter().map(|(f, _)| f).collect(), jobs);
    }

    /// Lets go of the last photo after a while in the grid. Returns how long
    /// that is still.
    pub(super) fn let_photo_go(&mut self) -> Option<Duration> {
        let left = KEEP.saturating_sub(self.left_photo?.elapsed());
        if !left.is_zero() {
            return Some(left);
        }
        self.left_photo = None;
        self.entries.clear();
        None
    }

    /// Brings everything that depends on the current photo up to date.
    pub(super) fn photo_changed(&mut self) {
        {
            let mut model = self.model.borrow_mut();
            let entry = self.open_file(&model).and_then(|f| self.entries.get(&f));
            let photo = entry.and_then(|e| e.photo.as_ref());
            model.frame = photo.map(|p| p.size(0));
            model.as_shot = photo.map(|p| p.as_shot());
            model.found_lens = photo.and_then(|p| p.lens().map(str::to_owned));
            model.is_raw = photo.is_none_or(|p| p.is_mosaic());
            model.dirty = true;
        }
        self.describe();
    }

    /// Says what is on screen, or why there is nothing.
    pub(super) fn describe(&self) {
        let model = self.model.borrow();
        let entry = self.open_file(&model).and_then(|f| self.entries.get(&f));
        let failure = entry.and_then(|e| e.failure.as_ref());
        let mut empty = Empty::Not;
        let mut title = String::new();
        let message = match model.current() {
            _ if model.screen == Screen::Import => {
                let import = &model.import;
                if import.looking {
                    "Looking for photos…".into()
                } else if !import.found.is_empty() {
                    String::new()
                } else if let Some(from) = &import.plan.from {
                    empty = Empty::Import;
                    title = format!("No photos in “{}”", folders::name(from));
                    "Choose another folder or memory card.".into()
                } else {
                    empty = Empty::Import;
                    title = "What do you want to import?".into();
                    "Choose a folder or a memory card to see what is on it.".into()
                }
            }
            Some(id) if model.screen.shows_photo() => match (model.locked.get(&id), failure) {
                (_, Some(reason)) => {
                    format!("{} could not be opened: {reason}", model.name_of(id))
                }
                _ => String::new(),
            },
            Some(_) => String::new(),
            None if self.is_reading() => "Looking for photos…".into(),
            None if model.unfiltered > 0 => {
                empty = Empty::Filtered;
                let elsewhere = model.found_elsewhere();
                title = match model.query.source {
                    Source::All => "No photos match the filter".into(),
                    _ => format!("No photos in “{}” match the filter", model.source_name()),
                };
                let unseen = model.not_looked_at().len();
                match elsewhere {
                    _ if unseen > 0 => {
                        let text = match unseen {
                            1 => "One photo here has not been looked at yet, so it may".to_owned(),
                            n => {
                                format!("{n} photos here have not been looked at yet, so they may")
                            }
                        };
                        format!("{text} still have such flaws.")
                    }
                    0 => format!("Clear it to see all {}.", count(model.unfiltered, "photo")),
                    1 => "One photo in another place does.".into(),
                    n => format!("{n} in other places do."),
                }
            }
            None if model.library.live().next().is_none() => {
                empty = Empty::Library;
                title = "No photos yet".into();
                "Open a folder of photos to edit them where they are, or import them from a \
                 memory card."
                    .into()
            }
            None => {
                empty = Empty::Source;
                let about;
                (title, about) = model.nothing_here();
                about
            }
        };
        let stage = self.ui.global::<ui::Stage>();
        stage.set_message(message.into());
        stage.set_empty(empty as i32);
        stage.set_empty_title(title.into());
        stage.set_is_over_photo(model.screen.shows_photo() && failure.is_some());
    }

    pub(super) fn loaded(&mut self, loaded: Loaded) {
        let changed = match loaded {
            Loaded::Thumbnail(thumbnail) => return self.thumbnail_ready(thumbnail),
            Loaded::NeedsDrawing { photo, look, side } => {
                return self.draw_thumbnail(photo, look, side);
            }
            Loaded::Ahead(left) => return self.ahead_left = left,
            Loaded::SmartPreviews { made, left } => {
                self.smart_left = left;
                if left == 0 {
                    let count = if made == 1 {
                        "1 smart preview".into()
                    } else {
                        format!("{made} smart previews")
                    };
                    self.say(format!("{count} ready"), false);
                }
                return;
            }
            Loaded::Preview { file, preview, made } => {
                if let Some(entry) = self.entries.get_mut(&file) {
                    entry.preview = Some((preview, made));
                }
                file
            }
            Loaded::Photo { file, photo, smart, millis } => {
                if let Some(entry) = self.entries.get_mut(&file) {
                    entry.photo = Some(photo);
                    entry.preview = None;
                    (entry.smart, entry.millis) = (smart, millis);
                }
                file
            }
            Loaded::Failed { file, reason } => {
                if let Some(entry) = self.entries.get_mut(&file) {
                    entry.failure = Some(reason);
                }
                file
            }
        };
        self.model.borrow_mut().dirty = true;
        let current = self.open_file(&self.model.borrow());
        if Some(changed) == current {
            // Its real size is known now, so the plan may change.
            if self.photo_ready() {
                self.arrange();
                let smart = self.entries.get(&changed).is_some_and(|e| e.smart);
                if smart {
                    self.say("The file is not there, so this is its smart preview", false);
                }
            }
            self.photo_changed();
        }
    }

    pub fn photo_ready(&self) -> bool {
        let current = self.open_file(&self.model.borrow());
        current.and_then(|f| self.entries.get(&f)).is_some_and(|e| e.photo.is_some())
    }

    /// Whether the photo on screen comes from its smart preview.
    pub fn shows_smart(&self) -> bool {
        let current = self.open_file(&self.model.borrow());
        current.and_then(|f| self.entries.get(&f)).is_some_and(|e| e.smart)
    }

    /// How many smart previews are still to be made.
    pub fn smart_waiting(&self) -> usize {
        self.smart_left
    }

    pub fn neighbours_ready(&self) -> bool {
        self.entries.values().all(|e| e.photo.is_some())
    }

    /// GPU memory held by decoded photos, for the self-test.
    pub fn photo_bytes(&self) -> u64 {
        let photos = self.entries.values().filter_map(|e| e.photo.as_ref());
        photos.map(|p| p.bytes(p.has_detail())).sum()
    }

    /// Prepares photos for zooming, once they have been on screen for a moment.
    /// Skimming through photos therefore never pays for it. Returns how long is
    /// left to wait, if it is not time yet.
    pub(super) fn add_detail(&mut self) -> Option<Duration> {
        const PAUSE: Duration = Duration::from_millis(150);
        let mut model = self.model.borrow_mut();
        if !model.screen.shows_photo() {
            return None;
        }
        let zoomed = model.placement().is_some_and(|p| needs_detail(p.zoom));
        let other = match model.compare {
            Compare::Reference(other) if zoomed => file(&model, other),
            _ => None,
        };
        for file in [self.open_file(&model), other].into_iter().flatten() {
            let photo = self.entries.get_mut(&file).and_then(|e| e.photo.as_mut());
            let Some(photo) = photo.filter(|p| !p.has_detail()) else { continue };
            // Enough for looking, so it waits until it is needed.
            if model.screen != Screen::Develop && !zoomed {
                continue;
            }
            if let Some(left) = PAUSE.checked_sub(self.shown_at.elapsed()).filter(|_| !zoomed) {
                return Some(left);
            }
            self.develop.add_detail(photo, self.spare_detail.take());
            model.dirty |= zoomed;
        }
        None
    }
}
