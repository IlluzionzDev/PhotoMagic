//! Carrying settings from one photo to others: presets, copy and paste, sync,
//! and snapshots.

use std::collections::BTreeSet;

use pm_edit::{Group, History, Patch, Profile, Settings, Snapshot};
use pm_engine::GridLayout;
use pm_preset::Preset;

use super::{Action, Compare, Dialog, Model, Offer, Tool};

/// Settings being tried out while the pointer is over a preset.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub id: String,
    pub settings: Settings,
}

/// The preset that was applied last, so its amount can still be changed.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    id: String,
    preset: Preset,
    base: Settings,
    /// Percent.
    pub amount: f32,
    result: Settings,
}

impl Applied {
    pub fn label(&self) -> String {
        format!("Preset: {}", self.preset.name)
    }

    pub fn id(&self) -> String {
        self.id.clone()
    }
}

/// Something to do to a photo, now or as soon as its edit has been read.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Patch { label: String, patch: Patch },
    Preset(Box<Preset>),
    Export,
}

/// Photos that were last changed in one go, with the step each is at.
#[derive(Debug, Default)]
pub struct Together {
    done: Vec<(usize, usize)>,
    undone: Vec<(usize, usize)>,
    /// Nothing else has been changed since.
    pub(super) is_latest: bool,
}

/// A line in the list of presets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PresetRow {
    pub id: String,
    pub name: String,
    /// A heading. The rest does not apply to those, except `open`.
    pub is_group: bool,
    pub open: bool,
    pub favourite: bool,
    pub own: bool,
    pub current: bool,
    /// The number of its shortcut, or 0.
    pub number: usize,
}

/// What fills the middle while choosing from pictures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Browse {
    pub profiles: bool,
    pub scroll: f32,
}

/// One picture to choose from.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// A preset's id, or a profile's name.
    pub id: String,
    pub name: String,
    pub group: String,
}

const FAVOURITES: &str = "Favourites";

// Presets.
impl Model {
    fn iso(&self) -> Option<u32> {
        self.documents.get(&self.index).and_then(|d| d.shot.iso)
    }

    pub fn camera(&self) -> String {
        self.documents.get(&self.index).map(|d| d.shot.camera.clone()).unwrap_or_default()
    }

    /// Shows a preset on the photo without applying it.
    pub fn hover_preset(&mut self, id: &str) {
        if self.preview.as_ref().is_some_and(|p| p.id == id) || !self.can_edit() || self.grid_view {
            return;
        }
        let Some(entry) = self.presets.find(id) else { return };
        let settings = entry.preset.apply(&self.settings(), 1.0, self.iso());
        self.preview = Some(Preview { id: id.into(), settings });
        self.dirty = true;
    }

    /// The pointer has left a preset, or Escape was pressed.
    pub fn end_preview(&mut self) {
        self.dirty |= self.preview.take().is_some();
    }

    /// Applies a preset to the photo, or to every selected one in the library.
    pub fn apply_preset(&mut self, id: &str) {
        let Some(preset) = self.presets.find(id).map(|e| e.preset.clone()) else { return };
        self.end_preview();
        self.finish_drag();
        self.browse = None;
        let targets = self.targets();
        if targets != [self.index] {
            return self.change_many(&targets, &Change::Preset(Box::new(preset)));
        }
        if !self.can_edit() {
            return;
        }
        let base = self.settings();
        let result = preset.apply(&base, 1.0, self.iso());
        let result_now = result.clone();
        let applied = Applied { id: id.into(), preset, base, amount: 100.0, result: result_now };
        let label = applied.label();
        self.change(|s| *s = result);
        self.commit(&label, "", false);
        self.applied = Some(applied);
    }

    /// The last preset, as long as nothing else has changed since.
    pub fn applied(&self) -> Option<&Applied> {
        let now = &self.documents.get(&self.index)?.history.now;
        self.applied.as_ref().filter(|a| a.result == *now)
    }

    pub(super) fn set_preset_amount(&mut self, amount: f32) {
        let iso = self.iso();
        let Some(applied) = self.applied().cloned() else { return };
        let result = applied.preset.apply(&applied.base, amount / 100.0, iso);
        self.change(|s| *s = result.clone());
        self.applied = Some(Applied { amount, result, ..applied });
        self.dirty = true;
    }

    /// The camera's tilt has been measured. It belongs to the change that asked
    /// for it, so it is not a step of its own.
    pub fn measured(&mut self, angles: Option<[f32; 3]>) {
        if self.applied().is_some()
            && let Some(applied) = &mut self.applied
        {
            applied.result.upright.angles = angles;
        }
        let index = self.index;
        if let Some(document) = self.document() {
            let finished = document.history.is_committed();
            document.history.amend(|s| s.upright.angles = angles);
            if finished {
                self.save(index);
            }
        }
        self.dirty = true;
    }

