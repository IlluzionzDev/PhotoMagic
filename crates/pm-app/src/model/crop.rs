//! Cropping and straightening.

use pm_edit::Crop;

use super::{Model, Tool};

/// Shapes offered for a crop, as width over height.
pub const RATIOS: [(&str, Option<f32>); 10] = [
    ("Free", None),
    ("Original", None),
    ("1 × 1", Some(1.0)),
    ("4 × 5", Some(5.0 / 4.0)),
    ("5 × 7", Some(7.0 / 5.0)),
    ("2 × 3", Some(3.0 / 2.0)),
    ("3 × 4", Some(4.0 / 3.0)),
    ("16 × 10", Some(16.0 / 10.0)),
    ("16 × 9", Some(16.0 / 9.0)),
    ("21 × 9", Some(21.0 / 9.0)),
];
const ORIGINAL: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Grip {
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
    pub(super) held_ratio: Option<f32>,
    pub(super) drag: Option<(Grip, Crop, [f32; 2])>,
    /// The turns and crop to go back to if the user presses Escape. Sliders
    /// moved in the meantime stay as they are.
    before: (u32, Option<Crop>),
}

impl Model {
    pub fn toggle_crop(&mut self) {
        if let Tool::Crop(_) = self.tool {
            self.finish_drag();
            self.tool = Tool::None;
        } else if let (Some(photo), true) = (self.photo_size(), self.can_edit()) {
            self.finish_drag();
            self.show_screen(super::Screen::Develop);
            self.browse = None;
            self.compare = super::Compare::Nothing;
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
            self.tool = Tool::Crop(CropTool {
                ratio,
                held_ratio,
                drag: None,
                before: (before.turns, before.crop),
            });
        }
        self.dirty = true;
    }

    pub fn cancel_crop(&mut self) {
        let tool = std::mem::take(&mut self.tool);
        if let Tool::Crop(CropTool { before: (turns, crop), .. }) = tool {
            self.edit("Cancel crop", "", |s| {
                s.turn((turns + 4 - s.turns % 4) % 4);
                s.crop = crop;
            });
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
            self.edit("Crop", RATIOS[choice.min(RATIOS.len() - 1)].0, |s| {
                let crop = crop.with_ratio(ratio, photo);
                s.crop = (!crop.is_full()).then_some(crop);
            });
        }
    }

    /// Turns the crop's shape on its side.
    pub fn swap_ratio(&mut self) {
        let Some(photo) = self.photo_size() else { return };
        let crop = self.settings().crop.unwrap_or(Crop::FULL);
        let Tool::Crop(tool) = &mut self.tool else { return };
        let ratio = 1.0 / crop.ratio(photo);
        tool.held_ratio = tool.held_ratio.map(|_| ratio);
        self.edit("Crop", "", |s| s.crop = Some(crop.with_ratio(ratio, photo)));
    }

    pub fn reset_crop(&mut self) {
        self.edit("Reset crop", "", |s| s.crop = None);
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

    /// The corners of the whole photo on screen, going around it, while it is cropped.
    pub fn crop_outline(&self) -> Option<[[f32; 2]; 4]> {
        self.crop_frame()?;
        let (photo, placed) = (self.photo_size()?, self.placement()?);
        let (w, h) = (photo.0 as f32, photo.1 as f32);
        let on_screen = |at| placed.canvas_to_output(placed.canvas.photo_to_canvas(at));
        Some([[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]].map(on_screen))
    }

    /// Which part of the crop frame is under a point in output pixels.
    pub(super) fn grip_at(&self, [x, y]: [f32; 2]) -> Option<Grip> {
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

    pub(super) fn crop_drag(&mut self, at: [f32; 2]) {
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
