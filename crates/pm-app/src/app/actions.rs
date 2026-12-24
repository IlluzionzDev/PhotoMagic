//! Does what the model asks for: anything that needs the window, the disk or
//! the engine.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use pm_catalog::{PhotoId, open_either};
use pm_edit::Settings;
use pm_engine::Photo;
use pm_export::{Exporter, Job, Outcome};
use winit::window::Fullscreen;

use super::{App, Exports, Message, Status};
use crate::folders;
use crate::model::{Action, Dialog, ExportScope, Model, Offer, Tool};

/// Files that hold presets or profiles.
const IMPORTS: [&str; 5] = ["xmp", "lrtemplate", "cube", "dcp", "json"];

pub fn can_import(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    IMPORTS.iter().any(|e| e.eq_ignore_ascii_case(extension))
}

impl App {
    pub fn act(&mut self) -> Result<()> {
        loop {
            if self.list_due().is_none_or(|left| left.is_zero()) {
                let mut model = self.model.borrow_mut();
                let before = model.photos.len();
                model.refresh();
                let changed = model.photos.len() != before;
                drop(model);
                self.relisted = Instant::now();
                if changed {
                    self.describe();
                }
            }
            self.flush(true);
            let actions = std::mem::take(&mut self.model.borrow_mut().actions);
            if actions.is_empty() {
                return Ok(());
            }
            for action in actions {
                self.perform(action);
            }
        }
    }

    /// While photos pour in, the list is only brought up to date now and then.
    /// Returns how long to wait, if there is anything new.
    pub(super) fn list_due(&self) -> Option<Duration> {
        const PAUSE: Duration = Duration::from_millis(250);
        if !self.model.borrow().is_outdated() {
            return None;
        }
        let pause = if self.imports.is_empty() { Duration::ZERO } else { PAUSE };
        Some(pause.saturating_sub(self.relisted.elapsed()))
    }