    pub fn apply_favourite(&mut self, number: usize) {
        match self.presets.favourites().get(number).map(|e| e.id()) {
            Some(id) => self.apply_preset(&id),
            None => self.say(format!(
                "There is no favourite preset {} yet. Click the star next to a preset to add one.",
                number + 1
            )),
        }
    }

    pub fn toggle_group(&mut self, name: &str) {
        if !self.closed_groups.remove(name) {
            self.closed_groups.insert(name.to_owned());
        }
    }

    /// The list on the left. Searching opens every group.
    pub fn preset_rows(&self) -> Vec<PresetRow> {
        let searching = !self.preset_search.trim().is_empty();
        let suits = |name: &str, group: &str| {
            crate::commands::match_words(&format!("{name} {group}"), &self.preset_search).is_some()
        };
        let current = self.applied().map(Applied::id);
        let favourites = self.presets.favourites();
        let starred: Vec<String> = favourites.iter().map(|e| e.id()).collect();
        let mut rows: Vec<PresetRow> = Vec::new();
        let mut group = None;
        let first = favourites.iter().map(|e| (FAVOURITES, *e));
        let rest = self.presets.entries().iter().map(|e| (e.group.as_str(), e));
        for (name, entry) in first.chain(rest) {
            if !suits(&entry.preset.name, name) {
                continue;
            }
            let open = searching || !self.closed_groups.contains(name);
            if group != Some(name) {
                group = Some(name);
                let (id, name) = (name.to_owned(), name.to_owned());
                rows.push(PresetRow { id, name, is_group: true, open, ..Default::default() });
            }
            if open {
                let id = entry.id();
                let place = starred.iter().position(|s| *s == id);
                rows.push(PresetRow {
                    name: entry.preset.name.clone(),
                    favourite: place.is_some(),
                    own: !entry.is_builtin(),
                    current: current.as_ref() == Some(&id),
                    number: place.filter(|p| *p < 9).map_or(0, |p| p + 1),
                    id,
                    ..Default::default()
                });
            }
        }
        rows
    }

    /// Applies the camera's default preset to a photo nobody has touched yet.
    pub(super) fn start_for(&self, shot: &super::Shot) -> Settings {
        let plain = Settings::default();
        match self.presets.default_for(&shot.camera) {
            Some(entry) => entry.preset.apply(&plain, 1.0, shot.iso),
            None => plain,
        }
    }

    /// After choosing a different default preset, photos that nobody has
    /// changed follow it.
    pub fn refresh_starts(&mut self) {
        let mut documents = std::mem::take(&mut self.documents);
        for document in documents.values_mut() {
            let start = self.start_for(&document.shot);
            if document.history.steps().len() == 1 && document.history.now == document.start {
                document.history = pm_edit::History::new("Original", start.clone());
            }
            document.start = start;
        }
        self.documents = documents;
        self.dirty = true;
    }
}

// Choosing from pictures.
impl Model {
    pub fn toggle_browse(&mut self, profiles: bool) {
        let same = self.browse.is_some_and(|b| b.profiles == profiles);
        self.finish_drag();
        self.browse = None;
        if !same && self.can_edit() {
            self.show_grid(false);
            self.tool = Tool::None;
            self.compare = Compare::Nothing;
            self.browse = Some(Browse { profiles, scroll: 0.0 });
        }
        self.dirty = true;
    }

    pub fn browse_layout(&self) -> GridLayout {
        let mut layout = GridLayout::new(self.area.0, 210.0 * self.scale, 14.0 * self.scale);
        layout.caption = 22.0 * self.scale;
        layout
    }

    /// Everything there is to choose from. The search box narrows it down.
    pub fn choices(&self) -> Vec<Choice> {
        let suits = |c: &Choice| {
            let name = format!("{} {}", c.name, c.group);
            crate::commands::match_words(&name, &self.preset_search).is_some()
        };
        match self.browse {
            None => Vec::new(),
            Some(Browse { profiles: true, .. }) => {
                let standard = Choice {
                    id: String::new(),
                    name: "Standard".into(),
                    group: "PhotoMagic".into(),
                };
                let others = self.profiles.list().into_iter().map(|p| Choice {
                    id: p.name.clone(),
                    name: p.name,
                    group: p.group,
                });
                std::iter::once(standard).chain(others).collect()
            }
            Some(_) => {
                let entry = |e: &pm_preset::Entry| Choice {
                    id: e.id(),
                    name: e.preset.name.clone(),
                    group: e.group.clone(),
                };
                self.presets.entries().iter().map(entry).filter(suits).collect()
            }
        }
    }

