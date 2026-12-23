//! Lists that appear over the photo: finding a command, choosing a lens and
//! changing shortcuts.

use pm_edit::Slider;

use super::rows::Row;
use super::{Dialog, Model};
use crate::commands::{Command, Shortcut, match_words};

/// What choosing a line in the list does.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    Command(Command),
    Row(Row),
    Preset(String),
    /// `None` goes back to what the photo says.
    Lens(Option<String>),
}

/// A line in a list to search through.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    /// A shortcut or a kind, shown on the right.
    pub hint: String,
    target: Target,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Palette {
    all: Vec<Item>,
    /// Those that match what was typed, best first.
    pub found: Vec<Item>,
    pub at: usize,
}

/// More than anyone would read through.
const MOST: usize = 60;

impl Palette {
    fn new(all: Vec<Item>) -> Self {
        let mut palette = Self { all, ..Self::default() };
        palette.search("");
        palette
    }

    fn search(&mut self, typed: &str) {
        let scored = self.all.iter().filter_map(|i| Some((match_words(&i.label, typed)?, i)));
        let mut found: Vec<_> = scored.collect();
        // Those that match equally well keep their order.
        found.sort_by_key(|(score, _)| *score);
        self.found = found.into_iter().take(MOST).map(|(_, i)| i.clone()).collect();
        self.at = 0;
    }
}

/// Changing one shortcut.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShortcutEditor {
    pub search: String,
    /// Waiting for a key press for this command.
    pub waiting: Option<Command>,
    /// A key that is already taken, which a second press takes over.
    taken: Option<Shortcut>,
    pub message: String,
}

impl Model {
    pub(super) fn open_palette(&mut self) {
        self.finish_drag();
        let commands = Command::ALL.iter().filter(|c| **c != Command::Palette).map(|c| {
            let label = c.label().trim_end_matches('…').to_owned();
            Item { label, hint: self.keymap.text(*c), target: Target::Command(*c) }
        });
        let sliders = Slider::ALL.iter().map(|s| Item {
            label: Row::Slider(*s).full_name(),
            hint: "Slider".into(),
            target: Target::Row(Row::Slider(*s)),
        });
        let presets = self.presets.entries().iter().map(|e| Item {
            label: e.preset.name.clone(),
            hint: format!("Preset in {}", e.group),
            target: Target::Preset(e.id()),
        });
        self.palette = Palette::new(commands.chain(sliders).chain(presets).collect());
        self.dialog = Some(Dialog::Palette);
    }

    /// `possible` are the lenses that fit the camera.
    pub fn open_lenses(&mut self, possible: Vec<String>) {
        let automatic = Item {
            label: "Automatic, from the photo".into(),
            hint: String::new(),
            target: Target::Lens(None),
        };
        let lenses = possible.into_iter().map(|name| Item {
            label: name.clone(),
            hint: String::new(),
            target: Target::Lens(Some(name)),
        });
        self.palette = Palette::new(std::iter::once(automatic).chain(lenses).collect());
        self.dialog = Some(Dialog::Palette);
    }

    pub fn palette_search(&mut self, typed: &str) {
        self.palette.search(typed);
    }

    pub fn palette_move(&mut self, by: isize) {
        let count = self.palette.found.len() as isize;
        if count > 0 {
            self.palette.at = (self.palette.at as isize + by).rem_euclid(count) as usize;
        }
    }

    pub fn palette_choose(&mut self, at: usize) {
        let Some(item) = self.palette.found.get(at).cloned() else { return };
        self.dialog = None;
        match item.target {
            Target::Command(command) => {
                self.run(command);
            }
            Target::Row(row) => {
                self.show_grid(false);
                self.side_panels = true;
                self.go_to_row(row);
            }
            Target::Preset(id) => self.apply_preset(&id),
            Target::Lens(name) => {
                let detail = name.clone().unwrap_or_else(|| "automatic".into());
                self.edit("Lens", &detail, |s| {
                    s.lens = name;
                    s.lens_corrections = true;
                });
            }
        }
    }

    /// Commands for the shortcuts window, with a heading before each menu.
    pub fn shortcut_list(&self) -> Vec<(Command, bool)> {
        let mut menu = "";
        let suits = |c: &&Command| {
            let text = format!("{} {} {}", c.label(), c.menu(), self.keymap.text(**c));
            match_words(&text, &self.shortcuts.search).is_some()
        };
        Command::ALL
            .iter()
            .filter(suits)
            .map(|c| (*c, std::mem::replace(&mut menu, c.menu()) != c.menu()))
            .collect()
    }

    pub fn shortcut_wait(&mut self, command: Command) {
        self.shortcuts.waiting = Some(command);
        self.shortcuts.taken = None;
        self.shortcuts.message =
            format!("Press the new keys for “{}”, or Escape to leave it.", command.label());
    }

    /// A key press while a shortcut is being changed. Returns whether it was
    /// used for that.
    pub fn shortcut_pressed(&mut self, shortcut: &Shortcut) -> bool {
        let Some(command) = self.shortcuts.waiting else { return false };
        if matches!(shortcut.key.as_str(), "escape" | "enter") {
            self.shortcuts = ShortcutEditor {
                search: std::mem::take(&mut self.shortcuts.search),
                ..Default::default()
            };
            return true;
        }
        let owner = self.keymap.find(shortcut).filter(|c| *c != command);
        if let (Some(owner), false) = (owner, self.shortcuts.taken.as_ref() == Some(shortcut)) {
            self.shortcuts.message = format!(
                "{shortcut} is already used for “{}”. Press it again to use it for “{}” instead.",
                owner.label(),
                command.label()
            );
            self.shortcuts.taken = Some(shortcut.clone());
            return true;
        }
        self.keymap.assign(command, shortcut.clone());
        self.shortcuts.waiting = None;
        self.shortcuts.taken = None;
        self.shortcuts.message = match owner {
            Some(owner) => format!("Done. “{}” has no shortcut any more.", owner.label()),
            None => format!("Done. “{}” is now {shortcut}.", command.label()),
        };
        self.actions.push(super::Action::ShortcutsChanged);
        true
    }

    pub fn shortcut_restore(&mut self, command: Command) {
        self.keymap.restore(command);
        self.shortcuts.message.clear();
        self.actions.push(super::Action::ShortcutsChanged);
    }

    pub fn shortcut_clear(&mut self, command: Command) {
        self.keymap.clear(command);
        self.shortcuts.waiting = None;
        self.shortcuts.message.clear();
        self.actions.push(super::Action::ShortcutsChanged);
    }

    pub fn close_dialog(&mut self) {
        self.dialog = None;
        self.shortcuts = ShortcutEditor::default();
    }
}
