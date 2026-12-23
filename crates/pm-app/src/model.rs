//! What the user is looking at and has changed. No drawing happens here.

use std::path::{Path, PathBuf};

use pm_engine::{CurvePoint, GridLayout, STRAIGHT, Settings, View, curve_table};

pub struct Control {
    pub label: &'static str,
    pub limit: f32,
    pub decimals: i32,
}

const fn control(label: &'static str, limit: f32, decimals: i32) -> Control {
    Control { label, limit, decimals }
}

/// The sliders, in the order they appear.
pub const CONTROLS: [Control; 11] = [
    control("Temperature", 100.0, 0),
    control("Tint", 100.0, 0),
    control("Exposure", 5.0, 2),
    control("Contrast", 100.0, 0),
    control("Highlights", 100.0, 0),
    control("Shadows", 100.0, 0),
    control("Whites", 100.0, 0),
    control("Blacks", 100.0, 0),
    control("Clarity", 100.0, 0),
    control("Vibrance", 100.0, 0),
    control("Saturation", 100.0, 0),
];

pub enum Action {
    Open,
    Show(usize),
    MoveWindow,
}

pub struct Model {
    pub values: [f32; CONTROLS.len()],
    pub curve: Vec<CurvePoint>,
    held_point: Option<usize>,
    pub view: View,
    drag_from: Option<([f32; 2], (f32, f32))>,
    pub grid_view: bool,
    pub scroll: f32,
    pub chart: bool,
    pub files: Vec<PathBuf>,
    /// Grid length. Normally the file count; the self-test repeats files.
    pub grid_count: usize,
    pub index: usize,
    pub actions: Vec<Action>,
    /// Physical pixels per interface unit on the current display.
    pub scale: f32,
    /// The photo area in physical pixels.
    pub area: (f32, f32),
    /// The upright size of the photo on screen.
    pub photo_size: (u32, u32),
    /// The photo area needs drawing again.
    pub dirty: bool,
    /// The sliders or curve need updating in the interface.
    pub controls_changed: bool,
}

impl Model {
    pub fn new(files: Vec<PathBuf>) -> Self {
        Self {
            values: [0.0; CONTROLS.len()],
            curve: STRAIGHT.to_vec(),
            held_point: None,
            view: View::default(),
            drag_from: None,
            grid_view: false,
            scroll: 0.0,
            chart: false,
            grid_count: files.len(),
            files,
            index: 0,
            actions: Vec::new(),
            scale: 1.0,
            area: (1.0, 1.0),
            photo_size: (6000, 4000),
            dirty: true,
            controls_changed: true,
        }
    }

    pub fn settings(&self) -> Settings {
        let v = |i: usize| self.values[i] / 100.0;
        Settings {
            temperature: v(0),
            tint: v(1),
            exposure: self.values[2],
            contrast: v(3),
            highlights: v(4),
            shadows: v(5),
            whites: v(6),
            blacks: v(7),
            clarity: v(8),
            vibrance: v(9),
            saturation: v(10),
            curve: curve_table(&self.curve),
        }
    }

    pub fn adjust(&mut self, index: usize, value: f32) {
        if let (Some(slot), Some(control)) = (self.values.get_mut(index), CONTROLS.get(index)) {
            *slot = value.clamp(-control.limit, control.limit);
            self.edited();
        }
    }

    pub fn reset(&mut self) {
        self.values = [0.0; CONTROLS.len()];
        self.curve = STRAIGHT.to_vec();
        self.edited();
    }

    fn edited(&mut self) {
        self.dirty = true;
        self.controls_changed = true;
    }

    pub fn curve_press(&mut self, x: f32, y: f32) {
        let near = self.curve.iter().position(|p| (p.x - x).abs() < 0.04 && (p.y - y).abs() < 0.06);
        self.held_point = near.or_else(|| {
            let at = self.curve.partition_point(|p| p.x < x);
            if at == 0 || at == self.curve.len() {
                return None;
            }
            self.curve.insert(at, CurvePoint { x, y });
            Some(at)
        });
        self.edited();
    }

    pub fn curve_drag(&mut self, x: f32, y: f32) {
        let Some(i) = self.held_point else { return };
        // End points slide along the edges; the rest stay between neighbours.
        let last = self.curve.len() - 1;
        let low = if i == 0 { 0.0 } else { self.curve[i - 1].x + 0.02 };
        let high = if i == last { 1.0 } else { self.curve[i + 1].x - 0.02 };
        self.curve[i] = CurvePoint { x: x.max(low).min(high), y: y.clamp(0.0, 1.0) };
        self.edited();
    }

    pub fn curve_remove(&mut self, x: f32, y: f32) {
        self.held_point = None;
        let last = self.curve.len() - 1;
        let hit = (1..last)
            .find(|i| (self.curve[*i].x - x).abs() < 0.04 && (self.curve[*i].y - y).abs() < 0.06);
        if let Some(i) = hit {
            self.curve.remove(i);
        }
        self.edited();
    }

    /// The curve as SVG path commands in a unit square, with y pointing down.
    pub fn curve_path(&self) -> String {
        use std::fmt::Write;
        let table = curve_table(&self.curve);
        let mut path = String::new();
        for (i, y) in table.iter().enumerate().step_by(5) {
            let letter = if i == 0 { 'M' } else { 'L' };
            let _ = write!(path, "{letter} {:.4} {:.4} ", i as f32 / 255.0, 1.0 - y);
        }
        path
    }

    pub fn toggle_zoom(&mut self, centre: [f32; 2]) {
        self.view = match self.view.zoom {
            Some(_) => View::default(),
            None => View { zoom: Some(1.0), centre },
        };
        self.dirty = true;
    }

