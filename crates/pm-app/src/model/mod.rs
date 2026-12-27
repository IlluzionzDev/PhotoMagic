//! What the user is looking at and has changed. No drawing happens here, and
//! anything slow is handed over as an [`Action`].

mod ai;
mod arrange;
mod crop;
mod culling;
mod details;
mod dialogs;
mod exports;
mod import;
mod input;
mod library;
mod lightroom;
mod marks;
mod masks;
mod menus;
mod merges;
mod outdated;
mod presets;
mod rows;
mod sections;
mod speed;
mod spots;
#[cfg(test)]
mod tests;
mod view;
mod workflows;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use pm_ai::Skill;
use pm_catalog::{
    CollectionId, Edit, FileId, ImportPlan, InStack, KeywordId, Library, PhotoId, Query, Rules,
    look_of,
};
use pm_edit::{Group, History, Patch, Settings, Snapshot, Spot, Warp, WhiteBalance};
use pm_engine::{Overlay, Warnings};
use pm_export::ExportOptions;
use pm_merge::Kind;
use pm_preset::{Entry, ImportReport, Preset, PresetLibrary};
use pm_profile::ProfileLibrary;
use serde::{Deserialize, Serialize};

use crate::commands::Keymap;
pub use ai::{Ai, Then};
use arrange::Arrangement;
pub use arrange::{FOOTER, FRAME, STRIP, THIN_FRAME, shape_of};
pub use crop::{CropTool, RATIOS};
pub use culling::{CullForm, CullOptions};
pub use details::{Draft, Field, QUICK_DEVELOP, RowKind, SourceRow, Tag};
pub use dialogs::{INTERFACE_SIZES, Item, ItemKind};
use dialogs::{Palette, ShortcutEditor};
pub use exports::{ExportBatch, ExportList, Planned, describe, pattern};
pub use import::{Candidate, ImportFolder, ImportScreen, Ticks};
use input::Carry;
pub use input::Held;
use library::{Done, Log};
pub use library::{MOST_SURVEYED, Screen, ToBin, keyword_paths};
pub use lightroom::TakeOver;
pub use masks::{Brush, MaskTool, ShapeKind};
pub use menus::Menu;
pub use merges::{GHOSTS, MergeForm, MergeOptions, PROJECTIONS};
pub use outdated::{OldFiles, made_with};
use presets::{Applied, Given, Preview};
pub use presets::{Browse, Change, Choice, PresetRow, Purpose, group_name};
use rows::{Channel, Grabbed};
pub use rows::{LIGHTS, Row, RowState};
pub use sections::Section;
use speed::Speed;
pub use spots::{HealTool, Healing};
pub use view::{Compare, ProofView};
use workflows::Last;
pub use workflows::{
    Deed, Noise, Run, Spared, Step, StepKind, Wish, Workflow, WorkflowForm, WorkflowList,
};

