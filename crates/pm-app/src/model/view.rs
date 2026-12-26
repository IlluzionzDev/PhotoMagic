//! Which part of which photo is on screen.

use pm_catalog::PhotoId;
use pm_edit::{Canvas, Placement, Settings, Upright, UprightMode, Warp};
use pm_export::ColourSpace;
use serde::{Deserialize, Serialize};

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

/// Where things in the photo are on screen. Places are fractions of the photo as
/// it was taken, like those of masks and spots.
pub(super) struct Lay<'a> {
    placed: Placement,
    /// The photo's size as shown and as it was taken.
    size: [f32; 2],
    frame: [f32; 2],
    turns: u32,
    warp: &'a Warp,
    /// Where the picture starts, when there are two.
    left: f32,
}

impl Lay<'_> {
    /// In output pixels. Nothing if a strong perspective puts it out of sight.
    pub fn on_screen(&self, place: [f32; 2]) -> Option<[f32; 2]> {
        let [fw, fh] = self.frame;
        let [x, y] = self.warp.shown_at([place[0] * fw, place[1] * fh])?;
        let [x, y] = turn([x / fw, y / fh], self.turns);
        let photo = [x * self.size[0], y * self.size[1]];
        let [x, y] = self.placed.canvas_to_output(self.placed.canvas.photo_to_canvas(photo));
        Some([x + self.left, y])
    }

    /// What is under a point in output pixels, which may be outside the photo.
    pub fn place(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let [x, y] = self.placed.to_photo([if x >= self.left { x - self.left } else { x }, y]);
        let [x, y] = turn([x / self.size[0], y / self.size[1]], 4 - self.turns % 4);
        let [fw, fh] = self.frame;
        let [x, y] = self.warp.to_source([x * fw, y * fh]);
        [x / fw, y / fh]
    }

    /// Turns a difference between two places into lengths.
    pub fn unit(&self) -> [f32; 2] {
        let half = self.frame[0].hypot(self.frame[1]) / 2.0;
        self.frame.map(|v| v / half)
    }

    /// How many output pixels a length covers around a place.
    pub fn pixels(&self, place: [f32; 2], length: f32) -> Option<f32> {
        let step = 0.004;
        let [ux, uy] = self.unit();
        let ends = [[step / ux, 0.0], [0.0, step / uy]].map(|[x, y]| {
            let a = self.on_screen([place[0] - x, place[1] - y])?;
            let b = self.on_screen([place[0] + x, place[1] + y])?;
            Some((b[0] - a[0]).hypot(b[1] - a[1]) / (2.0 * step))
        });
        Some((ends[0]? * ends[1]?).sqrt() * length)
    }
}

/// Space between two pictures side by side, in interface units.
const DIVIDER: f32 = 4.0;

/// How the photo is shown while soft proofing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProofView {
    pub space: ColourSpace,
    pub perceptual: bool,
    /// With the tint of the paper and the greyness of its black.
    pub paper: bool,
    /// Marks colours that do not fit.
    pub marks: bool,
}

impl Model {
    pub fn is_proofing(&self) -> bool {
        self.proofing && self.screen == Screen::Develop
    }

    /// Whether there is anything on screen for highlights to shine in. A proof is of
    /// paper or an ordinary file, neither of which can.
    pub fn wants_hdr(&self) -> bool {
        self.screen.shows_photo()
            && self.browse.is_none()
            && !self.without_hdr
            && !self.is_proofing()
            && self.settings().hdr > 0.0
    }

    /// The upright size, including any extra turns.
    pub(super) fn photo_size(&self) -> Option<(u32, u32)> {
        let (w, h) = self.frame?;
        Some(if self.settings().turns % 2 == 1 { (h, w) } else { (w, h) })
    }

    /// The width of the photo on screen over its height, with its edit.
    pub(super) fn photo_shape(&self) -> f32 {
        self.photo_size().map_or(1.5, |size| {
            let canvas = Canvas::cropped(size, self.settings().crop);
            canvas.width / canvas.height
        })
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

    /// Goes around the photo that stars and flags are for, while two are compared.
    /// In interface units: x, y, width and height.
    pub fn compare_ring(&self) -> Option<[f32; 4]> {
        const ROOM: f32 = 4.0;
        if self.screen != Screen::Compare || !self.is_split() {
            return None;
        }
        let place = self.placement()?;
        let (pane, room) = (self.pane(), ROOM * self.scale);
        let size = [place.canvas.width, place.canvas.height];
        let from: [f32; 2] = std::array::from_fn(|i| (place.origin[i] - room).max(0.0));
        let to: [f32; 2] =
            std::array::from_fn(|i| (place.origin[i] + size[i] * place.zoom + room).min(pane[i]));
        let ring = [from[0] + self.pane_left(), from[1], to[0] - from[0], to[1] - from[1]];
        Some(ring.map(|v| v / self.scale))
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

    pub fn toggle_second_window(&mut self) {
        self.second_window = !self.second_window;
        self.dirty = true;
    }

    /// Places a picture at the current zoom, whichever photo it is.
    pub fn place(&self, canvas: Canvas) -> Placement {
        match self.zoom {
            None => Placement::fitted(canvas, self.pane(), self.margin()),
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
        Some(Placement::fitted(canvas, self.pane(), self.margin()).zoom)
    }

    /// Grey left around a photo that is shown as a whole, so that it is judged against
    /// the grey and not against the panels. Without the panels it fills the screen.
    fn margin(&self) -> f32 {
        if self.bars { 14.0 * self.scale } else { 0.0 }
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

    pub(super) fn middle(&self) -> [f32; 2] {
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
        let fixed = matches!(self.tool, Tool::Crop(_) | Tool::Guide(_));
        if !self.screen.shows_photo() || self.browse.is_some() || fixed {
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
        // Masks and spots stay open, to see what they do.
        if !self.is_retouching() {
            self.tool = Tool::None;
        }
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

    /// Where things are on screen right now. Only known while a tool needs it.
    pub(super) fn lay(&self) -> Option<Lay<'_>> {
        let (placed, (w, h), (fw, fh)) = (self.placement()?, self.photo_size()?, self.frame?);
        let turns = self.now()?.turns;
        let [size, frame] = [[w as f32, h as f32], [fw as f32, fh as f32]];
        Some(Lay { placed, size, frame, turns, warp: self.warp.as_ref()?, left: self.pane_left() })
    }

    /// How much closer the photo is than when it fits the window.
    pub(super) fn closeness(&self) -> f32 {
        let fit = self.fit_zoom().unwrap_or(1.0);
        self.zoom.map_or(1.0, |zoom| zoom / fit)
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
        Some(self.lay()?.place(at).map(|v| v.clamp(0.0, 1.0)))
    }

    /// Lines to draw over the photo, in interface units.
    pub fn guide_lines(&self) -> Vec<[f32; 4]> {
        let Tool::Guide(drawing) = &self.tool else { return Vec::new() };
        let (Some(lay), Some(settings)) = (self.lay(), self.now()) else { return Vec::new() };
        let place = |at: [f32; 2]| Some(lay.on_screen(at)?.map(|v| v / self.scale));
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
