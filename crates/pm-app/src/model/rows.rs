//! Sliders, curves, colour wheels and picked colours: everything that changes a
//! value by dragging.

use std::fmt::Write;
use std::time::{Duration, Instant};

use pm_edit::{
    Crop, CurvePoint, MOST_POINTS, PointColour, STRAIGHT, Settings, Slider, WhiteBalance,
    curve_table, region_points,
};

use super::{Model, Tool};

/// Anything that looks and works like a slider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Slider(Slider),
    /// Straightening.
    Angle,
    ProfileAmount,
    /// These four belong to the picked colour that is selected.
    PointHue,
    PointSaturation,
    PointLuminance,
    PointRange,
    /// How strongly the last preset was applied.
    PresetAmount,
}

/// Rows that are not simply a setting.
const OTHERS: [Row; 7] = [
    Row::Angle,
    Row::ProfileAmount,
    Row::PointHue,
    Row::PointSaturation,
    Row::PointLuminance,
    Row::PointRange,
    Row::PresetAmount,
];

impl Row {
    /// A number for the interface to refer to it by.
    pub fn id(self) -> usize {
        match self {
            Self::Slider(slider) => slider.index(),
            other => {
                let at = OTHERS.iter().position(|o| *o == other);
                Slider::ALL.len() + at.unwrap_or_default()
            }
        }
    }

    pub fn at(id: usize) -> Option<Self> {
        Slider::at(id)
            .map(Self::Slider)
            .or_else(|| OTHERS.get(id.checked_sub(Slider::ALL.len())?).copied())
    }

    /// The name next to the slider.
    pub fn label(self) -> &'static str {
        match self {
            Self::Slider(slider) => slider.label(),
            Self::Angle => "Straighten",
            Self::ProfileAmount | Self::PresetAmount => "Amount",
            Self::PointHue => "Hue",
            Self::PointSaturation => "Saturation",
            Self::PointLuminance => "Luminance",
            Self::PointRange => "Range",
        }
    }

    /// A name that makes sense away from its section, such as "Sharpen amount".
    pub fn full_name(self) -> String {
        match self {
            Self::Slider(slider) => {
                let mut name = String::new();
                for (i, letter) in format!("{slider:?}").chars().enumerate() {
                    if i > 0 && letter.is_uppercase() {
                        name.push(' ');
                        name.extend(letter.to_lowercase());
                    } else {
                        name.push(letter);
                    }
                }
                name
            }
            Self::Angle => "Straighten".into(),
            Self::ProfileAmount => "Profile amount".into(),
            Self::PresetAmount => "Preset amount".into(),
            _ => "Point colour".into(),
        }
    }

    fn range(self) -> (f32, f32) {
        match self {
            Self::Slider(slider) => slider.range(),
            Self::Angle => (-Crop::MAX_ANGLE, Crop::MAX_ANGLE),
            Self::ProfileAmount | Self::PresetAmount => (0.0, 200.0),
            Self::PointRange => (0.0, 100.0),
            _ => (-100.0, 100.0),
        }
    }

    fn position(self, value: f32) -> f32 {
        if let Self::Slider(slider) = self {
            return slider.position(value);
        }
        let (low, high) = self.range();
        ((value - low) / (high - low)).clamp(0.0, 1.0)
    }

    fn value_at(self, position: f32) -> f32 {
        if let Self::Slider(slider) = self {
            return slider.value_at(position);
        }
        let (low, high) = self.range();
        low + (high - low) * position
    }

    fn step(self) -> f32 {
        match self {
            Self::Slider(slider) => slider.step(),
            Self::Angle => 0.1,
            _ => 1.0,
        }
    }

    fn text(self, value: f32) -> String {
        match self {
            Self::Slider(slider) => slider.text(value),
            Self::Angle => format!("{:.1}°", value + 0.0),
            Self::ProfileAmount | Self::PresetAmount => format!("{value:.0}%"),
            Self::PointRange => format!("{value:.0}"),
            _ if value == 0.0 => "0".into(),
            _ => format!("{value:+.0}"),
        }
    }
}

