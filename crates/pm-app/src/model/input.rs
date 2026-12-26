//! Mouse, trackpad and keyboard.

use pm_catalog::{Flag, Label, Source};
use pm_edit::Crop;
use pm_engine::{Clipping, Show, Warnings};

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

/// Photos that are being dragged out of the grid.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Carry {
    /// The one that was pressed, and where.
    pub from: Option<(usize, [f32; 2])>,
    /// Where they are, once they move. This stays until the next press, so that
    /// letting go does not count as a click.
    pub at: Option<[f32; 2]>,
    /// What the panel on the left has made room for.
    pub tab: Option<LeftTab>,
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
    pub fn pressed(&mut self, x: f32, y: f32) {
        let at = [x * self.scale, y * self.scale];
        self.pointer = at;
        self.finish_drag();
        self.carry = Carry::default();
        if self.screen == Screen::Grid && self.left_panel && !self.is_adding() {
            self.carry.from = self.photo_under(at).map(|index| (index, at));
        }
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
        if self.speed_dragged(x) || self.carried(at) {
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
        let over = self.photo_under(self.pointer);
        // In the survey the last one stays, as its button lies on top of it.
        if over != self.hover && (over.is_some() || self.screen != Screen::Survey) {
            self.hover = over;
            self.dirty |= self.thumb_marks || self.screen == Screen::Survey;
        }
    }

    pub fn pointer_left(&mut self) {
        if self.screen != Screen::Survey && self.hover.take().is_some() {
            self.dirty = true;
        }
    }

    /// Which photo in the survey the button to take it out is on, and its upper
    /// right corner in interface units.
    pub fn take_out_at(&self) -> Option<(usize, [f32; 2])> {
        let over = self.hover.filter(|_| self.screen == Screen::Survey)?;
        let (_, [x, y, w, _]) = self.survey_rects().into_iter().find(|(i, _)| *i == over)?;
        (self.selection.len() > 1).then_some((over, [(x + w) / self.scale, y / self.scale]))
    }

    /// Takes the photo under the pointer out of the survey.
    pub fn take_out(&mut self) {
        if let Some((over, _)) = self.take_out_at() {
            self.take_out_photo(over);
        }
    }

    /// The next one becomes the current one, so that the same key goes on with it.
    fn take_out_photo(&mut self, index: usize) {
        self.selection.remove(&index);
        if index == self.index {
            let next = self.selection.range(index..).next().or(self.selection.last());
            next.copied().into_iter().for_each(|i| self.go_to(i));
        }
        self.hover = None;
        self.dirty = true;
    }

    /// Photos follow the pointer once it has moved a little, to be dropped on a
    /// collection. Returns whether they do.
    fn carried(&mut self, at: [f32; 2]) -> bool {
        let Some((index, from)) = self.carry.from else { return false };
        let far = (at[0] - from[0]).hypot(at[1] - from[1]) > 8.0 * self.scale;
        if self.carry.at.is_none() && !far {
            return false;
        }
        if self.carry.at.is_none() {
            if !self.selection.contains(&index) {
                self.select_photo(index);
            }
            // There has to be something to drop them on.
            self.carry.tab = Some(std::mem::replace(&mut self.left_tab, LeftTab::Library));
        }
        self.carry.at = Some(at);
        true
    }

    /// What is being dragged, in words, and where it is in interface units.
    pub fn carrying(&self) -> Option<(String, [f32; 2])> {
        let at = self.carry.at.filter(|_| self.carry.from.is_some())?;
        let count = self.selection.len();
        let text = if count == 1 { "1 photo".into() } else { format!("{count} photos") };
        Some((text, at.map(|v| v / self.scale)))
    }

    /// The photo in the library or the survey that is at a place on the screen.
    pub(super) fn photo_under(&self, [x, y]: [f32; 2]) -> Option<usize> {
        match self.screen {
            Screen::Grid => self.grid_rows().hit(x, y + self.scroll),
            Screen::Survey => {
                let over = |r: &[f32; 4]| {
                    (r[0]..r[0] + r[2]).contains(&x) && (r[1]..r[1] + r[3]).contains(&y)
                };
                self.survey_rects().into_iter().find(|(_, r)| over(r)).map(|(i, _)| i)
            }
            _ => None,
        }
    }

    pub fn pointer_shape(&self) -> Pointer {
        if self.carrying().is_some() {
            return Pointer::Move;
        }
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
        let importing = self.screen == Screen::Import && self.import.alone().is_none();
        if command && (self.screen == Screen::Grid || importing) {
            self.resize_thumbs((dy / self.scale / 300.0).exp());
        } else if self.screen == Screen::Grid {
            self.scroll = (self.scroll - dy).clamp(0.0, self.scroll_end());
            self.dirty = true;
        } else if self.screen == Screen::Import {
            self.import_scrolled(dy);
        } else if self.screen == Screen::Survey {
        } else if self.browse.is_some() {
            self.browse_scrolled(dy);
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
        if self.speed.is_some() || self.carry.at.is_some() {
            return;
        }
        let (x, y) = (x * self.scale, y * self.scale);
        if let Some(browse) = self.browse {
            let choices = self.choices();
            let hit = self.browse_rows().hit(x, y + browse.scroll);
            if let Some(choice) = hit.and_then(|i| choices.get(i)) {
                self.choose(choice);
            }
            return;
        }
        match self.screen {
            Screen::Grid => match self.photo_under([x, y]) {
                Some(index) if self.mark_clicked(index, [x, y + self.scroll]) => {}
                Some(index) => self.select_photo(index),
                None if self.is_adding() => {}
                None => _ = self.run(Command::SelectNone),
            },
            Screen::Survey => {
                if let Some(index) = self.photo_under([x, y]) {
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

    /// Stars and flags under a thumbnail can be clicked. The places match those
    /// in `grid.wgsl`.
    fn mark_clicked(&mut self, index: usize, [x, y]: [f32; 2]) -> bool {
        let [left, top, width, height] = self.grid_rows().rect(index);
        if !self.thumb_marks || y < top + height + 2.0 * self.scale || self.held != Held::default()
        {
            return false;
        }
        let id = self.photos.get(index);
        let Some(photo) = id.and_then(|id| self.library.photo(*id)) else { return false };
        let (rating, flag) = (photo.rating, photo.flag);
        let unit = pm_engine::mark_unit(width, height, self.scale);
        let star = ((x - left - 5.0 * unit) / (12.0 * unit)).round();
        let from_right = left + width - x;
        let middle = if photo.label == Label::None { 5.0 } else { 24.0 } * unit;
        if !self.selection.contains(&index) {
            self.selection = [index].into();
        }
        if index != self.index {
            // What is marked is this photo, before anything else happens.
            self.show(index);
            self.actions.push(Action::Show(index));
        }
        if (from_right - middle).abs() < 8.0 * unit {
            self.flag(if flag == Flag::None { Flag::Picked } else { Flag::None }, false);
        } else if (0.0..5.0).contains(&star) {
            let stars = star as u8 + 1;
            self.rate(if stars == rating { stars - 1 } else { stars }, false);
        } else {
            return false;
        }
        true
    }

    /// Whether a click adds to what is chosen instead of replacing it.
    pub fn is_adding(&self) -> bool {
        self.held.command || self.held.shift
    }

    /// Where the photo on screen is among the others, or how many there are.
    pub fn place_text(&self) -> String {
        let (shown, chosen) = (self.photos.len(), self.selection.len());
        let filtered = !self.query.filter.is_empty() && self.filter_on;
        if self.screen == Screen::Import {
            let import = &self.import;
            let ticked = import.ticked.len();
            let known = import.at.and_then(|at| import.found.get(at)).is_some_and(|c| c.known);
            let known = if known { ", in the library already" } else { "" };
            return match (import.found.len(), import.alone()) {
                (0, _) => String::new(),
                (found, Some(at)) => format!("{} of {found}, {ticked} ticked{known}", at + 1),
                (found, None) => format!("{ticked} of {found} ticked{known}"),
            };
        }
        if shown == 0 && !filtered {
            return String::new();
        }
        if self.screen == Screen::Survey && chosen > 1 {
            let at = self.selection.iter().position(|i| *i == self.index).unwrap_or(0);
            let more = match super::MOST_SURVEYED {
                most if chosen > most => format!(", {most} at a time"),
                _ => String::new(),
            };
            return format!("{} of {chosen} selected{more}", at + 1);
        }
        // The list on the left may be closed, or show presets.
        let place = match self.query.source {
            Source::All => String::new(),
            _ => format!(" in “{}”", self.source_name()),
        };
        if self.screen.shows_photo() && chosen > 1 {
            // The arrow keys only go through those.
            let at = self.selection.iter().position(|i| *i == self.index).unwrap_or(0);
            return format!("{} of {chosen} selected", at + 1);
        }
        if self.screen.shows_photo() && shown > 0 {
            let of = if filtered { ", filtered" } else { "" };
            return format!("{} of {shown}{place}{of}", self.index + 1);
        }
        let chosen = if chosen > 1 { format!("{chosen} selected, ") } else { String::new() };
        match (shown, self.unfiltered) {
            (n, all) if filtered && n < all => format!("{chosen}{n} of {all} photos{place}"),
            (1, _) => format!("{chosen}1 photo{place}"),
            (n, _) => format!("{chosen}{n} photos{place}"),
        }
    }

    /// A click in the library. Shift selects everything in between, and the
    /// command key adds or removes one photo. Both together add everything in between. The current photo stays the same
    /// then, as it is the one that others are matched to. A click on one of
    /// several selected photos makes it the current one.
    pub(super) fn select_photo(&mut self, index: usize) {
        if self.held.shift {
            let (from, to) = (index.min(self.index), index.max(self.index));
            if !self.held.command {
                self.selection.clear();
            }
            self.selection.extend(from..=to);
        } else if self.held.command {
            if !self.selection.remove(&index) {
                self.selection.insert(index);
            } else if index == self.index {
                match self.selection.first() {
                    Some(other) => self.go_to(*other),
                    // There is always one photo selected.
                    None => _ = self.selection.insert(index),
                }
            }
        } else {
            if !self.selection.contains(&index) {
                self.selection = [index].into();
            }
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
                let [_, top, _, h] = self.grid_rows().rect(self.index);
                // Clicking stars quickly is not a double click.
                if y * self.scale + self.scroll < top + h {
                    self.show_screen(Screen::Loupe);
                }
            }
            (Screen::Survey, _) => self.show_screen(Screen::Loupe),
            (Screen::Import, _) => {
                let y = y * self.scale + self.import.scroll;
                let alone = self.import.alone().is_some();
                if alone || self.grid_rows().hit(x * self.scale, y).is_some() {
                    self.import_enlarged(!alone);
                }
            }
            _ if self.browse.is_some() => {}
            (_, Tool::Crop(_)) => self.toggle_crop(),
            (_, Tool::None) => self.toggle_zoom(x, y),
            _ => {}
        }
    }

    pub fn go_to(&mut self, index: usize) {
        if index < self.photos.len() && index != self.index {
            self.actions.push(Action::Show(index));
        }
    }

    pub fn step_photo(&mut self, by: isize) {
        let next = match self.screen {
            Screen::Grid => {
                self.far_end(by > 0).checked_add_signed(by).filter(|i| *i < self.photos.len())
            }
            _ => self.neighbour(by),
        };
        if let Some(next) = next {
            self.jump_to(next);
        }
    }

    /// The selected photos in one piece around the current one.
    fn stretch(&self) -> std::ops::RangeInclusive<usize> {
        let (mut first, mut last) = (self.index, self.index);
        while first > 0 && self.selection.contains(&(first - 1)) {
            first -= 1;
        }
        while self.selection.contains(&(last + 1)) {
            last += 1;
        }
        first..=last
    }

    /// Where the arrow keys go on from. With Shift that is the end that moves,
    /// while the current photo stays, as it is the one that others are matched to.
    fn far_end(&self, down: bool) -> usize {
        if !self.held.shift {
            return self.index;
        }
        let (first, last) = self.stretch().into_inner();
        match self.index {
            i if i == first => last,
            i if i == last => first,
            _ if down => last,
            _ => first,
        }
    }

    /// Goes to a photo by keyboard. In the grid, Shift selects everything from
    /// the current one to there.
    fn jump_to(&mut self, next: usize) {
        if self.photos.is_empty() {
            return;
        }
        if self.screen == Screen::Grid {
            self.dirty = true;
            if self.held.shift {
                // From its middle a selection only grows, as neither end is the one
                // that moves.
                let stretch = self.stretch();
                if [stretch.start(), stretch.end()].contains(&&self.index) {
                    for i in stretch {
                        self.selection.remove(&i);
                    }
                }
                self.selection.extend(self.index.min(next)..=self.index.max(next));
                return self.reveal(next);
            }
            self.selection = [next].into();
        }
        self.go_to(next);
    }

    /// Goes up or down by some rows, or by a screen, in a straight line.
    fn climb(&mut self, down: bool, page: bool) {
        let from = self.far_end(down);
        if let Some(next) = self.row_beyond(from, down, page) {
            let line = self.climbing;
            self.jump_to(next);
            self.climbing = line;
        }
    }

    /// The photo some rows up or down from this one, or a screen, in a straight
    /// line.
    pub(super) fn row_beyond(&mut self, from: usize, down: bool, page: bool) -> Option<usize> {
        let rows = self.grid_rows();
        let [left, top, width, height] = rows.rect(from);
        // Photos in the next row are rarely right below, so the line is remembered.
        let line = match self.climbing {
            Some((at, line)) if at == from => line,
            _ => left + width / 2.0,
        };
        let sign = if down { 1.0 } else { -1.0 };
        let next = if page {
            let next = rows.near(line, (top + height / 2.0 + sign * self.area.1).max(0.0));
            // In the first and last row, to where they begin and end.
            let same_row = |i: &usize| rows.rect(*i)[1] == top;
            let last = rows.len().saturating_sub(1);
            next.map(|i| if same_row(&i) { if down { last } else { 0 } } else { i })
        } else {
            rows.across(from, sign as isize, line)
        };
        self.climbing = next.map(|next| (next, line));
        next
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
        if self.shortcut_pressed(pressed) || self.menu_key(&pressed.key) {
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
                "enter" if palette => {
                    if let Some(at) = self.palette.at {
                        self.palette_choose(at);
                    }
                }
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
            ("enter", _) if plain && self.screen == Screen::Import => match self.import.alone() {
                Some(_) => self.import_enlarged(false),
                None => self.confirm_import(),
            },
            ("enter" | "space", _) if plain && self.screen == Screen::Grid => {
                self.show_screen(Screen::Loupe);
            }
            ("enter", _) if plain && matches!(self.screen, Screen::Survey | Screen::Compare) => {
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
        } else if self.screen == Screen::Import && self.import.alone().is_some() {
            self.import_enlarged(false);
        } else if self.screen == Screen::Import {
            self.leave_import();
        } else if matches!(self.screen, Screen::Loupe | Screen::Compare | Screen::Survey) {
            self.show_screen(Screen::Grid);
        } else if self.screen == Screen::Grid && self.selection.len() > 1 {
            self.selection = [self.index].into();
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
        if self.screen == Screen::Import {
            return self.import_marked(command, advance);
        }
        if !command.is_culling() {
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
        if self.screen == Screen::Import {
            if self.import_command(command) {
                return true;
            }
            if !command.works_while_importing() {
                return false;
            }
        }
        let develop = develop || (command.needs_develop() && self.go_develop());
        if matches!(command, C::LargerThumbnails | C::SmallerThumbnails | C::ThumbnailMarks) {
            self.show_library();
        }
        let grid = grid || self.screen == Screen::Grid;
        let still = self.screen.shows_photo()
            && self.browse.is_none()
            && !matches!(self.tool, Tool::Crop(_));
        match command {
            C::OpenFolder => self.actions.push(Action::ChooseFolder),
            C::Import if self.screen == Screen::Import => self.leave_import(),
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
            C::Export if self.can_edit() => self.open_export(),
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
            C::CopyNow if self.can_edit() => self.copy_again(),
            C::CopySettings => self.ask_groups(Purpose::Copy),
            C::PasteSettings => self.paste(),
            C::PastePrevious => self.paste_previous(),
            C::Sync => self.ask_groups(Purpose::Sync),
            C::AutoSync => {
                self.auto_sync = !self.auto_sync;
                self.dirty = true;
                self.say(match (self.auto_sync, self.selection.len()) {
                    (false, _) => "Changes go only to the photo on screen".into(),
                    (true, 2..) => {
                        format!("Changes go to all {} selected photos", self.selection.len())
                    }
                    (true, _) => {
                        "Changes go to all selected photos, as soon as there are several".into()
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
            C::SelectPrevious => self.select_previous(),
            C::Palette => self.open_palette(),
            C::Shortcuts => self.dialog = Some(Dialog::Shortcuts),

            C::PreviousPhoto => self.step_photo(-1),
            C::NextPhoto => self.step_photo(1),
            C::FirstPhoto => self.jump_to(0),
            C::LastPhoto => self.jump_to(self.photos.len().saturating_sub(1)),
            C::PageUp | C::PageDown if grid => self.climb(command == C::PageDown, true),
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
            C::TakeOut if self.screen == Screen::Survey && self.selection.len() > 1 => {
                self.take_out_photo(self.index);
            }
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
            C::LiftSubject => self.act_on_photos(Step::LiftSubject(100.0)),
            C::DeepenSky => self.act_on_photos(Step::DeepenSky(100.0)),
            C::SoftenBackground => self.act_on_photos(Step::SoftenBackground(100.0)),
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
                // Elsewhere it is not on show, so it cannot be hidden either.
                self.filter_bar = !(self.filter_bar && grid);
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
                self.keep_place(|m| m.thumb_marks = !m.thumb_marks);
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
            // The first step closer is to see just this one.
            C::Zoom | C::ZoomIn if matches!(self.screen, Screen::Grid | Screen::Survey) => {
                return self.run(C::Loupe);
            }
            C::Zoom if still => self.toggle_zoom_at_pointer(),
            C::ZoomIn if still => self.zoom_step(true),
            C::ZoomOut if still => self.zoom_step(false),
            C::ZoomFit if still => self.zoom_to(None, [0.0, 0.0]),
            C::FullScreen => self.actions.push(Action::FullScreen),
            C::SidePanels => self.show_panels(!(self.left_panel || self.right_panel)),
            C::LeftPanel => {
                self.left_panel = !self.left_panel;
                self.makes_room = false;
            }
            C::RightPanel => self.right_panel = !self.right_panel,
            C::AllPanels => {
                self.bars = !self.bars;
                self.show_panels(self.bars);
            }
            C::FolderPanel => self.show_left(LeftTab::Library),
            C::PresetPanel => self.show_left(LeftTab::Presets),
            C::ActionPanel => self.show_left(LeftTab::Actions),
            C::HistoryPanel => self.show_left(LeftTab::History),
            C::Activity => self.show_activity = !self.show_activity,
            C::Theme => {
                self.light_theme = !self.light_theme;
                self.follows_system = false;
            }
            C::Timings => self.show_timings = !self.show_timings,

            C::NextSlider if develop => self.select_row(1),
            C::PreviousSlider if develop => self.select_row(-1),
            C::Increase | C::IncreaseMore | C::Decrease | C::DecreaseMore => {
                let up = matches!(command, C::Increase | C::IncreaseMore);
                if develop {
                    let coarse = matches!(command, C::IncreaseMore | C::DecreaseMore);
                    self.step_selected(if up { 1.0 } else { -1.0 }, coarse);
                } else if grid {
                    self.climb(!up, false);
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
                _ => match self.why_not(command) {
                    Some(why) => self.say(why),
                    None => return false,
                },
            },
        }
        true
    }

    /// Opens the photo to work on it. Returns whether that is where it is now.
    fn go_develop(&mut self) -> bool {
        if self.can_edit() {
            self.browse = None;
            self.show_screen(Screen::Develop);
        }
        self.screen == Screen::Develop
    }

    /// What is missing for a command that does nothing right now.
    fn why_not(&self, command: Command) -> Option<String> {
        use Command as C;
        let keys = |c: C| match self.keymap.first(c) {
            keys if keys.is_empty() => keys,
            keys => format!(" ({keys})"),
        };
        Some(match command {
            C::ShowMask | C::MaskColour | C::InvertMask => {
                format!("Open a mask first{}", keys(C::Masks))
            }
            C::Handles | C::DeleteSelected => {
                format!("Open the masks{} or healing{} first", keys(C::Masks), keys(C::Heal))
            }
            C::LargerBrush | C::SmallerBrush | C::SofterBrush | C::HarderBrush => {
                format!("Take a brush first{}", keys(C::BrushMask))
            }
            C::OtherSource => format!("Heal something first{}", keys(C::Heal)),
            C::ZoomOut | C::ZoomFit if !self.screen.shows_photo() => {
                format!("Open one photo first{}", keys(C::Loupe))
            }
            C::NextSlider | C::PreviousSlider | C::ResetSlider => {
                format!("The sliders are in Develop{}", keys(C::Develop))
            }
            C::CompareTwo | C::Survey => "There is only one photo here".into(),
            C::TakeOut if self.screen == Screen::Survey => {
                "This is the last photo of the survey".into()
            }
            C::TakeOut => format!("This takes photos out of the survey{}", keys(C::Survey)),
            _ => return None,
        })
    }

    /// Goes to the grid, for something that only makes sense there.
    fn show_library(&mut self) {
        if self.screen != Screen::Grid {
            self.show_screen(Screen::Grid);
        }
        self.dirty = true;
    }

    /// The window is this wide now, in units of the interface. Between two panels a
    /// small one would leave hardly any room for the photos.
    pub fn fit_width(&mut self, width: f32) {
        const NARROW: f32 = 1000.0;
        let is_narrow = width < NARROW;
        if self.is_narrow == is_narrow {
            return;
        }
        self.is_narrow = is_narrow;
        if is_narrow {
            self.makes_room = std::mem::take(&mut self.left_panel);
        } else if std::mem::take(&mut self.makes_room) {
            self.left_panel = true;
        }
        self.dirty = true;
    }

    fn show_left(&mut self, tab: LeftTab) {
        self.left_tab = tab;
        (self.left_panel, self.makes_room) = (true, false);
        self.bars = true;
    }

    fn show_panels(&mut self, on: bool) {
        (self.left_panel, self.right_panel) = (on && !self.makes_room, on);
    }
}