    fn perform(&mut self, action: Action) {
        match action {
            Action::Show(index) => self.show_photo(index),
            Action::ViewChanged => {
                self.shown_at = Instant::now();
                self.arrange();
                self.thumbs.ask_again();
                self.photo_changed();
            }
            Action::CheckFolder(folder) => {
                if !self.reading.contains(&folder) {
                    self.read_folder(&folder, false);
                }
            }
            Action::FindFolder(folder) => self.find_folder(&folder),
            Action::ShowInFolder(path) => {
                if let Err(e) = folders::reveal(&path) {
                    self.say(format!("{e:#}"), true);
                }
            }
            Action::DeleteFiles(photos) => self.delete_files(&photos),
            Action::SaveMetadata(photos) => self.save_metadata(&photos, true),
            Action::MakeSmartPreviews(photos) => self.make_smart_previews(&photos),
            Action::SettingsChanged => self.look_after(false),
            Action::BackUp => self.look_after(true),
            Action::ShowCatalog => {
                let path = self.catalog.as_ref().map(|c| c.path().to_owned());
                if let Some(Err(e)) = path.map(|p| folders::reveal(&p)) {
                    self.say(format!("{e:#}"), true);
                }
            }
            Action::FindCard => self.find_card(),
            Action::ChooseImportFolder(which) => self.choose_import_folder(which),
            Action::LookIn(folder) => {
                self.look_in(folder);
                self.describe();
            }
            Action::StartImport(plan) => self.begin_import(*plan),
            Action::StopActivity => self.stop_activity(),
            Action::ChooseFolder => {
                let start = self.model.borrow().folder();
                if let Some(folder) = choose_folder("Open a folder of photos", start.as_deref()) {
                    self.open(&folder, None);
                }
            }
            Action::MoveWindow => {
                let _ = self.window.drag_window();
            }
            Action::FullScreen => {
                let is_full = self.window.fullscreen().is_some();
                self.window.set_fullscreen((!is_full).then_some(Fullscreen::Borderless(None)));
            }

            Action::PickNeutral(at) => self.pick(|app, photo, settings| {
                match app.develop.pick_neutral(photo, settings, at)? {
                    Some(light) => app.model.borrow_mut().set_neutral(light),
                    None => app.say(
                        "That spot is too bright or too dark to measure. Pick something grey.",
                        true,
                    ),
                }
                Ok(())
            }),
            Action::PickColour(at) => self.pick(|app, photo, settings| {
                let colour = app.develop.pick_colour(photo, settings, at)?;
                app.model.borrow_mut().add_point(colour);
                Ok(())
            }),
            Action::PickSample(at) => self.pick(|app, photo, settings| {
                let sample = app.develop.pick_sample(photo, settings, at)?;
                app.model.borrow_mut().picked_sample(sample);
                Ok(())
            }),
            Action::PickLightness(at) => self.pick(|app, photo, settings| {
                let lightness = app.develop.pick_lightness(photo, settings, at)?;
                app.model.borrow_mut().picked_lightness(lightness);
                Ok(())
            }),
            Action::AddSpot(mut spot) => self.pick(|app, photo, settings| {
                spot.offset = app.develop.find_source(photo, &settings.spots, &spot, 0)?;
                app.model.borrow_mut().add_spot(*spot);
                Ok(())
            }),
            Action::FindSource { spot, skip } => self.pick(|app, photo, settings| {
                let mut others = settings.spots.clone();
                if spot < others.len() {
                    let wanted = others.remove(spot);
                    let offset = app.develop.find_source(photo, &others, &wanted, skip)?;
                    app.model.borrow_mut().set_source(spot, offset);
                }
                Ok(())
            }),
            Action::AutoTone => {
                let mut model = self.model.borrow_mut();
                let photo = self.open_photo(&model);
                if let Some(photo) = photo {
                    let better = photo.auto_light(&model.settings());
                    model.edit("Auto tone", "", |s| *s = better);
                }
            }
            Action::Measure(label) => {
                self.measure();
                self.model.borrow_mut().commit(label, "", false);
            }
            Action::ListLenses => {
                let mut model = self.model.borrow_mut();
                let photo = self.open_photo(&model);
                if let Some(photo) = photo {
                    let lenses = photo.possible_lenses().iter().map(|l| l.name.clone()).collect();
                    model.open_lenses(lenses);
                }
            }

            Action::SavePreset { .. }
            | Action::RenamePreset { .. }
            | Action::RemovePreset(_)
            | Action::ToggleFavourite(_)
            | Action::SetDefault(_) => {
                if let Err(e) = self.change_presets(action) {
                    self.say(format!("{e:#}"), true);
                }
                self.panels.library += 1;
            }
            Action::ChooseImports => {
                let chosen = rfd::FileDialog::new()
                    .set_title("Import presets and profiles")
                    .add_filter("Presets and profiles", &IMPORTS)
                    .pick_files();
                if let Some(files) = chosen {
                    self.import(&files);
                }
            }
            Action::ShortcutsChanged => {
                let model = self.model.borrow();
                self.menu.show_keys(&model.keymap);
                self.panels.library += 1;
                let saved = model.keymap.save(&self.data.join("shortcuts.json"));
                drop(model);
                self.refresh_hints();
                if let Err(e) = saved {
                    self.say(format!("{e:#}"), true);
                }
            }

            Action::ChooseExportFolder => {
                self.choose_export_folder();
            }
            Action::Export(scope) => self.export(scope),
            Action::ExportPhoto(photo) => self.export_photo(photo),
            Action::Warn(text) => self.say(text, true),
            Action::Say { text, offer } => {
                self.say(text, false);
                if let Some(status) = &mut self.status {
                    status.offer = offer;
                }
            }
            Action::TakeOffer => {
                if let Some(offer) = self.status.as_mut().and_then(|s| s.offer.take()) {
                    self.status = None;
                    self.take(offer);
                }
            }
        }
    }

