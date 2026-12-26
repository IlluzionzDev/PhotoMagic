//! Choosing which photos to bring into the library, and what happens to them on
//! the way.

use std::collections::BTreeSet;
use std::path::PathBuf;

use pm_catalog::{Handling, ImportPlan};

use super::{Action, Model, Screen};

/// A photo that could be imported.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub path: PathBuf,
    /// Already in the library, here or somewhere else.
    pub known: bool,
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
    pub ticked: BTreeSet<usize>,
    pub scroll: f32,
    /// Goes up with every search, to tell its pictures from earlier ones.
    pub round: i64,
    /// Where a click with Shift starts from.
    last: usize,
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

    /// Which of these is how it is now, if any.
    pub fn ticks(&self) -> Option<Ticks> {
        let all = [Ticks::New, Ticks::All, Ticks::None];
        all.into_iter().find(|which| self.those(*which) == self.ticked)
    }

    /// Pictures of these photos are told apart by numbers below zero.
    pub fn key(&self, index: usize) -> i64 {
        -(self.round * 1_000_000 + index as i64 + 1)
    }
}

/// What to ask a folder for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportFolder {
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
        (import.looking, import.others, import.scroll, import.last) = (true, 0, 0.0, 0);
        import.found.clear();
        import.ticked.clear();
        import.plan.from = Some(folder.clone());
        self.actions.push(Action::LookIn(folder));
        self.dirty = true;
    }

    /// The search has ended. Everything new starts out ticked.
    pub fn import_found(&mut self, found: Vec<Candidate>, others: usize) {
        let import = &mut self.import;
        (import.looking, import.others) = (false, others);
        import.found = found;
        import.ticked = import.those(Ticks::New);
        self.rearrange();
        self.dirty = true;
    }

    pub(super) fn import_scrolled(&mut self, dy: f32) {
        let end = (self.grid_rows().height() - self.area.1).max(0.0);
        self.import.scroll = (self.import.scroll - dy).clamp(0.0, end);
        self.dirty = true;
    }

    /// Ticks a photo or takes the tick away. With Shift, does the same to all of
    /// them from the last one that was clicked.
    pub(super) fn import_clicked(&mut self, x: f32, y: f32) {
        let hit = self.grid_rows().hit(x, y + self.import.scroll);
        let Some(index) = hit else { return };
        let import = &mut self.import;
        let on = !import.ticked.contains(&index);
        let from = if self.held.shift { import.last } else { index };
        for i in from.min(index)..=from.max(index) {
            if on {
                import.ticked.insert(i);
            } else {
                import.ticked.remove(&i);
            }
        }
        import.last = index;
        self.dirty = true;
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
            "Choose a folder or a memory card."
        } else if import.ticked.is_empty() {
            "Click the photos to import."
        } else if import.plan.handling != Handling::Add && import.plan.into.as_os_str().is_empty() {
            "Choose where the photos go."
        } else {
            ""
        }
    }

    pub fn confirm_import(&mut self) {
        let problem = self.import_problem();
        if !problem.is_empty() {
            return self.say(problem);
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
