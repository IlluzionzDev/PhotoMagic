//! Carrying settings from one photo to others: presets, copy and paste, sync,
//! and snapshots.

use std::collections::BTreeSet;
use std::sync::Arc;

use pm_catalog::PhotoId;
use pm_edit::{Group, Patch, Profile, Settings, Slider, Snapshot};
use pm_preset::Preset;

use super::library::Batch;
use super::workflows::{Deed, Last, Spared, done_text};
use super::{Action, Compare, Dialog, Done, ExportBatch, Model, Offer, Screen, Tool};
use crate::commands::Command;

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

/// A preset that went to several photos at once. Its amount can be changed as well,
/// until something else is done.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Given {
    id: String,
    photos: Vec<PhotoId>,
    batch: u64,
    pub amount: f32,
}

/// Something to do to a photo, now or as soon as its edit has been read.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Patch {
        label: String,
        patch: Patch,
        /// What the photo it comes from was like before, if this repeats a
        /// change to it.
        before: Option<Arc<Settings>>,
    },
    /// With its amount in percent.
    Preset(Box<Preset>, f32),
    /// By so many steps, for Quick Develop.
    Nudge(Slider, f32),
    Reset,
    Turn(u32),
    Deeds {
        label: String,
        deeds: Arc<Vec<Deed>>,
    },
    Export(Arc<ExportBatch>),
}

impl Change {
    fn name(&self) -> String {
        match self {
            Self::Patch { label, .. } | Self::Deeds { label, .. } => label.clone(),
            Self::Preset(preset, _) => preset.name.clone(),
            Self::Nudge(slider, _) => super::Row::Slider(*slider).full_name(),
            Self::Reset => "Reset".into(),
            Self::Turn(_) => "Rotate".into(),
            Self::Export(_) => String::new(),
        }
    }
}