    /// The photo as it would look with one of the choices.
    pub fn with_choice(&self, choice: &Choice) -> Settings {
        let now = self.settings();
        if self.browse.is_some_and(|b| b.profiles) {
            return with_profile(now, &choice.id);
        }
        match self.presets.find(&choice.id) {
            Some(entry) => entry.preset.apply(&now, 1.0, self.iso()),
            None => now,
        }
    }

    pub(super) fn choose(&mut self, choice: &Choice) {
        if self.browse.is_some_and(|b| b.profiles) {
            self.set_profile(&choice.id);
        } else {
            self.apply_preset(&choice.id);
        }
        self.browse = None;
        self.dirty = true;
    }

    /// An empty name goes back to the standard rendering.
    pub fn set_profile(&mut self, name: &str) {
        let shown = if name.is_empty() { "Standard" } else { name };
        self.edit("Profile", shown, |s| *s = with_profile(s.clone(), name));
    }

    /// Between colour and black and white. A profile that is itself black and
    /// white has to go for the colours to come back.
    pub fn toggle_monochrome(&mut self) {
        let was_grey = self.is_grey;
        self.edit(if was_grey { "Colour" } else { "Black and white" }, "", |s| {
            if was_grey && !s.monochrome {
                s.profile = None;
            }
            s.monochrome = !was_grey;
        });
    }
}

fn with_profile(settings: Settings, name: &str) -> Settings {
    let amount = settings.profile.as_ref().map_or(100.0, |p| p.amount);
    let profile = (!name.is_empty()).then(|| Profile { name: name.into(), amount });
    Settings { profile, ..settings }
}

// Copy, paste and sync.
impl Model {
    /// The photos an action is for: all the selected ones in the library, and
    /// only the one on screen otherwise.
    pub fn targets(&self) -> Vec<usize> {
        if (self.grid_view || self.auto_sync) && self.selection.len() > 1 {
            self.selection.iter().copied().collect()
        } else {
            vec![self.index]
        }
    }

    fn others(&self) -> Vec<usize> {
        self.selection.iter().copied().filter(|i| *i != self.index).collect()
    }

    pub fn copy(&mut self, groups: &[Group]) {
        self.copied = Some(Patch::copy(&self.settings(), groups));
        self.say("Settings copied");
    }

    pub(super) fn paste(&mut self) {
        let Some(patch) = self.copied.clone() else {
            return self.say("Copy the settings of a photo first.");
        };
        self.spread(&self.targets(), "Paste settings", patch);
    }

    pub(super) fn paste_previous(&mut self) {
        let previous = self.previous.and_then(|i| self.documents.get(&i));
        let Some(settings) = previous.map(|d| d.history.now.clone()) else {
            return self.say("There is no previous photo to copy from yet.");
        };
        let patch = Patch::copy(&settings, &self.copy_groups);
        self.spread(&self.targets(), "Paste from previous", patch);
    }

    pub(super) fn sync(&mut self, groups: &[Group]) {
        let patch = Patch::copy(&self.settings(), groups);
        self.spread(&self.others(), "Sync settings", patch);
    }

    fn spread(&mut self, targets: &[usize], label: &str, patch: Patch) {
        if targets == [self.index] {
            return self.edit(label, "", |s| *s = patch.apply(s, 1.0));
        }
        self.finish_drag();
        self.change_many(targets, &Change::Patch { label: label.into(), patch });
    }

    /// Changes several photos at once. Those that have not been read from disk
    /// yet follow as soon as they have.
    pub(super) fn change_many(&mut self, targets: &[usize], change: &Change) {
        if !matches!(change, Change::Export) {
            self.together = Together { is_latest: true, ..Together::default() };
        }
        let mut missing = Vec::new();
        for index in targets {
            if self.documents.contains_key(index) {
                self.change_one(*index, change);
            } else {
                self.pending.entry(*index).or_default().push(change.clone());
                missing.push(*index);
            }
        }
        if !missing.is_empty() {
            self.actions.push(Action::ReadEdits(missing));
        }
        if !matches!(change, Change::Export) {
            let photos = if targets.len() == 1 { "photo" } else { "photos" };
            let text = format!("Changed {} {photos}", targets.len());
            self.actions.push(Action::Say { text, offer: Some(Offer::UndoTogether) });
        }
        self.dirty = true;
    }

