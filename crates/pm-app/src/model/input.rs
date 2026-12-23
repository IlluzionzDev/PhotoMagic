//! Mouse, trackpad and keyboard.

use pm_edit::Crop;
use pm_engine::{Clipping, GridLayout, Warnings};

use super::crop::Grip;
use super::presets::Purpose;
use super::rows::Row;
use super::{Action, Compare, Dialog, ExportScope, LeftTab, Model, Tool};
use crate::commands::{Command, Shortcut};

/// The mouse pointer to show over the photo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pointer {
    #[default]
    Arrow,
    Cross,
    Hand,
    Move,
    Turn,
    Horizontal,
    Vertical,
    /// Top left to bottom right.
    Falling,
    Rising,
}

/// Modifier keys that are held down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub command: bool,
    pub shift: bool,
    pub alt: bool,
}

// The photo area.
impl Model {
    pub fn grid_layout(&self) -> GridLayout {
        GridLayout::new(self.area.0, 170.0 * self.scale, 8.0 * self.scale)
    }

    pub fn pressed(&mut self, x: f32, y: f32) {
        let at = [x * self.scale, y * self.scale];
        self.pointer = at;
        self.finish_drag();
        if self.grid_view || self.browse.is_some() {
            return;
        }
        let grip = self.grip_at(at);
        let crop = self.settings().crop.unwrap_or(Crop::FULL);
        match &mut self.tool {
            Tool::Crop(tool) => tool.drag = grip.map(|grip| (grip, crop, at)),
            Tool::PickNeutral | Tool::PickColour => {
                if let Some(at) = self.photo_at(at) {
                    let neutral = self.tool == Tool::PickNeutral;
                    self.actions.push(if neutral {
                        Action::PickNeutral(at)
                    } else {
                        Action::PickColour(at)
                    });
                    self.tool = Tool::None;
                }
            }
            Tool::Guide(_) => self.guide_press(at),
            Tool::None => self.pan = self.zoom.map(|_| (self.centre, at)),
        }
    }

    pub fn dragged(&mut self, x: f32, y: f32) {
        let at = [x * self.scale, y * self.scale];
        self.pointer = at;
        if let Tool::Crop(_) = self.tool {
            self.crop_drag(at);
        } else if let Tool::Guide(_) = self.tool {
            self.guide_drag(at);
        } else if let (Some((centre, from)), Some(placed)) = (self.pan, self.placement()) {
            let shown = [placed.canvas.width * placed.zoom, placed.canvas.height * placed.zoom];
            self.centre = std::array::from_fn(|i| centre[i] - (at[i] - from[i]) / shown[i]);
            self.keep_in_view();
            self.dirty = true;
        }
    }

    pub fn hovered(&mut self, x: f32, y: f32) {
        self.pointer = [x * self.scale, y * self.scale];
    }

    pub fn pointer_shape(&self) -> Pointer {
        if self.grid_view || self.browse.is_some() {
            return Pointer::Arrow;
        }
        let grip = match &self.tool {
            Tool::PickNeutral | Tool::PickColour | Tool::Guide(_) => return Pointer::Cross,
            Tool::None if self.zoom.is_some() => return Pointer::Hand,
            Tool::None => return Pointer::Arrow,
            Tool::Crop(tool) => tool.drag.map(|d| d.0).or_else(|| self.grip_at(self.pointer)),
        };
        match grip {
            None => Pointer::Arrow,
            Some(Grip::Move) => Pointer::Move,
            Some(Grip::Turn) => Pointer::Turn,
            Some(Grip::Handle(_, 0)) => Pointer::Horizontal,
            Some(Grip::Handle(0, _)) => Pointer::Vertical,
            Some(Grip::Handle(h, v)) if h == v => Pointer::Falling,
            Some(Grip::Handle(..)) => Pointer::Rising,
        }
    }