/// What a row should show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowState {
    pub id: usize,
    pub label: &'static str,
    pub text: String,
    /// From 0 to 1 along the slider.
    pub position: f32,
    /// Where the value would be if it were unchanged.
    pub origin: f32,
    pub changed: bool,
    pub selected: bool,
}

/// A row being dragged, with everything needed to work out where it goes.
#[derive(Clone, Debug)]
pub(super) struct Grabbed {
    pub row: Row,
    position: f32,
    crop: Crop,
}

/// Which curve the editor shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Channel {
    #[default]
    All,
    Red,
    Green,
    Blue,
    /// The four region sliders. Their curve has no points to drag.
    Regions,
}

impl Channel {
    pub const ALL: [Self; 5] = [Self::All, Self::Red, Self::Green, Self::Blue, Self::Regions];

    fn points(self, settings: &mut Settings) -> Option<&mut Vec<CurvePoint>> {
        match self {
            Self::All => Some(&mut settings.curve),
            Self::Red => Some(&mut settings.curve_red),
            Self::Green => Some(&mut settings.curve_green),
            Self::Blue => Some(&mut settings.curve_blue),
            Self::Regions => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All | Self::Regions => "Curve",
            Self::Red => "Red curve",
            Self::Green => "Green curve",
            Self::Blue => "Blue curve",
        }
    }
}

/// The three-way and overall wheels, in the order of their tabs.
pub const WHEELS: [[Slider; 3]; 4] = [
    [Slider::ShadowsHue, Slider::ShadowsSaturation, Slider::ShadowsLuminance],
    [Slider::MidtonesHue, Slider::MidtonesSaturation, Slider::MidtonesLuminance],
    [Slider::HighlightsHue, Slider::HighlightsSaturation, Slider::HighlightsLuminance],
    [Slider::GlobalHue, Slider::GlobalSaturation, Slider::GlobalLuminance],
];

/// Kinds of light to choose by name, with the camera's own first.
pub const LIGHTS: [(&str, Option<WhiteBalance>); 7] = {
    const fn light(kelvin: f32, tint: f32) -> Option<WhiteBalance> {
        Some(WhiteBalance { kelvin, tint })
    }
    [
        ("As shot", None),
        ("Daylight", light(5500.0, 10.0)),
        ("Cloudy", light(6500.0, 10.0)),
        ("Shade", light(7500.0, 10.0)),
        ("Tungsten", light(2850.0, 0.0)),
        ("Fluorescent", light(3800.0, 21.0)),
        ("Flash", light(5500.0, 0.0)),
    ]
};

// Sliders.
impl Model {
    fn value(&self, row: Row) -> Option<f32> {
        let settings = self.settings();
        let point = || settings.point_colours.get(self.point);
        match row {
            Row::Slider(slider) => slider.get(&settings).or_else(|| self.unchanged(row)),
            Row::Angle => Some(settings.crop.map_or(0.0, |c| c.angle)),
            Row::ProfileAmount => settings.profile.map(|p| p.amount),
            Row::PointHue => point().map(|p| p.hue_shift),
            Row::PointSaturation => point().map(|p| p.saturation_shift),
            Row::PointLuminance => point().map(|p| p.luminance_shift),
            Row::PointRange => point().map(|p| p.range),
            Row::PresetAmount => self.applied().map(|a| a.amount),
        }
    }

    /// The value a row has before anyone touches it.
    fn unchanged(&self, row: Row) -> Option<f32> {
        match row {
            Row::Slider(Slider::Temperature) => self.as_shot.map(|wb| wb.kelvin),
            Row::Slider(Slider::Tint) => self.as_shot.map(|wb| wb.tint),
            Row::Slider(slider) => Some(slider.default_value()),
            Row::ProfileAmount | Row::PresetAmount => Some(100.0),
            Row::PointRange => Some(50.0),
            _ => Some(0.0),
        }
    }

