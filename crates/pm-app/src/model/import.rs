//! Choosing which photos to bring into the library, and what happens to them on
//! the way.

use std::collections::BTreeSet;
use std::path::PathBuf;

use pm_catalog::{Handling, ImportPlan};

use super::ai::Then;
use super::{Action, Model, Screen};
use crate::commands::Command;

/// A photo that could be imported.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub path: PathBuf,
    /// Already in the library, here or somewhere else.
    pub known: bool,
    /// Width over height once upright. Known from the start, so that nothing moves
    /// about while the pictures arrive.
    pub shape: f32,
}

#[derive(Debug, Default)]
pub struct ImportScreen {
    /// What was chosen, without any files.
    pub plan: ImportPlan,
    /// Still looking through the folder.
    pub looking: bool,
    pub found: Vec<Candidate>,
    /// Pictures and videos that cannot be used.
    pub others: usize,
    /// JPEGs beside RAW files, which are the same photos.
    pub paired: usize,
    pub ticked: BTreeSet<usize>,
    pub scroll: f32,
    /// Goes up with every search, to tell its pictures from earlier ones.
    pub round: i64,
    /// The one that was last clicked or gone to with the keyboard. A click with
    /// Shift starts from there.
    pub at: Option<usize>,
    /// Whether that one is shown by itself, as large as there is room.
    pub large: bool,
}

/// A quick way to choose photos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ticks {
    /// Those that are not in the library yet.
    New,
    All,
    None,
}

impl ImportScreen {
    fn those(&self, which: Ticks) -> BTreeSet<usize> {
        let is_wanted = |i: &usize| match which {
            Ticks::New => !self.found[*i].known,
            Ticks::All => true,
            Ticks::None => false,
        };
        (0..self.found.len()).filter(is_wanted).collect()
    }

    /// The one that a picture was made for, if it still is there.
    fn with_key(&self, key: i64) -> Option<&Candidate> {
        let index = key.checked_neg()? - self.round * 1_000_000 - 1;
        self.found.get(usize::try_from(index).ok()?)
    }

    /// The shape of the one that a picture was made for.
    pub(super) fn shape(&self, key: i64) -> Option<f32> {
        self.with_key(key).map(|c| c.shape)
    }

    /// Which of these is how it is now, if any.
    pub fn ticks(&self) -> Option<Ticks> {
        let all = [Ticks::New, Ticks::All, Ticks::None];
        all.into_iter().find(|which| self.those(*which) == self.ticked)
    }

    /// The one that is shown by itself, if any is.
    pub fn alone(&self) -> Option<usize> {
        self.at.filter(|at| self.large && *at < self.found.len())
    }

    /// Pictures of these photos are told apart by numbers below zero.
    pub fn key(&self, index: usize) -> i64 {
        -(self.round * 1_000_000 + index as i64 + 1)
    }
}

/// What to ask a folder for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportFolder {
    /// Any folder, even if there are memory cards.
    From,
    Into,
    Backup,
}

impl Model {
    pub(super) fn open_import(&mut self) {
        self.show_screen(Screen::Import);
        if self.import.plan.from.is_none() || self.import.found.is_empty() {
            self.actions.push(Action::FindCard);
        }
    }

    pub(super) fn leave_import(&mut self) {
        self.show_screen(Screen::Grid);
    }

    /// Starts looking for photos in a folder.
    pub fn look_in(&mut self, folder: PathBuf) {
        self.show_screen(Screen::Import);
        let import = &mut self.import;
        import.round += 1;
        (import.looking, import.scroll) = (true, 0.0);
        (import.others, import.paired) = (0, 0);
        (import.at, import.large) = (None, false);
        import.found.clear();
        import.ticked.clear();
        import.plan.from = Some(folder.clone());
        self.actions.push(Action::LookIn(folder));
        self.dirty = true;
    }

    /// The search has ended.
    pub fn import_found(&mut self, found: Vec<Candidate>, others: usize, paired: usize) {
        self.import_finds(found);
        let import = &mut self.import;
        import.looking = false;
        (import.others, import.paired) = (others, paired);
    }

    /// Some more photos. Everything new starts out ticked.
    pub fn import_finds(&mut self, found: Vec<Candidate>) {
        let import = &mut self.import;
        let from = import.found.len();
        let new = found.iter().enumerate().filter(|(_, c)| !c.known);
        import.ticked.extend(new.map(|(i, _)| from + i));
        import.found.extend(found);
        self.rearrange();
        self.dirty = true;
    }

    pub(super) fn import_scrolled(&mut self, dy: f32) {
        if self.import.alone().is_some() {
            return;
        }
        let end = (self.grid_rows().height() - self.area.1).max(0.0);
        self.import.scroll = (self.import.scroll - dy).clamp(0.0, end);
        self.dirty = true;
    }

    /// Ticks a photo or takes the tick away. With Shift, does the same to all of
    /// them from the last one that was clicked.
    pub(super) fn import_clicked(&mut self, x: f32, y: f32) {
        let hit = match self.import.alone() {
            Some(alone) => Some(alone),
            None => self.grid_rows().hit(x, y + self.import.scroll),
        };
        let Some(index) = hit else { return };
        let import = &mut self.import;
        let on = !import.ticked.contains(&index);
        let from = import.at.filter(|_| self.held.shift).unwrap_or(index);
        for i in from.min(index)..=from.max(index) {
            if on {
                import.ticked.insert(i);
            } else {
                import.ticked.remove(&i);
            }
        }
        import.at = Some(index);
        self.dirty = true;
    }

