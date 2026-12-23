//! Which part of which photo is on screen.

use pm_catalog::PhotoId;
use pm_edit::{Canvas, Placement, Settings, Upright, UprightMode};

use super::{Model, Screen, Tool};

/// What the photo is being compared with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Compare {
    #[default]
    Nothing,
    /// Only the photo as it was.
    Before,
    /// The photo as it was on the left.
    SideBySide,
    /// Another photo on the left.
    Reference(PhotoId),
}

/// Space between two pictures side by side, in interface units.
const DIVIDER: f32 = 4.0;

impl Model {
    /// The upright size, including any extra turns.
    pub(super) fn photo_size(&self) -> Option<(u32, u32)> {
        let (w, h) = self.frame?;
        Some(if self.settings().turns % 2 == 1 { (h, w) } else { (w, h) })
    }

    pub fn is_split(&self) -> bool {
        self.screen.shows_photo()
            && matches!(self.compare, Compare::SideBySide | Compare::Reference(_))
    }

    /// The size of one picture, in output pixels.
    pub fn pane(&self) -> [f32; 2] {
        if self.is_split() {
            [((self.area.0 - DIVIDER * self.scale) / 2.0).floor().max(1.0), self.area.1]
        } else {
            [self.area.0, self.area.1]
        }
    }

    /// Where the photo being edited starts. The other picture is on the left.
    pub fn pane_left(&self) -> f32 {
        if self.is_split() { self.area.0 - self.pane()[0] } else { 0.0 }
    }

    /// From a position in the whole area to one in whichever picture it is over.
    fn in_pane(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let left = self.pane_left();
        [if x >= left { x - left } else { x }, y]
    }

    /// What to draw: the photo's own settings, unless something else is being
    /// looked at for a moment.
    pub fn shown(&self) -> Settings {
        let settings = match (&self.preview, self.compare) {
            (Some(preview), _) => preview.settings.clone(),
            (None, Compare::Before) => self.before(),
            _ => self.settings(),
        };
        if let Tool::Guide(_) = self.tool { without_perspective(settings) } else { settings }
    }

    /// The photo as it started, with the same crop as now.
    pub fn before(&self) -> Settings {
        let now = self.settings();
        let start = self.start();
        Settings {
            turns: now.turns,
            crop: now.crop,
            upright: now.upright,
            perspective_vertical: now.perspective_vertical,
            perspective_horizontal: now.perspective_horizontal,
            perspective_rotate: now.perspective_rotate,
            perspective_aspect: now.perspective_aspect,
            perspective_scale: now.perspective_scale,
            perspective_x: now.perspective_x,
            perspective_y: now.perspective_y,
            distortion: now.distortion,
            lens_corrections: now.lens_corrections,
            lens: now.lens,
            lens_distortion: now.lens_distortion,
            ..start
        }
    }

    pub fn placement(&self) -> Option<Placement> {
        let photo = self.photo_size()?;
        let settings = self.shown();
        if let Tool::Crop(_) = self.tool {
            let canvas = Canvas::whole(photo, settings.crop.map_or(0.0, |c| c.angle));
            return Some(Placement::fitted(canvas, self.pane(), 28.0 * self.scale));
        }
        Some(self.place(Canvas::cropped(photo, settings.crop)))
    }

    /// Places a picture at the current zoom, whichever photo it is.
    pub fn place(&self, canvas: Canvas) -> Placement {
        match self.zoom {
            None => Placement::fitted(canvas, self.pane(), 0.0),
            Some(zoom) => Placement::zoomed(canvas, self.pane(), zoom, self.centre),
        }
    }

    /// Changes the zoom, keeping whatever is at `at` in place.
    pub(super) fn zoom_to(&mut self, zoom: Option<f32>, at: [f32; 2]) {
        let Some(now) = self.placement() else { return };
        if let Some(zoom) = zoom {
            let at = self.in_pane(at);
            let held = now.to_canvas(at);
            let size = [now.canvas.width, now.canvas.height];
            let area = self.pane();
            self.centre = std::array::from_fn(|i| {
                let held = held[i].clamp(0.0, size[i]);
                (area[i] / 2.0 - at[i] + held * zoom) / (size[i] * zoom)
            });
        }
        self.zoom = zoom;
        self.keep_in_view();
        self.dirty = true;
    }