/// Things that need the window, the disk or the GPU.
#[derive(Debug, PartialEq)]
pub enum Action {
    /// Starts or stops going through the controls with Tab.
    WalkControls,
    Copy(String),
    /// Something on the internet, for the browser.
    OpenPage(String),
    LookForUpdate,
    ChooseFolder,
    Show(usize),
    /// Another screen, or a different photo to compare with.
    ViewChanged,
    /// See whether anything in a folder has changed on disk.
    CheckFolder(PathBuf),
    /// Look for a memory card to import from.
    FindCard,
    ChooseImportFolder(ImportFolder),
    /// The memory cards that are there, or else a folder. Where a menu would open.
    ChooseImportFrom([f32; 2]),
    /// Find the photos in a folder that could be imported.
    LookIn(PathBuf),
    StartImport(Box<ImportPlan>),
    /// Ask where the files go that are made after the import, and start it then.
    FolderForImport,
    /// Ask where the photos go, and carry on with the import then.
    PlaceForImport,
    ChooseLightroom,
    /// Ask where one of its folders is now.
    FindRoot(usize),
    /// Write ratings, keywords, edits and so on into sidecars.
    SaveMetadata(Vec<PhotoId>),
    MakeSmartPreviews(Vec<PhotoId>),
    /// Move the files themselves to the bin.
    DeleteFiles(Vec<PhotoId>),
    ShowInFolder(PathBuf),
    /// A folder is not where it was. Ask where it is now.
    FindFolder(PathBuf),
    /// Open the chosen photos in the app that was chosen for that.
    EditIn,
    /// The dialog for merging has opened, or something in it was changed.
    PrepareMerge(Kind),
    ChangeMerge,
    Merge,
    /// Look at these files, to help with choosing between them.
    LookAt(Vec<FileId>),
    StopLooking,
    MoveWindow,
    FullScreen,
    /// Make this spot of the corrected photo neutral grey.
    PickNeutral([f32; 2]),
    PickColour([f32; 2]),
    /// Something to do to photos in the background.
    Run(Box<Run>),
    WorkflowsChanged,
    /// Read a colour or a brightness for a mask from this spot.
    PickSample([f32; 2]),
    PickLightness([f32; 2]),
    PickDepth([f32; 2]),
    /// Find the best source for a new spot, then add it.
    AddSpot(Box<Spot>),
    /// Another source for a spot, leaving out some of the best.
    FindSource {
        spot: usize,
        skip: usize,
    },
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
    ChooseExportFile(ExportFile),
    ExportPresetsChanged,
    Export(ExportScope),
    ExportPhoto(PhotoId, Arc<ExportBatch>),
    /// Let something in the list of activities wait, or carry on. By its number.
    PauseTask(i32),
    StopTask(i32),
    /// The button next to it was clicked.
    TakeTaskOffer(i32),
    UndoTask(i32),
    /// Clear what has ended out of the list.
    ForgetTasks,
    /// What a report offers to try again is being done.
    UseUp(Box<Report>),
    /// Tell why something was not done by itself, with a way to do it. It stays in the
    /// list, as nobody may have been there to see it.
    PutOff(Box<Wish>, String),
    /// Stop whatever is going on in the background.
    StopActivity,
    /// Download a trained model, stop doing so, or delete it.
    GetModel(Skill),
    StopModel(Skill),
    DeleteModel(Skill),
    /// Delete what models have worked out so far.
    ClearResults,
    /// A choice in the settings has changed.
    SettingsChanged,
    /// Make a backup of the catalog now.
    BackUp,
    ShowCatalog,
    /// A short message, perhaps with something to do about it.
    Say {
        text: String,
        offer: Option<Offer>,
    },
    /// The same for something that went wrong.
    Warn(String),
    /// The button next to the message was clicked.
    TakeOffer,
    /// The message has been read.
    DropMessage,
}

/// What went wrong, line by line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub title: String,
    pub lines: Vec<String>,
    /// The batch that went well for other photos.
    pub undo: Option<u64>,
    /// The photos that it is about, to look at them.
    pub photos: Vec<PhotoId>,
    pub again: Vec<Again>,
    /// It was stopped as well, so there is more to do than what went wrong.
    pub stopped: bool,
}

impl Report {
    pub fn new(title: impl Into<String>, lines: Vec<String>) -> Self {
        Self { title: title.into(), lines, ..Self::default() }
    }
}

/// What it takes to try something once more.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Again {
    pub wish: Wish,
    /// Those that nothing was done to.
    pub photos: Vec<PhotoId>,
    /// Those that only wait for a model.
    pub unready: Vec<PhotoId>,
    /// Those that somebody has worked on since it began, as they were before that.
    #[serde(default)]
    pub before: Vec<(PhotoId, Settings)>,
    /// Somebody stopped it, so nobody has to be asked about it.
    #[serde(default)]
    pub stopped: bool,
}

impl Again {
    pub fn count(&self) -> usize {
        self.photos.len() + self.unready.len()
    }
}

