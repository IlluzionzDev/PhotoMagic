//! What the user is looking at and has changed. No drawing happens here, and
//! anything slow is handed over as an [`Action`].

mod crop;
mod dialogs;
mod input;
mod presets;
mod rows;
mod sections;
#[cfg(test)]
mod tests;
mod view;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use pm_catalog::{Edit, PhotoId, SaveRequest};
use pm_edit::{Group, History, Patch, Settings, Snapshot, Warp, WhiteBalance};
use pm_engine::Warnings;
use pm_export::ExportOptions;
use pm_preset::{Entry, ImportReport, Preset, PresetLibrary};
use pm_profile::ProfileLibrary;
use serde::{Deserialize, Serialize};

use crate::commands::Keymap;
pub use crop::{CropTool, RATIOS};
pub use dialogs::Item;
use dialogs::{Palette, ShortcutEditor};
pub use input::Held;
use presets::{Applied, Preview, Together};
pub use presets::{Browse, Change, Choice, PresetRow, Purpose};
use rows::{Channel, Grabbed};
pub use rows::{LIGHTS, Row, RowState};
pub use sections::Section;
pub use view::Compare;

/// Things that need the window, the disk or the GPU.
#[derive(Debug, PartialEq)]
pub enum Action {
    ChooseFolder,
    /// A row of the folder panel was clicked.
    OpenRow(usize),
    Show(usize),
    /// The library opened or closed, or a reference photo was chosen.
    ViewChanged,
    MoveWindow,
    FullScreen,
    /// A photo has a new finished change.
    Save(Box<SaveRequest>),
    /// These photos have changes waiting for their edits to be read.
    ReadEdits(Vec<usize>),
    /// Make this spot of the corrected photo neutral grey.
    PickNeutral([f32; 2]),
    PickColour([f32; 2]),
    AutoTone,
    /// Work out the perspective, then finish the change under this name.
    Measure(&'static str),
    /// Offer the lenses that fit the camera.
    ListLenses,

    SavePreset {
        group: String,
        preset: Preset,
    },
    RenamePreset {
        id: String,
        group: String,
        name: String,
    },
    RemovePreset(String),
    ToggleFavourite(String),
    /// What new photos from this camera start with.
    SetDefault(Option<String>),
    ChooseImports,
    ShortcutsChanged,

    ChooseExportFolder,
    Export(ExportScope),
    ExportPhoto(usize),
    /// A short message, perhaps with something to do about it.
    Say {
        text: String,
        offer: Option<Offer>,
    },
    /// The button next to the message was clicked.
    TakeOffer,
}

/// What the button next to a message does.
#[derive(Clone, Debug, PartialEq)]
pub enum Offer {
    /// Take back a change to several photos.
    UndoTogether,
    PutBackSnapshot(usize, Box<Snapshot>),
    PutBackPreset(Box<Entry>),
    CancelExport,
    ShowExported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportScope {
    ThisPhoto,
    SelectedPhotos,
    EditedPhotos,
}

/// What presets may depend on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shot {
    pub camera: String,
    pub iso: Option<u32>,
}

/// One photo's edit, kept with its undo history for as long as the app runs.
pub struct Document {
    pub id: PhotoId,
    pub history: History,
    pub snapshots: Vec<Snapshot>,
    /// Before anything was changed: the standard look, or the default preset
    /// for its camera.
    pub start: Settings,
    pub shot: Shot,
}

/// What is known about a photo's edit after reading it from disk.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedEdit {
    pub id: PhotoId,
    /// `None` if it was never edited.
    pub edit: Option<Edit>,
    pub history: Option<History>,
    pub shot: Shot,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Tool {
    #[default]
    None,
    Crop(CropTool),
    PickNeutral,
    PickColour,
    /// Drawing lines that should be upright or level. Holds the one being
    /// drawn, as fractions of the photo as it was taken.
    Guide(Option<[f32; 4]>),
}

/// Something open on top of everything else.
#[derive(Clone, Debug, PartialEq)]
pub enum Dialog {
    /// A list to search through.
    Palette,
    Shortcuts,
    Groups(Purpose),
    RenamePreset(String),
    ImportReport(ImportReport),
    Export,
}

/// Which list is shown on the left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LeftTab {
    #[default]
    Folders,
    Presets,
    History,
}

