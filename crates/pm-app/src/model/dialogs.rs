//! Lists that appear over the photo: finding a command, choosing a lens and
//! changing shortcuts.

use pm_edit::Slider;

use super::rows::Row;
use pm_catalog::{CollectionId, Filter, Kind, Rule, Rules, Source};

use super::{Dialog, Model, Screen, group_name};
use crate::commands::{Command, Shortcut, match_words};

/// What choosing a line in the list does.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    Command(Command),
    Row(Row),
    Preset(String),
    /// By its place in the list.
    Workflow(usize),
    /// `None` goes back to what the photo says.
    Lens(Option<String>),
    /// Stack photos taken within so many seconds.
    StackTime(i64),
    Source(Source),
    /// Photos that have these words.
    Photos(String),
}

/// What a line in a list is about, for its picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ItemKind {
    #[default]
    Command,
    /// Something to do to photos.
    Action,
    Slider,
    Preset,
    Workflow,
    Collection,
    Folder,
    Lens,
    /// To look for photos instead.
    Photos,
}

/// A line in a list to search through.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub kind: ItemKind,
    pub label: String,
    /// Where it belongs, shown on the right.
    pub hint: String,
    /// Its shortcut.
    pub keys: String,
    /// Other words to find it by.
    pub words: String,
    target: Target,
}

impl Item {
    pub fn command(&self) -> Option<Command> {
        match self.target {
            Target::Command(command) => Some(command),
            _ => None,
        }
    }