/// What the button next to a message does.
#[derive(Clone, Debug, PartialEq)]
pub enum Offer {
    /// Take back whatever was done last, as long as so much has been done.
    UndoLast(u64),
    /// Take back a batch by its number.
    UndoBatch(u64),
    PutBackWorkflow(usize, Box<Workflow>),
    /// Open the form again as it was.
    GoOnWithWorkflow(Box<WorkflowForm>),
    /// The same for a smart collection, which may not be there yet.
    GoOnWithRules(Option<CollectionId>, String, Rules),
    TryAgain(Box<Again>),
    /// Do it to photos that it would have left out.
    DoAnyway(Box<Again>),
    /// Do what a model was fetched for.
    Continue(Then),
    /// Go on with what was cut short when the app was closed.
    GoOn(Vec<Again>),
    /// Do what was stopped, such as making the files that are missing.
    DoRest(Vec<Again>),
    /// Take photos out of the library that cannot be taken out of what is on show.
    FromLibrary(Vec<PhotoId>),
    /// Show the photos of an import by its number.
    ShowImport(i64),
    /// Tell what went wrong.
    Report(Report),
    PutBackSnapshot(PhotoId, usize, Box<Snapshot>),
    PutBackPreset(Box<Entry>),
    ShowExported,
    /// Point out where a folder is now.
    FindFolder(PathBuf),
    /// Ask for a model that the photo needs.
    GetModel,
    /// Show what was found in the photos.
    Culling,
    /// The same for those that a filter for flaws knows nothing about.
    CullUnseen,
    /// Show the report of a crash.
    ShowProblem(String),
    /// Show where to get a new version.
    OpenPage(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportScope {
    ThisPhoto,
    SelectedPhotos,
    EditedPhotos,
    /// Those whose files show an earlier state of them.
    ChangedSince,
    /// Whatever other commands would act on.
    Targets,
}

/// Something for an export that is chosen in a window of the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFile {
    Profile,
    /// The same, but for looking at how it turns out.
    ProofProfile,
    Logo,
    App,
    /// What "Edit in Another App" opens.
    Editor,
}

/// What presets may depend on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Shot {
    pub camera: String,
    pub iso: Option<u32>,
    /// The file holds a finished picture rather than what a sensor recorded.
    pub finished: bool,
}

/// One photo's edit, kept with its undo history for as long as the app runs.
#[derive(Clone, Debug)]
pub struct Document {
    pub history: History,
    pub snapshots: Vec<Snapshot>,
    /// Before anything was changed: the standard look, or the default preset
    /// for its camera.
    pub start: Settings,
    pub shot: Shot,
}

/// Reads a photo's saved edit and the steps that led to it.
pub type ReadEdit = Box<dyn Fn(PhotoId) -> anyhow::Result<Option<(Edit, Option<History>)>>>;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Tool {
    #[default]
    None,
    Crop(CropTool),
    PickNeutral,
    PickColour,
    /// What lens blur leaves sharp.
    PickFocus,
    /// Drawing lines that should be upright or level. Holds the one being
    /// drawn, as fractions of the photo as it was taken.
    Guide(Option<[f32; 4]>),
    Mask(MaskTool),
    Heal(HealTool),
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
    /// A collection to make or rename, or a set of them.
    Collection {
        id: Option<CollectionId>,
        is_set: bool,
    },
    /// A smart collection, whose rules are in `Model::rules`.
    Rules(Option<CollectionId>),
    Keywords,
    Keyword(KeywordId),
    RemoveRejected,
    /// What could not be done.
    Report(Report),
    Settings,
    /// Several photos to one.
    Merge(Kind),
    Lightroom,
    /// A tool needs a model that is not there yet.
    GetModel(Skill),
    /// All models.
    Models,
    Culling,
    /// How much noise to remove, from many photos.
    Noise,
    /// A workflow to make or change, which is in `Model::workflow_form`.
    Workflow,
    /// Which topic of the help is open.
    Help(usize),
    Welcome,
    About,
    /// Something to pass on to whoever can mend it.
    Problem(String),
}

