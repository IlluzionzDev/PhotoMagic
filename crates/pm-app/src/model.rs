//! What the user is looking at and has changed. No drawing or file access
//! happens here: anything slow is handed over as an [`Action`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use pm_catalog::{PhotoId, SaveRequest};
use pm_edit::{
    Canvas, Crop, CurvePoint, History, Placement, Settings, Slider, WhiteBalance, curve_table,
};
use pm_engine::{GridLayout, Warnings};
use pm_export::ExportOptions;

/// Things that need the window, the disk or the GPU.
#[derive(Debug, PartialEq)]
pub enum Action {
    ChooseFolder,
    /// A row of the folder panel was clicked.
    OpenRow(usize),
    Show(usize),
    /// The library opened or closed.
    ViewChanged,
    MoveWindow,
    /// A photo has a new finished change.
    Save(SaveRequest),
    /// Make this spot of the upright photo neutral grey.
    PickNeutral([f32; 2]),
    ChooseExportFolder,
    Export(ExportScope),
    CancelExport,
    ShowExported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportScope {
    ThisPhoto,
    EditedPhotos,
}

/// One photo's edit, kept with its undo history for as long as the app runs.
pub struct Document {
    pub id: PhotoId,
    pub history: History,
}

/// A row in the panel on the right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Slider(Slider),
    Angle,
}

impl Row {
    /// The straighten slider comes after the ordinary ones.
    pub const ANGLE: usize = Slider::ALL.len();

    pub fn at(index: usize) -> Option<Self> {
        if index == Self::ANGLE {
            Some(Self::Angle)
        } else {
            Slider::ALL.get(index).copied().map(Self::Slider)
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Slider(slider) => slider.label(),
            Self::Angle => "Straighten",
        }
    }
}

/// What a row should show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowState {
    pub label: &'static str,
    pub text: String,
    /// From 0 to 1 along the slider.
    pub position: f32,
    /// Where the value would be if it were unchanged.
    pub origin: f32,
    pub changed: bool,
    pub selected: bool,
}

/// Shapes offered for a crop, as width over height.
pub const RATIOS: [(&str, Option<f32>); 8] = [
    ("Free", None),
    ("Original", None),
    ("1 × 1", Some(1.0)),
    ("4 × 5", Some(5.0 / 4.0)),
    ("5 × 7", Some(7.0 / 5.0)),
    ("2 × 3", Some(3.0 / 2.0)),
    ("3 × 4", Some(4.0 / 3.0)),
    ("16 × 9", Some(16.0 / 9.0)),
];
const ORIGINAL: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Grip {
    /// An edge or corner: -1, 0 or 1 on each axis.
    Handle(i8, i8),
    Move,
    Turn,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CropTool {
    /// Index into [`RATIOS`].
    pub ratio: usize,
    /// The ratio held while dragging, which may be turned on its side.
    held_ratio: Option<f32>,
    drag: Option<(Grip, Crop, [f32; 2])>,
    /// To go back to if the user presses Escape.
    before: Settings,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Tool {
    #[default]
    None,
    Crop(CropTool),
    PickNeutral,
}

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

pub struct Model {
    pub files: Vec<PathBuf>,
    pub folder: Option<PathBuf>,
    pub index: usize,
    /// Which way the user last moved, for loading ahead.
    pub direction: isize,
    pub documents: HashMap<usize, Document>,
    /// Edits from folders visited earlier, so undo still works on return.
    earlier: HashMap<PhotoId, History>,

    /// The camera's white balance, once the RAW has been decoded.
    pub as_shot: Option<WhiteBalance>,
    /// Upright size before any extra turns, once known.
    pub frame: Option<(u32, u32)>,

    grabbed: Option<(Row, f32, Crop)>,
    selected: Option<Row>,
    last_nudge: Option<Instant>,
    held_point: Option<usize>,

    pub tool: Tool,
    /// Output pixels per photo pixel, or `None` to fit the window.
    pub zoom: Option<f32>,
    /// The part of the picture in the middle, as a fraction.
    centre: [f32; 2],
    pan: Option<([f32; 2], [f32; 2])>,
    /// Last known pointer position, in output pixels.
    pointer: [f32; 2],
    pub warnings: Warnings,

    pub grid_view: bool,
    pub scroll: f32,
    /// Grid length. Normally the file count; the self-test repeats files.
    pub grid_count: usize,
    pub chart: bool,

    pub export: ExportOptions,
    pub export_open: bool,

    pub actions: Vec<Action>,
    /// Physical pixels per interface unit on the current display.
    pub scale: f32,
    /// The photo area in physical pixels.
    pub area: (f32, f32),
    /// The photo area needs drawing again.
    pub dirty: bool,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            folder: None,
            index: 0,
            direction: 1,
            documents: HashMap::new(),
            earlier: HashMap::new(),
            as_shot: None,
            frame: None,
            grabbed: None,
            selected: None,
            last_nudge: None,
            held_point: None,
            tool: Tool::None,
            zoom: None,
            centre: [0.5, 0.5],
            pan: None,
            pointer: [0.0, 0.0],
            warnings: Warnings::default(),
            grid_view: false,
            scroll: 0.0,
            grid_count: 0,
            chart: false,
            export: ExportOptions::default(),
            export_open: false,
            actions: Vec::new(),
            scale: 1.0,
            area: (1.0, 1.0),
            dirty: true,
        }
    }
}

