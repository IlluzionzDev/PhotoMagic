//! Mouse, trackpad and keyboard.

use pm_catalog::{Flag, Label};
use pm_edit::Crop;
use pm_engine::{Clipping, GridLayout, Show, Warnings};

use pm_merge::Kind;

use super::crop::Grip;
use super::masks::ShapeKind;
use super::presets::Purpose;
use super::rows::Row;
use super::{Action, Change, Compare, Dialog, ExportScope, LeftTab, Model, Screen, Step, Tool};
use crate::commands::{Command, Place, Shortcut};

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

/// Around each thumbnail and below it, in interface units, when stars and flags
/// are shown.
pub const FRAME: f32 = 5.0;
pub const FOOTER: f32 = 17.0;

/// The height of the row of small pictures, and the size of each.
pub const STRIP: f32 = 76.0;
const STRIP_CELL: (f32, f32) = (90.0, 60.0);

/// The room that the bar over the selected photos takes up.
const SELECTION_BAR: f32 = 64.0;

/// Sizes that thumbnails can have.
const THUMB_SIZES: (f32, f32) = (90.0, 420.0);

// The photo area.
impl Model {
    pub fn grid_layout(&self) -> GridLayout {
        let gap = if self.thumb_marks { 2.0 * FRAME + 5.0 } else { 7.0 };
        let mut layout =
            GridLayout::new(self.area.0, self.thumb_size * self.scale, gap * self.scale);
        layout.caption = if self.thumb_marks { FOOTER * self.scale } else { 0.0 };
        layout
    }

    pub(super) fn scroll_end(&self) -> f32 {
        // The last row can be moved out from under the bar with things to do.
        let bar = if self.has_selection_bar() { SELECTION_BAR * self.scale } else { 0.0 };
        (self.grid_layout().content_height(self.photos.len()) + bar - self.area.1).max(0.0)
    }

    /// Where the selected photos go when they are all shown at once: as large as
    /// possible. In pixels of the photo area.
    pub fn survey_rects(&self) -> Vec<(usize, [f32; 4])> {
        let shown: Vec<usize> = self.selection.iter().copied().take(super::MOST_SURVEYED).collect();
        let gap = 14.0 * self.scale;
        // The bar with the actions stays clear of them.
        let bar = if self.has_selection_bar() { SELECTION_BAR * self.scale } else { 0.0 };
        let (width, height) = (self.area.0, (self.area.1 - bar).max(1.0));
        let count = shown.len().max(1);
        let cell = |columns: usize| {
            let rows = count.div_ceil(columns);
            let across = (width - gap * (columns + 1) as f32) / columns as f32;
            let down = (height - gap * (rows + 1) as f32) / rows as f32;
            (across.min(down * 1.5).max(1.0), columns, rows)
        };
        let best = (1..=count).map(cell).max_by(|a, b| a.0.total_cmp(&b.0));
        let (w, columns, rows) = best.unwrap_or((1.0, 1, 1));
        let h = w / 1.5;
        let top = (height - rows as f32 * (h + gap) + gap) / 2.0;
        let place = |(i, index): (usize, usize)| {
            let (row, column) = (i / columns, i % columns);
            // The last row may be shorter, and is centred too.
            let in_row = (count - row * columns).min(columns) as f32;
            let left = (width - in_row * (w + gap) + gap) / 2.0;
            let x = left + column as f32 * (w + gap);
            (index, [x.round(), (top + row as f32 * (h + gap)).round(), w, h])
        };
        shown.into_iter().enumerate().map(place).collect()
    }

    /// Whether the row of small pictures is there.
    pub fn has_strip(&self) -> bool {
        self.filmstrip && self.bars && self.screen.shows_photo() && self.photos.len() > 1
    }

