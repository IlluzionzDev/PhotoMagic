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
    masks: u32,
    pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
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
    pub extra: u32,
    a: [f32; 4],
    b: [f32; 4],
}

/// What one mask adds to each adjustment. See `local.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
pub(crate) struct GpuLocal {
    light: [f32; 4],
    ends: [f32; 4],
    pub colour: [f32; 4],
    pub balance: [f32; 4],
    tint: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct Locals {
    pub count: [u32; 4],
    pub masks: [GpuLocal; MOST_MASKS],
}

impl Locals {
    fn largest(&self, of: impl Fn(&GpuLocal) -> f32) -> f32 {
        self.masks.iter().map(|m| of(m).abs()).fold(0.0, f32::max)
    }

    /// The most that texture and noise reduction change anywhere.
    pub fn texture_and_noise(&self) -> [f32; 2] {
        [self.largest(|m| m.colour[2]), self.largest(|m| m.colour[3])]
    }

    pub fn sharpens(&self) -> bool {
        self.largest(|m| m.balance[3]) != 0.0
    }
}

/// The masks that have to be drawn, in a form the GPU understands.
pub(crate) struct Plan<'a> {
    pub params: MaskParams,
    pub masks: Vec<GpuMask>,
    pub parts: Vec<GpuPart>,
    pub samples: Vec<[f32; 4]>,
    /// The strokes of each brush, and the part they belong to.
    pub brushes: Vec<(usize, &'a [Stroke])>,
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
                masks: 0,
                pad: [0; 2],
            },
            masks: Vec::new(),
            parts: Vec::new(),
            samples: Vec::new(),
            brushes: Vec::new(),
            locals: Locals { count: [0; 4], masks: [GpuLocal::default(); MOST_MASKS] },
            shown: None,
        };
        for (i, mask) in settings.masks.iter().enumerate().take(MOST_MASKS) {
            if !mask.matters() && shown != Some(i) {
                continue;
            }
            if shown == Some(i) {
                plan.shown = Some(plan.masks.len() as u32);
            }
            if mask.matters() {
                plan.locals.masks[plan.masks.len()] = local(photo, settings, mask);
            }
            plan.add(mask, half);
        }
        plan.params.masks = plan.masks.len() as u32;
        plan.locals.count[0] = plan.masks.len() as u32;
        plan
    }

    pub fn is_empty(&self) -> bool {
        self.masks.is_empty()
    }

    /// Layers of four masks each.
    pub fn layers(&self) -> u32 {
        self.masks.len().div_ceil(4) as u32
    }

    fn add(&mut self, mask: &'a Mask, half: [f64; 2]) {
        let first = self.parts.len() as u32;
        let place = |p: &[f32; 2]| [0, 1].map(|i| (2.0 * p[i] - 1.0) * half[i] as f32);
        for part in &mask.parts {
            let mut extra = 0;
            let (kind, a, b) = match &part.shape {
                Shape::Brush { strokes } => {
                    self.brushes.push((self.parts.len(), strokes));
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
                    let first = self.samples.len() as f32;
                    self.samples.extend(samples.iter().map(|[l, a, b]| [*l, *a, *b, 0.0]));
                    let range = range / 100.0;
                    (4, [0.03 + 0.05 * range + 0.45 * range * range, first, 0.0, 0.0], [0.0; 4])
                }
            };
            self.parts.push(GpuPart {
                kind,
                how: match part.how {
                    // The first has nothing to be taken away from.
                    _ if self.parts.len() as u32 == first => 0,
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
        self.masks.push(GpuMask {
            first,
            count: self.parts.len() as u32 - first,
            inverted: u32::from(mask.inverted),
            pad: 0,
        });
    }
}

fn local(photo: &Photo, settings: &Settings, mask: &Mask) -> GpuLocal {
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
    GpuLocal {
        light: [exposure * amount, unit(contrast), unit(highlights), unit(shadows)],
        ends: [unit(whites), unit(blacks), unit(clarity), unit(dehaze)],
        colour: [unit(saturation), hue.to_radians() * amount, unit(texture), unit(noise)],
        balance: stops(balance, unit(sharpness)),
        tint: stops(colour, 0.0),
    }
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