    /// Scrolls the grid, zooms with the command key, or pans a zoomed photo.
    pub fn scrolled(&mut self, dx: f32, dy: f32, command: bool) {
        let (dx, dy) = (dx * self.scale, dy * self.scale);
        if self.grid_view {
            let end = self.grid_layout().content_height(self.grid_count) - self.area.1;
            self.scroll = (self.scroll - dy).clamp(0.0, end.max(0.0));
            self.dirty = true;
        } else if self.browse.is_some() {
            let end = self.browse_layout().content_height(self.choices().len()) - self.area.1;
            if let Some(browse) = &mut self.browse {
                browse.scroll = (browse.scroll - dy).clamp(0.0, end.max(0.0));
            }
            self.dirty = true;
        } else if command {
            self.zoom_by((dy / self.scale / 200.0).exp());
        } else if let (Some(_), Some(placed)) = (self.zoom, self.placement())
            && !matches!(self.tool, Tool::Crop(_))
        {
            self.centre[0] -= dx / (placed.canvas.width * placed.zoom);
            self.centre[1] -= dy / (placed.canvas.height * placed.zoom);
            self.keep_in_view();
            self.dirty = true;
        }
    }

    pub fn clicked(&mut self, x: f32, y: f32) {
        let (x, y) = (x * self.scale, y * self.scale);
        if let Some(browse) = self.browse {
            let choices = self.choices();
            let hit = self.browse_layout().hit(choices.len(), x, y + browse.scroll);
            if let Some(choice) = hit.and_then(|i| choices.get(i)) {
                self.choose(choice);
            }
            return;
        }
        if !self.grid_view || self.files.is_empty() {
            return;
        }
        if let Some(cell) = self.grid_layout().hit(self.grid_count, x, y + self.scroll) {
            self.select_photo(cell % self.files.len());
        }
    }

    /// A click in the library. Shift selects everything in between, and the
    /// command key adds or removes one photo.
    fn select_photo(&mut self, index: usize) {
        if self.held.shift {
            let (from, to) = (index.min(self.index), index.max(self.index));
            self.selection = (from..=to).collect();
        } else if self.held.command {
            if !self.selection.remove(&index) {
                self.selection.insert(index);
                self.go_to(index);
            } else if index == self.index {
                match self.selection.first() {
                    Some(other) => self.go_to(*other),
                    // There is always one photo selected.
                    None => _ = self.selection.insert(index),
                }
            }
        } else {
            self.selection = [index].into();
            self.go_to(index);
        }
        self.dirty = true;
    }

    pub fn double_clicked(&mut self, x: f32, y: f32) {
        if self.grid_view {
            return self.show_grid(false);
        }
        match self.tool {
            _ if self.browse.is_some() => {}
            Tool::Crop(_) => self.toggle_crop(),
            Tool::None => self.toggle_zoom(x, y),
            _ => {}
        }
    }

    pub fn show_grid(&mut self, on: bool) {
        if self.grid_view != on {
            self.finish_drag();
            self.end_preview();
            self.tool = Tool::None;
            self.browse = None;
            self.grid_view = on;
            self.actions.push(Action::ViewChanged);
            if on {
                self.reveal_current();
            }
        }
        self.dirty = true;
    }

    /// Scrolls the grid just enough to show the current photo.
    pub(super) fn reveal_current(&mut self) {
        let layout = self.grid_layout();
        let (top, bottom) = layout.row_span(self.index);
        if top < self.scroll {
            self.scroll = top;
        } else if bottom > self.scroll + self.area.1 {
            self.scroll = bottom - self.area.1;
        }
        self.dirty = true;
    }

    fn go_to(&mut self, index: usize) {
        if index < self.files.len() && index != self.index {
            self.actions.push(Action::Show(index));
        }
    }

    pub fn step(&mut self, by: isize) {
        // With several photos selected, move among those.
        let next = if self.selection.len() > 1 && !self.grid_view {
            let mut others = self.selection.iter().copied();
            if by < 0 {
                others.rfind(|i| *i < self.index)
            } else {
                others.find(|i| *i > self.index)
            }
        } else {
            self.index.checked_add_signed(by).filter(|i| *i < self.files.len())
        };
        if let Some(next) = next {
            if self.grid_view {
                self.selection = [next].into();
            }
            self.go_to(next);
        }
    }

