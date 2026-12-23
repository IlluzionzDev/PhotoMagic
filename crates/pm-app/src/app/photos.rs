//! Opens folders, and keeps the photo on screen and its neighbours in memory.

use std::path::Path;
use std::time::{Duration, Instant};

use pm_engine::needs_detail;
use slint::{ComponentHandle, SharedString};

use super::App;
use crate::loader::Loaded;
use crate::model::Compare;
use crate::{folders, panels, ui};

/// GPU memory for decoded photos. The current photo always gets what it needs;
/// its neighbours are only loaded ahead if they fit as well.
const PHOTO_BUDGET: u64 = 800 << 20;

impl App {
    /// Opens a folder, or the folder a photo is in.
    pub fn open(&mut self, path: &Path, photo: Option<&Path>) {
        // Full paths, so the folder panel can always go up a level.
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let (folder, photo) = if path.is_dir() {
            (path.as_path(), photo)
        } else {
            (path.parent().unwrap_or(&path), Some(path.as_path()))
        };
        let listing = match folders::list(folder) {
            Ok(listing) => listing,
            Err(e) => return self.say(format!("{e:#}"), true),
        };
        let index = photo.and_then(|p| listing.photos.iter().position(|q| q == p)).unwrap_or(0);
        self.entries.clear();
        self.spare_detail = None;
        self.requested.clear();
        self.grid = None;
        self.loader.open(listing.photos.clone());
        let count = listing.photos.len();
        self.model.borrow_mut().open(Some(folder.to_owned()), listing.photos);
        self.subfolders = panels::list_folders(&self.ui, folder, count, listing.folders);
        self.show_photo(index);
        self.save_session();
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
        let model = self.model.borrow();
        let (index, count) = (model.index, model.files.len());
        // Compared photos both need their full resolution.
        let mut sharp = vec![index];
        if let Compare::Reference(other) = model.compare {
            sharp.push(other);
        }
        let mut wanted = Vec::new();
        if index < count {
            wanted.push(index);
            if !model.grid_view {
                wanted.extend(sharp[1..].iter().filter(|i| **i != index));
                let current = self.entries.get(&index).and_then(|e| e.photo.as_ref());
                let room = current.map_or(2, |photo| {
                    let used = photo.bytes(true) * wanted.len() as u64;
                    PHOTO_BUDGET.saturating_sub(used) / photo.bytes(false)
                });
                let neighbours: Vec<usize> = [model.direction, -model.direction]
                    .into_iter()
                    .filter_map(|by| index.checked_add_signed(by))
                    .filter(|i| *i < count && !wanted.contains(i))
                    .take(room as usize)
                    .collect();
                wanted.extend(neighbours);
            }
        }
        for (i, entry) in &mut self.entries {
            if sharp.contains(i) && !model.grid_view {
                continue;
            }
            if let Some(detail) = entry.photo.as_mut().and_then(|p| p.take_detail()) {
                self.spare_detail = Some(detail);
            }
        }
        if model.grid_view {
            self.spare_detail = None;
            self.pictures.forget();
        }
        self.entries.retain(|i, _| wanted.contains(i));
        let mut jobs = Vec::new();
        for i in &wanted {
            let entry = self.entries.entry(*i).or_default();
            if entry.photo.is_none() && entry.failure.is_none() {
                jobs.push((*i, model.files[*i].clone()));
            }
        }
        self.loader.photos(&wanted, jobs);
    }

    /// Brings everything that depends on the current photo up to date.
    fn photo_changed(&mut self) {
        {
            let mut model = self.model.borrow_mut();
            let photo = self.entries.get(&model.index).and_then(|e| e.photo.as_ref());
            model.frame = photo.map(|p| p.size(0));
            model.as_shot = photo.map(|p| p.as_shot());
            model.found_lens = photo.and_then(|p| p.lens().map(str::to_owned));
            model.dirty = true;
        }
        self.describe();
    }

