//! Masks: drawing and moving their shapes on the photo, and everything the panel
//! does to them.

use pm_ai::Skill;
use pm_edit::{
    Body, Combine, Dab, Local, LocalSlider, MOST_MASKS, MOST_PARTS, MOST_PICKS, MOST_SAMPLES,
    MOST_STROKE, Mask, Part, Path, Pick, Shape, Stroke,
};
use pm_engine::{Overlay, Show};
use serde::{Deserialize, Serialize};

use super::ai::Then;
use super::rows::Row;
use super::{Action, Compare, Model, Screen, Tool};

/// What a mask can be made of, in the order of the buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeKind {
    Brush,
    Linear,
    Radial,
    Luminance,
    Colour,
    // Trained models find the rest.
    Subject,
    Background,
    Sky,
    People,
    Object,
    Depth,
}

impl ShapeKind {
    /// In the order of the buttons and lists.
    pub const LISTED: [Self; 11] = [
        Self::Subject,
        Self::Background,
        Self::Sky,
        Self::People,
        Self::Object,
        Self::Depth,
        Self::Brush,
        Self::Linear,
        Self::Radial,
        Self::Luminance,
        Self::Colour,
    ];
    pub const ALL: [Self; 11] = [
        Self::Brush,
        Self::Linear,
        Self::Radial,
        Self::Luminance,
        Self::Colour,
        Self::Subject,
        Self::Background,
        Self::Sky,
        Self::People,
        Self::Object,
        Self::Depth,
    ];

    /// The models that it needs.
    fn skills(self) -> &'static [Skill] {
        match self {
            Self::Subject | Self::Background => &[Skill::People, Skill::Objects],
            Self::Sky => &[Skill::Sky],
            Self::People => &[Skill::People],
            Self::Object => &[Skill::Objects],
            Self::Depth => &[Skill::Depth],
            _ => &[],
        }
    }

    /// What needs no drawing or picking.
    fn ready_made(self) -> Option<Shape> {
        Some(match self {
            Self::Subject | Self::Background => Shape::Subject,
            Self::Sky => Shape::Sky,
            Self::People => Shape::People { parts: Vec::new() },
            // The nearer half.
            Self::Depth => Shape::Depth { range: [0.0, 40.0], falloff: [15.0; 2] },
            _ => return None,
        })
    }

    /// What a mask that starts with it is called.
    fn mask_name(self) -> &'static str {
        match self {
            Self::Subject => "Subject",
            Self::Background => "Background",
            Self::Sky => "Sky",
            Self::People => "People",
            Self::Object => "Object",
            Self::Depth => "Depth",
            _ => "Mask",
        }
    }
}

/// A shape that the next press on the photo draws or picks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Making {
    pub kind: ShapeKind,
    /// How it joins the selected mask. Nothing starts a new one.
    pub how: Option<Combine>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MaskTool {
    /// The mask, and the part of it, that are selected. After an undo they may
    /// be gone.
    pub mask: usize,
    pub part: usize,
    pub making: Option<Making>,
    /// The next press picks another colour or brightness for the selected part.
    pub picking: bool,
    /// Show what the selected mask covers.
    pub overlay: bool,
    pub(super) drag: Option<Drag>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Drag {
    /// A stroke, with where on screen it started and last went.
    Paint { dabs: Vec<Dab>, from: [f32; 2], last: [f32; 2] },
    /// A press that becomes a shape once it moves.
    New { kind: ShapeKind, from: [f32; 2] },
    /// A handle, the shape as it was, and the place where it was taken hold of.
    Shape { grip: Grip, start: Shape, from: [f32; 2] },
}

/// What can be taken hold of on a shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Grip {
    Whole,
    /// The two ends of a linear gradient.
    From,
    To,
    /// Where an ellipse crosses one of its axes.
    Side(usize),
    /// Both radii of an ellipse at once.
    Corner,
    Turn,
}

/// The brush for masks. Sizes are what the slider shows.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Brush {
    pub size: f32,
    pub feather: f32,
    pub flow: f32,
    pub density: f32,
    #[serde(skip)]
    pub erase: bool,
}

impl Default for Brush {
    fn default() -> Self {
        Self { size: 12.0, feather: 60.0, flow: 100.0, density: 100.0, erase: false }
    }
}

/// The radius of the largest brush, in halves of the diagonal.
const LARGEST_BRUSH: f32 = 0.6;

/// How far something has to move before it is a drag, in interface units.
pub(super) const SLACK: f32 = 4.0;

/// How near a handle counts as on it, in interface units.
pub(super) const REACH: f32 = 11.0;