    /// Stops the photo from being pushed off the edge of the window.
    pub(super) fn keep_in_view(&mut self) {
        let (Some(zoom), Some(now)) = (self.zoom, self.placement()) else { return };
        let size = [now.canvas.width * zoom, now.canvas.height * zoom];
        let area = self.pane();
        self.centre = std::array::from_fn(|i| {
            let half = area[i] / 2.0 / size[i];
            if half >= 0.5 { 0.5 } else { self.centre[i].clamp(half, 1.0 - half) }
        });
    }

    fn fit_zoom(&self) -> Option<f32> {
        let canvas = Canvas::cropped(self.photo_size()?, self.settings().crop);
        Some(Placement::fitted(canvas, self.pane(), 0.0).zoom)
    }

    /// Between fitted and 100%, at a point in interface units.
    pub fn toggle_zoom(&mut self, x: f32, y: f32) {
        let next = if self.zoom.is_some() { None } else { Some(1.0) };
        self.zoom_to(next, [x * self.scale, y * self.scale]);
    }

    /// Between fitted and 100% where the pointer is, if it is over the photo.
    pub(super) fn toggle_zoom_at_pointer(&mut self) {
        let [x, y] = self.pointer;
        let over = (0.0..self.area.0).contains(&x) && (0.0..self.area.1).contains(&y);
        let next = if self.zoom.is_some() { None } else { Some(1.0) };
        self.zoom_to(next, if over { self.pointer } else { self.middle() });
    }

    fn middle(&self) -> [f32; 2] {
        [self.pane_left() + self.pane()[0] / 2.0, self.area.1 / 2.0]
    }

    pub(super) fn zoom_step(&mut self, up: bool) {
        const STEPS: [f32; 7] = [0.125, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0];
        let Some(fit) = self.fit_zoom() else { return };
        let now = self.zoom.unwrap_or(fit);
        let next = if up {
            STEPS.into_iter().find(|s| *s > now * 1.01).or(self.zoom)
        } else {
            STEPS.into_iter().rev().find(|s| *s < now * 0.99 && *s > fit)
        };
        self.zoom_to(next, self.middle());
    }

    /// Zooms smoothly about the pointer. Zooming right out returns to fit.
    pub fn zoom_by(&mut self, factor: f32) {
        if !self.screen.shows_photo() || self.browse.is_some() || !matches!(self.tool, Tool::None) {
            return;
        }
        let Some(fit) = self.fit_zoom() else { return };
        let next = (self.zoom.unwrap_or(fit) * factor).min(8.0);
        self.zoom_to((next > fit).then_some(next), self.pointer);
    }

    pub fn zoom_label(&self) -> String {
        match self.zoom {
            _ if !self.screen.shows_photo() => String::new(),
            None => "Fit".into(),
            Some(zoom) => format!("{:.0}%", zoom * 100.0),
        }
    }

    pub fn lens_name(&self) -> String {
        let chosen = self.settings().lens.or_else(|| self.found_lens.clone());
        chosen.unwrap_or_else(|| "Lens not recognised".into())
    }

    pub(super) fn toggle_compare(&mut self, compare: Compare) {
        if self.screen != Screen::Develop || !self.can_edit() {
            return;
        }
        self.finish_drag();
        self.tool = Tool::None;
        self.browse = None;
        self.compare = if self.compare == compare { Compare::Nothing } else { compare };
        self.keep_in_view();
        self.dirty = true;
    }

    /// The first time, the current photo becomes the reference. It then stays
    /// on the left while the user moves on.
    pub(super) fn toggle_reference(&mut self) {
        if let Compare::Reference(_) = self.compare {
            return self.toggle_compare(self.compare);
        }
        let Some(id) = self.current() else { return };
        self.toggle_compare(Compare::Reference(id));
        if let Compare::Reference(_) = self.compare {
            self.say("This photo is now the reference. Move to another one to match it.");
            self.actions.push(super::Action::ViewChanged);
        }
    }

    /// A point in the photo being edited, in pixels of the corrected photo.
    pub(super) fn photo_at(&self, at: [f32; 2]) -> Option<[f32; 2]> {
        let (placed, (w, h)) = (self.placement()?, self.photo_size()?);
        let [x, y] = placed.to_photo(self.in_pane(at));
        ((0.0..w as f32).contains(&x) && (0.0..h as f32).contains(&y)).then_some([x, y])
    }
}

/// Lines are drawn on the photo as it was before straightening.
fn without_perspective(settings: Settings) -> Settings {
    let plain = Settings::untouched();
    Settings {
        upright: Upright { mode: UprightMode::Off, ..settings.upright },
        perspective_vertical: 0.0,
        perspective_horizontal: 0.0,
        perspective_rotate: 0.0,
        perspective_aspect: 0.0,
        perspective_scale: plain.perspective_scale,
        perspective_x: 0.0,
        perspective_y: 0.0,
        ..settings
    }
}