    fn take(&mut self, offer: Offer) {
        match offer {
            Offer::UndoLast => self.model.borrow_mut().undo_last(),
            Offer::PutBackSnapshot(photo, at, snapshot) => {
                self.model.borrow_mut().put_back_snapshot(photo, at, *snapshot);
            }
            Offer::PutBackPreset(entry) => {
                let saved = self.model.borrow_mut().presets.save(&entry.group, &entry.preset);
                self.panels.library += 1;
                if let Err(e) = saved {
                    self.say(format!("{e:#}"), true);
                }
            }
            Offer::ShowExported => {
                if let Some(Err(e)) = self.last_export.as_deref().map(folders::reveal) {
                    self.say(format!("{e:#}"), true);
                }
            }
        }
    }

    pub(super) fn cancel_exports(&mut self) {
        if self.is_exporting() {
            if let Some(exporter) = &self.exporter {
                exporter.cancel_waiting();
            }
            // The one in progress still finishes, and reports as usual.
            self.exports.total = (self.exports.done + 1).min(self.exports.total);
            self.export_progress();
        }
    }

    /// Reads something from a spot in the photo.
    fn pick(&mut self, read: impl FnOnce(&mut Self, &Photo, &Settings) -> Result<()>) {
        let (file, settings) = {
            let model = self.model.borrow();
            (self.open_file(&model), model.settings())
        };
        let Some(file) = file else { return };
        // Taken out for a moment, so that the rest of the app can be changed.
        let Some(photo) = self.entries.get_mut(&file).and_then(|e| e.photo.take()) else { return };
        let result = read(self, &photo, &settings);
        if let Some(entry) = self.entries.get_mut(&file) {
            entry.photo = Some(photo);
        }
        if let Err(e) = result {
            self.say(format!("{e:#}"), true);
        }
    }

    fn open_photo(&self, model: &Model) -> Option<&Photo> {
        self.entries.get(&self.open_file(model)?)?.photo.as_deref()
    }

    /// Fills in the camera's tilt if the photo's settings need it. Also covers
    /// settings that were pasted or came with a preset.
    pub(super) fn measure(&mut self) {
        let mut model = self.model.borrow_mut();
        let mut settings = model.settings();
        if !settings.needs_measuring() {
            return;
        }
        if let Some(photo) = self.open_photo(&model) {
            photo.measure_upright(&mut settings);
            model.measured(settings.upright.angles);
        }
    }

    /// What the model needs to know from the engine about the current settings.
    pub(super) fn inform(&mut self) {
        self.measure();
        let mut model = self.model.borrow_mut();
        model.is_grey = self.develop.is_monochrome(&model.settings());
        match model.tool {
            Tool::Guide(_) if model.warp.is_some() => {}
            Tool::Guide(_) => {
                let photo = self.open_photo(&model);
                model.warp = photo.map(|p| p.lens_warp(&model.settings()));
            }
            Tool::Mask(_) | Tool::Heal(_) => {
                let photo = self.open_photo(&model);
                model.warp = photo.map(|p| p.warp(&model.settings()));
            }
            _ => model.warp = None,
        }
    }

    fn change_presets(&mut self, action: Action) -> Result<()> {
        let mut model = self.model.borrow_mut();
        match action {
            Action::SavePreset { group, preset } => {
                let group = if group.is_empty() { "My presets" } else { &group };
                model.presets.save(group, &preset)?;
                drop(model);
                self.say(format!("Preset “{}” saved", preset.name), false);
            }
            Action::RenamePreset { id, group, name } => {
                let old = model.presets.find(&id).map(|e| e.group.clone()).unwrap_or_default();
                model.presets.rename(&id, if group.is_empty() { &old } else { &group }, &name)?;
            }
            Action::RemovePreset(id) => {
                let entry = model.presets.remove(&id)?;
                drop(model);
                let text = format!("Preset “{}” deleted", entry.preset.name);
                self.say(text, false);
                if let Some(status) = &mut self.status {
                    status.offer = Some(Offer::PutBackPreset(Box::new(entry)));
                }
            }
            Action::ToggleFavourite(id) => model.presets.toggle_favourite(&id)?,
            Action::SetDefault(id) => {
                let camera = model.camera();
                model.presets.set_default(&camera, id.as_deref())?;
                model.refresh_starts();
            }
            _ => {}
        }
        Ok(())
    }

