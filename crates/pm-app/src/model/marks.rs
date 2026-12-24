//! What is drawn over the photo while masking and healing: outlines, handles and
//! the brush. Everything here is in interface units, as path commands.

use std::fmt::Write;

use pm_edit::{Shape, Spot, SpotKind};

use super::masks::{Drag as MaskDrag, Grip, ShapeKind, middle};
use super::spots::{Drag as SpotDrag, Target, spot_radius};
use super::view::Lay;
use super::{Compare, Model, Tool};

/// How a round mark looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Knob {
    /// Drags part of a shape.
    Handle,
    /// The selected shape or spot.
    Selected,
    /// Selects something else.
    Pin,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Marks {
    /// Around what is selected.
    pub lines: String,
    /// Less important ones.
    pub faint: String,
    pub knobs: Vec<([f32; 2], Knob)>,
    /// What is being marked for healing, and how wide.
    pub stroke: Option<(String, f32)>,
}

/// Lines through some points. Those out of sight leave a gap.
fn trace(to: &mut String, points: impl IntoIterator<Item = Option<[f32; 2]>>, scale: f32) {
    let mut letter = 'M';
    for point in points {
        letter = match point.map(|p| p.map(|v| v / scale)) {
            Some([x, y]) => {
                let _ = write!(to, "{letter} {x:.1} {y:.1} ");
                'L'
            }
            None => 'M',
        };
    }
}

/// An ellipse, turned clockwise by some degrees.
fn ring(to: &mut String, lay: &Lay, centre: [f32; 2], radius: [f32; 2], angle: f32, scale: f32) {
    const STEPS: usize = 72;
    let unit = lay.unit();
    let (sin, cos) = angle.to_radians().sin_cos();
    let points = (0..=STEPS).map(|i| {
        let (y, x) = (i as f32 / STEPS as f32 * std::f32::consts::TAU).sin_cos();
        let (x, y) = (x * radius[0], y * radius[1]);
        let off = [x * cos - y * sin, x * sin + y * cos];
        lay.on_screen([0, 1].map(|i| centre[i] + off[i] / unit[i]))
    });
    trace(to, points, scale);
}

/// The outline of a spot: a circle, or a line as wide as its brush.
fn outline(to: &mut String, line: &[[f32; 2]], r: f32) {
    let Some([x, y]) = line.first().copied() else { return };
    if line.len() == 1 {
        let (left, right) = (x - r, x + r);
        let _ = write!(
            to,
            "M {left:.1} {y:.1} A {r:.1} {r:.1} 0 1 1 {right:.1} {y:.1} \
             A {r:.1} {r:.1} 0 1 1 {left:.1} {y:.1} Z "
        );
        return;
    }
    // To the right of the line at each point, halfway between its two pieces.
    let side = |i: usize| {
        let (a, b) = (line[i.saturating_sub(1)], line[(i + 1).min(line.len() - 1)]);
        let far = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-3);
        [-(b[1] - a[1]) / far * r, (b[0] - a[0]) / far * r]
    };
    let at = |i: usize, sign: f32| {
        let [x, y] = side(i);
        [line[i][0] + x * sign, line[i][1] + y * sign]
    };
    trace(to, (0..line.len()).map(|i| Some(at(i, 1.0))), 1.0);
    let [x, y] = at(line.len() - 1, -1.0);
    let _ = write!(to, "A {r:.1} {r:.1} 0 0 0 {x:.1} {y:.1} ");
    for i in (0..line.len() - 1).rev() {
        let [x, y] = at(i, -1.0);
        let _ = write!(to, "L {x:.1} {y:.1} ");
    }
    let [x, y] = at(0, 1.0);
    let _ = write!(to, "A {r:.1} {r:.1} 0 0 0 {x:.1} {y:.1} Z ");
}

impl Model {
    fn hides_marks(&self) -> bool {
        self.hide_marks
            || !self.is_retouching()
            || self.preview.is_some()
            || self.browse.is_some()
            || self.compare == Compare::Before
    }

