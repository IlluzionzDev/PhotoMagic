//! Prepares masks for drawing: where they are, and what they change.

use bytemuck::{Pod, Zeroable};
use pm_edit::{Combine, Local, MOST_MASKS, Mask, Settings, Shape, Stroke, WhiteBalance};

use crate::color::{self, to_gpu};
use crate::{Overlay, Photo, Show};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct MaskParams {
    camera_to_lms: [[f32; 4]; 3],
    half: [f32; 2],
    pub map: [f32; 2],
    pub map_words: u32,
    pub layer: u32,
    pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
pub(crate) struct GpuMask {
    first: u32,
    count: u32,
    inverted: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct GpuPart {
    kind: u32,
    how: u32,
    inverted: u32,
    /// Which map, or how many colours.
    pub extra: u32,
    pub a: [f32; 4],
    b: [f32; 4],
}

/// Stands for a map that is not there. The same as in masks.wgsl.
const NOT_FOUND: u32 = u32::MAX;

/// What one mask adds to each adjustment: light, ends, colour, balance and
/// tint. See `local.wgsl`.
type Added = [[f32; 4]; 5];

/// The same for all masks, arranged by adjustment: five groups of four, each
/// with its value in four masks.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct Locals {
    layers: u32,
    /// One bit for each adjustment that any mask makes. Most masks only make a
    /// few, and reading the others for every pixel takes longer than adding them.
    used: u32,
    pad: [u32; 2],
    masks: [[[[f32; 4]; 4]; 5]; MOST_MASKS / 4],
}

impl Locals {
    /// What a step can be built for: how many layers of masks there are, and
    /// which adjustments any of them makes.
    pub fn fit(&self) -> (u32, u32) {
        (self.layers, self.used)
    }

    fn set(&mut self, mask: usize, added: Added) {
        for (at, value) in added.into_iter().flatten().enumerate() {
            self.masks[mask / 4][at / 4][at % 4][mask % 4] = value;
            self.used |= u32::from(value != 0.0) << at;
        }
    }

    /// One number of every mask.
    fn each(&self, matrix: usize, row: usize) -> impl Iterator<Item = f32> {
        self.masks.iter().flat_map(move |four| four[matrix][row])
    }

    /// The texture of every mask, or nothing if none has any.
    pub fn texture(&self) -> Vec<f32> {
        self.unless_idle(2, 2)
    }

    pub fn noise(&self) -> Vec<f32> {
        self.unless_idle(2, 3)
    }

    fn unless_idle(&self, matrix: usize, row: usize) -> Vec<f32> {
        let idle = self.each(matrix, row).all(|v| v == 0.0);
        if idle { Vec::new() } else { self.each(matrix, row).collect() }
    }

    pub fn sharpens(&self) -> bool {
        self.each(3, 3).any(|v| v != 0.0)
    }
}

/// Up to four masks that are drawn together.
#[derive(Default)]
pub(crate) struct Layer {
    pub masks: [GpuMask; 4],
    pub parts: Vec<GpuPart>,
    pub samples: Vec<[f32; 4]>,
}

/// The masks that have to be drawn, in a form the GPU understands.
pub(crate) struct Plan<'a> {
    pub params: MaskParams,
    pub layers: Vec<Layer>,
    count: usize,
    /// The strokes of each brush, and the layer and part they belong to.
    pub brushes: Vec<([usize; 2], &'a [Stroke])>,
    pub locals: Locals,
    /// Which of the masks being drawn is shown on top of the photo.
    pub shown: Option<u32>,
}

impl<'a> Plan<'a> {
    pub fn new(photo: &Photo, settings: &'a Settings, half: [f64; 2], show: Show) -> Self {
        let shown = match show {
            Show::Mask(index, _) => Some(index),
            _ => None,
        };
        let camera_to_work = color::camera_to_work(&photo.xyz_to_cam);
        let camera_to_lms = color::mul(&color::work_to_lms(), &camera_to_work);
        let mut plan = Self {
            params: MaskParams {
                camera_to_lms: to_gpu(&camera_to_lms),
                half: half.map(|v| v as f32),
                map: [2.0; 2],
                map_words: 0,
                layer: 0,
                pad: [0; 2],
            },
            layers: Vec::new(),
            count: 0,
            brushes: Vec::new(),
            locals: Locals::zeroed(),
            shown: None,
        };
        for (i, mask) in settings.masks.iter().enumerate().take(MOST_MASKS) {
            if !mask.matters() && shown != Some(i) {
                continue;
            }
            if shown == Some(i) {
                plan.shown = Some(plan.count as u32);
            }
            if mask.matters() {
                plan.locals.set(plan.count, local(photo, settings, mask));
            }
            plan.add(photo, mask, half);
        }
        plan.locals.layers = plan.layers.len() as u32;
        plan
    }

    fn add(&mut self, photo: &Photo, mask: &'a Mask, half: [f64; 2]) {
        let at = self.count / 4;
        if at == self.layers.len() {
            self.layers.push(Layer::default());
        }
        let layer = &mut self.layers[at];
        let first = layer.parts.len() as u32;
        let place = |p: &[f32; 2]| [0, 1].map(|i| (2.0 * p[i] - 1.0) * half[i] as f32);
        for part in &mask.parts {
            let mut extra = 0;
            let (kind, a, b) = match &part.shape {
                Shape::Brush { strokes } => {
                    self.brushes.push(([at, layer.parts.len()], strokes));
                    (0, [0.0; 4], [0.0; 4])
                }
                Shape::Linear { from, to } => {
                    let (from, to) = (place(from), place(to));
                    (1, [from[0], from[1], to[0], to[1]], [0.0; 4])
                }
                Shape::Radial { centre, radius, angle, feather } => {
                    let [x, y] = place(centre);
                    let (sin, cos) = angle.to_radians().sin_cos();
                    // Even a hard edge fades over a pixel or so.
                    let full = (1.0 - feather / 100.0).min(0.995);
                    (2, [x, y, radius[0], radius[1]], [cos, sin, full, 0.0])
                }
                Shape::Luminance { range, falloff } => {
                    let [low, high] = range.map(|v| v / 100.0);
                    let [below, above] = falloff.map(|v| (v / 100.0).max(1e-3));
                    (3, [low, high, 0.0, 0.0], [below, above, 0.0, 0.0])
                }
                Shape::Colour { samples, range } => {
                    extra = samples.len() as u32;
                    let first = layer.samples.len() as f32;
                    layer.samples.extend(samples.iter().map(|[l, a, b]| [*l, *a, *b, 0.0]));
                    let range = range / 100.0;
                    (4, [0.03 + 0.05 * range + 0.45 * range * range, first, 0.0, 0.0], [0.0; 4])
                }
                Shape::Depth { range, falloff } => {
                    let [low, high] = range.map(|v| v / 100.0);
                    let [below, above] = falloff.map(|v| (v / 100.0).max(0.01));
                    (6, [low, high, below, above], [0.0; 4])
                }
                Shape::Subject | Shape::Sky | Shape::People { .. } | Shape::Object { .. } => {
                    (5, [0.0; 4], [0.0; 4])
                }
            };
            let mut b = b;
            if let Some(find) = part.shape.find() {
                let maps = photo.maps.as_ref();
                // Without its map, a part covers nothing.
                extra = maps.and_then(|m| m.nearest(&find)).unwrap_or(NOT_FOUND);
                // The shader has no use for this. It shows that the maps are new.
                b[0] = f32::from_bits(maps.map_or(0, |m| m.id));
            };
            layer.parts.push(GpuPart {
                kind,
                how: match part.how {
                    // The first has nothing to be taken away from.
                    _ if layer.parts.len() as u32 == first => 0,
                    Combine::Add => 0,
                    Combine::Subtract => 1,
                    Combine::Intersect => 2,
                },
                inverted: u32::from(part.inverted),
                extra,
                a,
                b,
            });
        }
        layer.masks[self.count % 4] = GpuMask {
            first,
            count: layer.parts.len() as u32 - first,
            inverted: u32::from(mask.inverted),
            pad: 0,
        };
        self.count += 1;
    }
}

fn local(photo: &Photo, settings: &Settings, mask: &Mask) -> Added {
    let Local {
        temperature,
        tint,
        exposure,
        contrast,
        highlights,
        shadows,
        whites,
        blacks,
        texture,
        clarity,
        dehaze,
        hue,
        saturation,
        colour_hue,
        colour_strength,
        sharpness,
        noise,
    } = mask.adjust;
    let amount = mask.amount / 100.0;
    let unit = |v: f32| v / 100.0 * amount;

    // Warmer or cooler than the light the whole photo is balanced for.
    let mut balance = [0.0; 3];
    if temperature != 0.0 || tint != 0.0 {
        let light = settings.white_balance.unwrap_or_else(|| photo.as_shot());
        let mired = (1e6 / light.kelvin - 0.9 * temperature).clamp(25.0, 600.0);
        let other = WhiteBalance { kelvin: 1e6 / mired, tint: light.tint + 0.6 * tint };
        let (from, to) = (photo.balance(Some(light)), photo.balance(Some(other)));
        balance = even([0, 1, 2].map(|i| to[i] / from[i]), photo.luma_camera);
    }
    let mut colour = [0.0; 3];
    if colour_strength > 0.0 {
        let h = colour_hue.rem_euclid(360.0) / 60.0;
        let pure = [(h - 3.0).abs() - 1.0, 2.0 - (h - 2.0).abs(), 2.0 - (h - 4.0).abs()]
            .map(|v| v.clamp(0.0, 1.0));
        let strength = colour_strength / 100.0;
        let [r, g, b] = color::work_luma().map(|v| v as f32);
        colour = even(pure.map(|v| 1.0 + (v - 1.0) * 0.75 * strength), [r, g, b, 0.0]);
    }
    let stops = |v: [f32; 3], last: f32| [v[0] * amount, v[1] * amount, v[2] * amount, last];
    [
        [exposure * amount, unit(contrast), unit(highlights), unit(shadows)],
        [unit(whites), unit(blacks), unit(clarity), unit(dehaze)],
        [unit(saturation), hue.to_radians() * amount, unit(texture), unit(noise)],
        stops(balance, unit(sharpness)),
        stops(colour, 0.0),
    ]
}

/// Gains in stops, changed together so that a grey keeps its brightness.
fn even(gains: [f32; 3], luma: [f32; 4]) -> [f32; 3] {
    let grey: f32 = (0..3).map(|i| gains[i] * luma[i]).sum();
    gains.map(|g| (g / grey).max(0.02).log2())
}

/// A colour from the photo in the form that colour ranges store.
pub(crate) fn sample(photo: &Photo, camera: [f32; 3]) -> [f32; 3] {
    let to_lms = color::mul(&color::work_to_lms(), &color::camera_to_work(&photo.xyz_to_cam));
    let c = color::apply(&to_lms, camera.map(f64::from)).map(f64::cbrt);
    let row = |m: [f64; 3]| m[0] * c[0] + m[1] * c[1] + m[2] * c[2];
    let l = row([0.2104542553, 0.7936177850, -0.0040720468]);
    let a = row([1.9779984951, -2.4285922050, 0.4505937099]);
    let b = row([0.0259040371, 0.7827717662, -0.8086757660]);
    [l, a / l.max(0.02), b / l.max(0.02)].map(|v| v as f32)
}

/// How bright a colour from the photo is, as luminance ranges count it.
pub(crate) fn lightness(photo: &Photo, camera: [f32; 3]) -> f32 {
    let light: f32 = (0..3).map(|i| camera[i] * photo.luma_camera[i]).sum();
    light.clamp(0.0, 1.0).cbrt() * 100.0
}

impl Overlay {
    /// Its colour and strength. Strength 0 stands for white on black.
    pub(crate) fn colour(self) -> [f32; 4] {
        match self {
            Self::Red => [0.95, 0.10, 0.10, 0.55],
            Self::Green => [0.10, 0.85, 0.20, 0.55],
            Self::Blue => [0.15, 0.30, 1.00, 0.60],
            Self::White => [1.0, 1.0, 1.0, 0.65],
            Self::WhiteOnBlack => [0.0; 4],
        }
    }
}