// Folders, photos and edits.
impl Model {
    pub fn open(&mut self, folder: Option<PathBuf>, files: Vec<PathBuf>) {
        self.finish_drag();
        let finished = self.documents.drain().map(|(_, d)| (d.id, d.history));
        self.earlier.extend(finished);
        self.grid_count = files.len();
        (self.folder, self.files) = (folder, files);
        self.index = 0;
        self.scroll = 0.0;
        self.leave_photo();
    }

    /// Adds a photo's saved edit. One already in memory is newer, so it stays.
    pub fn add_document(&mut self, index: usize, id: PhotoId, settings: Settings) {
        let earlier = &mut self.earlier;
        self.documents.entry(index).or_insert_with(|| {
            let history = earlier.remove(&id).unwrap_or_else(|| History::new(settings));
            Document { id, history }
        });
        self.dirty = true;
    }

    /// Called when a different photo is about to be shown.
    pub fn show(&mut self, index: usize) {
        self.direction = if index < self.index { -1 } else { 1 };
        self.leave_photo();
        self.index = index;
    }

    fn leave_photo(&mut self) {
        self.finish_drag();
        self.tool = Tool::None;
        self.as_shot = None;
        self.frame = None;
        self.dirty = true;
    }

    fn document(&mut self) -> Option<&mut Document> {
        self.documents.get_mut(&self.index)
    }

    pub fn toggle_warning(&mut self, highlights: bool) {
        let on =
            if highlights { &mut self.warnings.highlights } else { &mut self.warnings.shadows };
        *on = !*on;
        self.dirty = true;
    }

    pub fn can_edit(&self) -> bool {
        self.documents.contains_key(&self.index)
    }

    pub fn settings(&self) -> Settings {
        self.settings_of(self.index)
    }

    pub fn settings_of(&self, index: usize) -> Settings {
        self.documents.get(&index).map(|d| d.history.now.clone()).unwrap_or_default()
    }

    pub fn is_edited(&self, index: usize) -> bool {
        self.documents.get(&index).is_some_and(|d| d.history.now != Settings::default())
    }

    /// Edited photos in the order they appear.
    pub fn edited(&self) -> Vec<usize> {
        let mut edited: Vec<_> =
            self.documents.keys().copied().filter(|i| self.is_edited(*i)).collect();
        edited.sort_unstable();
        edited
    }

    /// Changes the current photo without finishing the step.
    fn change(&mut self, f: impl FnOnce(&mut Settings)) {
        if let Some(document) = self.document() {
            f(&mut document.history.now);
            self.dirty = true;
        }
    }

    /// Finishes a step: it can now be undone, and is saved.
    fn commit(&mut self, label: &str, merge: bool) {
        if self.document().is_some_and(|d| d.history.commit(label, merge)) {
            self.save();
        }
    }

    fn save(&mut self) {
        if let (Some(d), Some(photo)) =
            (self.documents.get(&self.index), self.files.get(self.index))
        {
            self.actions.push(Action::Save(SaveRequest {
                id: d.id.clone(),
                photo: photo.clone(),
                settings: d.history.now.clone(),
            }));
        }
    }

    fn edit(&mut self, label: &str, f: impl FnOnce(&mut Settings)) {
        self.finish_drag();
        self.change(f);
        self.commit(label, false);
    }

    /// Ends whatever is being dragged, keeping the result.
    fn finish_drag(&mut self) {
        let label = match (&self.grabbed, &self.tool) {
            (Some((row, ..)), _) => row.label(),
            (None, Tool::Crop(_)) => "Crop",
            _ => "Curve",
        };
        self.grabbed = None;
        self.held_point = None;
        self.pan = None;
        if let Tool::Crop(tool) = &mut self.tool {
            tool.drag = None;
        }
        self.commit(label, false);
    }

    pub fn undo(&mut self) {
        self.retrace(History::undo);
    }

    pub fn redo(&mut self) {
        self.retrace(History::redo);
    }

    fn retrace(&mut self, step: impl FnOnce(&mut History) -> Option<String>) {
        self.finish_drag();
        if self.document().is_some_and(|d| step(&mut d.history).is_some()) {
            self.save();
            self.dirty = true;
        }
    }

    pub fn reset(&mut self) {
        self.tool = Tool::None;
        self.edit("Reset", |s| *s = Settings::default());
    }

    pub fn turn(&mut self, quarter_turns: u32) {
        self.edit("Rotate", |s| s.turn(quarter_turns));
        if let Tool::Crop(tool) = &mut self.tool {
            tool.held_ratio = tool.held_ratio.map(|r| 1.0 / r);
        }
    }
}

// Sliders and the curve.
impl Model {
    fn value(&self, row: Row) -> Option<f32> {
        let settings = self.settings();
        match row {
            Row::Angle => Some(settings.crop.map_or(0.0, |c| c.angle)),
            Row::Slider(slider) => slider.get(&settings).or_else(|| self.unchanged(row)),
        }
    }

    /// The value a row has before anyone touches it.
    fn unchanged(&self, row: Row) -> Option<f32> {
        match row {
            Row::Slider(Slider::Temperature) => self.as_shot.map(|wb| wb.kelvin),
            Row::Slider(Slider::Tint) => self.as_shot.map(|wb| wb.tint),
            _ => Some(0.0),
        }
    }

    fn position(row: Row, value: f32) -> f32 {
        match row {
            Row::Slider(slider) => slider.position(value),
            Row::Angle => value / (2.0 * Crop::MAX_ANGLE) + 0.5,
        }
    }