    pub fn marks(&self) -> Marks {
        let mut marks = Marks::default();
        let Some(lay) = self.lay().filter(|_| self.is_retouching()) else { return marks };
        match &self.tool {
            Tool::Mask(tool) => {
                // Nothing in the way while painting.
                if !self.hides_marks() && !matches!(tool.drag, Some(MaskDrag::Paint { .. })) {
                    self.mark_masks(&lay, &mut marks);
                }
            }
            Tool::Heal(tool) => {
                if !self.hides_marks() {
                    self.mark_spots(&lay, &mut marks);
                }
                if let Some(SpotDrag::Draw { dabs, .. }) = &tool.drag {
                    let mut line = String::new();
                    let places = dabs.iter().map(|d| lay.on_screen(d.at()));
                    // A single point would have no length, and not be drawn.
                    let end = places.clone().next_back().flatten().map(|[x, y]| [x + 0.2, y]);
                    trace(&mut line, places.chain([end]), self.scale);
                    let radius = lay.pixels(dabs[0].at(), spot_radius(self.healing.size));
                    let width = radius.unwrap_or(1.0) * 2.0 / self.scale;
                    marks.stroke = Some((line, width));
                }
            }
            _ => {}
        }
        marks
    }

    fn mark_masks(&self, lay: &Lay, marks: &mut Marks) {
        let scale = self.scale;
        let grips = self.grips();
        let shape = self.selected_part().map(|p| &p.shape).filter(|_| !grips.is_empty());
        match shape {
            Some(Shape::Linear { from, to }) => {
                let unit = lay.unit();
                let along = [0, 1].map(|i| (to[i] - from[i]) * unit[i]);
                let far = along[0].hypot(along[1]).max(1e-6);
                let across = [-along[1] / far / unit[0], along[0] / far / unit[1]];
                let line = |through: [f32; 2]| {
                    (-24..=24).map(move |i| {
                        let t = i as f32 / 10.0;
                        lay.on_screen([through[0] + across[0] * t, through[1] + across[1] * t])
                    })
                };
                trace(&mut marks.lines, line(*from), scale);
                trace(&mut marks.lines, line(*to), scale);
                trace(&mut marks.faint, line(middle(*from, *to)), scale);
            }
            Some(Shape::Radial { centre, radius, angle, feather }) => {
                ring(&mut marks.lines, lay, *centre, *radius, *angle, scale);
                let inner = radius.map(|r| r * (1.0 - feather / 100.0));
                if *feather > 2.0 && *feather < 98.0 {
                    ring(&mut marks.faint, lay, *centre, inner, *angle, scale);
                }
            }
            _ => {}
        }
        if let Some([a, b]) = self.object_box() {
            let around = [a, [b[0], a[1]], b, [a[0], b[1]], a];
            trace(&mut marks.lines, around.into_iter().map(Some), scale);
        }
        let tool = self.mask_tool();
        if let Some(Shape::Object { area, picks }) = self.selected_part().map(|p| &p.shape)
            && tool.is_some_and(|t| t.making.is_none())
        {
            if let Some([left, top, right, bottom]) = *area {
                let corners = [[left, top], [right, top], [right, bottom], [left, bottom]];
                let around = (0..=32).map(|i| {
                    let (a, b) = (corners[i / 8 % 4], corners[(i / 8 + 1) % 4]);
                    let t = (i % 8) as f32 / 8.0;
                    lay.on_screen([0, 1].map(|i| a[i] + (b[i] - a[i]) * t))
                });
                trace(&mut marks.faint, around, scale);
            }
            for pick in picks {
                let Some([x, y]) = lay.on_screen(pick.at).map(|p| p.map(|v| v / scale)) else {
                    continue;
                };
                // A plus or a minus.
                trace(&mut marks.lines, [Some([x - 4.0, y]), Some([x + 4.0, y])], 1.0);
                if pick.inside {
                    trace(&mut marks.lines, [Some([x, y - 4.0]), Some([x, y + 4.0])], 1.0);
                }
            }
        }
        let selected = tool.map(|t| (t.mask, t.part));
        let has_handles = grips.iter().any(|(grip, _)| *grip == Grip::Whole);
        for (mask, part, [x, y]) in self.pins() {
            let is_it = selected == Some((mask, part));
            if !(is_it && has_handles) {
                let knob = if is_it { Knob::Selected } else { Knob::Pin };
                marks.knobs.push(([x / scale, y / scale], knob));
            }
        }
        for (grip, [x, y]) in grips {
            let knob = if grip == Grip::Whole { Knob::Selected } else { Knob::Handle };
            marks.knobs.push(([x / scale, y / scale], knob));
        }
    }