    /// The small pictures along the bottom, with the current one in the middle.
    /// `width` is in pixels.
    pub fn strip_rects(&self, width: f32) -> Vec<(usize, [f32; 4])> {
        let step = (STRIP_CELL.0 + 6.0) * self.scale;
        let (w, h) = (STRIP_CELL.0 * self.scale, STRIP_CELL.1 * self.scale);
        let whole = step * self.photos.len() as f32;
        let offset = if whole <= width {
            (width - whole) / 2.0
        } else {
            let wanted = width / 2.0 - (self.index as f32 + 0.5) * step;
            (wanted + self.strip_scroll).clamp(width - whole, 0.0)
        };
        let first = (-offset / step).max(0.0) as usize;
        let last = ((width - offset) / step).ceil().max(0.0) as usize;
        let y = (STRIP - STRIP_CELL.1) / 2.0 * self.scale;
        (first..last.min(self.photos.len()))
            .map(|i| (i, [(offset + i as f32 * step + 3.0 * self.scale).round(), y.round(), w, h]))
            .collect()
    }

    pub fn strip_clicked(&mut self, x: f32, width: f32) {
        let x = x * self.scale;
        let rects = self.strip_rects(width * self.scale);
        if let Some((index, _)) = rects.into_iter().find(|(_, r)| x >= r[0] && x < r[0] + r[2]) {
            self.select_photo(index);
        }
    }

    pub fn strip_scrolled(&mut self, by: f32) {
        self.strip_scroll += by * self.scale;
        self.dirty = true;
    }

    pub fn pressed(&mut self, x: f32, y: f32) {
        let at = [x * self.scale, y * self.scale];
        self.pointer = at;
        self.finish_drag();
        if self.speed_pressed(x) || !self.screen.shows_photo() || self.browse.is_some() {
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
            // It stays, as finding the right place may take a few tries.
            Tool::PickFocus => {
                if let Some(at) = self.photo_at(at) {
                    self.actions.push(Action::PickDepth(at));
                }
            }
            Tool::Guide(_) => self.guide_press(at),
            Tool::Mask(_) | Tool::Heal(_)
                if self.space.is_some() || self.compare == Compare::Before =>
            {
                self.space = self.space.map(|_| true);
                self.start_pan(at);
            }
            Tool::Mask(_) => self.mask_press(at),
            Tool::Heal(_) => self.heal_press(at),
            Tool::None => self.start_pan(at),
        }
    }

    pub(super) fn start_pan(&mut self, at: [f32; 2]) {
        self.pan = self.zoom.map(|_| (self.centre, at));
    }