    pub fn drag_start(&mut self, x: f32, y: f32) {
        self.drag_from = self.view.zoom.map(|_| (self.view.centre, (x, y)));
    }

    /// Pans a zoomed photo. Positions are in interface units.
    pub fn drag_to(&mut self, x: f32, y: f32) {
        if let (Some((centre, from)), Some(zoom)) = (self.drag_from, self.view.zoom) {
            let shown = |size: u32| size as f32 * zoom / self.scale;
            self.view.centre = [
                (centre[0] - (x - from.0) / shown(self.photo_size.0)).clamp(0.0, 1.0),
                (centre[1] - (y - from.1) / shown(self.photo_size.1)).clamp(0.0, 1.0),
            ];
            self.dirty = true;
        }
    }

    pub fn grid_layout(&self) -> GridLayout {
        GridLayout::new(self.area.0, 170.0 * self.scale, 8.0 * self.scale)
    }

    /// Scrolls the grid, or pans a zoomed photo.
    pub fn scrolled(&mut self, dx: f32, dy: f32) {
        if self.grid_view {
            let end = self.grid_layout().content_height(self.grid_count) - self.area.1;
            self.scroll = (self.scroll - dy * self.scale).clamp(0.0, end.max(0.0));
            self.dirty = true;
        } else {
            self.drag_start(0.0, 0.0);
            self.drag_to(dx, dy);
        }
    }

    pub fn clicked(&mut self, x: f32, y: f32) {
        if !self.grid_view || self.files.is_empty() {
            return;
        }
        let (x, y) = (x * self.scale, y * self.scale + self.scroll);
        if let Some(cell) = self.grid_layout().hit(self.grid_count, x, y) {
            self.actions.push(Action::Show(cell % self.files.len()));
        }
    }

    pub fn double_clicked(&mut self) {
        if self.grid_view {
            self.show_grid(false);
        } else {
            self.toggle_zoom([0.5, 0.5]);
        }
    }

    pub fn show_grid(&mut self, on: bool) {
        self.grid_view = on;
        self.chart = false;
        self.dirty = true;
    }

    pub fn step(&mut self, by: isize) {
        let next = self.index.saturating_add_signed(by);
        if next < self.files.len() && next != self.index {
            self.actions.push(Action::Show(next));
        }
    }

    /// Handles a key press. Returns false if it means nothing here.
    pub fn key(&mut self, text: &str, command: bool, shift: bool) -> bool {
        use slint::platform::Key;
        let is = |key: Key| text.chars().eq([char::from(key)]);
        if is(Key::LeftArrow) {
            self.step(-1);
        } else if is(Key::RightArrow) {
            self.step(1);
        } else {
            match (text.to_lowercase().as_str(), command, shift) {
                ("g", false, false) => self.show_grid(true),
                ("d", false, false) => self.show_grid(false),
                ("z" | " ", false, false) if !self.grid_view => self.toggle_zoom([0.5, 0.5]),
                ("t", false, false) => {
                    self.chart = !self.chart;
                    self.dirty = true;
                }
                ("r", true, true) => self.reset(),
                ("o", true, false) => self.actions.push(Action::Open),
                _ => return false,
            }
        }
        true
    }
}

const RAW_EXTENSIONS: [&str; 10] =
    ["cr3", "cr2", "nef", "arw", "raf", "dng", "orf", "rw2", "pef", "srw"];

/// Expands folders into the RAW files directly inside them, sorted by name.
pub fn find_photos(paths: &[PathBuf]) -> Vec<PathBuf> {
    let is_raw = |path: &Path| {
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
        RAW_EXTENSIONS.iter().any(|raw| raw.eq_ignore_ascii_case(extension))
    };
    let mut found = Vec::new();
    for path in paths {
        if path.is_dir() {
            let entries = std::fs::read_dir(path).into_iter().flatten().flatten();
            let mut inside: Vec<_> = entries.map(|e| e.path()).filter(|p| is_raw(p)).collect();
            inside.sort();
            found.extend(inside);
        } else if is_raw(path) {
            found.push(path.clone());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_points_cannot_cross() {
        let mut model = Model::new(Vec::new());
        model.curve_press(0.5, 0.5);
        model.curve_drag(5.0, -3.0);
        assert_eq!(model.curve.len(), 3);
        assert!(model.curve.windows(2).all(|w| w[0].x < w[1].x));
        let point = model.curve[1];
        model.curve_remove(point.x, point.y);
        assert_eq!(model.curve.len(), 2);
    }

    #[test]
    fn sliders_stay_in_range_and_reset() {
        let mut model = Model::new(Vec::new());
        model.adjust(2, 99.0);
        assert_eq!(model.settings().exposure, 5.0);
        model.reset();
        assert_eq!(model.settings(), Settings::default());
    }

    #[test]
    fn panning_follows_the_hand() {
        let mut model = Model::new(Vec::new());
        (model.scale, model.photo_size) = (2.0, (6000, 4000));
        model.toggle_zoom([0.5, 0.5]);
        model.drag_start(100.0, 100.0);
        model.drag_to(400.0, 100.0);
        // 300 units is 600 pixels, a tenth of the photo's width.
        assert!((model.view.centre[0] - 0.4).abs() < 1e-6);
        assert_eq!(model.view.centre[1], 0.5);
    }

    #[test]
    fn stepping_stops_at_the_ends() {
        let mut model = Model::new(vec!["a.cr3".into(), "b.cr3".into()]);
        model.step(-1);
        assert!(model.actions.is_empty());
        model.step(1);
        assert!(matches!(model.actions[..], [Action::Show(1)]));
    }
}