pub(super) fn apart(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// Keeps a move level or upright, whichever is nearer.
pub(super) fn along_axis(from: [f32; 2], to: [f32; 2]) -> [f32; 2] {
    let across = (to[0] - from[0]).abs() > (to[1] - from[1]).abs();
    if across { [to[0], from[1]] } else { [from[0], to[1]] }
}

/// A shape after one of its handles went from one place to another. `unit` turns
/// places into lengths, and `steady` keeps proportions and round angles.
fn reshaped(
    start: &Shape,
    grip: Grip,
    [from, to]: [[f32; 2]; 2],
    unit: [f32; 2],
    steady: bool,
) -> Shape {
    let by = |p: [f32; 2]| [p[0] + to[0] - from[0], p[1] + to[1] - from[1]];
    let length = |a: [f32; 2], b: [f32; 2]| [(b[0] - a[0]) * unit[0], (b[1] - a[1]) * unit[1]];
    // An end of a gradient, turned to the nearest eighth of a circle.
    let snapped = |fixed: [f32; 2], p: [f32; 2]| {
        let [x, y] = length(fixed, p);
        let step = std::f32::consts::FRAC_PI_4;
        let angle = (y.atan2(x) / step).round() * step;
        let far = x * angle.cos() + y * angle.sin();
        if !steady {
            return p;
        }
        [fixed[0] + far * angle.cos() / unit[0], fixed[1] + far * angle.sin() / unit[1]]
    };
    let mut shape = start.clone();
    match (&mut shape, grip) {
        (Shape::Linear { from: a, to: b }, Grip::Whole) => (*a, *b) = (by(*a), by(*b)),
        (Shape::Linear { from: a, to: b }, Grip::From) => *a = snapped(*b, by(*a)),
        (Shape::Linear { from: a, to: b }, Grip::To) => *b = snapped(*a, by(*b)),
        (Shape::Radial { centre, .. }, Grip::Whole) => *centre = by(*centre),
        (Shape::Radial { centre, radius, angle, .. }, grip) => {
            let [x, y] = length(*centre, to);
            let (sin, cos) = angle.to_radians().sin_cos();
            let own = [x * cos + y * sin, y * cos - x * sin].map(|v| v.abs().max(0.003));
            match grip {
                Grip::Side(axis) => {
                    let ratio = own[axis] / radius[axis];
                    if steady {
                        *radius = radius.map(|r| r * ratio);
                    } else {
                        radius[axis] = own[axis];
                    }
                }
                Grip::Corner if steady => *radius = [x.hypot(y).max(0.003); 2],
                Grip::Corner => *radius = own,
                Grip::Turn => {
                    let wanted = y.atan2(x).to_degrees() + 90.0;
                    let wanted = if steady { (wanted / 15.0).round() * 15.0 } else { wanted };
                    *angle = wanted.rem_euclid(360.0);
                }
                _ => {}
            }
        }
        _ => {}
    }
    shape
}

// What is selected.
impl Model {
    /// The current photo's settings, without copying them.
    pub(super) fn now(&self) -> Option<&pm_edit::Settings> {
        Some(&self.open_document()?.history.now)
    }

    pub fn masks(&self) -> &[Mask] {
        self.now().map_or(&[], |s| &s.masks)
    }

    pub fn mask_tool(&self) -> Option<&MaskTool> {
        if let Tool::Mask(tool) = &self.tool { Some(tool) } else { None }
    }

    pub fn selected_mask(&self) -> Option<&Mask> {
        self.masks().get(self.mask_tool()?.mask)
    }

    pub fn selected_part(&self) -> Option<&Part> {
        self.selected_mask()?.parts.get(self.mask_tool()?.part)
    }

    /// Masks and spots leave the photo free to zoom, move and compare.
    pub(super) fn is_retouching(&self) -> bool {
        matches!(self.tool, Tool::Mask(_) | Tool::Heal(_))
    }

    /// Whether a press on the photo paints.
    pub fn is_brushing(&self) -> bool {
        self.mask_tool().is_some_and(|tool| match tool.making {
            Some(making) => making.kind == ShapeKind::Brush,
            None => self.selected_part().is_some_and(|p| matches!(p.shape, Shape::Brush { .. })),
        })
    }

    pub fn is_erasing(&self) -> bool {
        self.brush.erase != self.held.alt
    }

    /// The brush keeps its size on screen, so zooming in makes it finer.
    pub(super) fn brush_radius(&self) -> f32 {
        let [smallest, largest] = MOST_STROKE;
        let radius = self.brush.size / 100.0 * LARGEST_BRUSH / self.closeness();
        radius.clamp(smallest, largest)
    }

    /// What to draw instead of the finished picture, if anything.
    pub fn show_as(&self) -> Show {
        let other = self.compare == Compare::Before || self.preview.is_some();
        match &self.tool {
            Tool::Crop(_) => Show::WholePhoto,
            _ if self.shows_sharpening() => Show::SharpeningMask,
            _ if other => Show::Picture,
            Tool::Heal(_) if self.healing.dust => Show::Dust(self.healing.dust_level as u8),
            Tool::Mask(tool) if self.selected_mask().is_some_and(|m| !m.parts.is_empty()) => {
                let shaping = self.grabbed.as_ref().is_some_and(|g| g.row.shapes_mask());
                match (shaping, tool.overlay) {
                    (true, _) if self.held.alt => Show::Mask(tool.mask, Overlay::WhiteOnBlack),
                    (false, false) => Show::Picture,
                    _ => Show::Mask(tool.mask, self.overlay),
                }
            }
            _ => Show::Picture,
        }
    }
}

// The panel.
impl Model {
    pub fn toggle_masks(&mut self) {
        if self.mask_tool().is_some() {
            self.finish_drag();
            self.tool = Tool::None;
            self.dirty = true;
        } else {
            self.open_tool(Tool::Mask(MaskTool::default()));
        }
    }

    /// Switches to Develop and to one of the tools for part of the photo.
    pub(super) fn open_tool(&mut self, tool: Tool) -> bool {
        if !self.can_edit() {
            return false;
        }
        self.finish_drag();
        self.show_screen(Screen::Develop);
        self.browse = None;
        self.compare = Compare::Nothing;
        self.tool = tool;
        self.dirty = true;
        true
    }

    /// The next press on the photo makes a shape. The same again calls it off.
    pub fn start_shape(&mut self, kind: ShapeKind, how: Option<Combine>) {
        self.finish_drag();
        if self.mask_tool().is_none() && !self.open_tool(Tool::Mask(MaskTool::default())) {
            return;
        }
        // One after the other, if there are several.
        if let Some(missing) = kind.skills().iter().find(|s| !self.ai.has(**s)) {
            self.has_or_ask(*missing, Then::Shape(kind, how));
            return;
        }
        let how = how.filter(|_| self.selected_mask().is_some());
        let Tool::Mask(tool) = &mut self.tool else { return };
        let making = Some(Making { kind, how });
        tool.making = if tool.making == making { None } else { making };
        tool.picking = false;
        self.brush.erase = false;
        self.dirty = true;
        if let Some(shape) = kind.ready_made() {
            if self.add_shape(shape) {
                self.commit_mask("added");
            } else if let Tool::Mask(tool) = &mut self.tool {
                tool.making = None;
            }
        }
    }

    /// Changes the selected mask as one step.
    fn edit_mask(&mut self, detail: &str, f: impl FnOnce(&mut Mask)) {
        let Some(name) = self.selected_mask().map(|m| m.name.clone()) else { return };
        let Some(at) = self.mask_tool().map(|t| t.mask) else { return };
        self.edit(&name, detail, |s| f(&mut s.masks[at]));
    }

    /// Changes the shape of the selected part without finishing the step.
    pub(super) fn change_shape(&mut self, f: impl FnOnce(&mut Shape)) {
        let Some((mask, part)) = self.mask_tool().map(|t| (t.mask, t.part)) else { return };
        if self.selected_part().is_some() {
            self.change(|s| f(&mut s.masks[mask].parts[part].shape));
        }
    }

    fn commit_mask(&mut self, detail: &str) {
        if let Some(name) = self.selected_mask().map(|m| m.name.clone()) {
            self.commit(&name, detail, false);
        }
    }

    pub fn choose_mask(&mut self, at: usize) {
        self.choose_part(at, 0);
    }

    pub fn choose_part(&mut self, mask: usize, part: usize) {
        self.finish_drag();
        let plain = self.masks().get(mask).is_some_and(|m| m.adjust == Local::default());
        if let Tool::Mask(tool) = &mut self.tool {
            let overlay = plain || (tool.overlay && tool.mask == mask);
            *tool = MaskTool { mask, part, overlay, ..MaskTool::default() };
            self.dirty = true;
        }
    }

    pub fn toggle_mask(&mut self, at: usize) {
        let Some(mask) = self.masks().get(at) else { return };
        let (name, on) = (mask.name.clone(), !mask.on);
        self.edit(&name, if on { "on" } else { "off" }, |s| s.masks[at].on = on);
    }

    pub fn rename_mask(&mut self, at: usize, name: &str) {
        let name = name.trim();
        if !name.is_empty() && self.masks().get(at).is_some_and(|m| m.name != name) {
            self.edit("Rename mask", name, |s| s.masks[at].name = name.into());
        }
    }

    pub fn delete_mask(&mut self, at: usize) {
        let Some(name) = self.masks().get(at).map(|m| m.name.clone()) else { return };
        self.edit(&name, "deleted", |s| _ = s.masks.remove(at));
        if let Tool::Mask(tool) = &mut self.tool {
            if tool.mask >= at {
                (tool.mask, tool.part) = (tool.mask.saturating_sub(1), 0);
            }
            (tool.making, tool.picking) = (None, false);
        }
    }

    pub fn duplicate_mask(&mut self) {
        let Some(at) = self.mask_tool().map(|t| t.mask) else { return };
        if self.is_full() {
            return;
        }
        let Some(mut copy) = self.selected_mask().cloned() else { return };
        copy.name = format!("{} copy", copy.name);
        copy.id = pm_edit::new_id();
        self.edit(&copy.name.clone(), "added", |s| s.masks.insert(at + 1, copy));
        self.choose_mask(at + 1);
    }

    pub fn invert_mask(&mut self) {
        self.edit_mask("inverted", |m| m.inverted = !m.inverted);
    }

    pub fn reset_mask(&mut self) {
        self.edit_mask("reset", |m| (m.adjust, m.amount) = (Local::default(), 100.0));
    }

    pub fn invert_part(&mut self, at: usize) {
        self.edit_mask("inverted", |m| {
            if let Some(part) = m.parts.get_mut(at) {
                part.inverted = !part.inverted;
            }
        });
    }

    /// Goes from adding to subtracting to intersecting. There is nothing before
    /// the first part, so that one can only add.
    pub fn turn_part(&mut self, at: usize) {
        if at == 0 {
            return;
        }
        let next = |how| match how {
            Combine::Add => (Combine::Subtract, "subtracted"),
            Combine::Subtract => (Combine::Intersect, "intersected"),
            Combine::Intersect => (Combine::Add, "added"),
        };
        let Some(part) = self.selected_mask().and_then(|m| m.parts.get(at)) else { return };
        let (how, detail) = next(part.how);
        self.edit_mask(detail, |m| m.parts[at].how = how);
    }

    /// Deletes a part, and the mask along with its last one.
    pub fn delete_part(&mut self, at: usize) {
        let Some(tool) = self.mask_tool() else { return };
        let (mask, count) = (tool.mask, self.selected_mask().map_or(0, |m| m.parts.len()));
        if count == 1 {
            return self.delete_mask(mask);
        }
        self.edit_mask("shape deleted", |m| {
            if at < m.parts.len() {
                m.parts.remove(at);
                // Whatever comes first has nothing to be taken away from.
                m.parts[0].how = Combine::Add;
            }
        });
        if let Tool::Mask(tool) = &mut self.tool
            && tool.part >= at
        {
            tool.part = tool.part.saturating_sub(1);
        }
    }

    pub fn toggle_picking(&mut self) {
        self.finish_drag();
        if let Tool::Mask(tool) = &mut self.tool {
            (tool.picking, tool.making) = (!tool.picking, None);
        }
    }

    pub fn toggle_overlay(&mut self) {
        if let Tool::Mask(tool) = &mut self.tool {
            tool.overlay = !tool.overlay;
            self.dirty = true;
        }
    }

    pub fn next_overlay(&mut self) {
        let at = Overlay::ALL.iter().position(|o| *o == self.overlay).unwrap_or_default();
        self.overlay = Overlay::ALL[(at + 1) % Overlay::ALL.len()];
        if let Tool::Mask(tool) = &mut self.tool {
            tool.overlay = true;
            self.dirty = true;
        }
    }

    /// Which parts of people are marked, or nothing if this is about something
    /// else. None of them stands for whole people.
    pub fn body_parts(&self) -> Option<&[Body]> {
        match &self.selected_part()?.shape {
            Shape::People { parts } => Some(parts),
            _ => None,
        }
    }

    /// Marks a part of people as well, or no longer. Nothing goes back to all of
    /// them.
    pub fn toggle_body(&mut self, body: Option<Body>) {
        if self.body_parts().is_none() {
            return;
        }
        self.finish_drag();
        self.change_shape(|shape| {
            let Shape::People { parts } = shape else { return };
            match body {
                Some(body) if parts.contains(&body) => parts.retain(|p| *p != body),
                Some(body) => {
                    parts.push(body);
                    parts.sort();
                }
                None => parts.clear(),
            }
        });
        let parts = self.body_parts().unwrap_or_default();
        let names: Vec<_> = parts.iter().map(|p| p.label().to_lowercase()).collect();
        self.commit_mask(&if names.is_empty() { "whole people".into() } else { names.join(", ") });
    }

    /// A click on the selected object, or on something that does not belong to it.
    fn add_pick(&mut self, at: [f32; 2], inside: bool) {
        let full = |shape: &Shape| match shape {
            Shape::Object { picks, .. } => picks.len() >= MOST_PICKS,
            _ => false,
        };
        if self.selected_part().is_some_and(|p| full(&p.shape)) {
            return self.say(format!("One object can have up to {MOST_PICKS} clicks."));
        }
        self.change_shape(|shape| {
            if let Shape::Object { picks, .. } = shape {
                picks.push(Pick { at, inside });
            }
        });
        self.commit_mask(if inside { "more of the object" } else { "less of the object" });
    }

    pub(super) fn is_object(&self) -> bool {
        matches!(self.selected_part().map(|p| &p.shape), Some(Shape::Object { .. }))
    }

    /// Whether a click goes to the selected object.
    pub(super) fn picks_object(&self) -> bool {
        let idle = self.mask_tool().is_some_and(|t| t.making.is_none() && t.drag.is_none());
        idle && self.is_object() && (self.held.shift || self.held.alt)
    }

    /// A colour of a colour range was clicked. One always stays.
    pub fn remove_sample(&mut self, at: usize) {
        self.finish_drag();
        self.change_shape(|shape| {
            if let Shape::Colour { samples, .. } = shape
                && samples.len() > 1
                && at < samples.len()
            {
                samples.remove(at);
            }
        });
        self.commit_mask("colour removed");
    }

    /// The sliders for the brush or the selected part, those of the mask, and
    /// its adjustments in groups.
    pub fn mask_rows(&self) -> [Vec<Row>; 5] {
        use LocalSlider as L;
        let local = |sliders: &[L]| sliders.iter().copied().map(Row::Local).collect::<Vec<_>>();
        let shape = self.selected_part().map(|p| &p.shape);
        let shape = shape.filter(|_| self.mask_tool().is_some_and(|t| t.making.is_none()));
        let own = match shape {
            _ if self.is_brushing() => {
                vec![Row::BrushSize, Row::BrushFeather, Row::BrushFlow, Row::BrushDensity]
            }
            Some(Shape::Radial { .. }) => vec![Row::PartFeather],
            Some(Shape::Luminance { .. }) => {
                vec![Row::RangeLow, Row::RangeHigh, Row::FadeLow, Row::FadeHigh]
            }
            Some(Shape::Colour { .. }) => vec![Row::ColourRange],
            Some(Shape::Depth { .. }) => {
                vec![Row::DepthNear, Row::DepthFar, Row::FadeNear, Row::FadeFar]
            }
            _ => Vec::new(),
        };
        if self.selected_mask().is_none() {
            return [own, vec![], vec![], vec![], vec![]];
        }
        [
            own,
            vec![Row::MaskAmount],
            local(&[L::Exposure, L::Contrast, L::Highlights, L::Shadows, L::Whites, L::Blacks]),
            local(&[
                L::Temperature,
                L::Tint,
                L::Hue,
                L::Saturation,
                L::ColourHue,
                L::ColourStrength,
            ]),
            local(&[L::Texture, L::Clarity, L::Dehaze, L::Sharpness, L::Noise]),
        ]
    }

    /// What to do next, in a sentence.
    pub fn mask_hint(&self) -> String {
        let alt = if cfg!(target_os = "macos") { "Option" } else { "Alt" };
        let Some(tool) = self.mask_tool() else { return String::new() };
        let shape = self.selected_part().map(|p| &p.shape);
        let picks_colour = matches!(shape, Some(Shape::Colour { .. }));
        let picks_depth = matches!(shape, Some(Shape::Depth { .. }));
        match tool.making.map(|m| m.kind) {
            Some(ShapeKind::Brush) => format!("Paint over what you want to change. {alt} erases."),
            Some(ShapeKind::Linear) => {
                "Drag from where it should have its full effect to where it should end.".into()
            }
            Some(ShapeKind::Radial) => {
                "Drag outwards from the middle. Shift makes a circle.".into()
            }
            Some(ShapeKind::Luminance) => {
                "Click something as bright as what you want to change.".into()
            }
            Some(ShapeKind::Object) => "Click something, or drag a box around it.".into(),
            None if tool.picking && picks_depth => {
                "Click something as far away as what you want to change.".into()
            }
            None if tool.picking && !picks_colour => {
                "Click something as bright as what you want to change.".into()
            }
            Some(ShapeKind::Colour) => "Click the colour you want to change.".into(),
            None if tool.picking => {
                "Click another colour to change. Shift keeps on picking.".into()
            }
            None if self.masks().is_empty() => {
                "A mask changes only part of the photo. Choose how to mark that part.".into()
            }
            None if self.is_object() => {
                format!("Shift+click adds to the object, {alt}+click takes away from it.")
            }
            _ => String::new(),
        }
    }

    pub(super) fn mask_escape(&mut self) -> bool {
        let Tool::Mask(tool) = &mut self.tool else { return false };
        let busy = tool.making.take().is_some() || tool.picking;
        tool.picking = false;
        busy
    }
}

// Drawing on the photo.
impl Model {
    fn is_full(&mut self) -> bool {
        let full = self.masks().len() >= MOST_MASKS;
        if full {
            self.say(format!("One photo can have up to {MOST_MASKS} masks."));
        }
        full
    }

    /// Adds a shape to the selected mask or as a new one, and selects it. The
    /// step is not finished yet.
    fn add_shape(&mut self, shape: Shape) -> bool {
        let Some(tool) = self.mask_tool() else { return false };
        let (mut mask, mut part) = (tool.mask, 0);
        let kind = tool.making.map(|m| m.kind);
        let how = tool.making.and_then(|m| m.how).filter(|_| self.selected_mask().is_some());
        if how.is_none() && self.is_full() {
            return false;
        }
        if how.is_some() && self.selected_mask().is_some_and(|m| m.parts.len() >= MOST_PARTS) {
            self.say(format!("One mask can be made of up to {MOST_PARTS} shapes."));
            return false;
        }
        let used = |name: &String| self.masks().iter().any(|m| m.name == *name);
        let base = kind.map_or("Mask", ShapeKind::mask_name);
        let name = (1..).map(|i| match (base, i) {
            ("Mask", _) | (_, 2..) => format!("{base} {i}"),
            _ => base.to_owned(),
        });
        let name = name.into_iter().find(|n| !used(n)).unwrap_or_default();
        let inverted = kind == Some(ShapeKind::Background);
        self.change(|s| match how {
            Some(how) => {
                part = s.masks[mask].parts.len();
                s.masks[mask].parts.push(Part { how, inverted, shape });
            }
            None => {
                mask = s.masks.len();
                // The subject or the sky of one photo stands for that of another.
                let is_found = matches!(shape, Shape::Subject | Shape::Sky | Shape::People { .. });
                let id = if is_found { 0 } else { pm_edit::new_id() };
                let parts = vec![Part { inverted, ..shape.into() }];
                s.masks.push(Mask { id, name, parts, ..Mask::default() });
            }
        });
        let plain = self.masks().get(mask).is_some_and(|m| m.adjust == Local::default());
        if let Tool::Mask(tool) = &mut self.tool {
            (tool.mask, tool.part, tool.making) = (mask, part, None);
            tool.overlay |= plain;
        }
        true
    }

    pub(super) fn mask_press(&mut self, at: [f32; 2]) {
        let Some(tool) = self.mask_tool() else { return };
        let (making, picking) = (tool.making, tool.picking);
        let Some(place) = self.lay().map(|l| l.place(at)) else { return };
        let pick: Option<fn([f32; 2]) -> Action> =
            match (making.map(|m| m.kind), self.selected_part().map(|p| &p.shape)) {
                (Some(ShapeKind::Luminance), _) => Some(Action::PickLightness),
                (Some(ShapeKind::Colour), _) => Some(Action::PickSample),
                (None, Some(Shape::Luminance { .. })) if picking => Some(Action::PickLightness),
                (None, Some(Shape::Colour { .. })) if picking => Some(Action::PickSample),
                (None, Some(Shape::Depth { .. })) if picking => Some(Action::PickDepth),
                _ => None,
            };
        if let Some(action) = pick {
            if let Some(at) = self.photo_at(at) {
                self.actions.push(action(at));
            }
            return;
        }
        if self.picks_object() {
            if self.photo_at(at).is_some() {
                self.add_pick(place, !self.held.alt);
            }
            return;
        }
        let drag = match making {
            Some(Making { kind: ShapeKind::Brush, .. }) => {
                if !self.add_shape(Shape::Brush { strokes: Vec::new() }) {
                    return;
                }
                self.begin_stroke(at, place)
            }
            Some(Making { kind, .. }) => Drag::New { kind, from: at },
            None => match (self.grip_under(at), self.selected_part().map(|p| p.shape.clone())) {
                (Some(grip), Some(start)) => Drag::Shape { grip, start, from: place },
                _ if self.is_brushing() => self.begin_stroke(at, place),
                _ => {
                    match self.pin_under(at) {
                        Some((mask, part)) => self.choose_part(mask, part),
                        None => self.start_pan(at),
                    }
                    return;
                }
            },
        };
        if let Tool::Mask(tool) = &mut self.tool {
            tool.drag = Some(drag);
        }
    }

    fn begin_stroke(&mut self, at: [f32; 2], place: [f32; 2]) -> Drag {
        let dab = Dab::new(place, self.pressure);
        let stroke = Stroke {
            size: self.brush_radius(),
            feather: self.brush.feather,
            flow: self.brush.flow,
            density: self.brush.density,
            erase: self.is_erasing(),
            path: [dab].into_iter().collect(),
        };
        self.change_shape(|shape| {
            if let Shape::Brush { strokes } = shape {
                strokes.push(stroke);
            }
        });
        Drag::Paint { dabs: vec![dab], from: at, last: at }
    }

    fn set_stroke(&mut self, path: Path) {
        self.change_shape(|shape| {
            if let Shape::Brush { strokes } = shape
                && let Some(stroke) = strokes.last_mut()
            {
                stroke.path = path;
            }
        });
    }

    pub(super) fn mask_drag(&mut self, at: [f32; 2]) {
        let Tool::Mask(tool) = &mut self.tool else { return };
        let Some(mut drag) = tool.drag.take() else { return };
        let steady = self.held.shift;
        match &mut drag {
            Drag::Paint { dabs, from, last } => {
                let at = if steady { along_axis(*from, at) } else { at };
                let place = self.lay().map(|l| l.place(at));
                if let Some(place) = place.filter(|_| apart(at, *last) >= 1.5) {
                    dabs.push(Dab::new(place, self.pressure));
                    *last = at;
                    self.set_stroke(dabs.iter().copied().collect());
                }
            }
            // The box is drawn along with the other marks.
            Drag::New { kind: ShapeKind::Object, .. } => self.dirty = true,
            Drag::New { kind, from } if apart(*from, at) > SLACK * self.scale => {
                let places = self.lay().map(|l| (l.place(*from), l.place(at), l.unit()));
                let Some((from, to, unit)) = places else { return };
                let (start, grip) = match *kind {
                    ShapeKind::Radial => (
                        Shape::Radial {
                            centre: from,
                            radius: [0.01; 2],
                            angle: 0.0,
                            feather: 50.0,
                        },
                        Grip::Corner,
                    ),
                    _ => (Shape::Linear { from, to: from }, Grip::To),
                };
                if self.add_shape(reshaped(&start, grip, [from, to], unit, steady)) {
                    drag = Drag::Shape { grip, start, from };
                } else {
                    return;
                }
            }
            Drag::New { .. } => {}
            Drag::Shape { grip, start, from } => {
                let place = self.lay().map(|l| (l.place(at), l.unit()));
                if let Some((to, unit)) = place {
                    let shape = reshaped(start, *grip, [*from, to], unit, steady);
                    self.change_shape(|s| *s = shape);
                }
            }
        }
        if let Tool::Mask(tool) = &mut self.tool {
            tool.drag = Some(drag);
        }
    }

    pub(super) fn mask_release(&mut self) {
        let Tool::Mask(tool) = &mut self.tool else { return };
        match tool.drag.take() {
            Some(Drag::Paint { dabs, .. }) => {
                let path: Path = dabs.into_iter().collect();
                let fine = self.lay().and_then(|lay| {
                    let pixel = 1.0 / lay.pixels(path.middle(), 1.0)?;
                    Some((lay.unit(), pixel / 2.0))
                });
                if let Some((unit, fine)) = fine {
                    self.set_stroke(path.simplified(unit, fine.min(self.brush_radius() * 0.03)));
                }
                let shape = self.selected_part().map(|p| &p.shape);
                let erased = match shape {
                    Some(Shape::Brush { strokes }) => strokes.last().is_some_and(|s| s.erase),
                    _ => false,
                };
                self.commit_mask(if erased { "erased" } else { "painted" });
            }
            Some(Drag::Shape { .. }) => self.commit_mask("shape"),
            Some(Drag::New { kind: ShapeKind::Object, from }) => self.mark_object(from),
            // A click makes no shape.
            Some(Drag::New { .. }) | None => {}
        }
    }

    /// What is being drawn around an object right now, in output pixels.
    pub(super) fn object_box(&self) -> Option<[[f32; 2]; 2]> {
        match self.mask_tool()?.drag {
            Some(Drag::New { kind: ShapeKind::Object, from }) => {
                (apart(from, self.pointer) > SLACK * self.scale).then_some([from, self.pointer])
            }
            _ => None,
        }
    }

    /// An object was clicked, or something was drawn around it.
    fn mark_object(&mut self, from: [f32; 2]) {
        let (to, slack) = (self.pointer, SLACK * self.scale);
        let Some(lay) = self.lay() else { return };
        let shape = if apart(from, to) > slack {
            // The box may lie askew on the photo as it was taken.
            let corners = [from, [to[0], from[1]], to, [from[0], to[1]]].map(|p| lay.place(p));
            let ends = |i: usize| {
                let along = corners.map(|c| c[i].clamp(0.0, 1.0));
                [along.into_iter().fold(1.0, f32::min), along.into_iter().fold(0.0, f32::max)]
            };
            let ([left, right], [top, bottom]) = (ends(0), ends(1));
            if right - left < 0.002 || bottom - top < 0.002 {
                return;
            }
            Shape::Object { area: Some([left, top, right, bottom]), picks: Vec::new() }
        } else if self.photo_at(from).is_some() {
            let pick = Pick { at: lay.place(from), inside: true };
            Shape::Object { area: None, picks: vec![pick] }
        } else {
            return;
        };
        if self.add_shape(shape) {
            self.commit_mask("added");
        }
    }

    /// A distance from 0 to 100 was picked from the photo.
    pub fn picked_depth(&mut self, at: f32) {
        if self.tool == Tool::PickFocus {
            // Nought is for the photo to decide.
            let detail = format!("{at:.0}");
            return self.edit("Focus", &detail, |s| s.blur_focus = at.round().max(1.0));
        }
        let around = [(at - 10.0).max(0.0).round(), (at + 10.0).min(100.0).round()];
        self.change_shape(|shape| {
            if let Shape::Depth { range, .. } = shape {
                *range = around;
            }
        });
        self.commit_mask("picked");
        if let Tool::Mask(tool) = &mut self.tool {
            tool.picking = false;
        }
    }

    /// A brightness from 0 to 100 was picked from the photo.
    pub fn picked_lightness(&mut self, at: f32) {
        let range = [(at - 12.0).max(0.0).round(), (at + 12.0).min(100.0).round()];
        self.picked(Shape::Luminance { range, falloff: [15.0; 2] }, |shape| {
            if let Shape::Luminance { range: old, .. } = shape {
                *old = range;
            }
        });
    }

    /// A colour was picked from the photo.
    pub fn picked_sample(&mut self, sample: [f32; 3]) {
        self.picked(Shape::Colour { samples: vec![sample], range: 50.0 }, |shape| {
            if let Shape::Colour { samples, .. } = shape {
                if samples.len() >= MOST_SAMPLES {
                    samples.remove(0);
                }
                samples.push(sample);
            }
        });
    }

    fn picked(&mut self, new: Shape, change: impl FnOnce(&mut Shape)) {
        let Some(tool) = self.mask_tool() else { return };
        if tool.making.is_none() {
            self.change_shape(change);
        } else if !self.add_shape(new) {
            return;
        }
        self.commit_mask("picked");
        let more = self.held.shift;
        if let Tool::Mask(tool) = &mut self.tool {
            tool.picking = more;
        }
    }
}

// Handles.
impl Model {
    /// The handles of the selected shape, in output pixels.
    pub(super) fn grips(&self) -> Vec<(Grip, [f32; 2])> {
        let hidden = self.mask_tool().is_none_or(|t| t.making.is_some() || t.picking);
        let (Some(lay), Some(part), false) = (self.lay(), self.selected_part(), hidden) else {
            return Vec::new();
        };
        let unit = lay.unit();
        let mut grips = Vec::new();
        let mut add = |grip, place| grips.extend(lay.on_screen(place).map(|at| (grip, at)));
        match &part.shape {
            Shape::Linear { from, to } => {
                add(Grip::From, *from);
                add(Grip::To, *to);
                add(Grip::Whole, middle(*from, *to));
            }
            Shape::Radial { centre, radius, angle, .. } => {
                let (sin, cos) = angle.to_radians().sin_cos();
                let side = |axis: usize, sign: f32| {
                    let along = if axis == 0 { [cos, sin] } else { [-sin, cos] };
                    [0, 1].map(|i| centre[i] + along[i] * radius[axis] * sign / unit[i])
                };
                for (axis, sign) in [(0, 1.0), (0, -1.0), (1, 1.0), (1, -1.0)] {
                    add(Grip::Side(axis), side(axis, sign));
                }
                add(Grip::Whole, *centre);
                let ends = (lay.on_screen(*centre), lay.on_screen(side(1, -1.0)));
                if let (Some(centre), Some(top)) = ends {
                    let far = apart(centre, top).max(1.0);
                    let more = 1.0 + 26.0 * self.scale / far;
                    let at = [0, 1].map(|i| centre[i] + (top[i] - centre[i]) * more);
                    grips.push((Grip::Turn, at));
                }
            }
            _ => {}
        }
        grips
    }

    pub(super) fn grip_under(&self, at: [f32; 2]) -> Option<Grip> {
        let near = self.grips().into_iter().map(|(grip, place)| (grip, apart(place, at)));
        let near = near.filter(|(_, far)| *far <= REACH * self.scale);
        // Small shapes have their handles on top of each other: moving wins.
        near.min_by(|a, b| {
            let rank = |g: &(Grip, f32)| (g.0 != Grip::Whole, g.1);
            rank(a).partial_cmp(&rank(b)).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(grip, _)| grip)
    }

    /// Where masks can be selected on the photo: one place for each mask, and one
    /// for every shape of the selected one.
    pub(super) fn pins(&self) -> Vec<(usize, usize, [f32; 2])> {
        let (Some(lay), Some(tool)) = (self.lay(), self.mask_tool()) else { return Vec::new() };
        let mut pins = Vec::new();
        for (m, mask) in self.masks().iter().enumerate() {
            let places = mask.parts.iter().enumerate().filter_map(|(p, part)| {
                let place = match &part.shape {
                    Shape::Brush { strokes } => strokes.first()?.path.dabs().first()?.at(),
                    Shape::Linear { from, to } => middle(*from, *to),
                    Shape::Radial { centre, .. } => *centre,
                    Shape::Object { area: Some([left, top, right, bottom]), .. } => {
                        middle([*left, *top], [*right, *bottom])
                    }
                    Shape::Object { picks, .. } => picks.iter().find(|p| p.inside)?.at,
                    _ => return None,
                };
                Some((m, p, lay.on_screen(place)?))
            });
            pins.extend(places.take(if m == tool.mask { MOST_PARTS } else { 1 }));
        }
        pins
    }

    fn pin_under(&self, at: [f32; 2]) -> Option<(usize, usize)> {
        let pins = self.pins().into_iter().map(|(m, p, place)| ((m, p), apart(place, at)));
        let near = pins.filter(|(_, far)| *far <= REACH * self.scale);
        near.min_by(|a, b| a.1.total_cmp(&b.1)).map(|(pin, _)| pin)
    }

    pub(super) fn is_over_pin(&self, at: [f32; 2]) -> bool {
        self.pin_under(at).is_some()
    }
}

pub(super) fn middle(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]
}