pub struct Model {
    pub files: Vec<PathBuf>,
    pub folder: Option<PathBuf>,
    pub index: usize,
    /// The photo shown before this one.
    previous: Option<usize>,
    /// Which way the user last moved, for loading ahead.
    pub direction: isize,
    pub documents: HashMap<usize, Document>,
    /// Edits from folders visited earlier, so undo still works on return.
    earlier: HashMap<PhotoId, Document>,
    /// Always includes the current photo.
    pub selection: BTreeSet<usize>,

    /// The camera's white balance, once the RAW has been decoded.
    pub as_shot: Option<WhiteBalance>,
    /// Upright size before any extra turns, once known.
    pub frame: Option<(u32, u32)>,
    /// Lens corrections, while lines are being drawn on the photo.
    pub warp: Option<Warp>,
    /// Whether the photo is black and white, also because of its profile.
    pub is_grey: bool,
    /// The lens recognised from the photo.
    pub found_lens: Option<String>,

    grabbed: Option<Grabbed>,
    selected: Option<Row>,
    last_nudge: Option<Instant>,
    held_point: Option<usize>,
    wheel_held: bool,
    channel: Channel,
    wheel: usize,
    /// Which of the picked colours is selected.
    pub point: usize,
    pub open_sections: BTreeSet<Section>,
    pub tabs: BTreeMap<Section, usize>,

    pub tool: Tool,
    /// Output pixels per photo pixel, or `None` to fit the window.
    pub zoom: Option<f32>,
    /// The part of the picture in the middle, as a fraction.
    centre: [f32; 2],
    pan: Option<([f32; 2], [f32; 2])>,
    /// Last known pointer position, in output pixels.
    pointer: [f32; 2],
    held: Held,
    pub warnings: Warnings,
    pub compare: Compare,

    pub presets: PresetLibrary,
    pub profiles: Arc<ProfileLibrary>,
    pub preset_search: String,
    pub closed_groups: BTreeSet<String>,
    pub preview: Option<Preview>,
    applied: Option<Applied>,
    pub browse: Option<Browse>,
    copied: Option<Patch>,
    pub copy_groups: Vec<Group>,
    pub auto_sync: bool,
    /// Waiting for a photo's edit to be read from disk.
    pending: HashMap<usize, Vec<Change>>,
    together: Together,

    pub dialog: Option<Dialog>,
    pub chosen_groups: Vec<Group>,
    pub adapt_to_iso: bool,
    pub palette: Palette,
    pub shortcuts: ShortcutEditor,
    pub keymap: Keymap,

    pub left_tab: LeftTab,
    pub side_panels: bool,
    /// The bars along the top and bottom.
    pub bars: bool,
    pub light_theme: bool,

    pub grid_view: bool,
    pub scroll: f32,
    /// Grid length. Normally the file count; the self-test repeats files.
    pub grid_count: usize,
    /// Show a colour chart instead of photos.
    pub chart: bool,

    pub export: ExportOptions,

    pub actions: Vec<Action>,
    /// Physical pixels per interface unit on the current display.
    pub scale: f32,
    /// The photo area in physical pixels.
    pub area: (f32, f32),
    /// The photo area needs drawing again.
    pub dirty: bool,
}

impl Model {
    pub fn new(presets: PresetLibrary, profiles: Arc<ProfileLibrary>, keymap: Keymap) -> Self {
        Self {
            files: Vec::new(),
            folder: None,
            index: 0,
            previous: None,
            direction: 1,
            documents: HashMap::new(),
            earlier: HashMap::new(),
            selection: [0].into(),
            as_shot: None,
            frame: None,
            warp: None,
            is_grey: false,
            found_lens: None,
            grabbed: None,
            selected: None,
            last_nudge: None,
            held_point: None,
            wheel_held: false,
            channel: Channel::default(),
            wheel: 0,
            point: 0,
            open_sections: Section::usual(),
            tabs: BTreeMap::new(),
            tool: Tool::None,
            zoom: None,
            centre: [0.5, 0.5],
            pan: None,
            pointer: [0.0, 0.0],
            held: Held::default(),
            warnings: Warnings::default(),
            compare: Compare::Nothing,
            presets,
            profiles,
            preset_search: String::new(),
            closed_groups: BTreeSet::new(),
            preview: None,
            applied: None,
            browse: None,
            copied: None,
            copy_groups: Group::ALL.into_iter().filter(|g| g.suits_other_photos()).collect(),
            auto_sync: false,
            pending: HashMap::new(),
            together: Together::default(),
            dialog: None,
            chosen_groups: Vec::new(),
            adapt_to_iso: false,
            palette: Palette::default(),
            shortcuts: ShortcutEditor::default(),
            keymap,
            left_tab: LeftTab::default(),
            side_panels: true,
            bars: true,
            light_theme: false,
            grid_view: false,
            scroll: 0.0,
            grid_count: 0,
            chart: false,
            export: ExportOptions::default(),
            actions: Vec::new(),
            scale: 1.0,
            area: (1.0, 1.0),
            dirty: true,
        }
    }
}