    /// Clipping to mark on the photo. Holding Alt while dragging shows only the
    /// kind that the slider affects.
    pub fn warnings(&self) -> Warnings {
        if self.grid_view || self.browse.is_some() {
            return Warnings::default();
        }
        use pm_edit::Slider as S;
        let only = match self.grabbed.as_ref().filter(|_| self.held.alt).map(|g| g.row) {
            Some(Row::Slider(S::Exposure | S::Whites | S::Highlights)) => {
                Some(Clipping::Highlights)
            }
            Some(Row::Slider(S::Blacks | S::Shadows)) => Some(Clipping::Shadows),
            _ => None,
        };
        Warnings { only, ..self.warnings }
    }

    /// Whether to show where sharpening applies instead of the photo.
    pub fn shows_sharpening(&self) -> bool {
        use pm_edit::Slider as S;
        let grabbed = self.grabbed.as_ref().map(|g| g.row);
        self.held.alt && grabbed == Some(Row::Slider(S::SharpenMasking))
    }

    pub fn hold(&mut self, held: Held) {
        self.dirty |= self.held.alt != held.alt && self.grabbed.is_some();
        self.held = held;
    }
}

// The keyboard.
impl Model {
    /// Handles a key press. Returns false if it means nothing here.
    pub fn key(&mut self, pressed: &Shortcut) -> bool {
        if self.shortcut_pressed(pressed) {
            return true;
        }
        let command = self.keymap.find(pressed);
        let key = pressed.key.as_str();
        let plain = !(pressed.command || pressed.alt || pressed.shift);
        if self.dialog.is_some() {
            let palette = self.dialog == Some(Dialog::Palette);
            match key {
                "escape" => self.close_dialog(),
                "up" if palette => self.palette_move(-1),
                "down" if palette => self.palette_move(1),
                "enter" if palette => self.palette_choose(self.palette.at),
                _ => {
                    // The same shortcut closes what it opened.
                    if command.is_none() || command != self.dialog_command() {
                        return false;
                    }
                    self.close_dialog();
                }
            }
            return true;
        }
        match (key, &self.tool) {
            ("escape", _) if plain => return self.escape(),
            ("enter", Tool::Crop(_)) if plain => self.toggle_crop(),
            ("enter", Tool::Guide(_)) if plain => self.toggle_tool(Tool::Guide(None)),
            ("enter", _) if plain && self.grid_view => self.show_grid(false),
            ("x", Tool::Crop(_)) if plain => self.swap_ratio(),
            _ => return command.is_some_and(|command| self.run(command)),
        }
        true
    }

    /// Steps back out of whatever is going on, one thing at a time.
    fn escape(&mut self) -> bool {
        if self.preview.is_some() {
            self.end_preview();
        } else if let Tool::Crop(_) = self.tool {
            self.cancel_crop();
        } else if self.tool != Tool::None {
            self.finish_drag();
            self.tool = Tool::None;
        } else if self.browse.is_some() {
            self.browse = None;
        } else if self.compare != Compare::Nothing {
            self.toggle_compare(self.compare);
        } else {
            return false;
        }
        self.dirty = true;
        true
    }

    /// The command that opened the dialog, if it has one.
    fn dialog_command(&self) -> Option<Command> {
        Some(match self.dialog.as_ref()? {
            Dialog::Palette => Command::Palette,
            Dialog::Shortcuts => Command::Shortcuts,
            Dialog::Export => Command::Export,
            _ => return None,
        })
    }

    /// A button or menu, which also work while a dialog is open.
    pub fn choose_command(&mut self, command: Command) {
        let own = self.dialog_command();
        self.close_dialog();
        if own != Some(command) {
            self.run(command);
        }
    }

