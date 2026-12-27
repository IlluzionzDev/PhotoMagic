//! Does what the model asks for: anything that needs the window, the disk or
//! the engine.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use pm_edit::Settings;
use pm_engine::Photo;
use slint::ComponentHandle;
use slint::platform::Key;
use winit::window::Fullscreen;

use super::App;
use crate::model::{Action, Dialog, ImportFolder, Model, Offer, Then, Tool};
use crate::{folders, ui};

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
            self.model.borrow_mut().note_selection();
            let actions = std::mem::take(&mut self.model.borrow_mut().actions);
            if actions.is_empty() {
                return Ok(());
            }
            for action in actions {
                self.perform(action);
            }
            self.tell_of_exports();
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
            Action::EditIn => self.edit_in(),
            Action::ChooseLightroom => self.choose_lightroom(),
            Action::FindRoot(at) => self.find_root(at),
            Action::PrepareMerge(kind) => self.prepare_merge(kind),
            Action::ChangeMerge => self.change_merge(),
            Action::Merge => self.merge(),
            Action::LookAt(files) => self.look_at(&files),
            Action::StopLooking => self.stop_culling(),
            Action::ShowInFolder(path) => {
                if let Err(e) = folders::reveal(&path) {
                    self.say(format!("{e:#}"), true);
                }
            }
            Action::DeleteFiles(photos) => self.delete_files(&photos),
            Action::SaveMetadata(photos) => self.save_metadata(&photos, true),
            Action::MakeSmartPreviews(photos) => self.make_smart_previews(&photos),
            Action::WalkControls => {
                let keys = self.ui.global::<ui::Keys>();
                let walks = !keys.get_walking();
                keys.set_walking(walks);
                self.ui.invoke_focus_photo();
                if walks {
                    // On to the first one.
                    self.ui_window.type_key(Key::Tab);
                    let help = "Tab goes on, Space presses, arrows change. Escape stops.";
                    self.say(help, false);
                }
            }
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
            Action::ChooseImportFrom(at) => match folders::memory_cards() {
                cards if cards.is_empty() => self.choose_import_folder(ImportFolder::From),
                cards => self.model.borrow_mut().open_card_menu(cards, at),
            },
            Action::LookIn(folder) => {
                self.look_in(folder);
                self.describe();
            }
            Action::StartImport(plan) => self.begin_import(*plan),
            Action::PlaceForImport => {
                self.choose_import_folder(ImportFolder::Into);
                let mut model = self.model.borrow_mut();
                if !model.import.plan.into.as_os_str().is_empty() {
                    model.confirm_import();
                }
            }
            Action::FolderForImport => {
                if self.choose_export_folder() {
                    self.model.borrow_mut().start_import();
                }
            }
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
            Action::PickDepth(at) => self.pick(|app, photo, settings| {
                match app.develop.pick_depth(photo, settings, at)? {
                    Some(depth) => app.model.borrow_mut().picked_depth(depth),
                    None => app.say("The distances in this photo are not known yet", false),
                }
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
            Action::Run(run) => self.start_run(*run),
            Action::WorkflowsChanged => {
                let saved = self.model.borrow().workflows.save(&self.data);
                if let Err(e) = saved {
                    self.say(format!("{e:#}"), true);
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
            Action::ExportPhoto(photo, batch) => self.export_photo(photo, &batch, false),
            Action::ChooseExportFile(which) => self.choose_export_file(which),
            Action::ExportPresetsChanged => {
                let saved = self.model.borrow().exports.save(&self.data);
                if let Err(e) = saved {
                    self.say(format!("{e:#}"), true);
                }
            }
            Action::PauseTask(id) => self.pause_task(id),
            Action::StopTask(id) => self.stop_task(id),
            Action::TakeTaskOffer(id) => self.take_task_offer(id),
            Action::UndoTask(id) => self.undo_task(id),
            Action::ForgetTasks => self.forget_tasks(),
            Action::UseUp(report) => self.use_up(&report),
            Action::Copy(text) => {
                let copied = arboard::Clipboard::new().and_then(|mut c| c.set_text(text));
                match copied {
                    Ok(()) => self.say("Copied", false),
                    Err(e) => self.say(format!("It could not be copied: {e}"), true),
                }
            }
            Action::LookForUpdate => self.look_for_update(true),
            Action::OpenPage(address) => {
                if let Err(e) = folders::open_page(&address) {
                    self.say(format!("{e:#}"), true);
                }
            }
            Action::GetModel(skill) => self.helpers.download(skill),
            Action::StopModel(skill) => self.helpers.stop_download(Some(skill)),
            Action::DeleteModel(skill) => self.delete_model(skill),
            Action::ClearResults => {
                self.helpers.assistant.saved.clear();
                self.model.borrow_mut().ai.saved = self.helpers.assistant.saved.size();
            }
            Action::Warn(text) => self.say(text, true),
            Action::PutOff(wish, why) => {
                let (name, offer) = (wish.name.clone(), Offer::Continue(Then::Carry(wish)));
                self.put_off(&name, &why, offer);
            }
            Action::Say { text, offer } => {
                self.say(text, false);
                if let Some(status) = &mut self.status {
                    status.offer = offer;
                }
            }
            Action::DropMessage => self.status = None,
            Action::TakeOffer => {
                if let Some(offer) = self.status.as_mut().and_then(|s| s.offer.take()) {
                    self.status = None;
                    self.take(offer);
                }
            }
        }
    }

    pub(super) fn take(&mut self, offer: Offer) {
        let once = matches!(
            offer,
            Offer::GoOn(_) | Offer::DoRest(_) | Offer::TryAgain(_) | Offer::Continue(_)
        );
        if once {
            self.withdraw(&offer);
        }
        match offer {
            Offer::UndoLast(changes) => self.model.borrow_mut().undo_last(changes),
            Offer::UndoBatch(batch) => self.model.borrow_mut().undo_batch(batch),
            Offer::PutBackWorkflow(at, flow) => {
                self.model.borrow_mut().put_back_workflow(at, *flow);
            }
            Offer::GoOnWithWorkflow(form) => self.model.borrow_mut().open_form(*form),
            Offer::GoOnWithRules(id, name, rules) => {
                self.model.borrow_mut().go_on_with_rules(id, name, rules);
            }
            Offer::GoOn(left) | Offer::DoRest(left) => {
                self.model.borrow_mut().try_all_again(left);
            }
            Offer::ShowImport(import) => self.show_import(import),
            Offer::TryAgain(again) | Offer::DoAnyway(again) => {
                self.model.borrow_mut().try_all_again(vec![*again]);
            }
            Offer::FromLibrary(photos) => self.model.borrow_mut().remove_from_library(&photos),
            Offer::Continue(then) => self.model.borrow_mut().continue_with(then),
            Offer::Report(report) => _ = self.model.borrow_mut().report(report),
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
            Offer::FindFolder(folder) => self.find_folder(&folder),
            Offer::GetModel => self.model.borrow_mut().ask_for_missing(),
            Offer::Culling => self.model.borrow_mut().show_culling(),
            Offer::CullUnseen => self.model.borrow_mut().cull_unseen(),
            Offer::OpenPage(address) => {
                self.model.borrow_mut().actions.push(Action::OpenPage(address));
            }
            Offer::ShowProblem(text) => {
                let mut model = self.model.borrow_mut();
                model.dialog = Some(Dialog::Problem(text));
                model.dirty = true;
            }
            Offer::ShowExported => {
                if let Some(Err(e)) = self.last_export.as_deref().map(folders::reveal) {
                    self.say(format!("{e:#}"), true);
                }
            }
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

    pub(super) fn open_photo(&self, model: &Model) -> Option<&Photo> {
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
        model.update_culling();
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
                let old = model.presets.find(&format!("{group}/{}", preset.name)).cloned();
                model.presets.save(group, &preset)?;
                drop(model);
                let done = if old.is_some() { "replaced" } else { "saved" };
                self.say(format!("Preset “{}” {done}", preset.name), false);
                if let (Some(status), Some(old)) = (&mut self.status, old) {
                    status.offer = Some(Offer::PutBackPreset(Box::new(old)));
                }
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
}

pub(super) fn choose_folder(title: &str, start: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if let Some(start) = start {
        dialog = dialog.set_directory(start);
    }
    dialog.pick_folder()
}
