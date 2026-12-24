//! What a trained model put in the place of things that were removed.
//!
//! A model only fills a small picture of the area. So there is a second one that
//! says where in the photo it looks the same, and the finest detail comes from
//! there ("Contextual Residual Aggregation", Yi et al., 2020, has the same idea).

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use half::f16;
use pm_edit::{Path, Settings, Spot, SpotKind};

use crate::repair::{Area, Outline, half_of, overlap};
use crate::{Develop, Photo, found};

/// Both pictures are this wide and high. The same in `repair.wgsl`.
pub const FILL_SIDE: usize = 512;

/// How much of the photo a model gets to see, in sizes of what it has to fill.
const CONTEXT: f32 = 2.4;

/// Something to remove.
#[derive(Clone, Debug, PartialEq)]
pub struct Removal {
    /// What was painted over, and how wide. This comes last. Before it is whatever
    /// else was removed from the same area earlier.
    painted: Vec<(Path, f32)>,
    /// The part of the photo that a model gets to see: left, top, right and bottom,
    /// as fractions of the upright photo.
    pub area: [f32; 4],
    /// Which of the photo's removals the earlier ones are.
    pub earlier: Vec<usize>,
    /// Whether the photo's noise is taken out before.
    pub clean: bool,
    half: [f32; 2],
}

/// What to put there.
pub struct Fill {
    /// White-balanced light in the camera's own colours, from left to right and top
    /// to bottom.
    pub colours: Vec<[f16; 4]>,
    /// How many places to the right and down it looks the same, and then 1. All
    /// zeros where nothing does.
    pub field: Vec<[f16; 4]>,
}

/// The fills of one photo.
#[derive(Clone)]
pub(crate) struct Fills {
    all: Vec<(Removal, Arc<Fill>)>,
    /// Two layers for each.
    pub texture: wgpu::TextureView,
    /// Tells them apart when deciding what has to be drawn again.
    pub id: u32,
}

impl Fills {
    /// The first of the two layers for this. One that was made with the noise still
    /// there, or without it, does until there is a better one.
    pub fn place(&self, removal: &Removal) -> Option<u32> {
        let other = removal.with_noise(removal.clean);
        let find = |removal: &Removal| self.all.iter().position(|(known, _)| known == removal);
        find(removal).or_else(|| find(&other)).map(|i| 2 * i as u32)
    }
}

impl Removal {
    /// The same, made with or without the photo's noise.
    pub fn with_noise(&self, noise: bool) -> Self {
        Self { clean: !noise, ..self.clone() }
    }

    /// From -1 in the middle to 0 at the edge of what was painted, and more
    /// outside of it. `place` is a fraction of the area.
    pub fn outline(&self) -> impl Fn([f32; 2]) -> f32 + Sync + use<> {
        let (path, size) = self.painted.last().expect("something is removed");
        self.edge(path, *size)
    }

    /// The same for what was removed before. The numbers are those in `earlier`.
    pub fn earlier_outlines(&self) -> Vec<(usize, impl Fn([f32; 2]) -> f32 + Sync + use<>)> {
        let painted = self.painted.iter().map(|(path, size)| self.edge(path, *size));
        self.earlier.iter().copied().zip(painted).collect()
    }

    fn edge(&self, path: &Path, size: f32) -> impl Fn([f32; 2]) -> f32 + Sync + use<> {
        let outline = Outline::of(path, size, self.half);
        let [left, top, right, bottom] = self.area_around_middle();
        move |[x, y]| {
            let at = [left + (right - left) * x, top + (bottom - top) * y];
            outline.distance(at) / size - 1.0
        }
    }

    /// The area as centred places, in halves of the photo's diagonal.
    pub(crate) fn area_around_middle(&self) -> Area {
        let centred = |v: f32, axis: usize| (2.0 * v - 1.0) * self.half[axis];
        std::array::from_fn(|i| centred(self.area[i], i % 2))
    }
}

/// The part of the photo around some painted lines, in fractions of the photo.
fn around([left, top, right, bottom]: Area, half: [f32; 2], texel: f32) -> [f32; 4] {
    // The model sees half the photo's resolution at best, as that is what noise
    // and demosaicing leave intact.
    let least = 2.0 * FILL_SIDE as f32 * texel;
    let side = ((right - left).max(bottom - top) * CONTEXT).max(least);
    let along = |from: f32, to: f32, half: f32| {
        let side = side.min(2.0 * half);
        let start = ((from + to - side) / 2.0).clamp(-half, half - side);
        [start, start + side].map(|v| (v / half + 1.0) / 2.0)
    };
    let ([left, right], [top, bottom]) = (along(left, right, half[0]), along(top, bottom, half[1]));
    [left, top, right, bottom]
}

impl Photo {
    /// What has to be filled for these settings, in the order of the spots.
    pub fn removals(&self, settings: &Settings) -> Vec<Removal> {
        let half = half_of(self);
        let (w, h) = self.size(0);
        let texel = 2.0 / (w as f32).hypot(h as f32);
        let removed = |s: &&Spot| s.kind == SpotKind::Remove;
        let spots: Vec<&Spot> = settings.spots.iter().filter(removed).collect();
        let clean = settings.denoise > 0.0 && self.clean().is_some();
        let mut all = Vec::with_capacity(spots.len());
        let bounds: Vec<Area> =
            spots.iter().map(|s| Outline::of(&s.path, s.size, half).area(0.0)).collect();
        for (i, spot) in spots.iter().enumerate() {
            let area = around(bounds[i], half, texel);
            let mut removal =
                Removal { painted: Vec::new(), area, earlier: Vec::new(), clean, half };
            let around_middle = removal.area_around_middle();
            removal.earlier = (0..i).filter(|j| overlap(bounds[*j], around_middle)).collect();
            let shown = removal.earlier.iter().map(|j| spots[*j]).chain([*spot]);
            removal.painted = shown.map(|s| (s.path.clone(), s.size)).collect();
            all.push(removal);
        }
        all
    }