    fn set(&mut self, row: Row, value: f32) {
        let as_shot = self.as_shot;
        match row {
            Row::Slider(Slider::Temperature | Slider::Tint) if as_shot.is_none() => {}
            Row::Slider(slider) => self.change(|s| slider.set(s, value, as_shot)),
            Row::Angle => {
                let start = self.grabbed.map(|(_, _, crop)| crop);
                let Some(photo) = self.photo_size() else { return };
                let angle = (value * 10.0).round() / 10.0;
                self.change(|s| {
                    let crop = start.or(s.crop).unwrap_or(Crop::FULL).with_angle(angle, photo);
                    s.crop = (!crop.is_full()).then_some(crop);
                });
            }
        }
    }

    pub fn row_state(&self, row: Row) -> RowState {
        let Some(value) = self.value(row) else {
            return RowState { label: row.label(), text: "–".into(), ..Default::default() };
        };
        let unchanged = self.unchanged(row).unwrap_or(value);
        RowState {
            label: row.label(),
            text: match row {
                Row::Slider(slider) => slider.text(value),
                Row::Angle => format!("{:.1}°", value + 0.0),
            },
            position: Self::position(row, value),
            origin: Self::position(row, unchanged),
            changed: value != unchanged,
            selected: self.selected == Some(row),
        }
    }

    pub fn row_grab(&mut self, index: usize) {
        self.finish_drag();
        let Some(row) = Row::at(index) else { return };
        if let Some(value) = self.value(row) {
            let crop = self.settings().crop.unwrap_or(Crop::FULL);
            self.grabbed = Some((row, Self::position(row, value), crop));
            self.selected = Some(row);
        }
    }

    /// Moves a grabbed row by a fraction of its length since it was grabbed.
    pub fn row_drag(&mut self, by: f32) {
        let Some((row, start, _)) = self.grabbed else { return };
        let at = (start + by).clamp(0.0, 1.0);
        self.set(
            row,
            match row {
                Row::Slider(slider) => slider.value_at(at),
                Row::Angle => (at - 0.5) * 2.0 * Crop::MAX_ANGLE,
            },
        );
    }

    /// The mouse button came up, wherever it is.
    pub fn let_go(&mut self) {
        self.finish_drag();
    }

    /// Moves a row by a fraction of its length, for scrolling over it.
    pub fn row_scroll(&mut self, index: usize, by: f32) {
        let Some(row) = Row::at(index) else { return };
        let Some(value) = self.value(row) else { return };
        let at = (Self::position(row, value) + by).clamp(0.0, 1.0);
        let wanted = match row {
            Row::Slider(slider) => slider.value_at(at),
            Row::Angle => (at - 0.5) * 2.0 * Crop::MAX_ANGLE,
        };
        self.nudge(row, wanted);
    }

    /// Small changes close together count as one step.
    fn nudge(&mut self, row: Row, value: f32) {
        let recent = self.last_nudge.is_some_and(|t| t.elapsed() < Duration::from_secs(1));
        self.set(row, value);
        self.commit(row.label(), recent);
        self.last_nudge = Some(Instant::now());
    }

    pub fn row_reset(&mut self, index: usize) {
        self.finish_drag();
        let as_shot = self.as_shot;
        let photo = self.photo_size();
        match (Row::at(index), photo) {
            (Some(Row::Slider(slider)), _) => {
                self.edit(slider.label(), |s| slider.reset(s, as_shot));
            }
            (Some(Row::Angle), Some(photo)) => self.edit("Straighten", |s| {
                s.crop = s.crop.map(|c| c.with_angle(0.0, photo)).filter(|c| !c.is_full());
            }),
            _ => {}
        }
    }

    /// Takes a typed value. Anything that is not a number is ignored.
    pub fn row_type(&mut self, index: usize, text: &str) {
        let text = text.trim().trim_end_matches(['°', 'K', 'k']).replace('−', "-");
        if let (Some(row), Ok(value)) = (Row::at(index), text.replace(',', ".").parse::<f32>())
            && value.is_finite()
        {
            self.finish_drag();
            self.set(row, value);
            self.commit(row.label(), false);
        }
    }

    /// Chooses the next or previous slider for the keyboard.
    fn select(&mut self, by: isize) {
        let now =
            self.selected.and_then(|row| Slider::ALL.iter().position(|s| Row::Slider(*s) == row));
        let count = Slider::ALL.len() as isize;
        let next = now.map_or(if by > 0 { 0 } else { count - 1 }, |i| i as isize + by);
        self.selected = Some(Row::Slider(Slider::ALL[next.rem_euclid(count) as usize]));
    }

    fn step_selected(&mut self, direction: f32, coarse: bool) {
        let Some(row) = self.selected else { return };
        let Some(value) = self.value(row) else { return };
        let step = match row {
            Row::Slider(Slider::Temperature) => 50.0,
            Row::Slider(Slider::Exposure) => 0.1,
            Row::Angle => 0.1,
            _ => 1.0,
        };
        let step = if coarse { step * 5.0 } else { step };
        self.nudge(row, value + direction * step);
    }

    pub fn curve_points(&self) -> Vec<CurvePoint> {
        self.settings().curve_points()
    }

    fn near(points: &[CurvePoint], x: f32, y: f32) -> Option<usize> {
        points.iter().position(|p| (p.x - x).abs() < 0.04 && (p.y - y).abs() < 0.06)
    }

    pub fn curve_press(&mut self, x: f32, y: f32) {
        self.finish_drag();
        if !self.can_edit() {
            return;
        }
        let mut points = self.curve_points();
        self.held_point = Self::near(&points, x, y).or_else(|| {
            let at = points.partition_point(|p| p.x < x);
            if at == 0 || at == points.len() {
                return None;
            }
            points.insert(at, CurvePoint { x, y });
            Some(at)
        });
        self.change(|s| s.set_curve(points));
    }