    pub(super) fn set(&mut self, row: Row, value: f32) {
        let as_shot = self.as_shot;
        let at = self.point;
        let (low, high) = row.range();
        let whole = value.round().clamp(low, high) + 0.0;
        match row {
            Row::Slider(Slider::Temperature | Slider::Tint) if as_shot.is_none() => {}
            Row::Slider(slider) => self.change(|s| slider.set(s, value, as_shot)),
            Row::Angle => {
                let start = self.grabbed.as_ref().map(|g| g.crop);
                let Some(photo) = self.photo_size() else { return };
                let angle = (value * 10.0).round() / 10.0;
                self.change(|s| {
                    let crop = start.or(s.crop).unwrap_or(Crop::FULL).with_angle(angle, photo);
                    s.crop = (!crop.is_full()).then_some(crop);
                });
            }
            Row::ProfileAmount => self.change(|s| {
                if let Some(profile) = &mut s.profile {
                    profile.amount = whole;
                }
            }),
            Row::PresetAmount => self.set_preset_amount(whole),
            _ => self.change(|s| {
                let Some(p) = s.point_colours.get_mut(at) else { return };
                let field = match row {
                    Row::PointHue => &mut p.hue_shift,
                    Row::PointSaturation => &mut p.saturation_shift,
                    Row::PointLuminance => &mut p.luminance_shift,
                    _ => &mut p.range,
                };
                *field = whole;
            }),
        }
    }

    /// Finishes a change to a row, naming it and its new value in the history.
    pub(super) fn commit_row(&mut self, row: Row, merge: bool) {
        let detail = self.value(row).map(|v| row.text(v)).unwrap_or_default();
        if let (Row::PresetAmount, Some(applied)) = (row, self.applied()) {
            let label = applied.label();
            return self.commit(&label, &detail, true);
        }
        self.commit(&row.full_name(), &detail, merge);
    }

    pub fn row_state(&self, row: Row) -> RowState {
        let blank = RowState { id: row.id(), label: row.label(), ..Default::default() };
        let Some(value) = self.value(row) else { return RowState { text: "–".into(), ..blank } };
        let unchanged = self.unchanged(row).unwrap_or(value);
        RowState {
            text: row.text(value),
            position: row.position(value),
            origin: row.position(unchanged),
            changed: value != unchanged,
            selected: self.selected == Some(row),
            ..blank
        }
    }

    pub fn row_grab(&mut self, id: usize) {
        self.finish_drag();
        let Some(row) = Row::at(id) else { return };
        if let Some(value) = self.value(row) {
            let crop = self.settings().crop.unwrap_or(Crop::FULL);
            self.grabbed = Some(Grabbed { row, position: row.position(value), crop });
            self.selected = Some(row);
            self.dirty = true;
        }
    }

    /// Moves a grabbed row by a fraction of its length since it was grabbed.
    pub fn row_drag(&mut self, by: f32) {
        let Some(Grabbed { row, position, .. }) = self.grabbed else { return };
        self.set(row, row.value_at((position + by).clamp(0.0, 1.0)));
    }

    /// Small changes close together count as one step.
    fn nudge(&mut self, row: Row, value: f32) {
        let recent = self.last_nudge.is_some_and(|t| t.elapsed() < Duration::from_secs(1));
        self.set(row, value);
        self.commit_row(row, recent);
        self.last_nudge = Some(Instant::now());
    }

    pub fn row_reset(&mut self, id: usize) {
        self.finish_drag();
        let as_shot = self.as_shot;
        match Row::at(id) {
            Some(Row::Slider(slider)) => self.change(|s| slider.reset(s, as_shot)),
            Some(row) => {
                if let Some(value) = self.unchanged(row) {
                    self.set(row, value);
                }
            }
            None => return,
        }
        if let Some(row) = Row::at(id) {
            self.commit_row(row, false);
        }
    }