/// Which list is shown on the left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LeftTab {
    #[default]
    #[serde(alias = "Folders")]
    Library,
    Presets,
    Actions,
    History,
}

pub struct Model {
    pub library: Library,
    /// The photos being shown, in order. `index` and `selection` are places in
    /// this list.
    pub photos: Vec<PhotoId>,
    pub stacks: HashMap<PhotoId, InStack>,
    /// How many there would be without the filter.
    pub unfiltered: usize,
    /// What the list was made from.
    pub query: Query,
    pub filter_on: bool,
    /// The state of the library when it was last listed.
    listed: u64,
    /// The current photo may drop out of the list if a filter says so.
    may_leave: bool,
    /// A photo that no longer passes the filter, and stays for as long as it is
    /// the current one.
    staying: Option<PhotoId>,
    pub index: usize,
    /// The photo shown before this one.
    previous: Option<PhotoId>,
    /// Which way the user last moved, for loading ahead.
    pub direction: isize,
    /// Edits that have been needed since the app started.
    pub documents: HashMap<PhotoId, Document>,
    /// Edits that cannot be read, and why.
    pub locked: HashMap<PhotoId, String>,
    read_edit: ReadEdit,
    /// How photos look before they are edited, by camera and ISO.
    start_looks: RefCell<HashMap<Shot, u64>>,
    /// Always includes the current photo.
    pub selection: BTreeSet<usize>,
    log: Log,

    /// The camera's white balance, once the RAW has been decoded.
    pub as_shot: Option<WhiteBalance>,
    /// Upright size before any extra turns, once known.
    pub frame: Option<(u32, u32)>,
    /// Lens and perspective corrections, while a tool that draws on the photo
    /// is in use.
    pub warp: Option<Warp>,
    /// Whether the photo is black and white, also because of its profile.
    pub is_grey: bool,
    /// The lens recognised from the photo.
    pub found_lens: Option<String>,
    /// Whether the photo holds what the sensor saw, noise and all.
    pub is_raw: bool,
    pub ai: Ai,

    grabbed: Option<Grabbed>,
    pub selected: Option<Row>,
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
    pub brush: Brush,
    pub healing: Healing,
    /// How masks are shown on the photo.
    pub overlay: Overlay,
    /// Leave handles and outlines out.
    pub hide_marks: bool,
    /// How hard a pen presses, from 0 to 1. A mouse always presses fully.
    pub pressure: f32,
    /// The space bar is held to move the photo, and whether it has been used.
    space: Option<bool>,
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
    given: Option<Given>,
    /// The last time that several photos were selected: their places, and which they
    /// are.
    many: (BTreeSet<usize>, Vec<PhotoId>),
    pub browse: Option<Browse>,
    copied: Option<Patch>,
    pub copy_groups: Vec<Group>,
    /// The same for Sync, which is often about less.
    pub sync_groups: Vec<Group>,
    pub auto_sync: bool,
    /// Changes to many photos, done a few at a time.
    pending: VecDeque<(PhotoId, u64, Change)>,
    /// Those of them whose edits cannot be read.
    unread: Vec<PhotoId>,
    /// The number of the last batch.
    batches: u64,
    /// The batch that is about one photo by itself, if the last one was.
    by_itself: Option<u64>,
    /// Batches that were undone, so that nothing more comes of them.
    pub taken_back: Vec<u64>,
    /// For each batch that is still being worked out: photos that were changed
    /// after it was asked for, with the settings from before that.
    changed_since: BTreeMap<u64, library::Since>,
    last_action: Option<Last>,
    pub workflows: WorkflowList,
    pub workflow_form: WorkflowForm,
    pub noise: Noise,
    /// Remove noise right away rather than when a photo is opened.
    pub noise_now: bool,
    /// The usual choice of which photos, while another is on show.
    noise_from: Option<u32>,
    /// How long that takes for one photo, in seconds.
    pub noise_seconds: f32,
    /// The list of activities is open.
    pub show_activity: bool,