    pub fn curve_drag(&mut self, x: f32, y: f32) {
        let Some(i) = self.held_point else { return };
        // End points slide along the edges; the rest stay between neighbours.
        let mut points = self.curve_points();
        let last = points.len() - 1;
        let low = if i == 0 { 0.0 } else { points[i - 1].x + 0.02 };
        let high = if i == last { 1.0 } else { points[i + 1].x - 0.02 };
        points[i] = CurvePoint { x: x.max(low).min(high), y: y.clamp(0.0, 1.0) };
        self.change(|s| s.set_curve(points));
    }

    pub fn curve_remove(&mut self, x: f32, y: f32) {
        self.held_point = None;
        let mut points = self.curve_points();
        if let Some(i) = Self::near(&points, x, y).filter(|i| (1..points.len() - 1).contains(i)) {
            points.remove(i);
            self.change(|s| s.set_curve(points));
        }
        self.commit("Curve", true);
    }

    /// The curve as SVG path commands in a unit square, with y pointing down.
    pub fn curve_path(&self) -> String {
        use std::fmt::Write;
        let table = curve_table(&self.settings().curve);
        let mut path = String::new();
        for (i, y) in table.iter().enumerate().step_by(5) {
            let letter = if i == 0 { 'M' } else { 'L' };
            let _ = write!(path, "{letter} {:.4} {:.4} ", i as f32 / 255.0, 1.0 - y);
        }
        path
    }

    pub fn use_as_shot(&mut self) {
        self.edit("White balance", |s| s.white_balance = None);
    }

    pub fn set_neutral(&mut self, light: WhiteBalance) {
        self.edit("White balance", |s| {
            Slider::Temperature.set(s, light.kelvin, Some(light));
            Slider::Tint.set(s, light.tint, Some(light));
        });
    }
}

// What part of the photo is on screen.
impl Model {
    /// The upright size, including any extra turns.
    fn photo_size(&self) -> Option<(u32, u32)> {
        let (w, h) = self.frame?;
        Some(if self.settings().turns % 2 == 1 { (h, w) } else { (w, h) })
    }

    pub fn placement(&self) -> Option<Placement> {
        let photo = self.photo_size()?;
        let area = [self.area.0, self.area.1];
        let crop = self.settings().crop;
        if let Tool::Crop(_) = self.tool {
            let canvas = Canvas::whole(photo, crop.map_or(0.0, |c| c.angle));
            return Some(Placement::fitted(canvas, area, 28.0 * self.scale));
        }
        let canvas = Canvas::cropped(photo, crop);
        Some(match self.zoom {
            None => Placement::fitted(canvas, area, 0.0),
            Some(zoom) => Placement::zoomed(canvas, area, zoom, self.centre),
        })
    }