/// What a group of presets goes by in the window. Those that come with the app are kept
/// with its name, so that nobody's own have the same.
pub fn group_name(group: &str) -> String {
    let short = group.strip_prefix("PhotoMagic ").unwrap_or(group);
    let mut letters = short.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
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

/// What is carried over unless somebody chooses otherwise.
pub(super) fn usual_groups() -> Vec<Group> {
    Group::ALL.into_iter().filter(|g| g.suits_other_photos()).collect()
}

// Presets.
impl Model {
    fn iso(&self) -> Option<u32> {
        self.open_document().and_then(|d| d.shot.iso)
    }

    pub fn camera(&self) -> String {
        self.open_document().map(|d| d.shot.camera.clone()).unwrap_or_default()
    }

    /// Shows a preset on the photo without applying it.
    pub fn hover_preset(&mut self, id: &str) {
        let shows = self.screen.shows_photo() && self.can_edit();
        if self.preview.as_ref().is_some_and(|p| p.id == id) || !shows {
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
        if targets.len() != 1 {
            return self.give_preset(id, targets, 100.0);
        }
        if !self.can_edit() {
            return;
        }
        self.last_action = Some(Last::Preset(id.into()));
        let base = self.settings();
        let result = preset.apply(&base, 1.0, self.iso());
        let result_now = result.clone();
        let applied = Applied { id: id.into(), preset, base, amount: 100.0, result: result_now };
        let label = applied.label();
        self.change(|s| *s = result);
        self.commit(&label, "", false);
        self.applied = Some(applied);
    }

    fn give_preset(&mut self, id: &str, photos: Vec<PhotoId>, amount: f32) {
        let Some(preset) = self.presets.find(id).map(|e| e.preset.clone()) else { return };
        self.change_many(&photos, &Change::Preset(Box::new(preset), amount));
        self.given = Some(Given { id: id.into(), photos, batch: self.batches, amount });
    }

    /// The preset that went to all selected photos, if that was the last thing done.
    pub(super) fn given(&self) -> Option<&Given> {
        let given = self.given.as_ref()?;
        let last = self.log.done.last();
        let is_last = matches!(last, Some(Done::Together(b)) if b.number == given.batch);
        (is_last && self.targets() == given.photos).then_some(given)
    }

    /// Does it over with the amount that the slider has been left at.
    pub(super) fn give_again(&mut self) {
        let Some(Given { id, photos, batch, amount }) = self.given().cloned() else { return };
        self.finish_pending();
        if let Some(done) = self.log.take(batch) {
            self.retrace_done(done, false, false);
            self.log.undone.pop();
        }
        self.give_preset(&id, photos, amount);
    }

    /// The preset that the slider for the amount belongs to.
    pub fn preset_in_use(&self) -> Option<String> {
        self.applied().map(Applied::id).or_else(|| self.given().map(|s| s.id.clone()))
    }

    /// The last preset, as long as nothing else has changed since.
    pub fn applied(&self) -> Option<&Applied> {
        let now = &self.open_document()?.history.now;
        self.applied.as_ref().filter(|a| a.result == *now)
    }

    pub(super) fn set_preset_amount(&mut self, amount: f32) {
        if self.given().is_some() {
            // The photos follow once the slider is let go.
            self.given.iter_mut().for_each(|s| s.amount = amount);
            self.dirty = true;
            return;
        }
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
        let Some(id) = self.current() else { return };
        if let Some(document) = self.document() {
            let finished = document.history.is_committed();
            document.history.amend(|s| s.upright.angles = angles);
            if finished {
                self.save(id);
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
        let current = self.preset_in_use();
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
                let (id, name) = (name.to_owned(), group_name(name));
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
        let plain = pm_catalog::start_of(shot.finished);
        // Presets for a camera are meant for what its sensor recorded.
        match self.presets.default_for(&shot.camera).filter(|_| !shot.finished) {
            Some(entry) => entry.preset.apply(&plain, 1.0, shot.iso),
            None => plain,
        }
    }

    /// After choosing a different default preset, photos that nobody has
    /// changed follow it.
    pub fn refresh_starts(&mut self) {
        self.start_looks.borrow_mut().clear();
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
            self.show_screen(Screen::Develop);
            self.tool = Tool::None;
            self.compare = Compare::Nothing;
            self.browse = Some(Browse { profiles, scroll: 0.0 });
        }
        self.dirty = true;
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

/// Such as "light, curve and grain".
fn listed(names: &[String]) -> String {
    match names {
        [first @ .., last] if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        _ => names.concat(),
    }
}

// Copy, paste and sync.
impl Model {
    fn others(&self) -> Vec<PhotoId> {
        self.selected().into_iter().filter(|id| Some(*id) != self.current()).collect()
    }

    /// Those of them that a change of settings goes to. Rejected photos are left out,
    /// unless nothing else is selected.
    pub fn to_edit(&self, photos: &[PhotoId]) -> Vec<PhotoId> {
        if self.rejected_among(&self.selected()) == 0 {
            return self.without_rejected(photos.to_vec());
        }
        let is_kept = |id: &PhotoId| !self.is_rejected(*id);
        photos.iter().copied().filter(is_kept).collect()
    }

    /// The photos that changes of settings go to, and how many are left out.
    pub fn edit_targets(&self) -> (Vec<PhotoId>, usize) {
        self.kept_of(self.targets())
    }

    /// How many photos besides the current one get its settings, and how many do not as
    /// they are rejected.
    pub fn others_to_edit(&self) -> (usize, usize) {
        let (kept, left_out) = self.kept_of(self.others());
        (kept.len(), left_out)
    }

    /// Which photos the next changes go to.
    pub(super) fn sync_text(&self) -> String {
        let left_out = |n: usize| match n {
            0 => String::new(),
            n => format!(", {n} rejected left out"),
        };
        match (self.auto_sync, self.others_to_edit()) {
            (false, _) => "Changes go only to the photo on screen".into(),
            (true, (0, 0)) => {
                "Changes go to all selected photos, as soon as there are several".into()
            }
            (true, (0, _)) => {
                "The other photos are rejected, so changes go only to the one on screen".into()
            }
            (true, (1, n)) => format!("Changes also go to the other photo{}", left_out(n)),
            (true, (others, n)) => format!("Changes also go to {others} others{}", left_out(n)),
        }
    }

    fn kept_of(&self, all: Vec<PhotoId>) -> (Vec<PhotoId>, usize) {
        let kept = self.to_edit(&all);
        let left_out = all.len() - kept.len();
        (kept, left_out)
    }

    pub fn copy(&mut self, groups: &[Group]) {
        let settings = self.settings();
        self.copied = Some(Patch::copy(&settings, groups));
        self.keep_copied();
        // Whoever chose only a few of them some time ago may not think of that now.
        if usual_groups().iter().any(|g| !groups.contains(g)) {
            let mut names: Vec<_> = groups.iter().map(|g| g.label().to_lowercase()).collect();
            if names.len() > 3 {
                let more = names.len() - 2;
                names.truncate(2);
                names.push(format!("{more} more"));
            }
            return self.say(format!("Copied only {}", listed(&names)));
        }
        // These rarely suit another photo, so nobody should paste them unawares.
        let special = [
            (Group::Denoise, "AI denoise", settings.denoise > 0.0),
            (Group::Masks, "masks", !settings.masks.is_empty()),
            (Group::Spots, "healing", !settings.spots.is_empty()),
            (Group::Crop, "the crop", settings.crop.is_some() || settings.turns != 0),
        ];
        let there = special.into_iter().filter(|(.., there)| *there);
        let (with, without): (Vec<_>, Vec<_>) = there.partition(|(g, ..)| groups.contains(g));
        let names = |of: Vec<(Group, &str, bool)>| {
            listed(&of.into_iter().map(|(_, name, _)| name.into()).collect::<Vec<String>>())
        };
        let key = self.keymap.first(Command::CopySettings);
        let choose = match key.is_empty() {
            true => String::new(),
            false => format!(". {key} chooses what"),
        };
        self.say(match (with.is_empty(), without.is_empty()) {
            (true, true) => "Settings copied".into(),
            (false, true) => format!("Settings copied, with {}", names(with)),
            (true, false) => format!("Settings copied, without {}{choose}", names(without)),
            (false, false) => {
                format!("Settings copied, with {}, without {}", names(with), names(without))
            }
        });
    }

    /// Pasting still works after a restart, and so do workflows that paste.
    fn keep_copied(&mut self) {
        let text = self.copied.as_ref().and_then(|c| serde_json::to_string(c).ok());
        self.library.set_setting("copied", text.unwrap_or_default());
    }

    pub fn recall_copied(&mut self) {
        let text = self.library.setting("copied").unwrap_or_default();
        self.copied = serde_json::from_str(text).ok();
    }

    /// With the parts that were chosen last time.
    pub(super) fn copy_again(&mut self) {
        let groups = self.copy_groups.clone();
        self.copy(&groups);
    }

    pub fn has_copied(&self) -> bool {
        self.copied.is_some()
    }

    pub(super) fn paste(&mut self) {
        let Some(patch) = self.copied.clone() else {
            return self.say("Copy the settings of a photo first");
        };
        self.spread(&self.targets(), "Paste settings", patch);
    }

    pub(super) fn paste_previous(&mut self) {
        let previous = self.previous.filter(|id| self.library.photo(*id).is_some());
        let Some(settings) = previous.and_then(|id| self.settings_for(id)) else {
            return self.say("There is no previous photo to copy from yet");
        };
        let patch = Patch::copy(&settings, &self.copy_groups);
        self.spread(&self.targets(), "Paste from previous", patch);
    }

    pub(super) fn sync(&mut self, groups: &[Group]) {
        let patch = Patch::copy(&self.settings(), groups);
        self.spread(&self.others(), "Sync settings", patch);
    }

    fn spread(&mut self, targets: &[PhotoId], label: &str, patch: Patch) {
        if let [only] = targets
            && Some(*only) == self.current()
        {
            return self.edit(label, "", |s| *s = patch.carry(s, None));
        }
        self.finish_drag();
        self.change_many(targets, &Change::Patch { label: label.into(), patch, before: None });
    }

    /// Changes several photos at once. With very many, the rest follows a few at
    /// a time, so that the window never freezes.
    pub fn change_many(&mut self, targets: &[PhotoId], change: &Change) {
        self.finish_pending();
        let exports = matches!(change, Change::Export(_));
        let all = targets.len();
        let kept = if exports { targets.to_vec() } else { self.to_edit(targets) };
        let spared = Spared { rejected: all - kept.len(), edited: 0 };
        let targets = &kept[..];
        if targets.is_empty() && all > 0 {
            return self.say("The other photos are rejected, so they were left alone");
        }
        if !exports {
            self.batches += 1;
            let (number, name) = (self.batches, change.name());
            let batch = Batch { number, name, ..Batch::default() };
            self.log.add(Done::Together(batch));
            self.last_action = Some(Last::Change(change.name(), change.clone()));
        }
        let batch = self.batches;
        self.by_itself = (!exports && targets.len() == 1).then_some(batch);
        self.pending.extend(targets.iter().map(|id| (*id, batch, change.clone())));
        // Those that stay as they are only count while nobody can tell yet.
        let changed = match self.work_through(40) {
            true => targets.len(),
            false if exports => 0,
            false => self.log.close(batch),
        };
        if !exports && !targets.is_empty() {
            let (name, left_out) = (change.name(), spared.text());
            let offer = (changed > 0).then_some(Offer::UndoBatch(batch));
            let text = match changed {
                0 => format!("{name}: there is nothing to change{left_out}"),
                n => done_text(&name, n) + &left_out,
            };
            self.actions.push(Action::Say { text, offer });
        }
        self.dirty = true;
    }

    /// Whatever came before has to be finished before something new is done.
    pub fn finish_pending(&mut self) {
        while self.work_through(usize::MAX) {}
    }

    /// Carries on with a change to many photos. Returns whether there is more.
    pub fn work_through(&mut self, most: usize) -> bool {
        for _ in 0..most {
            let Some((id, batch, change)) = self.pending.pop_front() else { break };
            self.change_one(id, batch, &change);
        }
        if self.pending.is_empty() && !self.unread.is_empty() {
            let unread = std::mem::take(&mut self.unread);
            self.actions.push(Action::Warn(match &unread[..] {
                [only] => {
                    format!("{} was left alone, as its edit cannot be read", self.name_of(*only))
                }
                all => {
                    format!("{} photos were left alone, as their edits cannot be read", all.len())
                }
            }));
        }
        !self.pending.is_empty()
    }

    fn change_one(&mut self, id: PhotoId, batch: u64, change: &Change) {
        if let Change::Export(batch) = change {
            // If its edit cannot be read, that is said along with what became of the others.
            return self.actions.push(Action::ExportPhoto(id, batch.clone()));
        }
        if !self.load_document(id) {
            return self.unread.push(id);
        }
        let by_hand = self.is_worked_on(id) || self.by_itself == Some(batch);
        let Some(document) = self.documents.get_mut(&id) else { return };
        let now = document.history.now.clone();
        let (label, new) = match change {
            Change::Patch { label, patch, before } => {
                (label.clone(), patch.carry(&now, before.as_deref()))
            }
            Change::Preset(preset, amount) => {
                let mut label = format!("Preset: {}", preset.name);
                if *amount != 100.0 {
                    label += &format!(", {amount:.0}%");
                }
                (label, preset.apply(&now, amount / 100.0, document.shot.iso))
            }
            Change::Nudge(slider, by) => {
                let mut new = now;
                let (low, high) = slider.range();
                // The camera's white balance is not known without the RAW.
                if let Some(value) = slider.get(&new) {
                    slider.set(&mut new, (value + by).clamp(low, high), None);
                }
                (super::Row::Slider(*slider).full_name(), new)
            }
            Change::Reset => ("Reset".into(), document.start.clone()),
            Change::Turn(turns) => {
                let mut new = now;
                new.turn(*turns);
                ("Rotate".into(), new)
            }
            Change::Deeds { label, deeds } => {
                let shot = &document.shot;
                let new = deeds.iter().fold(now, |now, deed| deed.apply(&now, shot, None, None));
                (label.clone(), new)
            }
            Change::Export(_) => return,
        };
        let before = std::mem::replace(&mut document.history.now, new);
        if document.history.commit(&label, "", false) {
            let at = document.history.position();
            let batch = self.log.batch(batch, &change.name());
            batch.photos.push((id, at));
            let arrives = batch.arrives;
            self.keep_from_batches(id, &before);
            self.save(id);
            if !by_hand {
                self.library.note_look(id, arrives);
            }
        }
    }

    /// Takes back whatever was done last, unless something has happened since.
    pub fn undo_last(&mut self, changes: u64) {
        self.finish_pending();
        if self.log.changes == changes {
            self.undo();
        }
    }

    /// Repeats a finished change on the other selected photos.
    pub(super) fn sync_change(&mut self, before: &Settings, label: &str) {
        let others = self.others();
        // The switch says so if all others are rejected.
        if !self.syncs() || self.to_edit(&others).is_empty() {
            return;
        }
        let patch = Patch::difference(before, &self.settings());
        if patch.is_empty() {
            return;
        }
        let here = self.open_document().map(|d| d.history.position());
        // All of them become one step to undo.
        let own = self.log.done.pop_if(|d| matches!(d, Done::Edit(_)));
        let next = self.batches + 1;
        let before = Some(Arc::new(before.clone()));
        self.change_many(&others, &Change::Patch { label: label.into(), patch, before });
        self.finish_pending();
        let id = self.current();
        match self.log.done.last_mut() {
            Some(Done::Together(batch)) if batch.number == next => {
                batch.photos.extend(id.zip(here));
            }
            // The others are rejected or were like this already.
            _ => self.log.done.extend(own),
        }
    }
}

// Snapshots.
impl Model {
    pub fn snapshots(&self) -> &[Snapshot] {
        self.open_document().map_or(&[], |d| &d.snapshots)
    }

    pub(super) fn add_snapshot(&mut self) {
        self.finish_drag();
        let taken: BTreeSet<String> = self.snapshots().iter().map(|s| s.name.clone()).collect();
        let name = (1..).map(|n| format!("Snapshot {n}")).find(|n| !taken.contains(n));
        let Some(id) = self.current() else { return };
        if let (Some(document), Some(name)) = (self.document(), name) {
            let settings = document.history.now.clone();
            document.snapshots.push(Snapshot { name, settings });
            self.save(id);
            self.left_tab = super::LeftTab::History;
        }
    }

    pub fn use_snapshot(&mut self, at: usize) {
        if let Some(snapshot) = self.snapshots().get(at).cloned() {
            self.edit(&format!("Snapshot: {}", snapshot.name), "", |s| *s = snapshot.settings);
        }
    }

    pub fn rename_snapshot(&mut self, at: usize, name: &str) {
        let Some(id) = self.current() else { return };
        let slot = self.document().and_then(|d| d.snapshots.get_mut(at));
        if let (Some(snapshot), false) = (slot, name.trim().is_empty()) {
            snapshot.name = name.trim().to_owned();
            self.save(id);
        }
    }

    pub fn remove_snapshot(&mut self, at: usize) {
        let Some(id) = self.current() else { return };
        if let Some(document) = self.document().filter(|d| at < d.snapshots.len()) {
            let snapshot = document.snapshots.remove(at);
            self.save(id);
            let text = format!("“{}” deleted", snapshot.name);
            let offer = Some(Offer::PutBackSnapshot(id, at, Box::new(snapshot)));
            self.actions.push(Action::Say { text, offer });
        }
    }

    pub fn put_back_snapshot(&mut self, id: PhotoId, at: usize, snapshot: Snapshot) {
        if let Some(document) = self.documents.get_mut(&id) {
            document.snapshots.insert(at.min(document.snapshots.len()), snapshot);
            self.save(id);
        }
    }

    /// The history is listed with the newest step first.
    pub fn go_to_row_of_history(&mut self, row: usize) {
        self.finish_drag();
        let Some(id) = self.current() else { return };
        let count = self.document().map_or(0, |d| d.history.steps().len());
        let Some(step) = count.checked_sub(row + 1) else { return };
        if self.document().is_some_and(|d| d.history.go_to(step)) {
            self.save(id);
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
            return self.say("Select several photos in the library first (Shift or Cmd and click)");
        }
        if purpose == Purpose::Sync && self.others_to_edit().0 == 0 {
            return self.say("The other photos are rejected, so there is nothing to sync");
        }
        self.finish_drag();
        self.chosen_groups = match purpose {
            Purpose::Copy => self.copy_groups.clone(),
            Purpose::Sync => self.sync_groups.clone(),
            Purpose::NewPreset => {
                let changed = Patch(self.changed_settings(&self.settings())).groups();
                changed.into_iter().filter(|g| *g != Group::Crop).collect()
            }
        };
        self.adapt_to_iso = false;
        self.dialog = Some(Dialog::Groups(purpose));
    }

    /// Selected photos whose ISO is known, for a preset that adapts to it.
    pub fn iso_steps(&self) -> Vec<(u32, PhotoId)> {
        let known = |id: PhotoId| Some((self.library.file_of(id)?.facts.iso?, id));
        let mut steps: Vec<_> = self.selected().into_iter().filter_map(known).collect();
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
            return self.say("Tick at least one group of settings");
        }
        match purpose {
            Purpose::Copy => self.copy(&groups),
            Purpose::Sync => self.sync(&groups),
            Purpose::NewPreset => {
                if name.trim().is_empty() {
                    return self.say("Give the preset a name first");
                }
                let steps = self.iso_steps();
                if self.adapt_to_iso {
                    steps.iter().for_each(|(_, id)| _ = self.load_document(*id));
                }
                let copy = |id: PhotoId| Patch::copy(&self.settings_of(id), &groups);
                let adaptive = || {
                    let photos = steps.iter().map(|(iso, i)| (*iso, copy(*i))).collect();
                    Preset::adaptive(name.trim(), photos)
                };
                let preset = if self.adapt_to_iso && steps.len() > 1 { adaptive() } else { None };
                let here = Patch::copy(&self.settings(), &groups);
                let preset = preset.unwrap_or_else(|| Preset::new(name.trim(), here));
                self.actions.push(Action::SavePreset { group: folder.trim().to_owned(), preset });
            }
        }
        match purpose {
            Purpose::Copy => self.copy_groups = groups,
            Purpose::Sync => self.sync_groups = groups,
            Purpose::NewPreset => {}
        }
        self.dialog = None;
    }

    pub fn confirm_rename(&mut self, name: &str, group: &str) {
        let Some(Dialog::RenamePreset(id)) = self.dialog.clone() else { return };
        let (name, group) = (name.trim().to_owned(), group.trim().to_owned());
        if name.is_empty() {
            return self.say("Give the preset a name first");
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