    /// Move on after rating or flagging a photo.
    pub auto_advance: bool,
    /// The survey has chosen its photos itself, as only one was selected.
    survey_chose: bool,
    /// Number keys change sliders while they are held.
    pub speed_edit: bool,
    speed: Option<Speed>,
    /// When a slider was last changed by scrolling.
    glide: Option<Instant>,
    /// Put the selected photos into a new collection.
    pub collect_selected: bool,
    /// The rules being written for a smart collection.
    pub rules: Rules,
    pub rules_name: String,
    /// The name and the rules when the form was opened.
    rules_were: (String, Rules),
    pub keyword_search: String,
    /// The last one used comes first.
    pub recent_keywords: Vec<KeywordId>,
    pub draft: Option<Draft>,
    /// Folders whose contents are listed on the left, and sets that are closed.
    pub open_folders: BTreeSet<PathBuf>,
    pub closed_sets: BTreeSet<CollectionId>,
    /// Parts of the details panel that are closed, by number.
    pub closed_details: BTreeSet<usize>,
    /// Folders that are not there, perhaps on a drive that is not connected.
    pub missing_folders: Vec<PathBuf>,
    /// Goes up when the list on the left has to be made again.
    pub shelf: u64,

    pub dialog: Option<Dialog>,
    pub chosen_groups: Vec<Group>,
    pub adapt_to_iso: bool,
    pub palette: Palette,
    pub shortcuts: ShortcutEditor,
    pub keymap: Keymap,

    pub left_tab: LeftTab,
    pub left_panel: bool,
    /// The window is so small that the photos need the room of the panel on the left.
    is_narrow: bool,
    /// So it is hidden until there is room again, or somebody asks for it.
    makes_room: bool,
    pub right_panel: bool,
    /// The bars along the top and bottom.
    pub bars: bool,
    pub light_theme: bool,
    /// It is light or dark whenever the system is.
    pub follows_system: bool,
    /// Whether there is a second window, with only the photo.
    pub second_window: bool,

    pub screen: Screen,
    pub scroll: f32,
    arrangement: Arrangement,
    /// The photo under the pointer.
    pub hover: Option<usize>,
    /// Going up or down the rows: the photo it led to, and where across.
    climbing: Option<(usize, f32)>,
    /// The menu that is open, if there is one.
    pub menu: Option<Menu>,
    carry: Carry,
    /// How far the small pictures were moved away from the current one.
    strip_scroll: f32,
    /// The search field should get the keyboard.
    pub wants_search: bool,
    /// The width of thumbnails in the grid, in interface units.
    pub thumb_size: f32,
    /// Show stars, flags and labels around thumbnails.
    pub thumb_marks: bool,
    pub filter_bar: bool,
    /// Lists of cameras, dates and so on under the filter bar.
    pub filter_columns: bool,
    pub filmstrip: bool,
    /// What the photo is and how it was taken, on top of it.
    pub show_info: bool,
    /// How long things take, for those who want to know.
    pub show_timings: bool,
    /// Show a colour chart instead of photos.
    pub chart: bool,

    /// What is in the export form.
    pub export: ExportOptions,
    /// Goes up when something other than the form has changed that.
    pub export_form: u64,
    /// Which photos the export dialog is about.
    pub export_scope: ExportScope,
    /// Exporting and removing noise leave out rejected photos, if there are others.
    pub skip_rejected: bool,
    pub exports: ExportList,
    /// What the export dialog found to be out of date.
    pub old_files: Vec<OldFiles>,
    /// Files that are being made again, and how the photo of each looked when that began.
    pub updating: HashMap<Box<str>, u64>,
    pub proof: ProofView,
    pub proofing: bool,
    /// How much brighter than white the photo may be drawn, in stops.
    pub headroom: f32,
    pub without_hdr: bool,
    /// The app that "Edit in Another App" opens.
    pub editor: Option<PathBuf>,
    pub merge: MergeOptions,
    pub merge_form: MergeForm,
    pub cull: CullOptions,
    pub cull_form: CullForm,
    pub take_over: TakeOver,
    pub import: ImportScreen,