    /// Does what a command says. Returns false if it means nothing right now.
    pub fn run(&mut self, command: Command) -> bool {
        use Command as C;
        let develop = !self.grid_view;
        let still = develop && self.browse.is_none() && !matches!(self.tool, Tool::Crop(_));
        match command {
            C::OpenFolder => self.actions.push(Action::ChooseFolder),
            C::ImportPresets => self.actions.push(Action::ChooseImports),
            C::Export if self.can_edit() => self.dialog = Some(Dialog::Export),
            C::ExportAgain => self.actions.push(Action::Export(ExportScope::ThisPhoto)),

            C::Undo => self.undo(),
            C::Redo => self.redo(),
            C::CopySettings => self.ask_groups(Purpose::Copy),
            C::PasteSettings => self.paste(),
            C::PastePrevious => self.paste_previous(),
            C::Sync => self.ask_groups(Purpose::Sync),
            C::AutoSync => {
                self.auto_sync = !self.auto_sync;
                self.say(match (self.auto_sync, self.selection.len() > 1) {
                    (false, _) => "Auto Sync is off",
                    (true, true) => "Auto Sync is on: changes go to every selected photo",
                    (true, false) => {
                        "Auto Sync is on. Select several photos in the library to use it"
                    }
                });
            }
            C::SelectAll => {
                self.selection = (0..self.files.len()).collect();
                self.dirty = true;
            }
            C::SelectNone => {
                self.selection = [self.index].into();
                self.dirty = true;
            }
            C::Palette => self.open_palette(),
            C::Shortcuts => self.dialog = Some(Dialog::Shortcuts),

            C::PreviousPhoto => self.step(-1),
            C::NextPhoto => self.step(1),
            C::Crop => self.toggle_crop(),
            C::PickWhite if develop => self.toggle_tool(Tool::PickNeutral),
            C::PickColour if develop => self.toggle_tool(Tool::PickColour),
            C::GuidedUpright if develop => self.toggle_tool(Tool::Guide(None)),
            C::AutoTone if develop && self.can_edit() => {
                self.finish_drag();
                self.actions.push(Action::AutoTone);
            }
            C::BlackAndWhite if develop => self.toggle_monochrome(),
            C::RotateLeft => self.turn(3),
            C::RotateRight => self.turn(1),
            C::Reset => self.reset(),

            C::NewPreset => self.ask_groups(Purpose::NewPreset),
            C::NewSnapshot => self.add_snapshot(),
            C::BrowsePresets => self.toggle_browse(false),
            C::BrowseProfiles => self.toggle_browse(true),

            C::Library => self.show_grid(true),
            C::Develop => {
                self.browse = None;
                self.show_grid(false);
            }
            C::Before => self.toggle_compare(Compare::Before),
            C::SideBySide => self.toggle_compare(Compare::SideBySide),
            C::Reference => self.toggle_reference(),
            C::Clipping => {
                let on = !(self.warnings.highlights || self.warnings.shadows);
                self.warnings = Warnings { highlights: on, shadows: on, only: None };
                self.dirty = true;
            }
            C::Zoom if still => self.toggle_zoom_at_pointer(),
            C::ZoomIn if still => self.zoom_step(true),
            C::ZoomOut if still => self.zoom_step(false),
            C::ZoomFit if still => self.zoom_to(None, [0.0, 0.0]),
            C::FullScreen => self.actions.push(Action::FullScreen),
            C::SidePanels => self.side_panels = !self.side_panels,
            C::AllPanels => {
                self.bars = !self.bars;
                self.side_panels = self.bars;
            }
            C::FolderPanel => self.show_left(LeftTab::Folders),
            C::PresetPanel => self.show_left(LeftTab::Presets),
            C::HistoryPanel => self.show_left(LeftTab::History),
            C::Theme => self.light_theme = !self.light_theme,

            C::NextSlider if develop => self.select_row(1),
            C::PreviousSlider if develop => self.select_row(-1),
            C::Increase | C::IncreaseMore | C::Decrease | C::DecreaseMore => {
                let up = matches!(command, C::Increase | C::IncreaseMore);
                if develop {
                    let coarse = matches!(command, C::IncreaseMore | C::DecreaseMore);
                    self.step_selected(if up { 1.0 } else { -1.0 }, coarse);
                } else {
                    let columns = self.grid_layout().columns as isize;
                    self.step(if up { -columns } else { columns });
                }
            }
            C::ResetSlider if develop => {
                if let Some(row) = self.selected {
                    self.row_reset(row.id());
                }
            }
            _ => match command.favourite() {
                Some(number) => self.apply_favourite(number),
                None => return false,
            },
        }
        true
    }

    fn show_left(&mut self, tab: LeftTab) {
        self.left_tab = tab;
        self.side_panels = true;
        self.bars = true;
    }
}