    pub fn has_fill(&self, removal: &Removal) -> bool {
        let has = |fills: &Fills| fills.all.iter().any(|(known, _)| known == removal);
        self.fills.as_ref().is_some_and(has)
    }

    /// The fills it has, to give them to another version of the same photo.
    pub fn fills(&self) -> Vec<(Removal, Arc<Fill>)> {
        self.fills.as_ref().map(|f| f.all.clone()).unwrap_or_default()
    }
}

impl Develop {
    /// Replaces what a photo has in the place of removed things.
    pub fn set_fills(&self, photo: &mut Photo, fills: Vec<(Removal, Arc<Fill>)>) -> Result<()> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let side = FILL_SIDE as u32;
        let whole = |fill: &Fill| {
            [&fill.colours, &fill.field].iter().all(|p| p.len() == FILL_SIDE * FILL_SIDE)
        };
        ensure!(fills.iter().all(|(_, fill)| whole(fill)), "a fill is incomplete");
        let most = self.gpu.device.limits().max_texture_array_layers as usize;
        ensure!(2 * fills.len() <= most, "too much was removed from one photo");
        if fills.is_empty() {
            photo.fills = None;
            return Ok(());
        }
        let texture = found::room(&self.gpu, (side, side), 2 * fills.len() as u32);
        let layers = fills.iter().flat_map(|(_, fill)| [&fill.colours, &fill.field]);
        for (i, texels) in layers.enumerate() {
            found::fill_layer(&self.gpu, &texture, i as u32, texels);
        }
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        photo.fills = Some(Fills { all: fills, texture: found::layered(&texture), id });
        Ok(())
    }
}

impl Fill {
    /// The numbers one after the other, for keeping them in a file.
    pub fn to_bytes(&self) -> Vec<u8> {
        [bytemuck::cast_slice::<_, u8>(&self.colours), bytemuck::cast_slice(&self.field)].concat()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let texels = bytes.as_chunks::<8>().0;
        ensure!(bytes.len() == 16 * FILL_SIDE * FILL_SIDE, "it has another size");
        let read = |texel: &[u8; 8]| bytemuck::pod_read_unaligned::<[f16; 4]>(texel);
        let (colours, field) =
            texels.split_at_checked(FILL_SIDE * FILL_SIDE).context("it is too short")?;
        let all = |part: &[[u8; 8]]| part.iter().map(read).collect();
        Ok(Self { colours: all(colours), field: all(field) })
    }

    /// The colour at a place, as a fraction of its area.
    pub fn colour(&self, [x, y]: [f32; 2]) -> [f32; 3] {
        let side = FILL_SIDE as f32;
        let split = |v: f32| {
            let at = (v * side - 0.5).clamp(0.0, side - 1.0);
            (at as usize, (at as usize + 1).min(FILL_SIDE - 1), at.fract())
        };
        let ((x0, x1, fx), (y0, y1, fy)) = (split(x), split(y));
        let read = |x: usize, y: usize, c: usize| self.colours[y * FILL_SIDE + x][c].to_f32();
        std::array::from_fn(|c| {
            let row = |y| read(x0, y, c) * (1.0 - fx) + read(x1, y, c) * fx;
            row(y0) * (1.0 - fy) + row(y1) * fy
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_area_stays_in_the_photo_and_has_room_around() {
        let (half, texel) = ([0.8, 0.6], 2.0 / 5000.0);
        // Something small in the middle gets the least there is.
        let [left, top, right, bottom] = around([-0.01, -0.01, 0.01, 0.01], half, texel);
        assert!(((right - left) * 1.6 - 1024.0 * texel).abs() < 1e-5);
        assert!((left + right - 1.0).abs() < 1e-5 && (top + bottom - 1.0).abs() < 1e-5);
        // At the edge it moves in rather than shrinking.
        let [left, _, right, bottom] = around([0.6, 0.3, 0.8, 0.6], half, texel);
        assert!((right - 1.0).abs() < 1e-5 && (bottom - 1.0).abs() < 1e-5);
        assert!(((right - left) * 1.6 - 0.3 * CONTEXT).abs() < 1e-4);
        // Never more than the photo.
        assert_eq!(around([-0.7, -0.5, 0.7, 0.5], half, texel), [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn a_fill_survives_being_kept() {
        let texel = |i: usize| [f16::from_f32(i as f32 / 1000.0); 4];
        let count = FILL_SIDE * FILL_SIDE;
        let fill = Fill {
            colours: (0..count).map(|i| texel(i % 512)).collect(),
            field: (0..count).map(|i| texel(i / 512)).collect(),
        };
        let back = Fill::from_bytes(&fill.to_bytes()).unwrap();
        assert_eq!((back.colours, back.field), (fill.colours.clone(), fill.field.clone()));
        assert!(Fill::from_bytes(&[0; 100]).is_err());
        assert!((fill.colour([0.5, 0.1])[0] - 0.2555).abs() < 1e-3);
    }
}
