//! The menu that opens at the pointer: for photos, folders, collections, presets,
//! workflows and the zoom.

use std::path::PathBuf;

use pm_catalog::{CollectionId, Compare as Stars, ExportState, QUICK, Source};

use super::{Action, Dialog, Model, RowKind, Screen, SourceRow, StepKind, Tool};
use crate::commands::Command;
use crate::flow::count;

/// Whether files were made of a photo. The first is also true if it has changed since.
const EXPORTED: [(&str, ExportState); 3] = [
    ("Exported", ExportState::Done),
    ("Not exported", ExportState::Never),
    ("Changed since export", ExportState::Outdated),
];
/// What a look at a photo can find wrong with it. The last is either of them.
const FLAWS: [&str; 3] = ["Out of focus", "Eyes closed", "Any flaw"];

/// What choosing a line does.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Run(Command),
    Zoom(Option<f32>),
    ShowFolder(PathBuf),
    FindFolder(PathBuf),
    RemoveFolder(PathBuf),
    Collect(CollectionId),
    /// Where the shortcut for collecting puts photos.
    Target(CollectionId),
    Rules(CollectionId),
    Rename(CollectionId),
    Empty(CollectionId),
    RemoveCollection(CollectionId),
    /// For new photos.
    StartWith(String),
    UpdatePreset(String),
    RenamePreset(String),
    RemovePreset(String),
    /// Workflows go by their place in the list.
    RunWorkflow(usize),
    EditWorkflow(usize),
    CopyWorkflow(usize),
    MoveWorkflow(usize, bool),
    RemoveWorkflow(usize),
    UsePreset(String),
    /// A memory card, or any folder.
    ImportFrom(Option<PathBuf>),
    /// Shows only photos with or without edits, or all of them again.
    Edited(Option<bool>),
    /// Shows only photos with at least, exactly or at most so many stars.
    Compare(Stars),
    /// Shows only photos that were exported, or not, or have changed since.
    Exported(Option<ExportState>),
    /// Takes away what an action did to the selected photos.
    TakeAway(StepKind),
    /// Shows only photos with something wrong, as in `look_for_flaws`.
    Flaws(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    /// Nothing for the name of a group, or a line between two.
    pub act: Option<Act>,
    pub usable: bool,
    pub on: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Menu {
    /// From the top left of the window, in units of the interface.
    pub at: [f32; 2],
    /// Opens above that place rather than below.
    pub upwards: bool,
    /// Stars, flags and labels come first.
    pub marks: bool,
    pub lines: Vec<Line>,
    /// The line that would be used.
    pub chosen: Option<usize>,
}

impl Menu {
    fn new(at: [f32; 2]) -> Self {
        Self { at, ..Self::default() }
    }

    fn add(&mut self, text: impl Into<String>, act: Act) -> &mut Line {
        self.lines.push(Line { text: text.into(), act: Some(act), usable: true, on: false });
        self.lines.last_mut().expect("just added")
    }

    fn command(&mut self, command: Command, usable: bool) {
        self.add(command.words(), Act::Run(command)).usable = usable;
    }

    /// The name of a group.
    fn heading(&mut self, text: &str) {
        self.lines.push(Line { text: text.into(), act: None, usable: false, on: false });
    }

    /// A line between groups, unless there is one already.
    fn rule(&mut self) {
        if self.lines.last().is_some_and(|l| l.act.is_some()) {
            self.lines.push(Line { text: String::new(), act: None, usable: false, on: false });
        }
    }
}

impl Model {
    /// The other mouse button, over the photos. The photo under it becomes the
    /// current one.
    pub fn right_clicked(&mut self, x: f32, y: f32, at: [f32; 2]) {
        if self.dialog.is_some() || self.browse.is_some() || self.speed.is_some() {
            return;
        }
        if self.screen.shows_photo() {
            if self.tool != Tool::None || self.current().is_none() {
                return;
            }
        } else {
            let under = self.photo_under([x * self.scale, y * self.scale]);
            let Some(index) = under else { return };
            self.choose_for_menu(index);
        }
        self.open_photo_menu(at);
    }

    pub fn strip_right_clicked(&mut self, x: f32, width: f32, at: [f32; 2]) {
        if let Some(index) = self.strip_photo_at(x, width) {
            self.choose_for_menu(index);
            self.open_photo_menu(at);
        }
    }

    /// Makes a photo the current one, and leaves the selection if it is in it.
    fn choose_for_menu(&mut self, index: usize) {
        let held = std::mem::take(&mut self.held);
        self.select_photo(index);
        self.held = held;
    }

    fn open_photo_menu(&mut self, at: [f32; 2]) {
        use Command as C;
        let targets = self.targets();
        let many = targets.len() > 1;
        let raw = self.can_edit();
        let chosen = self.selection.len() > 1;
        let photo = self.current().and_then(|id| self.library.photo(id));
        let is_stacked = photo.is_some_and(|p| p.stack.is_some());

        let mut menu = Menu { marks: true, ..Menu::new(at) };
        if self.screen != Screen::Develop {
            menu.command(C::Develop, true);
        }
        if self.screen != Screen::Grid {
            menu.command(C::Library, true);
        }
        if chosen && self.screen != Screen::Survey {
            menu.command(C::Survey, true);
        }
        menu.rule();
        menu.command(C::AutoTone, raw);
        if many {
            menu.command(C::MatchLight, raw);
        }
        menu.command(C::RemoveNoise, raw);
        menu.command(C::Reset, raw && targets.iter().any(|id| self.is_edited(*id)));
        menu.rule();
        menu.command(C::CopyNow, raw);
        menu.command(C::PasteSettings, raw && self.has_copied());
        if chosen {
            menu.command(C::Sync, raw);
        }
        menu.rule();
        let target = self.target_collection();
        menu.add(self.collect_words(target), Act::Run(C::Collect));
        menu.command(C::Keywords, true);
        menu.command(C::VirtualCopy, true);
        if many {
            menu.command(C::Stack, true);
        }
        if is_stacked {
            if self.screen == Screen::Grid {
                menu.command(C::ToggleStack, true);
            }
            menu.command(C::Unstack, true);
        }
        menu.rule();
        menu.command(C::ShowInFolder, true);
        menu.command(C::EditIn, raw);
        menu.add(
            if many {
                let photos = self.without_rejected(targets.clone()).len();
                format!("Export {}…", count(photos, "photo"))
            } else {
                "Export…".into()
            },
            Act::Run(C::Export),
        )
        .usable = raw;
        menu.rule();
        menu.add(self.removal_words(), Act::Run(C::RemovePhotos));
        self.menu = Some(menu);
        self.dirty = true;
    }

    /// What collecting the photos would do to them.
    fn collect_words(&self, target: CollectionId) -> String {
        let targets = self.targets();
        let name = self.library.collection(target).map(|c| c.name.as_str()).unwrap_or_default();
        let all = !targets.is_empty() && targets.iter().all(|id| self.library.is_in(target, *id));
        format!("{} “{name}”", if all { "Take out of" } else { "Add to" })
    }

    fn removal_words(&self) -> &'static str {
        if self.takes_photos(&self.query.source) {
            "Take out of this collection"
        } else {
            "Remove from the library"
        }
    }

    /// For a folder or a collection.
    pub fn open_source_menu(&mut self, row: &SourceRow, at: [f32; 2]) {
        let mut menu = Menu::new(at);
        match &row.source {
            Some(Source::Folder(path)) => {
                menu.add("Show in file browser", Act::ShowFolder(path.clone())).usable =
                    !row.missing;
                menu.add("Find where it went…", Act::FindFolder(path.clone())).usable = row.missing;
                menu.rule();
                menu.add("Remove from the library", Act::RemoveFolder(path.clone()));
            }
            Some(Source::Collection(id)) => {
                let id = *id;
                if self.takes_photos(&Source::Collection(id)) {
                    let photos = self.targets().len();
                    let line = menu.add(format!("Add {}", self.whole_scope()), Act::Collect(id));
                    line.usable = photos > 0 && self.query.source != Source::Collection(id);
                    menu.add("Use for the shortcut (B)", Act::Target(id)).on = row.target;
                    menu.rule();
                }
                if row.kind == RowKind::Smart {
                    menu.add("Change rules…", Act::Rules(id));
                }
                if id == QUICK {
                    menu.add("Empty it", Act::Empty(id)).usable = row.count > 0;
                } else {
                    menu.add("Rename…", Act::Rename(id));
                    menu.add("Delete", Act::RemoveCollection(id));
                }
            }
            _ => return,
        }
        self.menu = Some(menu);
    }

    /// How the stars to filter by are meant.
    pub fn open_compare_menu(&mut self, at: [f32; 2]) {
        let mut menu = Menu::new(at);
        for (name, which) in
            [("At least", Stars::AtLeast), ("Exactly", Stars::Exactly), ("At most", Stars::AtMost)]
        {
            menu.add(name, Act::Compare(which)).on = self.query.filter.compare == which;
        }
        self.menu = Some(menu);
        self.dirty = true;
    }

    /// What photos have to be like to be shown. Choosing a line that is on already
    /// turns it off.
    pub fn open_state_menu(&mut self, at: [f32; 2]) {
        let (edited, flaws) = (self.query.filter.edited, self.flaws_shown());
        let mut menu = Menu::new(at);
        for (name, which) in [("Edited", true), ("Not edited", false)] {
            let on = edited == Some(which);
            menu.add(name, Act::Edited((!on).then_some(which))).on = on;
        }
        menu.rule();
        for (name, which) in EXPORTED {
            let on = self.query.filter.exported == Some(which);
            menu.add(name, Act::Exported((!on).then_some(which))).on = on;
        }
        // Finding out about those takes a model.
        if flaws > 0 || self.ai.has(pm_ai::Skill::Cull) {
            menu.rule();
            for (i, name) in FLAWS.into_iter().enumerate() {
                let on = flaws == i + 1;
                menu.add(name, Act::Flaws(if on { 0 } else { i + 1 })).on = on;
            }
        }
        self.menu = Some(menu);
    }

    /// What is chosen there, in a few words.
    pub fn state_shown(&self) -> String {
        let edited = match self.query.filter.edited {
            Some(true) => Some("Edited"),
            Some(false) => Some("Not edited"),
            None => None,
        };
        let exported = self.query.filter.exported;
        let exported = EXPORTED.iter().find(|e| Some(e.1) == exported).map(|e| e.0);
        let flaw = self.flaws_shown().checked_sub(1).map(|i| FLAWS[i.min(2)]);
        let all: Vec<&str> = [edited, exported, flaw].into_iter().flatten().collect();
        match all[..] {
            [] => String::new(),
            [one] => one.into(),
            [one, ..] => format!("{one} +{}", all.len() - 1),
        }
    }

    pub(super) fn flaws_shown(&self) -> usize {
        let filter = &self.query.filter;
        usize::from(filter.soft_below.is_some()) + 2 * usize::from(filter.closed_eyes)
    }

    /// For one of the actions, by the name of its command.
    pub fn open_action_menu(&mut self, command: &str, at: [f32; 2]) {
        let Some(command) = Command::named(command) else { return };
        let Some(kind) = StepKind::ALL.into_iter().find(|k| k.command() == Some(command)) else {
            return;
        };
        let (photos, _) = self.edit_targets();
        let mut menu = Menu::new(at);
        menu.command(command, !photos.is_empty());
        if let Some((words, _)) = kind.undoing() {
            let of = match photos.len() {
                0 | 1 => String::new(),
                n => format!(" from {n} photos"),
            };
            menu.add(format!("{words}{of}"), Act::TakeAway(kind)).usable = !photos.is_empty();
        }
        self.menu = Some(menu);
    }

    /// What belongs to the app rather than to the photos.
    pub fn open_app_menu(&mut self, at: [f32; 2]) {
        use Command as C;
        const GROUPS: [&[Command]; 3] = [
            &[C::Settings, C::Shortcuts, C::Models],
            &[C::SecondWindow, C::Theme],
            &[C::Help, C::Welcome, C::LookForUpdate, C::ReportProblem, C::About],
        ];
        let mut menu = Menu::new(at);
        for group in GROUPS {
            menu.rule();
            for command in group.iter().filter(|c| Command::offered().any(|o| o == **c)) {
                let usable = self.screen != Screen::Import || command.works_while_importing();
                menu.command(*command, usable);
            }
        }
        self.menu = Some(menu);
        self.dirty = true;
    }

    /// The kinds of collections that can be made.
    pub fn open_add_menu(&mut self, at: [f32; 2]) {
        use Command as C;
        let mut menu = Menu::new(at);
        for command in [C::NewCollection, C::NewSmartCollection, C::NewCollectionSet] {
            menu.command(command, true);
        }
        self.menu = Some(menu);
        self.dirty = true;
    }

    /// What does not fit on the bar in a small window. In a tiny one that is even more.
    pub fn open_more_list(&mut self, at: [f32; 2], is_tiny: bool) {
        const MOST: usize = 5;
        let mut menu = Menu { upwards: true, ..Menu::new(at) };
        if is_tiny {
            menu.command(Command::PasteSettings, self.copied.is_some());
        }
        menu.command(Command::MatchLight, true);
        menu.rule();
        if !self.workflows.workflows.is_empty() {
            menu.heading("Workflows");
        }
        for (i, flow) in self.workflows.workflows.iter().enumerate().take(2 * MOST) {
            menu.add(&flow.name, Act::RunWorkflow(i));
        }
        menu.rule();
        menu.heading("Presets");
        for entry in self.presets.favourites().into_iter().take(MOST) {
            menu.add(&entry.preset.name, Act::UsePreset(entry.id()));
        }
        menu.add("All presets…", Act::Run(Command::PresetPanel));
        self.menu = Some(menu);
    }

    /// Where to import from. Each card goes by the name of its disk.
    pub fn open_card_menu(&mut self, cards: Vec<PathBuf>, at: [f32; 2]) {
        let mut menu = Menu::new(at);
        for card in cards {
            let name = crate::folders::name(card.parent().unwrap_or(&card));
            let on = self.import.plan.from.as_ref() == Some(&card);
            menu.add(name, Act::ImportFrom(Some(card))).on = on;
        }
        menu.rule();
        menu.add("Another folder…", Act::ImportFrom(None));
        self.menu = Some(menu);
        self.dirty = true;
    }

    /// Presets for the selected photos: the favourites, or a few to begin with.
    pub fn open_preset_list(&mut self, at: [f32; 2]) {
        const MOST: usize = 12;
        let mut menu = Menu { upwards: true, ..Menu::new(at) };
        let mut listed = self.presets.favourites();
        if listed.is_empty() {
            listed = self.presets.entries().iter().collect();
        }
        for entry in listed.into_iter().take(MOST) {
            menu.add(&entry.preset.name, Act::UsePreset(entry.id()));
        }
        menu.rule();
        menu.add("All presets…", Act::Run(Command::PresetPanel));
        self.menu = Some(menu);
    }

    /// Workflows for the selected photos.
    pub fn open_workflow_list(&mut self, at: [f32; 2]) {
        let mut menu = Menu { upwards: true, ..Menu::new(at) };
        for (i, flow) in self.workflows.workflows.iter().enumerate() {
            menu.add(&flow.name, Act::RunWorkflow(i));
        }
        menu.rule();
        menu.command(Command::NewWorkflow, true);
        self.menu = Some(menu);
    }

    /// The shortcut that does the same as a line, or nothing.
    pub fn menu_keys(&self, line: &Line) -> String {
        match &line.act {
            Some(Act::Run(command)) => self.keymap.first(*command),
            Some(Act::RunWorkflow(at)) => self.workflow_keys(*at),
            Some(Act::UsePreset(id)) => {
                let at = self.presets.favourites().iter().position(|e| e.id() == *id);
                let command = at.filter(|at| *at < 9).map(Command::for_favourite);
                command.map(|c| self.keymap.first(c)).unwrap_or_default()
            }
            _ => String::new(),
        }
    }

    pub fn open_preset_menu(&mut self, id: &str, own: bool, at: [f32; 2]) {
        let mut menu = Menu::new(at);
        menu.add("Use for new photos", Act::StartWith(id.into()));
        if own {
            menu.rule();
            menu.add("Update to match this photo", Act::UpdatePreset(id.into())).usable =
                self.can_edit();
            menu.add("Rename or move…", Act::RenamePreset(id.into()));
            menu.add("Delete", Act::RemovePreset(id.into()));
        }
        self.menu = Some(menu);
    }

    pub fn open_workflow_menu(&mut self, at: usize, place: [f32; 2]) {
        let last = self.workflows.workflows.len().saturating_sub(1);
        let mut menu = Menu::new(place);
        let any = !self.targets().is_empty();
        menu.add(format!("Run on {}", self.scope()), Act::RunWorkflow(at)).usable = any;
        menu.rule();
        menu.add("Change…", Act::EditWorkflow(at));
        menu.add("Duplicate", Act::CopyWorkflow(at));
        menu.add("Move up", Act::MoveWorkflow(at, true)).usable = at > 0;
        menu.add("Move down", Act::MoveWorkflow(at, false)).usable = at < last;
        menu.rule();
        menu.add("Delete", Act::RemoveWorkflow(at));
        self.menu = Some(menu);
    }

    /// The kinds of masks there are, for a photo that has some already.
    pub fn open_mask_menu(&mut self, at: [f32; 2]) {
        use Command as C;
        let mut menu = Menu::new(at);
        // Named like the buttons that are there without any masks.
        let found = [
            (C::SubjectMask, "Subject"),
            (C::BackgroundMask, "Background"),
            (C::SkyMask, "Sky"),
            (C::PeopleMask, "People"),
            (C::ObjectMask, "Object"),
            (C::DepthMask, "Depth range"),
        ];
        let drawn = [
            (C::BrushMask, "Brush"),
            (C::LinearMask, "Linear gradient"),
            (C::RadialMask, "Radial gradient"),
            (C::LuminanceMask, "Light range"),
            (C::ColourMask, "Colour range"),
        ];
        for (command, name) in found {
            menu.add(name, Act::Run(command));
        }
        menu.rule();
        for (command, name) in drawn {
            menu.add(name, Act::Run(command));
        }
        self.menu = Some(menu);
        self.dirty = true;
    }

    pub fn open_zoom_menu(&mut self, at: [f32; 2]) {
        let mut menu = Menu { upwards: true, ..Menu::new(at) };
        menu.add("Fit in window", Act::Zoom(None)).on = self.zoom.is_none();
        menu.rule();
        for zoom in [0.25, 0.5, 1.0, 2.0, 4.0] {
            menu.add(format!("{:.0}%", zoom * 100.0), Act::Zoom(Some(zoom))).on =
                self.zoom.is_some_and(|z| (z - zoom).abs() < 0.005);
        }
        self.menu = Some(menu);
    }

    pub fn close_menu(&mut self) {
        self.dirty |= self.menu.take().is_some();
    }

    /// The pointer or the keyboard is at a line.
    pub fn menu_point(&mut self, line: usize, on: bool) {
        let Some(menu) = &mut self.menu else { return };
        let is_there = menu.chosen == Some(line);
        if on {
            menu.chosen = menu.lines.get(line).filter(|l| l.usable).map(|_| line);
        } else if is_there {
            menu.chosen = None;
        }
    }

    /// Goes to the next line that can be used, and round again at the end.
    pub(super) fn menu_step(&mut self, by: isize) {
        let Some(menu) = &mut self.menu else { return };
        let usable: Vec<usize> =
            menu.lines.iter().enumerate().filter(|(_, l)| l.usable).map(|(i, _)| i).collect();
        if usable.is_empty() {
            return;
        }
        let count = usable.len() as isize;
        let now = menu.chosen.and_then(|c| usable.iter().position(|u| *u == c));
        let next = match now {
            Some(now) => (now as isize + by).rem_euclid(count),
            None if by > 0 => 0,
            None => count - 1,
        };
        menu.chosen = Some(usable[next as usize]);
    }

    pub fn menu_choose(&mut self, line: usize) {
        let Some(menu) = &self.menu else { return };
        let Some(Line { act: Some(act), usable: true, .. }) = menu.lines.get(line).cloned() else {
            return;
        };
        self.close_menu();
        match act {
            Act::Run(command) => self.choose_command(command),
            Act::Zoom(zoom) => self.zoom_to(zoom, self.middle()),
            Act::ShowFolder(path) => self.actions.push(Action::ShowInFolder(path)),
            Act::FindFolder(path) => self.actions.push(Action::FindFolder(path)),
            Act::RemoveFolder(path) => self.remove_folder(&path),
            Act::Collect(id) => self.collect_into(id),
            Act::Target(id) => {
                self.library.set_setting("target", id.0.to_string());
                self.shelf += 1;
                let name = self.library.collection(id).map(|c| c.name.clone());
                self.say(format!("B now adds photos to “{}”", name.unwrap_or_default()));
            }
            Act::Rules(id) => self.edit_rules(Some(id)),
            Act::Rename(id) => {
                self.dialog = Some(Dialog::Collection { id: Some(id), is_set: false });
            }
            Act::Empty(id) => self.empty_collection(id),
            Act::RemoveCollection(id) => self.remove_collection(id),
            Act::StartWith(id) => self.actions.push(Action::SetDefault(Some(id))),
            Act::UpdatePreset(id) => self.update_preset(&id),
            Act::RenamePreset(id) => self.dialog = Some(Dialog::RenamePreset(id)),
            Act::RemovePreset(id) => self.actions.push(Action::RemovePreset(id)),
            Act::RunWorkflow(at) => self.run_workflow(at),
            Act::EditWorkflow(at) => self.edit_workflow(Some(at)),
            Act::CopyWorkflow(at) => self.copy_workflow(at),
            Act::MoveWorkflow(at, up) => self.move_workflow(at, up),
            Act::RemoveWorkflow(at) => self.remove_workflow(at),
            Act::UsePreset(id) => self.apply_preset(&id),
            Act::ImportFrom(Some(folder)) => self.look_in(folder),
            Act::ImportFrom(None) => {
                self.actions.push(Action::ChooseImportFolder(super::ImportFolder::From));
            }
            Act::Edited(edited) => self.change_filter(|f| f.edited = edited),
            Act::Compare(compare) => self.change_filter(|f| f.compare = compare),
            Act::Exported(state) => {
                self.change_filter(|f| f.exported = state);
                if state == Some(ExportState::Outdated) {
                    // Files that were deleted say nothing about their photos any more.
                    self.library.look_for_old_files(&self.photos);
                    self.refresh();
                }
            }
            Act::TakeAway(kind) => self.take_away(kind),
            Act::Flaws(which) => self.look_for_flaws(which),
        }
    }

    /// Keys while a menu is open. Returns whether the menu used it. Any other
    /// shortcut closes it and does what it always does.
    pub(super) fn menu_key(&mut self, key: &str) -> bool {
        if self.menu.is_none() {
            return false;
        }
        match key {
            "up" => self.menu_step(-1),
            "down" => self.menu_step(1),
            "enter" | "space" => match self.menu.as_ref().and_then(|m| m.chosen) {
                Some(line) => self.menu_choose(line),
                None => self.close_menu(),
            },
            "escape" => self.close_menu(),
            _ => {
                self.close_menu();
                return false;
            }
        }
        self.dirty = true;
        true
    }
}