    /// Changes the zoom, keeping whatever is at `at` in place.
    fn zoom_to(&mut self, zoom: Option<f32>, at: [f32; 2]) {
        let Some(now) = self.placement() else { return };
        if let Some(zoom) = zoom {
            let held = now.to_canvas(at);
            let size = [now.canvas.width, now.canvas.height];
            let area = [self.area.0, self.area.1];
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
    fn keep_in_view(&mut self) {
        let (Some(zoom), Some(now)) = (self.zoom, self.placement()) else { return };
        let size = [now.canvas.width * zoom, now.canvas.height * zoom];
        let area = [self.area.0, self.area.1];
        self.centre = std::array::from_fn(|i| {
            let half = area[i] / 2.0 / size[i];
            if half >= 0.5 { 0.5 } else { self.centre[i].clamp(half, 1.0 - half) }
        });
    }

    fn fit_zoom(&self) -> Option<f32> {
        let photo = self.photo_size()?;
        let canvas = Canvas::cropped(photo, self.settings().crop);
        Some(Placement::fitted(canvas, [self.area.0, self.area.1], 0.0).zoom)
    }

    /// Between fitted and 100%, at a point in interface units.
    pub fn toggle_zoom(&mut self, x: f32, y: f32) {
        let next = if self.zoom.is_some() { None } else { Some(1.0) };
        self.zoom_to(next, [x * self.scale, y * self.scale]);
    }

    fn zoom_step(&mut self, up: bool) {
        const STEPS: [f32; 7] = [0.125, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0];
        let Some(fit) = self.fit_zoom() else { return };
        let now = self.zoom.unwrap_or(fit);
        let next = if up {
            STEPS.into_iter().find(|s| *s > now * 1.01).or(self.zoom)
        } else {
            STEPS.into_iter().rev().find(|s| *s < now * 0.99 && *s > fit)
        };
        self.zoom_to(next, [self.area.0 / 2.0, self.area.1 / 2.0]);
    }

    /// Zooms smoothly about the pointer. Zooming right out returns to fit.
    pub fn zoom_by(&mut self, factor: f32) {
        if self.grid_view || !matches!(self.tool, Tool::None) {
            return;
        }
        let Some(fit) = self.fit_zoom() else { return };
        let next = (self.zoom.unwrap_or(fit) * factor).min(8.0);
        self.zoom_to((next > fit).then_some(next), self.pointer);
    }

    pub fn zoom_label(&self) -> String {
        match self.zoom {
            _ if self.grid_view => String::new(),
            None => "Fit".into(),
            Some(zoom) => format!("{:.0}%", zoom * 100.0),
        }
    }
}

// Cropping.
impl Model {
    pub fn toggle_crop(&mut self) {
        if let Tool::Crop(_) = self.tool {
            self.finish_drag();
            self.tool = Tool::None;
        } else if let (Some(photo), true) = (self.photo_size(), self.can_edit()) {
            self.finish_drag();
            self.grid_view = false;
            let before = self.settings();
            let original = photo.0 as f32 / photo.1 as f32;
            let now = before.crop.map_or(original, |c| c.ratio(photo));
            // Start with whichever listed shape the crop already has.
            let same = |r: f32| (now / r - 1.0).abs() < 2e-3 || (now * r - 1.0).abs() < 2e-3;
            let ratio = if same(original) {
                ORIGINAL
            } else {
                RATIOS.iter().position(|(_, r)| r.is_some_and(same)).unwrap_or(0)
            };
            let held_ratio = (ratio != 0).then_some(now);
            self.tool = Tool::Crop(CropTool { ratio, held_ratio, drag: None, before });
        }
        self.dirty = true;
    }

    fn cancel_crop(&mut self) {
        let tool = std::mem::take(&mut self.tool);
        if let Tool::Crop(CropTool { before, .. }) = tool {
            self.edit("Cancel crop", |s| *s = before);
        }
        self.dirty = true;
    }

    pub fn set_ratio(&mut self, choice: usize) {
        let Some(photo) = self.photo_size() else { return };
        let crop = self.settings().crop.unwrap_or(Crop::FULL);
        let Tool::Crop(tool) = &mut self.tool else { return };
        tool.ratio = choice.min(RATIOS.len() - 1);
        let wide = crop.ratio(photo) >= 1.0;
        let wanted = match tool.ratio {
            0 => None,
            ORIGINAL => Some(photo.0 as f32 / photo.1 as f32),
            i => RATIOS[i].1.map(|r| if wide { r } else { 1.0 / r }),
        };
        tool.held_ratio = wanted;
        if let Some(ratio) = wanted {
            self.edit("Crop", |s| {
                let crop = crop.with_ratio(ratio, photo);
                s.crop = (!crop.is_full()).then_some(crop);
            });
        }
    }

    /// Turns the crop's shape on its side.
    fn swap_ratio(&mut self) {
        let Some(photo) = self.photo_size() else { return };
        let crop = self.settings().crop.unwrap_or(Crop::FULL);
        let Tool::Crop(tool) = &mut self.tool else { return };
        let ratio = 1.0 / crop.ratio(photo);
        tool.held_ratio = tool.held_ratio.map(|_| ratio);
        self.edit("Crop", |s| s.crop = Some(crop.with_ratio(ratio, photo)));
    }

    pub fn reset_crop(&mut self) {
        self.edit("Reset crop", |s| s.crop = None);
        self.set_ratio(ORIGINAL);
    }

    /// The crop frame in output pixels: left, top, width, height.
    pub fn crop_frame(&self) -> Option<[f32; 4]> {
        let (Tool::Crop(_), Some(photo), Some(placed)) =
            (&self.tool, self.photo_size(), self.placement())
        else {
            return None;
        };
        let crop = self.settings().crop.unwrap_or(Crop::FULL);
        let centre =
            placed.canvas.photo_to_canvas([crop.x * photo.0 as f32, crop.y * photo.1 as f32]);
        let [x, y] = placed.canvas_to_output(centre);
        let [w, h] = crop.pixels(photo).map(|v| v * placed.zoom);
        Some([x - w / 2.0, y - h / 2.0, w, h])
    }

    /// Which part of the crop frame is under a point in output pixels.
    fn grip_at(&self, [x, y]: [f32; 2]) -> Option<Grip> {
        let [left, top, width, height] = self.crop_frame()?;
        let reach = 12.0 * self.scale;
        // Opposite handles stay apart on tiny frames.
        let side = |at: f32, size: f32| {
            let reach_in = reach.min(size / 4.0);
            if at < -reach || at > size + reach {
                None
            } else if at < reach_in {
                Some(-1)
            } else if at > size - reach_in {
                Some(1)
            } else {
                Some(0)
            }
        };
        Some(match (side(x - left, width), side(y - top, height)) {
            (Some(0), Some(0)) => Grip::Move,
            (Some(h), Some(v)) => Grip::Handle(h, v),
            _ => Grip::Turn,
        })
    }

    fn crop_drag(&mut self, at: [f32; 2]) {
        let (Some(photo), Some(placed), Some(frame)) =
            (self.photo_size(), self.placement(), self.crop_frame())
        else {
            return;
        };
        let Tool::Crop(CropTool { drag: Some((grip, start, from)), held_ratio, .. }) = &self.tool
        else {
            return;
        };
        let (grip, start, from, ratio) = (*grip, *start, *from, *held_ratio);
        let delta = [(at[0] - from[0]) / placed.zoom, (at[1] - from[1]) / placed.zoom];
        let crop = match grip {
            Grip::Handle(h, v) => start.resized(photo, (h, v), delta, ratio),
            // The frame follows the hand.
            Grip::Move => start.moved(photo, delta),
            Grip::Turn => {
                let centre = [frame[0] + frame[2] / 2.0, frame[1] + frame[3] / 2.0];
                let angle = |p: [f32; 2]| (p[1] - centre[1]).atan2(p[0] - centre[0]).to_degrees();
                let turned = (angle(at) - angle(from) + 540.0).rem_euclid(360.0) - 180.0;
                start.with_angle(((start.angle + turned) * 10.0).round() / 10.0, photo)
            }
        };
        self.change(|s| s.crop = (!crop.is_full()).then_some(crop));
    }
}

// The photo area: mouse, trackpad and the library grid.
impl Model {
    pub fn grid_layout(&self) -> GridLayout {
        GridLayout::new(self.area.0, 170.0 * self.scale, 8.0 * self.scale)
    }

    pub fn pressed(&mut self, x: f32, y: f32) {
        let at = [x * self.scale, y * self.scale];
        self.pointer = at;
        self.finish_drag();
        if self.grid_view {
            return;
        }
        let grip = self.grip_at(at);
        let crop = self.settings().crop.unwrap_or(Crop::FULL);
        match &mut self.tool {
            Tool::Crop(tool) => tool.drag = grip.map(|grip| (grip, crop, at)),
            Tool::PickNeutral => {
                if let (Some(placed), Some((w, h))) = (self.placement(), self.photo_size()) {
                    let [px, py] = placed.to_photo(at);
                    if (0.0..w as f32).contains(&px) && (0.0..h as f32).contains(&py) {
                        self.actions.push(Action::PickNeutral([px, py]));
                        self.tool = Tool::None;
                    }
                }
            }
            Tool::None => self.pan = self.zoom.map(|_| (self.centre, at)),
        }
    }

    pub fn dragged(&mut self, x: f32, y: f32) {
        let at = [x * self.scale, y * self.scale];
        self.pointer = at;
        if let Tool::Crop(_) = self.tool {
            self.crop_drag(at);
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
        if self.grid_view {
            return Pointer::Arrow;
        }
        let grip = match &self.tool {
            Tool::PickNeutral => return Pointer::Cross,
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
        if self.grid_view {
            let end = self.grid_layout().content_height(self.grid_count) - self.area.1;
            self.scroll = (self.scroll - dy * self.scale).clamp(0.0, end.max(0.0));
            self.dirty = true;
        } else if command {
            self.zoom_by((dy / 200.0).exp());
        } else if let (Some(_), Some(placed), Tool::None) =
            (self.zoom, self.placement(), &self.tool)
        {
            self.centre[0] -= dx * self.scale / (placed.canvas.width * placed.zoom);
            self.centre[1] -= dy * self.scale / (placed.canvas.height * placed.zoom);
            self.keep_in_view();
            self.dirty = true;
        }
    }

    pub fn clicked(&mut self, x: f32, y: f32) {
        if !self.grid_view || self.files.is_empty() {
            return;
        }
        let (x, y) = (x * self.scale, y * self.scale + self.scroll);
        if let Some(cell) = self.grid_layout().hit(self.grid_count, x, y) {
            self.go_to(cell % self.files.len());
        }
    }

    pub fn double_clicked(&mut self, x: f32, y: f32) {
        if self.grid_view {
            self.show_grid(false);
        } else {
            match self.tool {
                Tool::Crop(_) => self.toggle_crop(),
                Tool::PickNeutral => {}
                Tool::None => self.toggle_zoom(x, y),
            }
        }
    }

    pub fn show_grid(&mut self, on: bool) {
        if self.grid_view != on {
            self.finish_drag();
            self.tool = Tool::None;
            self.grid_view = on;
            self.actions.push(Action::ViewChanged);
            if on {
                self.reveal_current();
            }
        }
        self.dirty = true;
    }

    /// Scrolls the grid just enough to show the current photo.
    fn reveal_current(&mut self) {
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
        if let Some(next) = self.index.checked_add_signed(by) {
            self.go_to(next);
        }
    }

    /// Called once a new photo is showing.
    pub fn shown(&mut self) {
        if self.grid_view {
            self.reveal_current();
        }
    }
}

// The keyboard.
impl Model {
    /// Handles a key press. Returns false if it means nothing here.
    pub fn key(&mut self, text: &str, command: bool, shift: bool, alt: bool) -> bool {
        use slint::platform::Key;
        let is = |key: Key| text.chars().eq([char::from(key)]);
        let develop = !self.grid_view;
        let cropping = matches!(self.tool, Tool::Crop(_));
        if is(Key::LeftArrow) {
            self.step(-1);
        } else if is(Key::RightArrow) {
            self.step(1);
        } else if is(Key::UpArrow) || is(Key::DownArrow) {
            let up = is(Key::UpArrow);
            if develop {
                self.step_selected(if up { 1.0 } else { -1.0 }, shift);
            } else {
                let columns = self.grid_layout().columns as isize;
                self.step(if up { -columns } else { columns });
            }
        } else if is(Key::Escape) {
            if self.export_open {
                self.export_open = false;
            } else if cropping {
                self.cancel_crop();
            } else if self.tool == Tool::PickNeutral {
                self.tool = Tool::None;
            } else {
                return false;
            }
        } else if is(Key::Return) {
            if cropping {
                self.toggle_crop();
            } else if self.grid_view {
                self.show_grid(false);
            } else {
                return false;
            }
        } else {
            let middle = (self.area.0 / 2.0 / self.scale, self.area.1 / 2.0 / self.scale);
            match (text.to_lowercase().as_str(), command, shift, alt) {
                ("g", false, false, false) => self.show_grid(true),
                ("d", false, false, false) => self.show_grid(false),
                ("r", false, false, false) => self.toggle_crop(),
                ("x", false, false, false) if cropping => self.swap_ratio(),
                ("w", false, false, false) if develop && self.can_edit() => {
                    let on = self.tool != Tool::PickNeutral;
                    self.finish_drag();
                    self.tool = if on { Tool::PickNeutral } else { Tool::None };
                    self.dirty = true;
                }
                ("j", false, false, false) => {
                    let on = !(self.warnings.highlights || self.warnings.shadows);
                    self.warnings = Warnings { highlights: on, shadows: on };
                    self.dirty = true;
                }
                (".", false, false, false) => self.select(1),
                (",", false, false, false) => self.select(-1),
                ("z" | " ", false, false, false) if develop && !cropping => {
                    // Zoom where the pointer is, if it is over the photo.
                    let [x, y] = self.pointer.map(|v| v / self.scale);
                    let over =
                        (0.0..middle.0 * 2.0).contains(&x) && (0.0..middle.1 * 2.0).contains(&y);
                    let at = if over { (x, y) } else { middle };
                    self.toggle_zoom(at.0, at.1);
                }
                ("=" | "+", true, _, false) if develop => self.zoom_step(true),
                ("-", true, _, false) if develop => self.zoom_step(false),
                ("0", true, false, false) if develop => self.zoom_to(None, [0.0, 0.0]),
                ("[", true, false, false) => self.turn(3),
                ("]", true, false, false) => self.turn(1),
                ("z", true, false, false) => self.undo(),
                ("z", true, true, false) => self.redo(),
                ("r", true, true, false) => self.reset(),
                ("o", true, false, false) => self.actions.push(Action::ChooseFolder),
                ("e", true, true, false) => self.export_open = !self.export_open,
                ("e", true, true, true) => {
                    self.actions.push(Action::Export(ExportScope::ThisPhoto));
                }
                _ => return false,
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use slint::platform::Key;

    use super::*;

    const SHOT: WhiteBalance = WhiteBalance { kelvin: 5200.0, tint: 10.0 };

    /// A model showing a 6000x4000 photo in a 1500x1000 area.
    fn model() -> Model {
        let mut model = Model::default();
        let files: Vec<PathBuf> = ["a.cr3", "b.cr3", "c.cr3"].map(PathBuf::from).into();
        model.open(None, files);
        model.area = (1500.0, 1000.0);
        ready(&mut model);
        model
    }

    fn id(name: &str) -> PhotoId {
        // Tests run at the same time, so each call needs a file of its own.
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let call = CALLS.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("pm-model-{call}-{}", std::process::id()));
        std::fs::write(&path, name).unwrap();
        let id = PhotoId::of(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        id
    }

    fn ready(model: &mut Model) {
        let index = model.index;
        model.add_document(index, id(&index.to_string()), Settings::default());
        (model.frame, model.as_shot) = (Some((6000, 4000)), Some(SHOT));
    }

    fn row(slider: Slider) -> usize {
        Slider::ALL.iter().position(|s| *s == slider).unwrap()
    }

    fn press(model: &mut Model, key: Key) {
        assert!(model.key(&char::from(key).to_string(), false, false, false));
    }

    #[test]
    fn a_drag_is_one_step_and_saves_once() {
        let mut m = model();
        m.row_grab(row(Slider::Exposure));
        for i in 1..=10 {
            m.row_drag(i as f32 * 0.01);
        }
        assert_eq!(m.settings().exposure, 1.0);
        assert!(m.actions.is_empty(), "nothing is saved until the slider is let go");
        m.let_go();
        assert!(matches!(&m.actions[..], [Action::Save(s)] if s.settings.exposure == 1.0));
        m.key("z", true, false, false);
        assert_eq!(m.settings(), Settings::default());
        m.key("z", true, true, false);
        assert_eq!(m.settings().exposure, 1.0);
    }

    #[test]
    fn leaving_a_photo_keeps_an_unfinished_drag() {
        let mut m = model();
        m.row_grab(row(Slider::Contrast));
        m.row_drag(0.1);
        m.show(1);
        assert!(matches!(&m.actions[..], [Action::Save(s)] if s.photo == PathBuf::from("a.cr3")));
        assert!(m.is_edited(0) && !m.is_edited(1));
        assert_eq!(m.edited(), [0]);
    }

    #[test]
    fn nothing_changes_before_the_saved_edit_has_loaded() {
        let mut m = Model::default();
        m.open(None, vec!["a.cr3".into()]);
        m.row_grab(row(Slider::Exposure));
        m.row_drag(0.2);
        m.let_go();
        m.curve_press(0.5, 0.7);
        m.reset();
        assert!(m.actions.is_empty() && !m.can_edit());
    }

    #[test]
    fn undo_survives_a_visit_to_another_folder() {
        let mut m = model();
        m.row_type(row(Slider::Shadows), "40");
        m.open(None, vec!["elsewhere.cr3".into()]);
        m.open(None, vec!["a.cr3".into()]);
        // What is on disk is ignored in favour of what is in memory.
        m.add_document(0, id("0"), Settings::default());
        assert_eq!(m.settings().shadows, 40.0);
        m.undo();
        assert_eq!(m.settings().shadows, 0.0);
    }

    #[test]
    fn typed_values_are_understood_or_ignored() {
        let mut m = model();
        m.row_type(row(Slider::Exposure), " +1,5 ");
        assert_eq!(m.settings().exposure, 1.5);
        m.row_type(row(Slider::Temperature), "6500K");
        assert_eq!(m.settings().white_balance, Some(WhiteBalance { kelvin: 6500.0, tint: 10.0 }));
        for nonsense in ["", "bright", "NaN", "inf"] {
            m.row_type(row(Slider::Exposure), nonsense);
        }
        assert_eq!(m.settings().exposure, 1.5);
        m.row_reset(row(Slider::Temperature));
        assert_eq!(m.settings().white_balance, None);
    }

    #[test]
    fn arrow_keys_adjust_the_selected_slider_as_one_step() {
        let mut m = model();
        m.key(".", false, false, false);
        m.key(".", false, false, false);
        m.key(".", false, false, false);
        for _ in 0..4 {
            press(&mut m, Key::UpArrow);
        }
        assert_eq!(m.settings().exposure, 0.4);
        m.undo();
        assert_eq!(m.settings().exposure, 0.0);
    }

    #[test]
    fn curve_points_cannot_cross_and_can_be_removed() {
        let mut m = model();
        m.curve_press(0.5, 0.5);
        m.curve_drag(5.0, -3.0);
        m.let_go();
        let points = m.curve_points();
        assert!(points.len() == 3 && points.windows(2).all(|w| w[0].x < w[1].x));
        m.curve_remove(points[1].x, points[1].y);
        assert_eq!(m.settings(), Settings::default());
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let mut m = model();
        let at = [1200.0, 300.0];
        let before = m.placement().unwrap().to_photo(at);
        m.toggle_zoom(at[0], at[1]);
        let after = m.placement().unwrap().to_photo(at);
        assert_eq!(m.placement().unwrap().zoom, 1.0);
        assert!((0..2).all(|i| (before[i] - after[i]).abs() < 1.0), "{before:?} {after:?}");
        m.hovered(at[0], at[1]);
        m.zoom_by(1.5);
        let after = m.placement().unwrap().to_photo(at);
        assert!((0..2).all(|i| (before[i] - after[i]).abs() < 1.5), "{before:?} {after:?}");
        m.zoom_by(0.01);
        assert_eq!(m.zoom, None);
    }

    #[test]
    fn panning_follows_the_hand_and_stops_at_the_edge() {
        let mut m = model();
        m.scale = 2.0;
        m.toggle_zoom(375.0, 250.0);
        let photo_at =
            |m: &Model, x: f32, y: f32| m.placement().unwrap().to_photo([x * 2.0, y * 2.0]);
        let held = photo_at(&m, 100.0, 100.0);
        m.pressed(100.0, 100.0);
        m.dragged(300.0, 150.0);
        let now = photo_at(&m, 300.0, 150.0);
        assert!((0..2).all(|i| (held[i] - now[i]).abs() < 1.1), "{held:?} {now:?}");
        m.dragged(99999.0, 99999.0);
        let corner = photo_at(&m, 0.0, 0.0);
        assert!(corner.iter().all(|v| v.abs() < 1.1), "{corner:?}");
    }

    #[test]
    fn the_crop_corner_follows_the_hand() {
        let mut m = model();
        m.toggle_crop();
        let [left, top, width, height] = m.crop_frame().unwrap();
        // Free shape, then pull the bottom right corner in.
        m.set_ratio(0);
        m.pressed(left + width, top + height);
        assert_eq!(m.pointer_shape(), Pointer::Falling);
        m.dragged(left + width - 300.0, top + height - 100.0);
        m.let_go();
        let frame = m.crop_frame().unwrap();
        for (got, want) in frame.iter().zip([left, top, width - 300.0, height - 100.0]) {
            assert!((got - want).abs() < 1.0, "{frame:?}");
        }
        press(&mut m, Key::Return);
        assert_eq!(m.tool, Tool::None);
        assert!(m.settings().crop.is_some());
        m.undo();
        assert_eq!(m.settings().crop, None);
    }

    #[test]
    fn escape_undoes_everything_done_while_cropping() {
        let mut m = model();
        m.row_type(row(Slider::Exposure), "1");
        m.toggle_crop();
        m.set_ratio(2);
        m.row_type(Row::ANGLE, "3");
        assert!(m.settings().crop.is_some_and(|c| c.angle == 3.0));
        press(&mut m, Key::Escape);
        assert_eq!(m.settings(), Settings { exposure: 1.0, ..Default::default() });
    }

    #[test]
    fn a_square_crop_stays_square_when_resized() {
        let mut m = model();
        m.toggle_crop();
        m.set_ratio(2);
        let [left, top, ..] = m.crop_frame().unwrap();
        m.pressed(left, top);
        m.dragged(left + 200.0, top + 20.0);
        let [_, _, width, height] = m.crop_frame().unwrap();
        assert!((width - height).abs() < 0.5, "{width} {height}");
    }

    #[test]
    fn turning_a_photo_swaps_its_shape() {
        let mut m = model();
        m.key("]", true, false, false);
        let canvas = m.placement().unwrap().canvas;
        assert_eq!((canvas.width, canvas.height), (4000.0, 6000.0));
        m.key("[", true, false, false);
        assert_eq!(m.settings(), Settings::default());
    }

    #[test]
    fn the_picker_reports_the_photo_pixel_that_was_clicked() {
        let mut m = model();
        m.key("w", false, false, false);
        // The photo fills the area at a quarter of its size.
        m.pressed(750.0, 250.0);
        let [Action::PickNeutral([x, y])] = m.actions[..] else { panic!("{:?}", m.actions) };
        assert!((x - 3000.0).abs() < 1.0 && (y - 1000.0).abs() < 1.0, "{x} {y}");
        assert_eq!(m.tool, Tool::None);
    }

    #[test]
    fn stepping_stops_at_the_ends() {
        let mut m = model();
        press(&mut m, Key::LeftArrow);
        assert!(m.actions.is_empty());
        press(&mut m, Key::RightArrow);
        assert_eq!(m.actions, [Action::Show(1)]);
    }
}
