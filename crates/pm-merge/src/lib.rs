//! Makes one photo out of several.
//!
//! Everything happens in the camera's own colours before white balance, on light
//! that is not bent by any curve, so the result can be edited like a RAW file.
//! Photos are asked for one at a time, because each takes a lot of memory.

mod cameras;
mod features;
mod files;
mod hdr;
mod linear;
mod lineup;
mod panorama;
mod plane;
mod seams;

use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Result, ensure};
use half::f16;
use half::slice::HalfFloatSliceExt;
use pm_edit::LensCurve;
use rayon::prelude::*;

pub use files::{Kind, Photos};
pub use hdr::{Ghosts, HdrOptions, merge_hdr};
pub use panorama::{MAX_SIDE, Panorama, PanoramaOptions, Plan, Projection, merge_panorama};

use crate::plane::Plane;

/// Every colour at each place, before white balance. 1 is where the sensor was
/// full. The last number tells how far a colour has run into that limit.
pub struct Light {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<[f16; 4]>,
}

/// What is known about a photo before it is loaded.
#[derive(Clone, Debug, Default)]
pub struct Shot {
    /// Clockwise quarter turns needed to show the photo upright.
    pub quarter_turns: u32,
    /// How bright the same thing comes out: exposure time × ISO / aperture².
    pub exposure: Option<f64>,
    /// How much light there was to measure: exposure time / aperture².
    pub gathered: Option<f64>,
    /// The focal length in half diagonals of the sensor.
    pub focal: Option<f64>,
    /// White balance, as gains for red, green and blue.
    pub wb: [f32; 3],
    pub lens: Option<Arc<LensCurve>>,
}

/// Loads one of the photos.
pub type Load<'a> = &'a (dyn Fn(usize) -> Result<Light> + Sync);

/// Hears how much is done, from 0 to 1. An error from it stops the work.
pub type Report<'a> = &'a (dyn Fn(f32) -> Result<()> + Sync);

pub struct Merged {
    pub light: Light,
    /// The photo whose white balance and brightness the result has.
    pub reference: usize,
    /// Clockwise quarter turns needed to show the result upright.
    pub quarter_turns: u32,
    /// Photos that did not fit the others and were left out.
    pub left_out: Vec<usize>,
}

/// Photos are looked at first and worked on later. In between they are kept, as
/// far as this many bytes go, and the rest are loaded again: loading takes
/// about as long as everything that is done with a photo.
const KEPT: usize = 1 << 30;

/// Loaded photos that will be needed once more.
pub(crate) struct Kept {
    lights: Mutex<Vec<(usize, Light)>>,
    /// How many bytes of photos there is room for.
    room: usize,
}

impl Default for Kept {
    fn default() -> Self {
        Self { lights: Mutex::default(), room: KEPT }
    }
}

impl Kept {
    fn lights(&self) -> std::sync::MutexGuard<'_, Vec<(usize, Light)>> {
        self.lights.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps a photo if there is room for it.
    pub(crate) fn keep(&self, photo: usize, light: Light) {
        let mut lights = self.lights();
        let bytes = |light: &Light| std::mem::size_of_val(light.pixels.as_slice());
        if lights.iter().map(|(_, kept)| bytes(kept)).sum::<usize>() + bytes(&light) <= self.room {
            lights.push((photo, light));
        }
    }

    /// Lets go of every photo but these.
    pub(crate) fn only(&self, photos: &[usize]) {
        self.lights().retain(|(photo, _)| photos.contains(photo));
    }

    /// A photo that was kept, or else loaded again. Either way it is needed for
    /// the last time.
    pub(crate) fn load(&self, load: Load<'_>, photo: usize) -> Result<Light> {
        let mut lights = self.lights();
        let kept = lights.iter().position(|(kept, _)| *kept == photo);
        let kept = kept.map(|at| lights.swap_remove(at).1);
        drop(lights);
        kept.map_or_else(|| load(photo), Ok)
    }
}

/// Goes through photos one by one, loading the next while one is worked on.
fn in_turn(
    load: Load<'_>,
    photos: impl Iterator<Item = usize> + Send,
    mut then: impl FnMut(usize, Light) -> Result<()>,
) -> Result<()> {
    std::thread::scope(|scope| {
        let (send, next) = std::sync::mpsc::sync_channel(0);
        scope.spawn(move || {
            for photo in photos {
                // Nobody waits any longer after an error.
                if send.send((photo, load(photo))).is_err() {
                    break;
                }
            }
        });
        for (photo, light) in next {
            then(photo, light?)?;
        }
        Ok(())
    })
}

impl Light {
    pub fn new(width: usize, height: usize, pixels: Vec<[f16; 4]>) -> Result<Self> {
        ensure!(pixels.len() == width * height && width > 0, "the photo has the wrong size");
        Ok(Self { width, height, pixels })
    }