    pub actions: Vec<Action>,
    /// Physical pixels per interface unit on the current display.
    pub scale: f32,
    /// The photo area in physical pixels.
    pub area: (f32, f32),
    /// The photo area needs drawing again.
    pub dirty: bool,
}

impl Model {
    pub fn new(
        presets: PresetLibrary,
        profiles: Arc<ProfileLibrary>,
        keymap: Keymap,
        library: Library,
        read_edit: ReadEdit,
    ) -> Self {
        Self {
            library,
            read_edit,
            photos: Vec::new(),
            stacks: HashMap::new(),
            unfiltered: 0,
            query: Query { subfolders: true, ..Query::default() },
            filter_on: true,
            listed: 0,
            may_leave: false,
            staying: None,
            locked: HashMap::new(),
            start_looks: RefCell::default(),
            log: Log::default(),
            index: 0,
            previous: None,
            direction: 1,
            documents: HashMap::new(),
            selection: [0].into(),
            as_shot: None,
            frame: None,
            warp: None,
            is_grey: false,
            found_lens: None,
            is_raw: true,
            ai: Ai::default(),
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
            brush: Brush::default(),
            healing: Healing::default(),
            overlay: Overlay::default(),
            hide_marks: false,
            pressure: 1.0,
            space: None,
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
            given: None,
            many: Default::default(),
            browse: None,
            copied: None,
            copy_groups: presets::usual_groups(),
            sync_groups: presets::usual_groups(),
            auto_sync: false,
            pending: VecDeque::new(),
            unread: Vec::new(),
            batches: 0,
            by_itself: None,
            taken_back: Vec::new(),
            changed_since: BTreeMap::new(),
            last_action: None,
            workflows: WorkflowList::default(),
            workflow_form: WorkflowForm::default(),
            noise: Noise::default(),
            noise_now: true,
            noise_from: None,
            noise_seconds: 25.0,
            show_activity: false,
            auto_advance: false,
            survey_chose: false,
            speed_edit: true,
            speed: None,
            glide: None,
            collect_selected: true,
            rules: Rules::default(),
            rules_name: String::new(),
            rules_were: Default::default(),
            keyword_search: String::new(),
            recent_keywords: Vec::new(),
            draft: None,
            open_folders: BTreeSet::new(),
            closed_sets: BTreeSet::new(),
            closed_details: BTreeSet::new(),
            missing_folders: Vec::new(),
            shelf: 0,
            dialog: None,
            chosen_groups: Vec::new(),
            adapt_to_iso: false,
            palette: Palette::default(),
            shortcuts: ShortcutEditor::default(),
            keymap,
            left_tab: LeftTab::default(),
            left_panel: true,
            is_narrow: false,
            makes_room: false,
            right_panel: true,
            bars: true,
            light_theme: false,
            follows_system: false,
            second_window: false,
            screen: Screen::default(),
            scroll: 0.0,
            arrangement: Arrangement::default(),
            hover: None,
            climbing: None,
            menu: None,
            carry: Carry::default(),
            strip_scroll: 0.0,
            wants_search: false,
            thumb_size: 170.0,
            thumb_marks: true,
            filter_bar: true,
            filter_columns: false,
            filmstrip: true,
            show_info: false,
            show_timings: false,
            chart: false,
            export: ExportOptions::default(),
            export_form: 0,
            export_scope: ExportScope::ThisPhoto,
            skip_rejected: true,
            old_files: Vec::new(),
            updating: HashMap::new(),
            exports: ExportList::default(),
            proof: ProofView::default(),
            proofing: false,
            headroom: 0.0,
            without_hdr: false,
            editor: None,
            merge: MergeOptions::default(),
            merge_form: MergeForm::default(),
            cull: CullOptions::default(),
            cull_form: CullForm::default(),
            take_over: TakeOver::default(),
            import: ImportScreen::default(),
            actions: Vec::new(),
            scale: 1.0,
            area: (1.0, 1.0),
            dirty: true,
        }
    }
}