    pub(super) fn change_one(&mut self, index: usize, change: &Change) {
        let Some(document) = self.documents.get_mut(&index) else { return };
        let label = match change {
            Change::Patch { label, patch } => {
                document.history.now = patch.apply(&document.history.now, 1.0);
                label.clone()
            }
            Change::Preset(preset) => {
                let now = &document.history.now;
                document.history.now = preset.apply(now, 1.0, document.shot.iso);
                format!("Preset: {}", preset.name)
            }
            Change::Export => return self.actions.push(Action::ExportPhoto(index)),
        };
        if document.history.commit(&label, "", false) {
            self.together.done.push((index, document.history.position()));
            self.save(index);
        }
    }

    /// Takes back the last change that went to several photos.
    pub fn undo_together(&mut self) {
        // Photos still waiting for it no longer need it.
        for waiting in self.pending.values_mut() {
            waiting.retain(|c| matches!(c, Change::Export));
        }
        let done = std::mem::take(&mut self.together.done);
        self.together.undone = self.retrace_all(done, History::undo);
    }

    pub fn can_undo_together(&self) -> bool {
        !self.together.done.is_empty()
    }

    fn redo_together(&mut self) {
        let undone = std::mem::take(&mut self.together.undone);
        self.together.done = self.retrace_all(undone, History::redo);
    }

    /// Leaves out photos that have been worked on since.
    fn retrace_all(
        &mut self,
        photos: Vec<(usize, usize)>,
        step: impl Fn(&mut History) -> bool,
    ) -> Vec<(usize, usize)> {
        let mut moved = Vec::new();
        for (index, at) in photos {
            let Some(document) = self.documents.get_mut(&index) else { continue };
            if document.history.position() == at && step(&mut document.history) {
                moved.push((index, document.history.position()));
                self.save(index);
            }
        }
        self.dirty = true;
        moved
    }

    /// Undoes or redoes a change to several photos in one go, if that was the
    /// last thing that happened. Returns false if it was not.
    pub(super) fn retrace_together(&mut self, redo: bool) -> bool {
        let photos = if redo { &self.together.undone } else { &self.together.done };
        let here = photos.iter().any(|(index, _)| *index == self.index) || self.grid_view;
        if photos.is_empty() || !here || !self.together.is_latest {
            return false;
        }
        if redo {
            self.redo_together()
        } else {
            self.undo_together()
        }
        true
    }

    /// Repeats a finished change on the other selected photos.
    pub(super) fn sync_change(&mut self, before: &Settings, label: &str) {
        let others = self.others();
        if !self.auto_sync || others.is_empty() {
            return;
        }
        let patch = Patch::difference(before, &self.settings());
        if !patch.is_empty() {
            self.change_many(&others, &Change::Patch { label: label.into(), patch });
            let here = self.documents.get(&self.index).map(|d| d.history.position());
            self.together.done.extend(here.map(|at| (self.index, at)));
        }
    }
}

// Snapshots.
impl Model {
    pub fn snapshots(&self) -> &[Snapshot] {
        self.documents.get(&self.index).map_or(&[], |d| &d.snapshots)
    }

    pub(super) fn add_snapshot(&mut self) {
        self.finish_drag();
        let taken: BTreeSet<String> = self.snapshots().iter().map(|s| s.name.clone()).collect();
        let name = (1..).map(|n| format!("Snapshot {n}")).find(|n| !taken.contains(n));
        let index = self.index;
        if let (Some(document), Some(name)) = (self.document(), name) {
            let settings = document.history.now.clone();
            document.snapshots.push(Snapshot { name, settings });
            self.save(index);
            self.left_tab = super::LeftTab::History;
        }
    }

    pub fn use_snapshot(&mut self, at: usize) {
        if let Some(snapshot) = self.snapshots().get(at).cloned() {
            self.edit(&format!("Snapshot: {}", snapshot.name), "", |s| *s = snapshot.settings);
        }
    }

    pub fn rename_snapshot(&mut self, at: usize, name: &str) {
        let index = self.index;
        let slot = self.document().and_then(|d| d.snapshots.get_mut(at));
        if let (Some(snapshot), false) = (slot, name.trim().is_empty()) {
            snapshot.name = name.trim().to_owned();
            self.save(index);
        }
    }

    pub fn remove_snapshot(&mut self, at: usize) {
        let index = self.index;
        if let Some(document) = self.document().filter(|d| at < d.snapshots.len()) {
            let snapshot = document.snapshots.remove(at);
            self.save(index);
            let text = format!("“{}” deleted", snapshot.name);
            let offer = Some(Offer::PutBackSnapshot(at, Box::new(snapshot)));
            self.actions.push(Action::Say { text, offer });
        }
    }