// Folders, photos and edits.
impl Model {
    pub fn open(&mut self, folder: Option<PathBuf>, files: Vec<PathBuf>) {
        self.finish_drag();
        let finished = self.documents.drain().map(|(_, d)| (d.id.clone(), d));
        self.earlier.extend(finished);
        self.pending.clear();
        self.together = Together::default();
        self.previous = None;
        self.compare = Compare::Nothing;
        self.grid_count = files.len();
        (self.folder, self.files) = (folder, files);
        self.index = 0;
        self.selection = [0].into();
        self.scroll = 0.0;
        self.leave_photo();
    }

    /// Adds a photo's saved edit, and any changes that were waiting for it. One
    /// already in memory is newer, so it stays.
    pub fn add_document(&mut self, index: usize, saved: SavedEdit) {
        if !self.documents.contains_key(&index) {
            let document = self.earlier.remove(&saved.id).unwrap_or_else(|| {
                let start = self.start_for(&saved.shot);
                let mut history = History::new("Original", start.clone());
                let Edit { settings, snapshots } = saved
                    .edit
                    .unwrap_or_else(|| Edit { settings: start.clone(), snapshots: Vec::new() });
                history.now = settings;
                history.commit("Earlier edit", "", false);
                Document {
                    id: saved.id,
                    history: saved.history.unwrap_or(history),
                    snapshots,
                    start,
                    shot: saved.shot,
                }
            });
            self.documents.insert(index, document);
        }
        for change in self.pending.remove(&index).unwrap_or_default() {
            self.change_one(index, &change);
        }
        self.dirty = true;
    }

    /// Called when a different photo is about to be shown.
    pub fn show(&mut self, index: usize) {
        self.direction = if index < self.index { -1 } else { 1 };
        self.leave_photo();
        if index != self.index {
            self.previous = Some(self.index);
        }
        self.index = index;
        if !self.selection.contains(&index) {
            self.selection = [index].into();
        }
    }

    /// Called once a new photo is showing.
    pub fn shown_now(&mut self) {
        if self.grid_view {
            self.reveal_current();
        }
    }

    fn leave_photo(&mut self) {
        self.finish_drag();
        self.tool = Tool::None;
        self.preview = None;
        self.applied = None;
        self.browse = None;
        self.point = 0;
        self.warp = None;
        self.as_shot = None;
        self.frame = None;
        self.found_lens = None;
        self.dirty = true;
    }

    fn document(&mut self) -> Option<&mut Document> {
        self.documents.get_mut(&self.index)
    }

    pub fn toggle_warning(&mut self, highlights: bool) {
        let on =
            if highlights { &mut self.warnings.highlights } else { &mut self.warnings.shadows };
        *on = !*on;
        self.dirty = true;
    }

    pub fn can_edit(&self) -> bool {
        self.documents.contains_key(&self.index)
    }

    pub fn settings(&self) -> Settings {
        self.settings_of(self.index)
    }

    pub fn settings_of(&self, index: usize) -> Settings {
        self.documents.get(&index).map(|d| d.history.now.clone()).unwrap_or_default()
    }

    /// The photo before anything was changed.
    fn start(&self) -> Settings {
        self.documents.get(&self.index).map(|d| d.start.clone()).unwrap_or_default()
    }