    fn texel(&self, x: isize, y: isize) -> [f32; 4] {
        let x = x.clamp(0, self.width as isize - 1) as usize;
        let y = y.clamp(0, self.height as isize - 1) as usize;
        self.pixels[y * self.width + x].map(f16::to_f32)
    }

    /// The light at a place, where pixel middles are at halves. Smoother than the
    /// nearest pixel and sharper than a plain mix of four.
    fn sample(&self, x: f64, y: f64) -> [f32; 4] {
        let (x, y) = (x - 0.5, y - 0.5);
        let (left, top) = (x.floor(), y.floor());
        let weights = |t: f32| {
            // Catmull and Rom's curve.
            let (t2, t3) = (t * t, t * t * t);
            [
                -0.5 * t + t2 - 0.5 * t3,
                1.0 - 2.5 * t2 + 1.5 * t3,
                0.5 * t + 2.0 * t2 - 1.5 * t3,
                -0.5 * t2 + 0.5 * t3,
            ]
        };
        let (across, down) = (weights((x - left) as f32), weights((y - top) as f32));
        let (left, top) = (left as isize - 1, top as isize - 1);
        // The sixteen pixels around the place. Away from the edges they are four
        // runs of four, which are turned into numbers to reckon with four at a
        // time: that is several times as quick as one by one.
        let mut around = [[0.0f32; 16]; 4];
        let (right, bottom) = (left + 4, top + 4);
        if left >= 0 && top >= 0 && right as usize <= self.width && bottom as usize <= self.height {
            for (j, row) in around.iter_mut().enumerate() {
                let from = &self.pixels[(top as usize + j) * self.width + left as usize..][..4];
                from.as_flattened().convert_to_f32_slice(row);
            }
        } else {
            for (j, row) in around.iter_mut().enumerate() {
                for (i, texel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    *texel = self.texel(left + i as isize, top + j as isize);
                }
            }
        }
        let mut sum = [0.0f32; 4];
        let mut range = [f32::MAX, f32::MIN];
        for (j, v) in down.into_iter().enumerate() {
            for (i, u) in across.into_iter().enumerate() {
                let texel = around[j].as_chunks::<4>().0[i];
                for c in 0..4 {
                    sum[c] += texel[c] * u * v;
                }
                if (1..3).contains(&i) && (1..3).contains(&j) {
                    range = [range[0].min(texel[3]), range[1].max(texel[3])];
                }
            }
        }
        sum[3] = sum[3].clamp(range[0], range[1]);
        sum
    }

    /// The mean of squares of `cell` pixels, as far as they are inside.
    fn shrunk(&self, cell: usize) -> Small {
        let (width, height) = (self.width.div_ceil(cell), self.height.div_ceil(cell));
        let mut data = vec![[0.0; 4]; width * height];
        let scratch = || vec![[0.0f32; 4]; self.width];
        data.par_chunks_mut(width).enumerate().for_each_init(scratch, |light, (y, row)| {
            for line in self.pixels.chunks_exact(self.width).skip(y * cell).take(cell) {
                line.as_flattened().convert_to_f32_slice(light.as_flattened_mut());
                for (out, part) in row.iter_mut().zip(light.chunks(cell)) {
                    for p in part {
                        for c in 0..4 {
                            out[c] += p[c];
                        }
                    }
                }
            }
            let down = cell.min(self.height - y * cell);
            for (x, out) in row.iter_mut().enumerate() {
                let count = (down * cell.min(self.width - x * cell)) as f32;
                *out = out.map(|v| v / count);
            }
        });
        Small { width, height, data }
    }
}

/// A photo made small enough to look at as a whole.
struct Small {
    width: usize,
    height: usize,
    data: Vec<[f32; 4]>,
}

impl Small {
    /// Between places, where whole numbers are the middles of pixels.
    fn between(&self, x: f32, y: f32) -> [f32; 4] {
        let (left, top) = (x.floor(), y.floor());
        let (fx, fy) = (x - left, y - top);
        let at = |x: f32, y: f32| {
            let x = x.clamp(0.0, (self.width - 1) as f32) as usize;
            let y = y.clamp(0.0, (self.height - 1) as f32) as usize;
            self.data[y * self.width + x]
        };
        let [a, b] = [at(left, top), at(left + 1.0, top)];
        let [c, d] = [at(left, top + 1.0), at(left + 1.0, top + 1.0)];
        std::array::from_fn(|i| {
            (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy
        })
    }

    /// Brightness as the eye would judge it, so that other exposures look alike.
    fn seen(&self) -> Plane {
        Plane::new(self.width, self.height, |x, y| {
            let [r, g, b, _] = self.data[y * self.width + x];
            (((r + 2.0 * g + b) / 4.0).max(0.0) + 0.002).ln()
        })
    }
}

#[cfg(test)]
mod tests;