    pub(super) fn describe(&self) {
        let model = self.model.borrow();
        let name = model.files.get(model.index).map(|p| folders::name(p));
        let entry = self.entries.get(&model.index);
        self.ui.global::<ui::Stage>().set_message(
            match (&model.folder, &name, entry.and_then(|e| e.failure.as_ref())) {
                (None, ..) => {
                    let key = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
                    format!("Open a folder of RAW photos to begin ({key}+O)").into()
                }
                (Some(folder), None, _) => format!(
                    "There are no RAW photos in “{}”. Choose another folder on the left.",
                    folders::name(folder)
                )
                .into(),
                (_, Some(name), Some(reason)) => {
                    format!("{name} could not be opened: {reason}").into()
                }
                _ => SharedString::default(),
            },
        );
        self.ui.set_photo_name(
            name.map(|n| format!("{n}   {} of {}", model.index + 1, model.files.len()))
                .unwrap_or_default()
                .into(),
        );
        let info = entry.map(|e| e.info.clone()).unwrap_or_default();
        let exposure = [
            info.focal_length.map(|f| format!("{f:.0} mm")),
            info.aperture.map(|a| format!("f/{a:.1}")),
            info.shutter,
            info.iso.map(|i| format!("ISO {i}")),
        ];
        let exposure = exposure.into_iter().flatten().collect::<Vec<_>>().join("  ");
        let mut lines = vec![info.camera, info.lens, exposure];
        lines.retain(|l| !l.is_empty());
        self.ui.global::<ui::Browse>().set_photo_details(lines.join("\n").into());
    }

    pub(super) fn loaded(&mut self, loaded: Loaded) {
        let current = self.model.borrow().index;
        let changed = match loaded {
            Loaded::Edit { index, saved } => {
                self.model.borrow_mut().add_document(index, *saved);
                return;
            }
            Loaded::EditProblem { index, reason } => {
                let name = self.model.borrow().files.get(index).map(|p| folders::name(p));
                return self.say(format!("{}: {reason}", name.unwrap_or_default()), true);
            }
            Loaded::Thumbnail { index, rgba, aspect } => {
                if let Some(grid) = &mut self.grid {
                    grid.insert(index, &rgba, aspect);
                }
                let mut model = self.model.borrow_mut();
                model.dirty |= model.grid_view;
                return;
            }
            Loaded::Preview { index, preview, info } => {
                if let Some(entry) = self.entries.get_mut(&index) {
                    entry.preview = Some(preview);
                    entry.info = *info;
                }
                index
            }
            Loaded::Photo { index, photo, millis } => {
                if let Some(entry) = self.entries.get_mut(&index) {
                    entry.photo = Some(photo);
                    entry.preview = None;
                    entry.millis = millis;
                }
                index
            }
            Loaded::Failed { index, reason } => {
                if let Some(entry) = self.entries.get_mut(&index) {
                    entry.failure = Some(reason);
                }
                index
            }
        };
        self.model.borrow_mut().dirty = true;
        if changed == current {
            // Its real size is known now, so the plan may change.
            if self.photo_ready() {
                self.arrange();
            }
            self.photo_changed();
        }
    }

    pub fn photo_ready(&self) -> bool {
        self.entries.get(&self.model.borrow().index).is_some_and(|e| e.photo.is_some())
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
        if model.grid_view {
            return None;
        }
        let zoomed = model.placement().is_some_and(|p| needs_detail(p.zoom));
        let other = match model.compare {
            Compare::Reference(other) if zoomed => Some(other),
            _ => None,
        };
        for index in [Some(model.index), other].into_iter().flatten() {
            let photo = self.entries.get_mut(&index).and_then(|e| e.photo.as_mut());
            let Some(photo) = photo.filter(|p| !p.has_detail()) else { continue };
            if let Some(left) = PAUSE.checked_sub(self.shown_at.elapsed()).filter(|_| !zoomed) {
                return Some(left);
            }
            self.develop.add_detail(photo, self.spare_detail.take());
            model.dirty |= zoomed;
        }
        None
    }
}