    /// Shows one of the photos by itself, or all of them again. The two clicks of
    /// a double click have ticked it and taken the tick away, or the other way
    /// round, so it is as it was.
    pub(super) fn import_enlarged(&mut self, large: bool) {
        let import = &mut self.import;
        if import.found.is_empty() {
            return;
        }
        import.at = import.at.or(Some(0));
        import.large = large;
        self.import_reveal();
        self.actions.push(Action::ViewChanged);
        self.dirty = true;
    }

    fn import_reveal(&mut self) {
        let Some(at) = self.import.at.filter(|at| *at < self.import.found.len()) else { return };
        let rows = self.grid_rows();
        let (top, bottom) = rows.row_span(at);
        let end = (rows.height() - self.area.1).max(0.0);
        let scroll = self.import.scroll.min(top).max(bottom - self.area.1);
        self.import.scroll = scroll.clamp(0.0, end);
    }

    fn import_go(&mut self, to: Option<usize>) {
        if let Some(to) = to.filter(|to| *to < self.import.found.len()) {
            self.import.at = Some(to);
            self.import_reveal();
            self.dirty = true;
        }
    }

    /// The keys that pick and reject photos tick them here. False if the command
    /// means nothing here.
    pub(super) fn import_marked(&mut self, command: Command, advance: bool) -> bool {
        let on = match command {
            Command::Pick => true,
            Command::Reject | Command::Unflag => false,
            _ => return false,
        };
        let Some(at) = self.import.at else { return true };
        if on {
            self.import.ticked.insert(at);
        } else {
            self.import.ticked.remove(&at);
        }
        self.dirty = true;
        if advance || self.auto_advance {
            self.import_go(Some(at + 1));
        }
        true
    }

    /// What moves about in the library does the same here, with the photos that
    /// could be imported. False if the command is something else.
    pub(super) fn import_command(&mut self, command: Command) -> bool {
        use Command as C;
        let (at, large) = (self.import.at, self.import.alone().is_some());
        let last = self.import.found.len().checked_sub(1);
        // The first key only shows where it starts from.
        let next = |by: isize| at.map_or(Some(0), |at| at.checked_add_signed(by));
        match command {
            C::PreviousPhoto => self.import_go(next(-1)),
            C::NextPhoto => self.import_go(next(1)),
            C::FirstPhoto => self.import_go(Some(0)),
            C::LastPhoto => self.import_go(last),
            C::Increase | C::Decrease | C::PageUp | C::PageDown if !large => {
                let down = matches!(command, C::Decrease | C::PageDown);
                let page = matches!(command, C::PageUp | C::PageDown);
                let to = match at {
                    Some(at) => self.row_beyond(at, down, page),
                    None => Some(0),
                };
                self.import_go(to);
            }
            C::Loupe => self.import_enlarged(true),
            C::Zoom => self.import_enlarged(!large),
            C::Library if large => self.import_enlarged(false),
            C::SelectAll => self.tick(Ticks::All),
            C::SelectNone => self.tick(Ticks::None),
            C::LargerThumbnails if !large => self.resize_thumbs(1.15),
            C::SmallerThumbnails if !large => self.resize_thumbs(1.0 / 1.15),
            _ => return false,
        }
        true
    }

    pub fn tick(&mut self, which: Ticks) {
        self.import.ticked = self.import.those(which);
        self.dirty = true;
    }

    /// Why the import cannot start yet, or nothing.
    pub fn import_problem(&self) -> &'static str {
        let import = &self.import;
        if import.looking {
            "Looking for photos…"
        } else if import.found.is_empty() {
            "Choose a folder or a memory card"
        } else if import.ticked.is_empty() {
            "Click the photos to import"
        } else if import.plan.wants_job() && import.plan.job.trim().is_empty() {
            "Type a name for the job"
        } else {
            ""
        }
    }

    /// The photos go somewhere, and nobody has said where.
    fn needs_place(&self) -> bool {
        let plan = &self.import.plan;
        plan.handling != Handling::Add && plan.into.as_os_str().is_empty()
    }

    /// Starts the import once everything that comes after it can be done as well, as
    /// nobody may be there any more by then.
    pub fn confirm_import(&mut self) {
        let problem = self.import_problem();
        if !problem.is_empty() {
            return self.say(problem);
        }
        if self.needs_place() {
            // Goes on from here once there is one.
            return self.actions.push(Action::PlaceForImport);
        }
        if let Some(name) = self.import.plan.workflow.clone() {
            match self.missing_for(&name) {
                Err(problem) => {
                    let text = format!("“{name}” cannot be run after the import. {problem}");
                    return self.actions.push(Action::Warn(text));
                }
                Ok(Some(skill)) => {
                    self.has_or_ask(skill, Then::Import);
                    return;
                }
                Ok(None) => {}
            }
        }
        if let Some(id) = &self.import.plan.preset
            && self.presets.find(id).is_none()
        {
            return self.say("The preset for the import is not there any more. Choose another.");
        }
        self.start_import();
    }

    /// Without looking at what comes after it.
    pub fn start_import(&mut self) {
        let name = self.import.plan.workflow.clone();
        if name.is_some_and(|name| self.wants_folder(&name)) {
            // The rest is done once there is one.
            return self.actions.push(Action::FolderForImport);
        }
        let import = &mut self.import;
        let mut plan = import.plan.clone();
        plan.files = import.ticked.iter().map(|i| import.found[*i].path.clone()).collect();
        // Photos that are ticked in spite of being known are wanted twice.
        plan.skip_known = !import.ticked.iter().any(|i| import.found[*i].known);
        plan.first = 1;
        import.found.clear();
        import.ticked.clear();
        self.actions.push(Action::StartImport(Box::new(plan)));
        self.show_screen(Screen::Grid);
    }
}