    pub fn put_back_snapshot(&mut self, at: usize, snapshot: Snapshot) {
        let index = self.index;
        if let Some(document) = self.document() {
            document.snapshots.insert(at.min(document.snapshots.len()), snapshot);
            self.save(index);
        }
    }

    /// The history is listed with the newest step first.
    pub fn go_to_row_of_history(&mut self, row: usize) {
        self.finish_drag();
        let index = self.index;
        let count = self.document().map_or(0, |d| d.history.steps().len());
        let Some(step) = count.checked_sub(row + 1) else { return };
        if self.document().is_some_and(|d| d.history.go_to(step)) {
            self.save(index);
            self.dirty = true;
        }
    }
}

/// What a list of setting groups is being chosen for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Copy,
    Sync,
    NewPreset,
}

impl Model {
    /// Opens the list of groups, ticked as makes sense for the purpose.
    pub(super) fn ask_groups(&mut self, purpose: Purpose) {
        if !self.can_edit() {
            return;
        }
        if purpose == Purpose::Sync && self.others().is_empty() {
            return self
                .say("Select several photos in the library first (Shift or Cmd and click).");
        }
        self.finish_drag();
        self.chosen_groups = match purpose {
            Purpose::Copy | Purpose::Sync => self.copy_groups.clone(),
            Purpose::NewPreset => {
                let changed = Patch(self.changed_settings(&self.settings())).groups();
                changed.into_iter().filter(|g| *g != Group::Crop).collect()
            }
        };
        self.adapt_to_iso = false;
        self.dialog = Some(Dialog::Groups(purpose));
    }

    /// Selected photos whose ISO is known, for a preset that adapts to it.
    pub fn iso_steps(&self) -> Vec<(u32, usize)> {
        let known = |i: &usize| Some((self.documents.get(i)?.shot.iso?, *i));
        let mut steps: Vec<_> = self.selection.iter().filter_map(known).collect();
        steps.sort_unstable();
        steps.dedup_by_key(|s| s.0);
        steps
    }

    pub fn toggle_chosen(&mut self, at: usize) {
        let Some(group) = Group::ALL.get(at) else { return };
        if self.chosen_groups.contains(group) {
            self.chosen_groups.retain(|g| g != group);
        } else {
            self.chosen_groups.push(*group);
        }
    }

    /// The button at the bottom of the list of groups.
    pub fn confirm_groups(&mut self, name: &str, folder: &str) {
        let Some(Dialog::Groups(purpose)) = self.dialog else { return };
        let groups = self.chosen_groups.clone();
        if groups.is_empty() {
            return self.say("Tick at least one group of settings.");
        }
        match purpose {
            Purpose::Copy => self.copy(&groups),
            Purpose::Sync => self.sync(&groups),
            Purpose::NewPreset => {
                if name.trim().is_empty() {
                    return self.say("Give the preset a name first.");
                }
                let copy = |i: usize| Patch::copy(&self.settings_of(i), &groups);
                let steps = self.iso_steps();
                let adaptive = || {
                    let photos = steps.iter().map(|(iso, i)| (*iso, copy(*i))).collect();
                    Preset::adaptive(name.trim(), photos)
                };
                let preset = if self.adapt_to_iso && steps.len() > 1 { adaptive() } else { None };
                let preset = preset.unwrap_or_else(|| Preset::new(name.trim(), copy(self.index)));
                self.actions.push(Action::SavePreset { group: folder.trim().to_owned(), preset });
            }
        }
        if purpose != Purpose::NewPreset {
            self.copy_groups = groups;
        }
        self.dialog = None;
    }

    pub fn confirm_rename(&mut self, name: &str, group: &str) {
        let Some(Dialog::RenamePreset(id)) = self.dialog.clone() else { return };
        let (name, group) = (name.trim().to_owned(), group.trim().to_owned());
        if name.is_empty() {
            return self.say("Give the preset a name first.");
        }
        self.dialog = None;
        self.actions.push(Action::RenamePreset { id, group, name });
    }

    /// Replaces a preset's values with the photo's, keeping what it covers.
    pub fn update_preset(&mut self, id: &str) {
        let Some(entry) = self.presets.find(id).cloned() else { return };
        let now = self.settings().to_map();
        let mut settings = entry.preset.settings.clone();
        for (key, value) in &mut settings.0 {
            if let Some(new) = now.get(key) {
                *value = new.clone();
            }
        }
        if let Some(upright) = settings.0.get_mut("upright") {
            upright["angles"] = serde_json::Value::Null;
        }
        let preset = Preset { settings, by_iso: Vec::new(), ..entry.preset };
        self.actions.push(Action::SavePreset { group: entry.group, preset });
    }
}