    fn mark_spots(&self, lay: &Lay, marks: &mut Marks) {
        let selected = self.selected_spot().map(|(i, _)| i);
        let line = |spot: &Spot, offset: [f32; 2]| -> (Vec<[f32; 2]>, f32) {
            let places = spot.path.dabs().iter().map(|d| d.at());
            let on_screen = places
                .filter_map(|p| lay.on_screen([p[0] + offset[0], p[1] + offset[1]]))
                .map(|p| p.map(|v| v / self.scale))
                .collect();
            let first = spot.path.dabs().first().map_or([0.5; 2], |d| d.at());
            (on_screen, lay.pixels(first, spot.size).unwrap_or(1.0) / self.scale)
        };
        for (i, spot) in self.spots().iter().enumerate() {
            let (at, radius) = line(spot, [0.0; 2]);
            if selected != Some(i) {
                outline(&mut marks.faint, &at, radius.max(4.0));
                continue;
            }
            outline(&mut marks.lines, &at, radius.max(4.0));
            if spot.kind == SpotKind::RedEye {
                continue;
            }
            let (from, _) = line(spot, spot.offset);
            outline(&mut marks.lines, &from, radius.max(4.0));
            // A line from one edge to the other.
            if let (Some(a), Some(b)) = (at.first(), from.first()) {
                let far = (b[0] - a[0]).hypot(b[1] - a[1]);
                let inside = radius.max(4.0) / far.max(1e-3);
                if inside < 0.5 {
                    let end = |t: f32| Some([0, 1].map(|i| a[i] + (b[i] - a[i]) * t));
                    trace(&mut marks.lines, [end(inside), end(1.0 - inside)], 1.0);
                }
                marks.knobs.push((*b, Knob::Handle));
            }
        }
    }

    /// The size of the brush around the pointer, if that is what it is.
    pub fn brush_ring(&self) -> String {
        let mut path = String::new();
        let at = self.pointer;
        if self.pan.is_some() || self.space.is_some() || self.compare == Compare::Before {
            return path;
        }
        let Some(lay) = self.lay() else { return path };
        let place = lay.place(at);
        match &self.tool {
            Tool::Mask(_) if self.is_brushing() => {
                let radius = self.brush_radius();
                ring(&mut path, &lay, place, [radius; 2], 0.0, self.scale);
                let inner = radius * (1.0 - self.brush.feather / 100.0);
                if self.brush.feather > 4.0 && inner > 0.0 {
                    ring(&mut path, &lay, place, [inner; 2], 0.0, self.scale);
                }
                if self.is_erasing() {
                    // A minus sign next to it.
                    let far = lay.pixels(place, radius).unwrap_or(0.0) * 0.72 / self.scale + 6.0;
                    let [x, y] = at.map(|v| v / self.scale + far);
                    trace(&mut path, [Some([x, y]), Some([x + 9.0, y])], 1.0);
                }
            }
            Tool::Heal(tool) => {
                let over = !self.hide_marks && self.spot_under(at).is_some();
                let draws = matches!(tool.drag, Some(SpotDrag::Draw { .. }));
                if draws || (tool.drag.is_none() && !over) {
                    let radius = spot_radius(self.healing.size);
                    ring(&mut path, &lay, place, [radius; 2], 0.0, self.scale);
                }
            }
            _ => {}
        }
        path
    }

    /// Whether the pointer is on something that can be dragged.
    pub(super) fn is_over_mark(&self) -> bool {
        let at = self.pointer;
        if self.hides_marks() {
            return false;
        }
        match &self.tool {
            Tool::Mask(tool) => match &tool.drag {
                Some(MaskDrag::Shape { .. }) => true,
                Some(_) => false,
                None => {
                    self.grip_under(at).is_some() || (!self.is_brushing() && self.is_over_pin(at))
                }
            },
            Tool::Heal(tool) => match &tool.drag {
                Some(drag) => !matches!(drag, SpotDrag::Draw { .. }),
                None => matches!(self.spot_under(at), Some(Target::Spot(_) | Target::Source)),
            },
            _ => false,
        }
    }

    /// Whether the next press on the photo makes something.
    pub(super) fn is_making(&self) -> bool {
        match &self.tool {
            Tool::Mask(tool) => {
                let draws = |m: super::masks::Making| m.kind != ShapeKind::Brush;
                tool.picking
                    || tool.making.is_some_and(draws)
                    || self.is_brushing()
                    || self.picks_object()
            }
            Tool::Heal(_) => true,
            _ => false,
        }
    }
}