    /// Takes a typed value. Anything that is not a number is ignored.
    pub fn row_type(&mut self, id: usize, text: &str) {
        let text = text.trim().trim_end_matches(['°', '%', 'K', 'k']).replace('−', "-");
        if let (Some(row), Ok(value)) = (Row::at(id), text.replace(',', ".").parse::<f32>())
            && value.is_finite()
        {
            self.finish_drag();
            self.set(row, value);
            self.commit_row(row, false);
        }
    }

    /// Chooses the next or previous slider for the keyboard, out of those that
    /// are on show.
    pub(super) fn select_row(&mut self, by: isize) {
        let rows = self.rows_on_show();
        let count = rows.len() as isize;
        if count == 0 {
            return;
        }
        let now = self.selected.and_then(|row| rows.iter().position(|r| *r == row));
        let next = now.map_or(if by > 0 { 0 } else { count - 1 }, |i| i as isize + by);
        self.selected = Some(rows[next.rem_euclid(count) as usize]);
    }

    /// Opens the section a slider is in and selects it.
    pub fn go_to_row(&mut self, row: Row) {
        self.show_row(row);
        self.selected = Some(row);
    }

    pub(super) fn step_selected(&mut self, direction: f32, coarse: bool) {
        let Some(row) = self.selected else { return };
        let Some(value) = self.value(row) else { return };
        let step = if coarse { row.step() * 5.0 } else { row.step() };
        self.nudge(row, value + direction * step);
    }

    pub fn use_light(&mut self, choice: usize) {
        let Some((name, light)) = LIGHTS.get(choice) else { return };
        self.edit("White balance", name, |s| s.white_balance = *light);
    }

    /// Which of [`LIGHTS`] the photo uses, if it is one of them.
    pub fn light(&self) -> Option<usize> {
        let now = self.settings().white_balance;
        LIGHTS.iter().position(|(_, light)| *light == now)
    }

    pub fn set_neutral(&mut self, light: WhiteBalance) {
        self.edit("White balance", "picked", |s| {
            Slider::Temperature.set(s, light.kelvin, Some(light));
            Slider::Tint.set(s, light.tint, Some(light));
        });
    }
}

// Curves.
impl Model {
    /// The points of the curve on show. A straight line has its two ends.
    pub fn curve_points(&self) -> Vec<CurvePoint> {
        let points = self.channel.points(&mut self.settings()).map(std::mem::take);
        match points {
            Some(points) if points.is_empty() => STRAIGHT.to_vec(),
            Some(points) => points,
            None => Vec::new(),
        }
    }

    fn set_curve(&mut self, mut points: Vec<CurvePoint>) {
        if points[..] == STRAIGHT {
            points.clear();
        }
        let channel = self.channel;
        self.change(|s| {
            if let Some(curve) = channel.points(s) {
                *curve = points;
            }
        });
    }

    fn near(points: &[CurvePoint], x: f32, y: f32) -> Option<usize> {
        points.iter().position(|p| (p.x - x).abs() < 0.04 && (p.y - y).abs() < 0.06)
    }

    pub fn curve_press(&mut self, x: f32, y: f32) {
        self.finish_drag();
        let mut points = self.curve_points();
        if !self.can_edit() || points.is_empty() {
            return;
        }
        self.held_point = Self::near(&points, x, y).or_else(|| {
            let at = points.partition_point(|p| p.x < x);
            if at == 0 || at == points.len() {
                return None;
            }
            points.insert(at, CurvePoint { x, y });
            Some(at)
        });
        self.set_curve(points);
    }

    pub fn curve_drag(&mut self, x: f32, y: f32) {
        let Some(i) = self.held_point else { return };
        // End points slide along the edges; the rest stay between neighbours.
        let mut points = self.curve_points();
        let last = points.len() - 1;
        let low = if i == 0 { 0.0 } else { points[i - 1].x + 0.02 };
        let high = if i == last { 1.0 } else { points[i + 1].x - 0.02 };
        points[i] = CurvePoint { x: x.max(low).min(high), y: y.clamp(0.0, 1.0) };
        self.set_curve(points);
    }