    pub fn dragged(&mut self, x: f32, y: f32) {
        let at = [x * self.scale, y * self.scale];
        self.pointer = at;
        if self.speed_dragged(x) {
            return;
        }
        if let Tool::Crop(_) = self.tool {
            self.crop_drag(at);
        } else if let Tool::Guide(_) = self.tool {
            self.guide_drag(at);
        } else if self.pan.is_none() && self.is_retouching() {
            self.mask_drag(at);
            self.heal_drag(at);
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
        if !self.screen.shows_photo() || self.browse.is_some() {
            return Pointer::Arrow;
        }
        let grip = match &self.tool {
            Tool::PickNeutral | Tool::PickColour | Tool::PickFocus | Tool::Guide(_) => {
                return Pointer::Cross;
            }
            Tool::Mask(_) | Tool::Heal(_) => {
                let moves = self.pan.is_some() || self.space.is_some();
                return match (self.is_over_mark(), self.is_making()) {
                    _ if moves && self.zoom.is_some() => Pointer::Hand,
                    (true, _) => Pointer::Move,
                    (_, true) => Pointer::Cross,
                    _ if self.zoom.is_some() => Pointer::Hand,
                    _ => Pointer::Arrow,
                };
            }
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
        if self.speed_scrolled(dx, dy) {
            return;
        }
        let (dx, dy) = (dx * self.scale, dy * self.scale);
        if self.screen == Screen::Grid && command {
            self.resize_thumbs((dy / self.scale / 300.0).exp());
        } else if self.screen == Screen::Grid {
            self.scroll = (self.scroll - dy).clamp(0.0, self.scroll_end());
            self.dirty = true;
        } else if self.screen == Screen::Import {
            self.import_scrolled(dy);
        } else if self.screen == Screen::Survey {
        } else if self.browse.is_some() {
            let end = self.browse_layout().content_height(self.choices().len()) - self.area.1;
            if let Some(browse) = &mut self.browse {
                browse.scroll = (browse.scroll - dy).clamp(0.0, end.max(0.0));
            }
            self.dirty = true;
        } else if command {
            self.zoom_by((dy / self.scale / 200.0).exp());
        } else if self.held.alt && self.is_retouching() {
            self.resize_brush((dy / self.scale / 300.0).exp());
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
        if self.speed.is_some() {
            return;
        }
        let (x, y) = (x * self.scale, y * self.scale);
        if let Some(browse) = self.browse {
            let choices = self.choices();
            let hit = self.browse_layout().hit(choices.len(), x, y + browse.scroll);
            if let Some(choice) = hit.and_then(|i| choices.get(i)) {
                self.choose(choice);
            }
            return;
        }
        match self.screen {
            Screen::Grid => {
                let layout = self.grid_layout();
                let hit = layout.hit(self.photos.len(), x, y + self.scroll);
                if let Some(index) = hit {
                    let [left, top, w, h] = layout.rect(index);
                    let below = [x - left, y + self.scroll - top - h];
                    if !self.mark_clicked(index, below, w) {
                        self.select_photo(index);
                    }
                }
            }
            Screen::Survey => {
                let over = |r: &[f32; 4]| {
                    (r[0]..r[0] + r[2]).contains(&x) && (r[1]..r[1] + r[3]).contains(&y)
                };
                let hit = self.survey_rects().into_iter().find(|(_, r)| over(r));
                if let Some((index, _)) = hit {
                    if self.held.command && self.selection.len() > 2 {
                        self.select_photo(index);
                    } else {
                        self.go_to(index);
                    }
                }
            }
            Screen::Import => self.import_clicked(x, y),
            _ => {}
        }
    }

    /// Stars and flags under a thumbnail can be clicked. `at` is measured from
    /// the bottom left of the picture. The places match those in `grid.wgsl`.
    fn mark_clicked(&mut self, index: usize, at: [f32; 2], width: f32) -> bool {
        let chosen = self.selection.contains(&index);
        if !self.thumb_marks || at[1] < 2.0 * self.scale || !chosen || self.held != Held::default()
        {
            return false;
        }
        let card = width + 2.0 * FRAME * self.scale;
        let unit = self.scale * (card / (92.0 * self.scale)).clamp(0.55, 1.0);
        let x = at[0] + FRAME * self.scale - 7.0 * self.scale;
        let Some(photo) = self.photos.get(index).and_then(|id| self.library.photo(*id)) else {
            return false;
        };
        let (rating, flag) = (photo.rating, photo.flag);
        if index != self.index {
            self.index = index;
        }
        if (-6.0 * unit..13.0 * unit).contains(&x) {
            let new = if flag == Flag::Picked { Flag::None } else { Flag::Picked };
            self.flag(new, false);
            return true;
        }
        let star = ((x - 20.0 * unit) / (12.0 * unit)).round();
        if (0.0..5.0).contains(&star) {
            let stars = star as u8 + 1;
            self.rate(if stars == rating { stars - 1 } else { stars }, false);
            return true;
        }
        false
    }

    /// The size of thumbnails from 0 to 1. Each step feels equally large.
    pub fn thumb_share(&self) -> f32 {
        let (small, large) = THUMB_SIZES;
        (self.thumb_size / small).ln() / (large / small).ln()
    }

    pub fn set_thumb_share(&mut self, share: f32) {
        let (small, large) = THUMB_SIZES;
        let wanted = small * (large / small).powf(share.clamp(0.0, 1.0));
        self.resize_thumbs(wanted / self.thumb_size);
    }

    /// Whether a click adds to what is chosen instead of replacing it.
    pub fn is_adding(&self) -> bool {
        self.held.command || self.held.shift
    }

    /// Where the photo on screen is among the others, or how many there are.
    pub fn place_text(&self) -> String {
        let (shown, chosen) = (self.photos.len(), self.selection.len());
        if self.screen == Screen::Import || shown == 0 {
            return String::new();
        }
        if self.screen.shows_photo() {
            return format!("{} of {shown}", self.index + 1);
        }
        let mut text = if shown == 1 { "1 photo".to_owned() } else { format!("{shown} photos") };
        if shown < self.unfiltered && !self.query.filter.is_empty() && self.filter_on {
            text += &format!(" of {}", self.unfiltered);
        }
        if chosen > 1 {
            text += &format!(", {chosen} selected");
        }
        text
    }

    pub fn resize_thumbs(&mut self, factor: f32) {
        self.thumb_size = (self.thumb_size * factor).clamp(THUMB_SIZES.0, THUMB_SIZES.1);
        self.scroll = self.scroll.min(self.scroll_end());
        if self.screen == Screen::Grid {
            self.reveal_current();
        }
        self.dirty = true;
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
        if self.speed_reset() {
            return;
        }
        match (self.screen, &self.tool) {
            (Screen::Grid, _) => {
                let layout = self.grid_layout();
                let [_, top, _, h] = layout.rect(self.index);
                // Clicking stars quickly is not a double click.
                if y * self.scale + self.scroll < top + h {
                    self.show_screen(Screen::Loupe);
                }
            }
            (Screen::Survey, _) => self.show_screen(Screen::Loupe),
            (Screen::Import, _) => {}
            _ if self.browse.is_some() => {}
            (_, Tool::Crop(_)) => self.toggle_crop(),
            (_, Tool::None) => self.toggle_zoom(x, y),
            _ => {}
        }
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

    pub fn go_to(&mut self, index: usize) {
        if index < self.photos.len() && index != self.index {
            self.actions.push(Action::Show(index));
        }
    }

    pub fn step_photo(&mut self, by: isize) {
        let next = if self.screen == Screen::Grid || self.screen == Screen::Survey {
            let single = self.screen == Screen::Grid;
            let next = self.index.checked_add_signed(by).filter(|i| *i < self.photos.len());
            if single { next } else { self.neighbour(by.signum()) }
        } else {
            self.neighbour(by)
        };
        if let Some(next) = next {
            self.jump_to(next);
        }
    }

    /// Goes to a photo by keyboard. In the grid, Shift selects everything on the
    /// way there.
    fn jump_to(&mut self, next: usize) {
        if self.photos.is_empty() {
            return;
        }
        if self.screen == Screen::Grid {
            if self.held.shift {
                self.selection.extend(self.index.min(next)..=self.index.max(next));
            } else {
                self.selection = [next].into();
            }
            self.dirty = true;
        }
        self.go_to(next);
    }

    /// Goes up or down by as many rows as fit on the screen.
    fn turn_page(&mut self, down: bool) {
        let layout = self.grid_layout();
        let row = layout.row_span(layout.columns).0 - layout.row_span(0).0;
        let by = ((self.area.1 / row) as usize).max(1) * layout.columns;
        let last = self.photos.len().saturating_sub(1);
        self.jump_to(if down {
            (self.index + by).min(last)
        } else {
            self.index.saturating_sub(by)
        });
    }

    /// Where shortcuts are being used.
    pub fn key_place(&self) -> Place {
        if self.screen == Screen::Develop { Place::Develop } else { Place::Library }
    }

    /// Clipping to mark on the photo. Holding Alt while dragging shows only the
    /// kind that the slider affects.
    pub fn warnings(&self) -> Warnings {
        // Clipping means nothing in a picture of a mask.
        let plain = matches!(self.show_as(), Show::Picture | Show::WholePhoto);
        if self.screen != Screen::Develop || self.browse.is_some() || !plain {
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

    /// The space bar came up. Without moving the photo, it zooms.
    pub fn space_released(&mut self) {
        if self.space.take() == Some(false) {
            self.toggle_zoom_at_pointer();
        }
    }

    /// Whatever was held down may have been released elsewhere.
    pub fn forget_keys(&mut self) {
        self.space = None;
        self.speed_forget();
    }
}

// The keyboard.
impl Model {
    /// Handles a key press. Returns false if it means nothing here.
    pub fn key(&mut self, pressed: &Shortcut) -> bool {
        if self.shortcut_pressed(pressed) {
            return true;
        }
        let mut command = self.keymap.find(pressed, self.key_place());
        let mut advance = false;
        // Shift with a rating or a flag also goes to the next photo.
        if command.is_none() && pressed.shift && !pressed.command {
            let without = Shortcut { shift: false, ..pressed.clone() };
            command = self.keymap.find(&without, self.key_place()).filter(|c| c.is_culling());
            advance = command.is_some();
        }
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
            ("enter", _) if plain && self.screen == Screen::Import => self.confirm_import(),
            ("enter" | "space", _) if plain && self.screen == Screen::Grid => {
                self.show_screen(Screen::Loupe);
            }
            ("enter", _) if plain && self.screen == Screen::Survey => {
                self.show_screen(Screen::Loupe);
            }
            ("up", _) if plain && self.screen == Screen::Compare => self.promote(),
            ("down", _) if plain && self.screen == Screen::Compare => self.swap_compared(),
            ("x", Tool::Crop(_)) if plain => self.swap_ratio(),
            ("enter", Tool::Mask(_) | Tool::Heal(_)) if plain => {
                self.finish_drag();
                self.tool = Tool::None;
                self.dirty = true;
            }
            ("space", Tool::Mask(_) | Tool::Heal(_)) if plain => self.space = Some(false),
            _ => {
                return command.is_some_and(|command| match self.cull(command, advance) {
                    true => true,
                    false => self.run(command),
                });
            }
        }
        true
    }

    /// Steps back out of whatever is going on, one thing at a time.
    fn escape(&mut self) -> bool {
        if self.preview.is_some() {
            self.end_preview();
        } else if self.show_activity {
            self.show_activity = false;
        } else if let Tool::Crop(_) = self.tool {
            self.cancel_crop();
        } else if self.tool != Tool::None {
            self.finish_drag();
            if !self.mask_escape() && !self.heal_escape() {
                self.tool = Tool::None;
            }
        } else if self.browse.is_some() {
            self.browse = None;
        } else if self.screen == Screen::Develop && self.compare != Compare::Nothing {
            self.toggle_compare(self.compare);
        } else if self.screen == Screen::Import {
            self.leave_import();
        } else if matches!(self.screen, Screen::Loupe | Screen::Compare | Screen::Survey) {
            self.show_screen(Screen::Grid);
        } else if self.screen == Screen::Grid && self.selection.len() > 1 {
            self.selection = [self.index].into();
        } else if self.screen == Screen::Grid && self.filter_on && !self.query.filter.is_empty() {
            self.change_filter(|f| *f = pm_catalog::Filter::default());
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
            Dialog::Keywords => Command::Keywords,
            Dialog::Settings => Command::Settings,
            Dialog::Models => Command::Models,
            Dialog::Culling => Command::AssistCulling,
            Dialog::Noise => Command::RemoveNoise,
            Dialog::Workflow => Command::NewWorkflow,
            Dialog::Problem(_) => Command::ReportProblem,
            Dialog::Help(_) => Command::Help,
            Dialog::Welcome => Command::Welcome,
            Dialog::About => Command::About,
            Dialog::Lightroom => Command::ImportLightroom,
            Dialog::Merge(Kind::Hdr) => Command::MergeHdr,
            Dialog::Merge(Kind::Panorama) => Command::MergePanorama,
            _ => return None,
        })
    }

    /// A button or menu, which also work while a dialog is open.
    pub fn choose_command(&mut self, command: Command) {
        let own = self.dialog_command();
        self.close_dialog();
        if own != Some(command) && !self.cull(command, false) {
            self.run(command);
        }
    }

    /// Rates, flags or labels. False if the command is something else.
    pub(super) fn cull(&mut self, command: Command, advance: bool) -> bool {
        use Command as C;
        if !command.is_culling() || self.screen == Screen::Import {
            return false;
        }
        match command {
            C::Pick => self.flag(Flag::Picked, advance),
            C::Unflag => self.flag(Flag::None, advance),
            C::Reject => self.flag(Flag::Rejected, advance),
            C::Red => self.label(Label::Red, advance),
            C::Yellow => self.label(Label::Yellow, advance),
            C::Green => self.label(Label::Green, advance),
            C::Blue => self.label(Label::Blue, advance),
            C::Purple => self.label(Label::Purple, advance),
            _ => self.rate((command as usize - C::Stars0 as usize) as u8, advance),
        }
        true
    }

    /// Does what a command says. Returns false if it means nothing right now.
    pub fn run(&mut self, command: Command) -> bool {
        use Command as C;
        let develop = self.screen == Screen::Develop;
        let grid = self.screen == Screen::Grid;
        if self.screen == Screen::Import && !command.works_while_importing() {
            return false;
        }
        let still = self.screen.shows_photo()
            && self.browse.is_none()
            && !matches!(self.tool, Tool::Crop(_));
        match command {
            C::OpenFolder => self.actions.push(Action::ChooseFolder),
            C::Import => self.open_import(),
            C::ShowInFolder => {
                if let Some(path) = self.current().and_then(|id| self.library.path(id)) {
                    self.actions.push(Action::ShowInFolder(path));
                }
            }
            C::SaveMetadata => self.actions.push(Action::SaveMetadata(self.targets())),
            C::SmartPreviews => self.actions.push(Action::MakeSmartPreviews(self.targets())),
            C::Settings => self.dialog = Some(Dialog::Settings),
            C::Help => {
                // What is on screen is most likely what it is about.
                self.dialog = Some(Dialog::Help(match self.screen {
                    Screen::Develop => 3,
                    Screen::Compare | Screen::Survey => 2,
                    _ => 0,
                }));
            }
            C::WalkControls => self.actions.push(Action::WalkControls),
            C::LargerInterface => self.resize_interface(true),
            C::SmallerInterface => self.resize_interface(false),
            C::SecondWindow => self.toggle_second_window(),
            C::Welcome => self.dialog = Some(Dialog::Welcome),
            C::About => self.dialog = Some(Dialog::About),
            C::LookForUpdate => self.actions.push(Action::LookForUpdate),
            C::ReportProblem => self.dialog = Some(Dialog::Problem(crate::crash::about())),
            C::ImportPresets => self.actions.push(Action::ChooseImports),
            C::Export if self.can_edit() => {
                self.dialog = Some(Dialog::Export);
                self.export_form += 1;
            }
            C::ImportLightroom => self.actions.push(Action::ChooseLightroom),
            C::MergeHdr => self.open_merge(Kind::Hdr),
            C::MergePanorama => self.open_merge(Kind::Panorama),
            C::EditIn if self.can_edit() => self.actions.push(Action::EditIn),
            C::ChooseEditor => {
                self.actions.push(Action::ChooseExportFile(super::ExportFile::Editor))
            }
            C::ExportAgain => self.actions.push(Action::Export(ExportScope::Targets)),

            C::Undo => self.undo(),
            C::Redo => self.redo(),
            C::CopySettings => self.ask_groups(Purpose::Copy),
            C::PasteSettings => self.paste(),
            C::PastePrevious => self.paste_previous(),
            C::Sync => self.ask_groups(Purpose::Sync),
            C::AutoSync => {
                self.auto_sync = !self.auto_sync;
                self.dirty = true;
                self.say(match (self.auto_sync, self.selection.len() > 1) {
                    (false, _) => "Auto Sync is off",
                    (true, true) => "Auto Sync is on: changes go to every selected photo",
                    (true, false) => {
                        "Auto Sync is on. Select several photos in the library to use it"
                    }
                });
            }
            C::SelectAll => {
                self.selection = (0..self.photos.len().max(1)).collect();
                self.dirty = true;
            }
            C::SelectNone => {
                self.selection = [self.index].into();
                self.dirty = true;
            }
            C::Palette => self.open_palette(),
            C::Shortcuts => self.dialog = Some(Dialog::Shortcuts),

            C::PreviousPhoto => self.step_photo(-1),
            C::NextPhoto => self.step_photo(1),
            C::FirstPhoto => self.jump_to(0),
            C::LastPhoto => self.jump_to(self.photos.len().saturating_sub(1)),
            C::PageUp | C::PageDown if grid => self.turn_page(command == C::PageDown),
            C::VirtualCopy => self.virtual_copy(),
            C::RemovePhotos => self.remove_photos(),
            C::RemoveRejected => self.ask_remove_rejected(),
            C::Stack => self.stack(),
            C::Unstack => self.unstack(),
            C::ToggleStack => self.toggle_stack(),
            C::TopOfStack => {
                if let Some(id) = self.current() {
                    self.step("Move to top of stack", |l| l.to_top(id));
                }
            }
            C::StackByTime => self.open_stack_times(),
            C::AssistCulling => self.open_culling(),
            C::Collect => self.toggle_collected(self.target_collection()),
            C::NewCollection => self.dialog = Some(Dialog::Collection { id: None, is_set: false }),
            C::NewCollectionSet => {
                self.dialog = Some(Dialog::Collection { id: None, is_set: true });
            }
            C::NewSmartCollection => self.edit_rules(None),
            C::Keywords => self.dialog = Some(Dialog::Keywords),
            C::AutoAdvance => {
                self.auto_advance = !self.auto_advance;
                let on = if self.auto_advance { "on" } else { "off" };
                self.say(format!("Moving on after rating or flagging is {on}"));
            }
            C::Crop => self.toggle_crop(),
            C::Heal => self.toggle_heal(),
            C::ShowDust => self.toggle_dust(),
            C::OtherSource if self.heal_tool().is_some() => self.next_source(),
            C::Masks => self.toggle_masks(),
            C::BrushMask => self.start_shape(ShapeKind::Brush, None),
            C::LinearMask => self.start_shape(ShapeKind::Linear, None),
            C::RadialMask => self.start_shape(ShapeKind::Radial, None),
            C::LuminanceMask => self.start_shape(ShapeKind::Luminance, None),
            C::ColourMask => self.start_shape(ShapeKind::Colour, None),
            C::SubjectMask => self.start_shape(ShapeKind::Subject, None),
            C::BackgroundMask => self.start_shape(ShapeKind::Background, None),
            C::SkyMask => self.start_shape(ShapeKind::Sky, None),
            C::PeopleMask => self.start_shape(ShapeKind::People, None),
            C::ObjectMask => self.start_shape(ShapeKind::Object, None),
            C::DepthMask => self.start_shape(ShapeKind::Depth, None),
            C::Models => self.dialog = Some(Dialog::Models),
            C::ShowMask if self.mask_tool().is_some() => self.toggle_overlay(),
            C::MaskColour if self.mask_tool().is_some() => self.next_overlay(),
            C::InvertMask if self.mask_tool().is_some() => self.invert_mask(),
            C::Handles if self.is_retouching() => {
                self.hide_marks = !self.hide_marks;
                self.say(if self.hide_marks {
                    "Handles are hidden. The same key brings them back"
                } else {
                    "Handles are on show"
                });
            }
            C::LargerBrush if self.is_retouching() => self.resize_brush(1.18),
            C::SmallerBrush if self.is_retouching() => self.resize_brush(1.0 / 1.18),
            C::SofterBrush if self.is_retouching() => self.soften_brush(10.0),
            C::HarderBrush if self.is_retouching() => self.soften_brush(-10.0),
            C::DeleteSelected => match &self.tool {
                Tool::Mask(tool) => self.delete_part(tool.part),
                Tool::Heal(_) => self.delete_spot(),
                _ => return false,
            },
            C::PickWhite if develop => self.toggle_tool(Tool::PickNeutral),
            C::PickFocus if develop => self.pick_focus(),
            C::PickColour if develop => self.toggle_tool(Tool::PickColour),
            C::GuidedUpright if develop => self.toggle_tool(Tool::Guide(None)),
            C::AutoTone => self.act_on_photos(Step::AutoTone),
            C::MatchLight => self.act_on_photos(Step::MatchLight),
            C::Straighten => self.act_on_photos(Step::Straighten),
            C::LensFix => self.act_on_photos(Step::FixLens),
            C::LiftSubject => self.act_on_photos(Step::LiftSubject),
            C::DeepenSky => self.act_on_photos(Step::DeepenSky),
            C::SoftenBackground => self.act_on_photos(Step::SoftenBackground),
            C::RemoveNoise => self.open_noise(),
            C::RepeatLast => self.repeat_last(),
            C::NewWorkflow => self.edit_workflow(None),
            C::BlackAndWhite => self.turn_grey(),
            C::RotateLeft | C::RotateRight => {
                let turns = if command == C::RotateLeft { 3 } else { 1 };
                if self.targets().len() > 1 {
                    self.edit_all(&Change::Turn(turns));
                } else {
                    self.turn(turns);
                }
            }
            C::Reset if self.targets().len() > 1 => self.edit_all(&Change::Reset),
            C::Reset => self.reset(),

            C::NewPreset => self.ask_groups(Purpose::NewPreset),
            C::NewSnapshot => self.add_snapshot(),
            C::BrowsePresets => self.toggle_browse(false),
            C::BrowseProfiles => self.toggle_browse(true),

            C::Library => self.show_screen(Screen::Grid),
            C::Loupe if !self.photos.is_empty() => {
                self.browse = None;
                self.show_screen(Screen::Loupe);
            }
            C::CompareTwo if self.photos.len() > 1 => self.show_screen(Screen::Compare),
            C::Survey if self.photos.len() > 1 => self.show_screen(Screen::Survey),
            C::Develop if !self.photos.is_empty() => {
                self.browse = None;
                self.show_screen(Screen::Develop);
            }
            C::FilterBar => {
                self.filter_bar = !self.filter_bar;
                self.show_library();
            }
            C::Filters => {
                self.filter_on = !self.filter_on;
                self.relist();
                self.say(if self.filter_on { "Filters are on" } else { "Filters are off" });
            }
            C::Find => {
                self.filter_bar = true;
                self.filter_on = true;
                self.show_library();
                self.wants_search = true;
            }
            C::LargerThumbnails if grid => self.resize_thumbs(1.15),
            C::SmallerThumbnails if grid => self.resize_thumbs(1.0 / 1.15),
            C::ThumbnailMarks => {
                self.thumb_marks = !self.thumb_marks;
                self.scroll = self.scroll.min(self.scroll_end());
                self.dirty = true;
            }
            C::Filmstrip => {
                self.filmstrip = !self.filmstrip;
                self.dirty = true;
            }
            C::PhotoInfo => self.show_info = !self.show_info,
            C::Before => self.toggle_compare(Compare::Before),
            C::SideBySide => self.toggle_compare(Compare::SideBySide),
            C::Reference => self.toggle_reference(),
            C::SoftProof if develop => self.proofing = !self.proofing,
            C::WithoutHdr => {
                self.without_hdr = !self.without_hdr;
                self.say(match self.without_hdr {
                    true => "HDR photos are shown as on ordinary screens",
                    false => "HDR photos shine again",
                });
            }
            C::Clipping if develop => {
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
            C::FolderPanel => self.show_left(LeftTab::Library),
            C::PresetPanel => self.show_left(LeftTab::Presets),
            C::ActionPanel => self.show_left(LeftTab::Actions),
            C::HistoryPanel => self.show_left(LeftTab::History),
            C::Activity => self.show_activity = !self.show_activity,
            C::Theme => self.light_theme = !self.light_theme,
            C::Timings => self.show_timings = !self.show_timings,

            C::NextSlider if develop => self.select_row(1),
            C::PreviousSlider if develop => self.select_row(-1),
            C::Increase | C::IncreaseMore | C::Decrease | C::DecreaseMore => {
                let up = matches!(command, C::Increase | C::IncreaseMore);
                if develop {
                    let coarse = matches!(command, C::IncreaseMore | C::DecreaseMore);
                    self.step_selected(if up { 1.0 } else { -1.0 }, coarse);
                } else if grid {
                    let columns = self.grid_layout().columns as isize;
                    self.step_photo(if up { -columns } else { columns });
                }
            }
            C::ResetSlider if develop => {
                if let Some(row) = self.selected {
                    self.row_reset(row.id());
                }
            }
            _ => match (command.favourite(), command.workflow()) {
                (Some(number), _) => self.apply_favourite(number),
                (_, Some(number)) => self.run_workflow(number),
                _ => return false,
            },
        }
        true
    }

    /// Leaves Develop, for something that only makes sense in the library.
    fn show_library(&mut self) {
        if !self.screen.is_library() {
            self.show_screen(Screen::Grid);
        }
        self.dirty = true;
    }

    fn show_left(&mut self, tab: LeftTab) {
        self.left_tab = tab;
        self.side_panels = true;
        self.bars = true;
    }
}