    /// Adds presets and profiles from files or folders, and says how it went.
    pub fn import(&mut self, files: &[PathBuf]) {
        let mut model = self.model.borrow_mut();
        let profiles = Arc::clone(&model.profiles);
        let report = model.presets.import(files, &profiles);
        self.develop.forget_profiles();
        self.panels.library += 1;
        model.left_tab = crate::model::LeftTab::Presets;
        model.dirty = true;
        if report.missing.is_empty() && report.problems.is_empty() {
            let count = report.added.len();
            drop(model);
            let presets = if count == 1 { "1 preset".into() } else { format!("{count} presets") };
            let text =
                if count == 0 { "Profile imported".into() } else { format!("{presets} imported") };
            self.say(text, false);
        } else {
            model.dialog = Some(Dialog::ImportReport(report));
        }
    }

    fn choose_export_folder(&mut self) -> bool {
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

    fn export(&mut self, scope: ExportScope) {
        self.read_export_options();
        if self.model.borrow().export.folder.is_none() && !self.choose_export_folder() {
            return;
        }
        if !self.is_exporting() {
            self.exports = Exports::default();
        }
        {
            let mut model = self.model.borrow_mut();
            model.close_dialog();
            model.export_photos(scope);
        }
        self.save_session();
    }

    fn export_photo(&mut self, photo: PhotoId) {
        let mut model = self.model.borrow_mut();
        let Some(source) = model.library.path(photo) else { return };
        let Some(content) = model.library.file_of(photo).map(|f| f.facts.content) else { return };
        let Some(settings) = model.settings_for(photo) else { return };
        let (path, smart) = (source.clone(), self.smart.clone());
        let read = Box::new(move || Ok(open_either(&path, content, &smart)?.0));
        let job = Job { source, read, settings, options: model.export.clone() };
        drop(model);
        self.exports.total += 1;
        let exporter = self.exporter.get_or_insert_with(|| {
            let send = self.send.clone();
            let done = move |outcome| send(Message::Exported(outcome));
            Exporter::new(&self.gpu, self.develop.clone(), done)
        });
        exporter.add(job);
        self.export_progress();
    }

    pub(super) fn exported(&mut self, outcome: Outcome) {
        self.exports.done += 1;
        match outcome.result {
            Ok(path) => {
                self.last_export = Some(path);
                self.exports.reduced += usize::from(outcome.reduced);
            }
            Err(e) => {
                self.exports.failures.push(format!("{}: {e:#}", folders::name(&outcome.source)));
            }
        }
        self.export_progress();
    }

    pub fn is_exporting(&self) -> bool {
        self.exports.done < self.exports.total
    }

    fn export_progress(&mut self) {
        let Exports { total, done, failures, reduced } = &self.exports;
        let made = done - failures.len();
        let photos = |n: usize| if n == 1 { "1 photo".into() } else { format!("{n} photos") };
        if done < total {
            // Shown along with whatever else is going on.
        } else if let Some(first) = failures.first() {
            let text = format!("{} exported, {} failed. {first}", photos(made), failures.len());
            let offer = (made > 0).then_some(Offer::ShowExported);
            self.status = Some(Status { text, is_problem: true, until: None, offer });
        } else if made > 0 {
            let smart = match reduced {
                0 => String::new(),
                1 if made == 1 => " from its smart preview, as the file is not there".into(),
                n if *n == made => " from smart previews, as the files are not there".into(),
                n => format!(", {n} of them from smart previews, as those files are not there"),
            };
            self.say(format!("{} exported{smart}", photos(made)), false);
            if let Some(status) = &mut self.status {
                status.offer = Some(Offer::ShowExported);
            }
        }
    }
}

pub(super) fn choose_folder(title: &str, start: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if let Some(start) = start {
        dialog = dialog.set_directory(start);
    }
    dialog.pick_folder()
}