    pub fn curve_remove(&mut self, x: f32, y: f32) {
        self.held_point = None;
        let mut points = self.curve_points();
        let inner = 1..points.len().max(1) - 1;
        if let Some(i) = Self::near(&points, x, y).filter(|i| inner.contains(i)) {
            points.remove(i);
            self.set_curve(points);
        }
        self.commit(self.channel.label(), "", true);
    }

    /// The label for whatever the curve editor is changing.
    pub(super) fn curve_label(&self) -> &'static str {
        self.channel.label()
    }

    /// The curve as SVG path commands in a unit square, with y pointing down.
    pub fn curve_path(&self) -> String {
        let settings = self.settings();
        let table = match self.channel {
            Channel::Regions => curve_table(&region_points(&settings)),
            _ => curve_table(&self.curve_points()),
        };
        let mut path = String::new();
        for (i, y) in table.iter().enumerate().step_by(5) {
            let letter = if i == 0 { 'M' } else { 'L' };
            let _ = write!(path, "{letter} {:.4} {:.4} ", i as f32 / 255.0, 1.0 - y);
        }
        path
    }
}

// Colour wheels.
impl Model {
    /// Where the handle is, from -1 to 1 on each axis with y pointing down.
    pub fn wheel_handle(&self) -> [f32; 2] {
        let [hue, saturation, _] = WHEELS[self.wheel];
        let settings = self.settings();
        let angle = hue.get(&settings).unwrap_or_default().to_radians();
        let out = saturation.get(&settings).unwrap_or_default() / 100.0;
        [out * angle.cos(), -out * angle.sin()]
    }

    pub fn wheel_press(&mut self, x: f32, y: f32) {
        self.finish_drag();
        self.wheel_held = self.can_edit();
        self.wheel_drag(x, y);
    }

    pub fn wheel_drag(&mut self, x: f32, y: f32) {
        if !self.wheel_held {
            return;
        }
        let [hue, saturation, _] = WHEELS[self.wheel];
        let angle = (-y).atan2(x).to_degrees().rem_euclid(360.0);
        // A gentle start, so faint tints are easy to set.
        let out = x.hypot(y).min(1.0);
        self.change(|s| {
            hue.set(s, angle, None);
            saturation.set(s, out * 100.0, None);
        });
    }

    pub fn wheel_reset(&mut self) {
        self.wheel_held = false;
        let sliders = WHEELS[self.wheel];
        self.edit(self.wheel_label(), "reset", |s| sliders.iter().for_each(|w| w.reset(s, None)));
    }

    pub(super) fn wheel_label(&self) -> &'static str {
        ["Shadows colour", "Midtones colour", "Highlights colour", "Overall colour"][self.wheel]
    }
}

// Colours picked from the photo.
impl Model {
    pub fn add_point(&mut self, colour: PointColour) {
        if self.settings().point_colours.len() >= MOST_POINTS {
            return self.say(format!("Up to {MOST_POINTS} colours can be picked for one photo."));
        }
        self.edit("Point colour", "picked", |s| s.point_colours.push(colour));
        self.point = self.settings().point_colours.len().saturating_sub(1);
        self.show_row(Row::PointHue);
    }

    pub fn remove_point(&mut self) {
        let at = self.point;
        self.edit("Point colour", "removed", |s| {
            if at < s.point_colours.len() {
                s.point_colours.remove(at);
            }
        });
        self.point = at.saturating_sub(1);
    }

    pub fn toggle_tool(&mut self, tool: Tool) {
        if !self.can_edit() || self.screen != super::Screen::Develop {
            return;
        }
        self.finish_drag();
        let on = std::mem::discriminant(&self.tool) != std::mem::discriminant(&tool);
        self.tool = if on { tool } else { Tool::None };
        self.browse = None;
        self.warp = None;
        self.dirty = true;
    }
}