    pub fn is_edited(&self, index: usize) -> bool {
        self.documents.get(&index).is_some_and(|d| d.history.now != d.start)
    }

    /// Edited photos in the order they appear.
    pub fn edited(&self) -> Vec<usize> {
        let mut edited: Vec<_> =
            self.documents.keys().copied().filter(|i| self.is_edited(*i)).collect();
        edited.sort_unstable();
        edited
    }

    /// Changes the current photo without finishing the step.
    fn change(&mut self, f: impl FnOnce(&mut Settings)) {
        self.preview = None;
        if let Some(document) = self.document() {
            f(&mut document.history.now);
            self.dirty = true;
        }
    }

    /// Finishes a step: it can now be undone, and is saved.
    pub fn commit(&mut self, label: &str, detail: &str, merge: bool) {
        let index = self.index;
        let Some(history) = self.document().map(|d| &mut d.history) else { return };
        let before = history.steps()[history.position()].settings.clone();
        if history.commit(label, detail, merge) {
            self.together.is_latest = false;
            self.save(index);
            self.sync_change(&before, label);
        }
    }

    fn save(&mut self, index: usize) {
        if let (Some(d), Some(photo)) = (self.documents.get(&index), self.files.get(index)) {
            self.actions.push(Action::Save(Box::new(SaveRequest {
                id: d.id.clone(),
                photo: photo.clone(),
                edit: Edit { settings: d.history.now.clone(), snapshots: d.snapshots.clone() },
                history: d.history.to_record(),
            })));
        }
    }

    pub fn edit(&mut self, label: &str, detail: &str, f: impl FnOnce(&mut Settings)) {
        self.finish_drag();
        self.change(f);
        self.commit(label, detail, false);
    }

    /// Ends whatever is being dragged, keeping the result.
    fn finish_drag(&mut self) {
        self.pan = None;
        if let Some(Grabbed { row, .. }) = self.grabbed.take() {
            self.commit_row(row, false);
            // Clipping may have been shown instead of the photo.
            self.dirty = true;
        }
        if self.held_point.take().is_some() {
            self.commit(self.curve_label(), "", false);
        }
        if std::mem::take(&mut self.wheel_held) {
            self.commit(self.wheel_label(), "", false);
        }
        let cropped = match &mut self.tool {
            Tool::Crop(tool) => tool.drag.take().is_some(),
            _ => false,
        };
        if cropped {
            self.commit("Crop", "", false);
        }
        self.guide_release();
    }

    /// The mouse button came up, wherever it is.
    pub fn let_go(&mut self) {
        self.finish_drag();
    }

    pub fn undo(&mut self) {
        self.finish_drag();
        if !self.retrace_together(false) {
            self.retrace(History::undo);
        }
    }

    pub fn redo(&mut self) {
        self.finish_drag();
        if !self.retrace_together(true) {
            self.retrace(History::redo);
        }
    }

    fn retrace(&mut self, step: impl FnOnce(&mut History) -> bool) {
        self.finish_drag();
        self.end_preview();
        let index = self.index;
        if self.document().is_some_and(|d| step(&mut d.history)) {
            self.save(index);
            self.dirty = true;
        }
    }

    pub fn reset(&mut self) {
        self.tool = Tool::None;
        let start = self.start();
        self.edit("Reset", "", |s| *s = start);
    }

    pub fn turn(&mut self, quarter_turns: u32) {
        self.edit("Rotate", "", |s| s.turn(quarter_turns));
        if let Tool::Crop(tool) = &mut self.tool {
            tool.held_ratio = tool.held_ratio.map(|r| 1.0 / r);
        }
    }

    /// Shows a short message at the bottom of the window.
    fn say(&mut self, text: impl Into<String>) {
        self.actions.push(Action::Say { text: text.into(), offer: None });
    }

    /// Exports photos, reading the edits of any that have not been opened yet.
    pub fn export_photos(&mut self, scope: ExportScope) {
        let photos = match scope {
            ExportScope::ThisPhoto if self.can_edit() => vec![self.index],
            ExportScope::ThisPhoto => Vec::new(),
            ExportScope::SelectedPhotos => self.selection.iter().copied().collect(),
            ExportScope::EditedPhotos => self.edited(),
        };
        self.change_many(&photos, &Change::Export);
    }
}