    fn new(kind: ItemKind, label: impl Into<String>, target: Target) -> Self {
        Self {
            kind,
            label: label.into(),
            hint: String::new(),
            keys: String::new(),
            words: String::new(),
            target,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Palette {
    all: Vec<Item>,
    /// Those that match what was typed, best first.
    pub found: Vec<Item>,
    /// The line that Return would use. None before anything was typed, as nobody
    /// has asked for the first of them.
    pub at: Option<usize>,
    /// Photos are being chosen rather than edited, so that sliders can wait.
    in_library: bool,
    /// What was typed can be looked for among the photos as well.
    finds_photos: bool,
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
        let score = |i: &Item| {
            // The name counts for more than the other words, but someone looking for
            // “denoise” with many photos selected wants the action, not the slider.
            let (late, for_words) = match i.kind {
                ItemKind::Slider if self.in_library => (45, 200),
                ItemKind::Preset => (30, 200),
                ItemKind::Action => (0, 30),
                _ => (0, 200),
            };
            let text = || format!("{} {}", i.label, i.words);
            let by_words = match_words(&text(), typed).map(|score| for_words + score);
            let by_name = match_words(&i.label, typed);
            Some(late + by_name.into_iter().chain(by_words).min()?)
        };
        let scored = self.all.iter().filter_map(|i| Some((score(i)?, i)));
        let mut found: Vec<_> = scored.collect();
        // Those that match equally well keep their order.
        found.sort_by_key(|(score, _)| *score);
        self.found = found.into_iter().take(MOST).map(|(_, i)| i.clone()).collect();
        let typed = typed.trim();
        if self.finds_photos && !typed.is_empty() {
            self.found.push(Item {
                hint: "All photos".into(),
                ..Item::new(
                    ItemKind::Photos,
                    format!("Find photos with “{typed}”"),
                    Target::Photos(typed.into()),
                )
            });
        }
        self.at = (!typed.is_empty() && !self.found.is_empty()).then_some(0);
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

/// What people may call a command when they look for it.
fn other_words(command: Command) -> &'static str {
    use Command as C;
    match command {
        C::RemoveNoise => "noise reduction grain ai batch",
        C::AutoTone => "enhance magic exposure automatic",
        C::MatchLight => "exposure brightness total same smart",
        C::Straighten => "horizon level rotate tilt",
        C::LensFix => "distortion chromatic aberration profile vignette",
        C::BlackAndWhite => "monochrome grey",
        C::LiftSubject => "pop person bright ai",
        C::DeepenSky => "blue clouds ai",
        C::SoftenBackground => "blur bokeh lens backdrop ai",
        C::AssistCulling => "cull select best blurry closed eyes ai",
        C::Sync | C::PasteSettings | C::PastePrevious => "batch apply edits copy",
        C::NewWorkflow => "action macro batch automation",
        C::Activity => "queue jobs progress background",
        C::Heal => "remove object spot erase",
        C::LuminanceMask => "luminance brightness",
        C::LinearMask | C::RadialMask => "graduated filter",
        C::Export => "save jpeg share",
        C::Survey | C::CompareTwo => "side by side",
        C::Filters | C::FilterBar | C::Find => "search",
        _ => "",
    }
}

/// Sizes of the interface to choose from, in percent.
pub const INTERFACE_SIZES: [u32; 6] = [90, 100, 110, 125, 140, 160];

impl Model {
    pub(super) fn open_palette(&mut self) {
        self.finish_drag();
        // Workflows are there by name.
        let is_listed = |c: &Command| *c != Command::Palette && c.workflow().is_none();
        // Things to do to photos come before the rest.
        let (actions, others): (Vec<_>, Vec<_>) =
            Command::offered().filter(is_listed).partition(|c| c.menu() == "Actions");
        let kind = |c: Command| match c.menu() {
            "Actions" => ItemKind::Action,
            _ => ItemKind::Command,
        };
        let commands = actions.into_iter().chain(others).map(|c| Item {
            hint: if c.menu() == "Actions" { "Action".into() } else { c.menu().into() },
            keys: self.keymap.first(c),
            words: other_words(c).into(),
            ..Item::new(kind(c), c.words().trim_end_matches('…'), Target::Command(c))
        });
        let workflows = self.workflows.workflows.iter().enumerate().map(|(i, flow)| Item {
            hint: "Workflow".into(),
            keys: self.workflow_keys(i),
            words: "run workflow".into(),
            ..Item::new(ItemKind::Workflow, &flow.name, Target::Workflow(i))
        });
        let sliders = Slider::ALL.iter().map(|s| Item {
            hint: "Slider".into(),
            ..Item::new(ItemKind::Slider, Row::Slider(*s).full_name(), Target::Row(Row::Slider(*s)))
        });
        let presets = self.presets.entries().iter().map(|e| Item {
            hint: format!("Preset, {}", group_name(&e.group)),
            words: "preset".into(),
            ..Item::new(ItemKind::Preset, &e.preset.name, Target::Preset(e.id()))
        });
        let collections = self.library.collections().map(|c| Item {
            hint: "Collection".into(),
            ..Item::new(ItemKind::Collection, &c.name, Target::Source(Source::Collection(c.id)))
        });
        let mut folders: Vec<_> = self.library.folders().map(|(_, path)| path).collect();
        folders.sort_unstable();
        let folders = folders.into_iter().map(|path| {
            let around = path.parent().map(crate::folders::name).unwrap_or_default();
            Item {
                hint: "Folder".into(),
                words: around,
                ..Item::new(
                    ItemKind::Folder,
                    crate::folders::name(path),
                    Target::Source(Source::Folder(path.to_owned())),
                )
            }
        });
        // What was done last is what is wanted next, as often as not.
        let last = Some(self.last_name()).filter(|name| !name.is_empty()).map(|name| Item {
            hint: "Do it again".into(),
            keys: self.keymap.first(Command::RepeatLast),
            ..Item::new(ItemKind::Action, name, Target::Command(Command::RepeatLast))
        });
        let all = last.into_iter().chain(workflows).chain(commands);
        let all = all.chain(sliders).chain(presets).chain(collections).chain(folders);
        self.palette = Palette::new(all.collect());
        self.palette.in_library = self.screen != Screen::Develop;
        self.palette.finds_photos = true;
        self.dialog = Some(Dialog::Palette);
    }

    /// `possible` are the lenses that fit the camera.
    pub fn open_lenses(&mut self, possible: Vec<String>) {
        let automatic = Item::new(ItemKind::Lens, "Automatic, from the photo", Target::Lens(None));
        let lenses = possible
            .into_iter()
            .map(|name| Item::new(ItemKind::Lens, name.clone(), Target::Lens(Some(name))));
        self.palette = Palette::new(std::iter::once(automatic).chain(lenses).collect());
        self.dialog = Some(Dialog::Palette);
    }

    pub(super) fn open_stack_times(&mut self) {
        let times = [(1, "1 second"), (3, "3 seconds"), (10, "10 seconds"), (30, "30 seconds")];
        let more = [(60, "1 minute"), (300, "5 minutes"), (3600, "1 hour")];
        let item = |(seconds, name): (i64, &str)| {
            let label = format!("Within {name} of the photo before");
            Item::new(ItemKind::Collection, label, Target::StackTime(seconds))
        };
        self.palette = Palette::new(times.into_iter().chain(more).map(item).collect());
        self.dialog = Some(Dialog::Palette);
    }

    /// Starts a smart collection, or changes the rules of one.
    pub fn edit_rules(&mut self, id: Option<CollectionId>) {
        let known = id.and_then(|id| self.library.collection(id));
        let name = known.map_or(String::new(), |c| c.name.clone());
        self.rules = match known.map(|c| &c.kind) {
            Some(Kind::Smart(rules)) => rules.clone(),
            _ => Rules { any: false, rules: vec![pm_catalog::Field::Rating.rule()] },
        };
        self.rules_were = (name.clone(), self.rules.clone());
        self.rules_name = name;
        self.dialog = Some(Dialog::Rules(id));
    }

    /// Opens the form as it was when it was closed by mistake.
    pub fn go_on_with_rules(&mut self, id: Option<CollectionId>, name: String, rules: Rules) {
        self.edit_rules(id);
        (self.rules_name, self.rules) = (name, rules);
        self.dirty = true;
    }

    /// Changes one of the rules. A different field starts afresh.
    pub fn change_rule(&mut self, at: usize, change: impl FnOnce(&mut Rule)) {
        if let Some(rule) = self.rules.rules.get_mut(at) {
            let field = rule.field;
            change(rule);
            if rule.field != field {
                *rule = rule.field.rule();
            }
        }
    }

    /// How many photos the rules find right now.
    pub fn rules_find(&self) -> usize {
        let suits = self.rules.matcher(&self.library);
        self.library.live().filter(|(p, f)| suits(p, f)).count()
    }

    pub fn palette_search(&mut self, typed: &str) {
        self.palette.search(typed);
    }

    pub fn palette_move(&mut self, by: isize) {
        let count = self.palette.found.len() as isize;
        if count > 0 {
            let to = match self.palette.at {
                Some(at) => at as isize + by,
                None if by > 0 => 0,
                None => -1,
            };
            self.palette.at = Some(to.rem_euclid(count) as usize);
        }
    }

    pub fn palette_choose(&mut self, at: usize) {
        let Some(item) = self.palette.found.get(at).cloned() else { return };
        self.dialog = None;
        match item.target {
            Target::Command(command) => {
                if !self.cull(command, false) {
                    self.run(command);
                }
            }
            Target::StackTime(seconds) => self.stack_by_time(seconds),
            Target::Source(source) => {
                self.show_screen(Screen::Grid);
                self.browse_source(source, None);
            }
            Target::Photos(text) => {
                self.show_screen(Screen::Grid);
                self.browse_source(Source::All, None);
                self.filter_bar = true;
                self.change_filter(|f| *f = Filter { text, ..Filter::default() });
            }
            Target::Row(row) => {
                self.show_screen(Screen::Develop);
                self.right_panel = true;
                self.go_to_row(row);
            }
            Target::Preset(id) => self.apply_preset(&id),
            Target::Workflow(at) => self.run_workflow(at),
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
        let suits = |c: &Command| {
            // Keys can be looked for by their signs or by their names.
            let keys: Vec<String> = self.keymap.keys(*c).iter().map(Shortcut::written).collect();
            let keys = format!("{} {}", self.keymap.text(*c), keys.join(" "));
            let text = format!("{} {} {keys}", c.label(), c.menu());
            match_words(&text, &self.shortcuts.search).is_some()
        };
        Command::offered()
            .filter(suits)
            .map(|c| (c, std::mem::replace(&mut menu, c.menu()) != c.menu()))
            .collect()
    }

    pub fn shortcut_wait(&mut self, command: Command) {
        self.shortcuts.waiting = Some(command);
        self.shortcuts.taken = None;
        self.shortcuts.message =
            format!("Press the new keys for “{}”, or Escape to leave it.", command.words());
    }

    /// Whether the next keys are meant as a shortcut.
    pub fn awaits_shortcut(&self) -> bool {
        self.shortcuts.waiting.is_some()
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
        let owner = self.keymap.find(shortcut, command.place()).filter(|c| *c != command);
        if let (Some(owner), false) = (owner, self.shortcuts.taken.as_ref() == Some(shortcut)) {
            self.shortcuts.message = format!(
                "{shortcut} is already used for “{}”. Press it again to use it for “{}” instead.",
                owner.words(),
                command.words()
            );
            self.shortcuts.taken = Some(shortcut.clone());
            return true;
        }
        self.keymap.assign(command, shortcut.clone());
        self.shortcuts.waiting = None;
        self.shortcuts.taken = None;
        self.shortcuts.message = match owner {
            Some(owner) => format!("Done. “{}” has no shortcut any more.", owner.words()),
            None => format!("Done. “{}” is now {shortcut}.", command.words()),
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

    /// Tells about several things at once. Not if something else is open, as nobody
    /// wants to lose what they are typing.
    pub fn report(&mut self, report: super::Report) -> bool {
        let is_free = self.dialog.is_none();
        if is_free {
            self.dialog = Some(Dialog::Report(report));
            self.dirty = true;
        }
        is_free
    }

    /// Selects the photos that the report is about.
    pub fn select_reported(&mut self) {
        if let Some(Dialog::Report(super::Report { photos, .. })) = self.dialog.clone() {
            self.close_dialog();
            self.select_photos(&photos);
        }
    }

    /// Does the same to those that it went wrong for.
    pub fn try_reported_again(&mut self) {
        if let Some(Dialog::Report(report)) = self.dialog.clone() {
            self.close_dialog();
            self.actions.push(super::Action::UseUp(Box::new(report.clone())));
            self.try_all_again(report.again);
        }
    }

    /// Takes back what the report says went well.
    pub fn undo_reported(&mut self) {
        if let Some(Dialog::Report(super::Report { undo: Some(batch), .. })) = self.dialog {
            self.close_dialog();
            self.undo_batch(batch);
        }
    }

    /// Whether to look for a new version now and then.
    pub fn toggle_updates(&mut self) {
        let on = self.library.setting("updates") == Some("on");
        self.library.set_setting("updates", if on { "off" } else { "on" });
    }

    /// How large the interface is, in percent.
    pub fn interface_size(&self) -> u32 {
        let kept = self.library.setting("interface_size").and_then(|v| v.parse().ok());
        kept.filter(|size| INTERFACE_SIZES.contains(size)).unwrap_or(100)
    }

    pub fn set_interface_size(&mut self, size: u32) {
        self.library.set_setting("interface_size", size.to_string());
        self.dirty = true;
    }

    /// The next larger or smaller one.
    pub fn resize_interface(&mut self, larger: bool) {
        let now = self.interface_size();
        let next = if larger {
            INTERFACE_SIZES.into_iter().find(|s| *s > now)
        } else {
            INTERFACE_SIZES.into_iter().rfind(|s| *s < now)
        };
        if let Some(next) = next {
            self.set_interface_size(next);
        }
    }

    /// Greets new users once.
    pub fn welcome(&mut self) {
        if self.library.setting("welcomed").is_none() {
            self.library.set_setting("welcomed", "yes");
            // Whoever has photos here already knows their way.
            if self.library.live().next().is_none() {
                self.dialog = Some(Dialog::Welcome);
                self.dirty = true;
            }
        }
    }

    pub fn close_dialog(&mut self) {
        let form = &self.workflow_form;
        if self.dialog == Some(Dialog::Workflow) && form.workflow != form.was {
            // A key or a click beside it is all it takes, so nothing is lost by it.
            let offer = Some(super::Offer::GoOnWithWorkflow(Box::new(form.clone())));
            let text = "The workflow was not saved".into();
            self.actions.push(super::Action::Say { text, offer });
        }
        if let Some(Dialog::Rules(id)) = self.dialog {
            let now = (self.rules_name.clone(), self.rules.clone());
            if now != self.rules_were {
                let offer = Some(super::Offer::GoOnWithRules(id, now.0, now.1));
                let text = "The smart collection was not saved".into();
                self.actions.push(super::Action::Say { text, offer });
            }
        }
        self.dialog = None;
        self.shortcuts = ShortcutEditor::default();
        self.put_off_wish();
    }
}