// Photos and edits.
impl Model {
    /// Called when a different photo is about to be shown.
    pub fn show(&mut self, index: usize) {
        self.direction = if index < self.index { -1 } else { 1 };
        self.leave_photo();
        let before = self.current();
        self.strip_scroll = 0.0;
        self.index = index.min(self.photos.len().saturating_sub(1));
        if before != self.current() {
            self.previous = before;
        }
        let current = self.current();
        if self.staying.take_if(|id| Some(*id) != current).is_some() {
            // It goes with the next look at the list.
            self.listed = u64::MAX;
        }
        if !self.selection.contains(&self.index) {
            self.selection = [self.index].into();
        }
        if let Some(id) = self.current() {
            self.load_document(id);
        }
    }

    /// Called once a new photo is showing.
    pub fn shown_now(&mut self) {
        if self.screen == Screen::Grid {
            self.reveal_current();
        }
    }

    fn leave_photo(&mut self) {
        self.finish_drag();
        // Retouching goes on with the next photo.
        self.tool = match self.tool {
            Tool::Mask(_) => Tool::Mask(MaskTool::default()),
            Tool::Heal(_) => Tool::Heal(HealTool::default()),
            _ => Tool::None,
        };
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
        self.documents.get_mut(&self.current()?)
    }

    /// The current photo's edit.
    pub fn open_document(&self) -> Option<&Document> {
        self.documents.get(&self.current()?)
    }

    pub fn toggle_warning(&mut self, highlights: bool) {
        let on =
            if highlights { &mut self.warnings.highlights } else { &mut self.warnings.shadows };
        *on = !*on;
        self.dirty = true;
    }

    pub fn can_edit(&self) -> bool {
        self.open_document().is_some()
    }

    pub fn settings(&self) -> Settings {
        self.open_document().map(|d| d.history.now.clone()).unwrap_or_default()
    }

    pub fn settings_of(&self, id: PhotoId) -> Settings {
        self.documents.get(&id).map(|d| d.history.now.clone()).unwrap_or_default()
    }

    /// The photo before anything was changed.
    fn start(&self) -> Settings {
        self.open_document().map(|d| d.start.clone()).unwrap_or_default()
    }

    /// Edited photos in the order they appear.
    pub fn edited(&self) -> Vec<PhotoId> {
        self.photos.iter().copied().filter(|id| self.is_changed(*id)).collect()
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
        self.finish_pending();
        let Some(id) = self.current() else { return };
        let Some(history) = self.document().map(|d| &mut d.history) else { return };
        let before = history.steps()[history.position()].settings.clone();
        let steps = history.position();
        history.now.keep_identities(&before);
        if history.commit(label, detail, merge) {
            // A nudge that joined the step before it undoes along with that.
            if history.position() != steps {
                self.log.add(Done::Edit(id));
            }
            self.keep_from_batches(id, &before);
            self.save(id);
            self.sync_change(&before, label);
        }
    }

    /// Hands a photo's edit over to be written.
    fn save(&mut self, id: PhotoId) {
        if let Some(d) = self.documents.get(&id) {
            let look = look_of(&d.history.now, d.shot.finished);
            let edit = Edit { settings: d.history.now.clone(), snapshots: d.snapshots.clone() };
            self.library.save_edit(id, look, edit, d.history.to_record());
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
        self.mask_release();
        self.heal_release();
    }

    /// The mouse button came up, wherever it is.
    pub fn let_go(&mut self) {
        self.carry.from = None;
        if let Some(tab) = self.carry.tab.take() {
            self.left_tab = tab;
            self.dirty = true;
        }
        self.finish_drag();
        self.finish_draft();
    }

    pub fn reset(&mut self) {
        if !self.is_retouching() {
            self.tool = Tool::None;
        }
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
    pub fn say(&mut self, text: impl Into<String>) {
        self.actions.push(Action::Say { text: text.into(), offer: None });
    }
}