/// Moves a point, as fractions of a photo, along with quarter turns.
fn turn([x, y]: [f32; 2], quarter_turns: u32) -> [f32; 2] {
    match quarter_turns % 4 {
        1 => [1.0 - y, x],
        2 => [1.0 - x, 1.0 - y],
        3 => [y, 1.0 - x],
        _ => [x, y],
    }
}

// Lines drawn along things that should be upright or level.
impl Model {
    pub fn set_upright(&mut self, mode: UprightMode) {
        if mode == UprightMode::Guided {
            if !matches!(self.tool, Tool::Guide(_)) {
                self.toggle_tool(Tool::Guide(None));
            }
            return;
        }
        self.finish_drag();
        self.tool = Tool::None;
        self.change(|s| s.upright = Upright { mode, angles: None, ..s.upright.clone() });
        self.actions.push(super::Action::Measure("Upright"));
    }

    /// From output pixels to fractions of the photo as it was taken.
    fn guide_point(&self, at: [f32; 2]) -> Option<[f32; 2]> {
        let (placed, (w, h), warp) = (self.placement()?, self.photo_size()?, self.warp.as_ref()?);
        let (fw, fh) = self.frame?;
        let [x, y] = placed.to_photo(self.in_pane(at));
        let turns = self.settings().turns;
        let [x, y] = turn([x / w as f32, y / h as f32], 4 - turns % 4);
        let [x, y] = warp.to_source([x * fw as f32, y * fh as f32]);
        Some([x / fw as f32, y / fh as f32].map(|v| v.clamp(0.0, 1.0)))
    }

    /// Lines to draw over the photo, in interface units.
    pub fn guide_lines(&self) -> Vec<[f32; 4]> {
        let Tool::Guide(drawing) = &self.tool else { return Vec::new() };
        let settings = self.settings();
        let place = |[x, y]: [f32; 2]| -> Option<[f32; 2]> {
            let (placed, (w, h)) = (self.placement()?, self.photo_size()?);
            let (fw, fh) = self.frame?;
            let [x, y] = self.warp.as_ref()?.shown_at([x * fw as f32, y * fh as f32]);
            let [x, y] = turn([x / fw as f32, y / fh as f32], settings.turns);
            let on_canvas = placed.canvas.photo_to_canvas([x * w as f32, y * h as f32]);
            let [x, y] = placed.canvas_to_output(on_canvas);
            Some([(x + self.pane_left()) / self.scale, y / self.scale])
        };
        let lines = settings.upright.guides.iter().chain(drawing);
        lines
            .filter_map(|l| {
                let ([ax, ay], [bx, by]) = (place([l[0], l[1]])?, place([l[2], l[3]])?);
                Some([ax, ay, bx, by])
            })
            .collect()
    }

    pub(super) fn guide_press(&mut self, at: [f32; 2]) {
        let point = self.guide_point(at);
        if let (Tool::Guide(drawing), Some([x, y])) = (&mut self.tool, point) {
            *drawing = Some([x, y, x, y]);
        }
    }

    pub(super) fn guide_drag(&mut self, at: [f32; 2]) {
        let point = self.guide_point(at);
        if let (Tool::Guide(Some(line)), Some([x, y])) = (&mut self.tool, point) {
            (line[2], line[3]) = (x, y);
        }
    }

    /// Keeps a line that is long enough to mean something. A fifth one replaces
    /// the first.
    pub(super) fn guide_release(&mut self) {
        let Tool::Guide(drawing) = &mut self.tool else { return };
        let Some(line) = drawing.take() else { return };
        if (line[2] - line[0]).hypot(line[3] - line[1]) < 0.03 {
            return;
        }
        self.change(|s| {
            if s.upright.guides.len() >= 4 {
                s.upright.guides.remove(0);
            }
            s.upright.guides.push(line);
        });
        self.measure_guides();
    }

    pub fn clear_guides(&mut self) {
        self.change(|s| s.upright.guides.clear());
        self.measure_guides();
    }

    fn measure_guides(&mut self) {
        self.change(|s| {
            let any = !s.upright.guides.is_empty();
            s.upright.mode = if any { UprightMode::Guided } else { UprightMode::Off };
            s.upright.angles = None;
        });
        self.actions.push(super::Action::Measure("Upright lines"));
    }
}
