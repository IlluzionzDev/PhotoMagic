//! Facts about a photo that some adjustments depend on, measured once from the
//! sensor data while it loads.

use pm_edit::Settings;
use pm_raw::RawPhoto;
use rayon::prelude::*;

use crate::spill::{Block, Spill, spill};

/// A small copy of the photo in shades of grey, as stored (not turned).
pub(crate) struct SmallGrey {
    pub width: usize,
    pub height: usize,
    /// Roughly even steps of brightness.
    pub pixels: Vec<u8>,
}

pub(crate) struct Measurements {
    /// The colour of haze, as white-balanced camera colour.
    pub airlight: [f32; 3],
    /// Variance of a green sample is about `noise[0] * value + noise[1]`.
    pub noise: [f32; 2],
    /// Brightness at a number of evenly spaced ranks, dark to light, in stops.
    pub ranks: [f32; RANKS],
    pub grey: SmallGrey,
    /// Colours for what is blown out.
    pub spill: Spill,
}

pub const RANKS: usize = 101;

/// Long side of the small copy.
const SMALL: usize = 1024;

pub fn measure(raw: &RawPhoto, luma: [f32; 3]) -> Measurements {
    let (small, width, height) = shrink(raw);
    let bright = |c: &Block| (0..3).map(|i| c[i] * luma[i]).sum::<f32>();
    let pixels = small
        .par_iter()
        .map(|c| (bright(c).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8)
        .collect();

    let mut stops: Vec<f32> = small.iter().step_by(7).map(|c| bright(c).max(1e-5).log2()).collect();
    stops.sort_by(f32::total_cmp);
    let ranks = std::array::from_fn(|i| {
        stops.get((stops.len().max(1) - 1) * i / (RANKS - 1)).copied().unwrap_or(-3.0)
    });

    Measurements {
        airlight: airlight(&small),
        noise: noise(raw),
        ranks,
        grey: SmallGrey { width, height, pixels },
        spill: spill(&small, width, height),
    }
}

impl Measurements {
    /// Sets the light sliders so the photo uses the whole range of brightness
    /// without losing either end. A starting point rather than a finished edit.
    pub fn auto_light(&self, settings: &Settings) -> Settings {
        // The same curve as the tone shader, without any sliders.
        let shoulder = |stops: f32| {
            let k = 0.18f32.powf(1.6) * (1.0 / 0.18 - 1.0);
            let y = (stops * 1.6).exp2();
            y / (y + k)
        };
        let white = shoulder(0.85 + 1.0);
        let shown = |rank: usize, exposure: f32| {
            let light = (shoulder(self.ranks[rank] + 0.85 + exposure) / white).min(1.0);
            light.powf(1.0 / 2.2)
        };
        let average =
            |exposure: f32| (5..=95).step_by(5).map(|r| shown(r, exposure)).sum::<f32>() / 19.0;
        let (mut low, mut high) = (-4.0f32, 4.0f32);
        for _ in 0..30 {
            let middle = (low + high) / 2.0;
            if average(middle) < 0.46 { low = middle } else { high = middle }
        }
        // Only part of the way, so night stays night and snow stays snow.
        let exposure = (low * 0.65).clamp(-2.5, 2.5);
        let bright = (shown(98, exposure) - 0.80) / 0.20;
        let dark = (0.20 - shown(8, exposure)) / 0.20;
        let whites = (0.95 - shown(99, exposure)) / 0.30;
        let blacks = (0.02 - shown(1, exposure)) / 0.15;
        let whole = |v: f32| (v + 0.0).round() + 0.0;
        Settings {
            exposure: (exposure * 100.0).round() / 100.0 + 0.0,
            contrast: 5.0,
            highlights: whole(-65.0 * bright.clamp(0.0, 1.0)),
            shadows: whole(45.0 * dark.clamp(0.0, 1.0)),
            whites: whole(35.0 * whites.clamp(-0.3, 1.0)),
            blacks: whole(35.0 * blacks.clamp(-1.0, 0.3)),
            vibrance: 12.0,
            saturation: 1.0,
            ..settings.clone()
        }
    }
}

/// White-balanced colour, averaged over blocks of the sensor.
fn shrink(raw: &RawPhoto) -> (Vec<Block>, usize, usize) {
    let (w, h) = (raw.width as usize, raw.height as usize);
    let block = (w.max(h).div_ceil(SMALL)).next_multiple_of(2).max(2);
    let (width, height) = (w / block, h / block);
    let scale: [f32; 4] = std::array::from_fn(|i| 1.0 / (raw.white[i] - raw.black[i]).max(1.0));
    let mut small = vec![[0.0f32; 4]; width * height];
    small.par_chunks_exact_mut(width.max(1)).enumerate().for_each(|(row, out)| {
        for (column, out) in out.iter_mut().enumerate() {
            let (mut sum, mut count, mut full) = ([0.0f32; 3], [0.0f32; 3], 0.0f32);
            for y in 0..block {
                let start = (row * block + y) * w + column * block;
                for (x, sample) in raw.samples[start..start + block].iter().enumerate() {
                    let i = (y % 2) * 2 + x % 2;
                    let c = raw.cfa[i] as usize;
                    let level = (f32::from(*sample) - raw.black[i]) * scale[i];
                    full = full.max(level);
                    sum[c] += level;
                    count[c] += 1.0;
                }
            }
            let [r, g, b] =
                std::array::from_fn(|c| (sum[c] / count[c].max(1.0) * raw.wb[c]).max(0.0));
            *out = [r, g, b, full];
        }
    });
    (small, width, height)
}

/// Haze lifts even the darkest channel, so the places where that channel is
/// brightest show the haze itself (He, Sun and Tang, 2009).
fn airlight(small: &[Block]) -> [f32; 3] {
    let darkest = |c: &Block| c[0].min(c[1]).min(c[2]);
    let mut order: Vec<&Block> = small.iter().collect();
    let count = (order.len() / 200).max(1).min(order.len());
    if count == 0 {
        return [1.0; 3];
    }
    let last = order.len() - count;
    order.select_nth_unstable_by(last, |a, b| darkest(a).total_cmp(&darkest(b)));
    let mut sum = [0.0; 3];
    for c in &order[last..] {
        (0..3).for_each(|i| sum[i] += c[i].min(1.2));
    }
    let mean = sum.map(|v| v / count as f32);
    let level = (mean[0] + mean[1] + mean[2]) / 3.0;
    // Mostly neutral, or a red sunset would be taken for haze.
    mean.map(|v| (level + (v - level) * 0.5).max(0.05))
}

/// Finds the noise from the smoothest small areas at each brightness, where
/// there is nothing but noise. Real detail can only make an area less smooth.
fn noise(raw: &RawPhoto) -> [f32; 2] {
    const SIDE: usize = 8;
    const BINS: usize = 14;
    let (w, h) = (raw.width as usize, raw.height as usize);
    let Some(green) = raw.cfa.iter().position(|c| *c == 1) else { return FALLBACK };
    let (gx, gy) = (green % 2, green / 2);
    let (black, scale) = (raw.black[green], 1.0 / (raw.white[green] - raw.black[green]).max(1.0));
    let span = SIDE * 2 + 4;
    if w < span * 4 || h < span * 4 {
        return FALLBACK;
    }
    let step = span * (((w * h) as f32).sqrt() as usize / 1600).max(1);
    let areas: Vec<(f32, f32)> = (0..h - span)
        .step_by(step)
        .collect::<Vec<_>>()
        .into_par_iter()
        .flat_map_iter(|top| {
            (0..w - span).step_by(step).filter_map(move |left| {
                let at = |x: usize, y: usize| {
                    let i = (top / 2 * 2 + gy + y * 2) * w + left / 2 * 2 + gx + x * 2;
                    (f32::from(raw.samples[i]) - black) * scale
                };
                let (mut sum, mut square) = (0.0f32, 0.0f32);
                for y in 0..SIDE {
                    for x in 1..=SIDE {
                        let here = at(x, y);
                        let off = here - 0.5 * (at(x - 1, y) + at(x + 1, y));
                        sum += here;
                        square += off * off;
                    }
                }
                let count = (SIDE * SIDE) as f32;
                let mean = sum / count;
                // Each difference has one and a half times the variance.
                (mean > 0.0 && mean < 0.8).then_some((mean, square / count / 1.5))
            })
        })
        .collect();

    let mut bins: Vec<Vec<f32>> = vec![Vec::new(); BINS];
    let mut means = [0.0f32; BINS];
    for (mean, variance) in areas {
        let bin = ((mean.log2() + 11.0) * 1.25).clamp(0.0, (BINS - 1) as f32) as usize;
        bins[bin].push(variance);
        means[bin] += mean;
    }
    let mut points = Vec::new();
    for (i, bin) in bins.iter_mut().enumerate().filter(|(_, b)| b.len() >= 24) {
        bin.sort_by(f32::total_cmp);
        // The lowest tenth is biased low by chance; this makes up for it.
        points.push((means[i] / bin.len() as f32, bin[bin.len() / 10] * 1.32, bin.len() as f32));
    }
    fit(&points).unwrap_or(FALLBACK)
}

/// About what a small sensor does at ISO 400.
const FALLBACK: [f32; 2] = [2e-4, 1e-6];

/// A straight line through variances, trusting low ones more than high ones.
fn fit(points: &[(f32, f32, f32)]) -> Option<[f32; 2]> {
    if points.is_empty() {
        return None;
    }
    let mut line = [0.0f64; 2];
    let mut weights: Vec<f64> =
        points.iter().map(|(_, v, n)| f64::from(n.sqrt() / (v * v).max(1e-16))).collect();
    for _ in 0..8 {
        let mut s = [0.0f64; 5];
        for ((x, y, _), w) in points.iter().zip(&weights) {
            let (x, y) = (f64::from(*x), f64::from(*y));
            s[0] += w;
            s[1] += w * x;
            s[2] += w * x * x;
            s[3] += w * y;
            s[4] += w * x * y;
        }
        let det = s[0] * s[2] - s[1] * s[1];
        line = if det > s[0] * s[2] * 1e-9 {
            [(s[0] * s[4] - s[1] * s[3]) / det, (s[2] * s[3] - s[1] * s[4]) / det]
        } else {
            [s[3] / s[1].max(1e-12), 0.0]
        };
        if line[1] < 0.0 {
            line = [s[4] / s[2].max(1e-18), 0.0];
        }
        if line[0] < 0.0 {
            line = [0.0, s[3] / s[0]];
        }
        // A bin that sits well above the line is showing texture, not noise.
        for ((x, y, n), w) in points.iter().zip(&mut weights) {
            let expected = line[0] * f64::from(*x) + line[1];
            let over = (f64::from(*y) / expected.max(1e-12)).max(1.0);
            *w = f64::from(n.sqrt()) / (expected * expected).max(1e-16) / over.powi(4);
        }
    }
    let [a, b] = line.map(|v| v as f32);
    (a.is_finite() && b.is_finite()).then(|| [a.clamp(1e-6, 0.05), b.clamp(1e-9, 0.01)])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A photo of soft stripes with a known amount of noise.
    pub fn noisy(noise: [f32; 2]) -> RawPhoto {
        let (width, height) = (1600u32, 1200u32);
        let mut seed = 7u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32
        };
        let samples = (0..width * height)
            .map(|i| {
                let level = 0.02 + 0.5 * (i % width) as f32 / width as f32;
                // Twelve even numbers make a good bell curve.
                let bell: f32 = (0..12).map(|_| random()).sum::<f32>() - 6.0;
                let value = level + bell * (noise[0] * level + noise[1]).sqrt();
                (512.0 + value * 15000.0).clamp(0.0, 65535.0) as u16
            })
            .collect();
        RawPhoto {
            width,
            height,
            samples,
            cfa: [0, 1, 1, 2],
            black: [512.0; 4],
            white: [15512.0; 4],
            wb: [1.0; 3],
            xyz_to_cam: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            quarter_turns: 0,
            reduced: 1.0,
            info: Default::default(),
        }
    }

    #[test]
    fn noise_is_measured_from_the_photo_itself() {
        for known in [[2e-4, 1e-6], [3e-3, 2e-5]] {
            let found = measure(&noisy(known), [0.3, 0.6, 0.1]).noise;
            // Compare where it matters: the deviation at a few levels.
            for level in [0.03, 0.1, 0.4] {
                let deviation = |n: [f32; 2]| (n[0] * level + n[1]).sqrt();
                let ratio = deviation(found) / deviation(known);
                assert!((0.88..1.12).contains(&ratio), "{known:?} {found:?} at {level}: {ratio}");
            }
        }
    }
}
