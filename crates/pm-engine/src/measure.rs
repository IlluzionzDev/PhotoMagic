//! Facts about a photo that some adjustments depend on, measured once from the
//! sensor data while it loads.

use pm_edit::Settings;
use pm_raw::{Finished, Mosaic, Pixels, RawPhoto};
use rayon::prelude::*;

use crate::spill::{Block, Spill, spill};
use crate::{color, curve};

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
    /// How bright a part of the photo looks at some exposure, from 0 to 1. `rank`
    /// is the percentage of pixels that are darker.
    fn shown(&self, rank: usize, exposure: f32) -> f32 {
        let stops = self.ranks[rank] + curve::BASE_EXPOSURE + exposure;
        let light = (curve::shoulder(stops.exp2()) / curve::white()).min(1.0);
        light.powf(1.0 / 2.2)
    }

    /// How bright the photo looks on the whole, from 0 to 1.
    pub fn brightness(&self, exposure: f32) -> f32 {
        (5..=95).step_by(5).map(|r| self.shown(r, exposure)).sum::<f32>() / 19.0
    }

    /// The exposure at which the photo looks as bright as this on the whole.
    pub fn exposure_for(&self, brightness: f32) -> f32 {
        let (mut low, mut high) = (-4.0f32, 4.0f32);
        for _ in 0..30 {
            let middle = (low + high) / 2.0;
            if self.brightness(middle) < brightness { low = middle } else { high = middle }
        }
        low
    }

    /// Sets the light sliders so the photo uses the whole range of brightness
    /// without losing either end. A starting point rather than a finished edit.
    pub fn auto_light(&self, settings: &Settings) -> Settings {
        let shown = |rank: usize, exposure: f32| self.shown(rank, exposure);
        // Only part of the way, so night stays night and snow stays snow.
        let exposure = (self.exposure_for(0.46) * 0.65).clamp(-2.5, 2.5);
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

/// Light at any pixel of a photo that has every colour everywhere, white-balanced.
/// The last number tells how blown out it is.
fn reader(raw: &RawPhoto) -> Option<Box<dyn Fn(usize) -> Block + Sync + '_>> {
    /// Finer than eye or noise, and quick to look things up in.
    const STEPS: usize = 4096;
    let table = |f: fn(f32) -> f32| -> Vec<f32> {
        (0..=STEPS).map(|i| f(i as f32 / STEPS as f32)).collect()
    };
    let look_up =
        |table: &[f32], v: f32| table[(v.clamp(0.0, 1.0) * STEPS as f32).round() as usize];
    let finished = |srgb: bool| {
        // Roots, as the dark end of the curve is steep.
        let (decoded, light) = (table(curve::decode), table(|v| curve::unfinished(v * v)));
        let to_look = to_look(srgb).map(|row| row.map(|v| v as f32));
        move |rgb: [f32; 3]| {
            let c = rgb.map(|v| look_up(&decoded, v));
            let look = to_look.map(|m| m[0] * c[0] + m[1] * c[1] + m[2] * c[2]);
            let [r, g, b] = look.map(|v| look_up(&light, v.max(0.0).sqrt()));
            [r, g, b, 0.0]
        }
    };
    let wb = raw.wb;
    Some(match &raw.pixels {
        Pixels::Mosaic(_) => return None,
        Pixels::Light(pixels) => Box::new(move |i| {
            let [r, g, b, full] = pixels[i].map(|v| v.to_f32());
            [r * wb[0], g * wb[1], b * wb[2], full]
        }),
        Pixels::Finished(Finished::Eight { pixels, srgb }) => {
            let light = finished(*srgb);
            Box::new(move |i| {
                let [r, g, b, _] = pixels[i];
                light([r, g, b].map(|v| f32::from(v) / 255.0))
            })
        }
        Pixels::Finished(Finished::Sixteen { pixels, srgb }) => {
            let light = finished(*srgb);
            Box::new(move |i| {
                let [r, g, b, _] = pixels[i];
                light([r, g, b].map(|v| v.to_f32()))
            })
        }
    })
}

/// White-balanced colour, averaged over blocks of the photo.
fn shrink(raw: &RawPhoto) -> (Vec<Block>, usize, usize) {
    let (w, h) = (raw.width as usize, raw.height as usize);
    let block = (w.max(h).div_ceil(SMALL)).next_multiple_of(2).max(2);
    let (width, height) = (w / block, h / block);
    let mut small = vec![[0.0f32; 4]; width * height];
    let read = match (&raw.pixels, reader(raw)) {
        (Pixels::Mosaic(mosaic), _) => return (shrink_mosaic(raw, mosaic, block), width, height),
        (_, read) => read.expect("only a mosaic has none"),
    };
    // Every other pixel is plenty.
    let count = (block / 2 * (block / 2)) as f32;
    small.par_chunks_exact_mut(width.max(1)).enumerate().for_each(|(row, out)| {
        for (column, out) in out.iter_mut().enumerate() {
            let mut sum = [0.0f32; 4];
            for y in (0..block).step_by(2) {
                for x in (0..block).step_by(2) {
                    let c = read((row * block + y) * w + column * block + x);
                    (0..3).for_each(|i| sum[i] += c[i]);
                    sum[3] = sum[3].max(c[3]);
                }
            }
            let [r, g, b] = std::array::from_fn(|i| (sum[i] / count).max(0.0));
            *out = [r, g, b, sum[3]];
        }
    });
    (small, width, height)
}

fn shrink_mosaic(photo: &RawPhoto, raw: &Mosaic, block: usize) -> Vec<Block> {
    let (w, h) = (photo.width as usize, photo.height as usize);
    let (width, height) = (w / block, h / block);
    let scale: [f32; 4] = std::array::from_fn(|i| 1.0 / (raw.white[i] - raw.black[i]).max(1.0));
    // How full a pixel is: of where its kind stops counting, not of white.
    let fill: [f32; 4] = std::array::from_fn(|i| {
        (raw.white[i] - raw.black[i]).max(1.0) / (raw.full[i] - raw.black[i]).max(1.0)
    });
    // How many samples of each colour a block has. Blocks have even sides.
    let mut count = [0.0f32; 3];
    raw.cfa.iter().for_each(|c| count[*c as usize] += (block / 2 * (block / 2)) as f32);
    let mut small = vec![[0.0f32; 4]; width * height];
    small.par_chunks_exact_mut(width.max(1)).enumerate().for_each(|(row, out)| {
        // Sums of each colour and the largest sample, in `out` itself for now.
        // Every sample is added in the order of the photo's rows: sums of
        // numbers like these depend on it.
        for y in 0..block {
            let start = (row * block + y) * w;
            let samples = &raw.samples[start..start + width * block];
            let at = [(y % 2) * 2, (y % 2) * 2 + 1];
            let colour = at.map(|i| raw.cfa[i] as usize);
            let level = |sample: u16, i: usize| (f32::from(sample) - raw.black[i]) * scale[i];
            for (out, samples) in out.iter_mut().zip(samples.chunks_exact(block)) {
                let mut full = out[3];
                if colour[0] == colour[1] {
                    // No sensor that is known has a row of one colour.
                    for (x, sample) in samples.iter().enumerate() {
                        let level = level(*sample, at[x % 2]);
                        full = full.max(level * fill[at[x % 2]]);
                        out[colour[0]] += level;
                    }
                } else {
                    // Two sums that the processor can work on at the same time.
                    let (mut even, mut odd) = (out[colour[0]], out[colour[1]]);
                    for pair in samples.as_chunks::<2>().0 {
                        let levels = [level(pair[0], at[0]), level(pair[1], at[1])];
                        full = full.max(levels[0] * fill[at[0]]).max(levels[1] * fill[at[1]]);
                        even += levels[0];
                        odd += levels[1];
                    }
                    (out[colour[0]], out[colour[1]]) = (even, odd);
                }
                out[3] = full;
            }
        }
        for out in out {
            let [r, g, b] =
                std::array::from_fn(|c| (out[c] / count[c].max(1.0) * photo.wb[c]).max(0.0));
            *out = [r, g, b, out[3]];
        }
    });
    small
}

/// The colours of a finished picture to Display P3.
pub(crate) fn to_look(srgb: bool) -> color::Mat3 {
    if srgb { color::invert(&color::p3_to(color::SRGB)) } else { color::IDENTITY }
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
    let mosaic = raw.mosaic().and_then(|m| Some((m, m.cfa.iter().position(|c| *c == 1)?)));
    let read = reader(raw);
    let (gx, gy) = mosaic.map_or((0, 0), |(_, green)| (green % 2, green / 2));
    let green_at = |i: usize| match (mosaic, &read) {
        (Some((m, green)), _) => {
            let (black, white) = (m.black[green], m.white[green]);
            (f32::from(m.samples[i]) - black) / (white - black).max(1.0)
        }
        (None, Some(read)) => read(i)[1],
        (None, None) => 0.0,
    };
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
            let green_at = &green_at;
            (0..w - span).step_by(step).filter_map(move |left| {
                let at = |x: usize, y: usize| {
                    green_at((top / 2 * 2 + gy + y * 2) * w + left / 2 * 2 + gx + x * 2)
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

    /// The plain way to shrink a mosaic, which the quick one has to match to the
    /// last bit.
    fn shrink_plainly(photo: &RawPhoto, raw: &Mosaic, block: usize) -> Vec<Block> {
        let (w, h) = (photo.width as usize, photo.height as usize);
        let (width, height) = (w / block, h / block);
        let scale: [f32; 4] = std::array::from_fn(|i| 1.0 / (raw.white[i] - raw.black[i]).max(1.0));
        let mut small = vec![[0.0f32; 4]; width * height];
        for (at, out) in small.iter_mut().enumerate() {
            let (row, column) = (at / width, at % width);
            let (mut sum, mut count, mut full) = ([0.0f32; 3], [0.0f32; 3], 0.0f32);
            for y in 0..block {
                let start = (row * block + y) * w + column * block;
                for (x, sample) in raw.samples[start..start + block].iter().enumerate() {
                    let i = (y % 2) * 2 + x % 2;
                    let c = raw.cfa[i] as usize;
                    let level = (f32::from(*sample) - raw.black[i]) * scale[i];
                    let fill = (raw.white[i] - raw.black[i]) / (raw.full[i] - raw.black[i]);
                    full = full.max(level * fill);
                    sum[c] += level;
                    count[c] += 1.0;
                }
            }
            let [r, g, b] =
                std::array::from_fn(|c| (sum[c] / count[c].max(1.0) * photo.wb[c]).max(0.0));
            *out = [r, g, b, full];
        }
        small
    }

    #[test]
    fn the_quick_way_to_shrink_changes_nothing() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut roll = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as u16 & 0x3fff
        };
        for (width, height, cfa) in [
            (2600usize, 1300usize, [0u32, 1, 1, 2]),
            (2051, 1027, [1, 0, 2, 1]),
            (700, 900, [2, 1, 1, 0]),
            (4200, 64, [1, 2, 0, 1]),
            // Not a sensor anyone makes: both in a row are of one colour.
            (2600, 1300, [1, 1, 0, 2]),
        ] {
            let mut photo = noisy([1e-4, 1e-6]);
            (photo.width, photo.height) = (width as u32, height as u32);
            photo.wb = [2.1, 1.0, 1.6];
            let samples = (0..width * height).map(|_| roll()).collect();
            let (black, white) =
                ([510.0, 512.0, 513.5, 511.0], [16383.0, 16000.0, 16383.0, 15800.0]);
            photo.pixels = Pixels::Mosaic(Mosaic { samples, cfa, black, white, full: white });
            let mosaic = photo.mosaic().expect("it was put there just now");
            let block = (width.max(height).div_ceil(SMALL)).next_multiple_of(2).max(2);
            let (plain, quick) =
                (shrink_plainly(&photo, mosaic, block), shrink_mosaic(&photo, mosaic, block));
            assert_eq!(plain.len(), quick.len());
            let same =
                plain.iter().zip(&quick).all(|(a, b)| a.map(f32::to_bits) == b.map(f32::to_bits));
            assert!(same, "{width}×{height} with {cfa:?}");
        }
    }

    #[test]
    fn photos_can_be_made_equally_bright() {
        let measured = || measure(&noisy([1e-4, 1e-6]), [0.3, 0.6, 0.1]);
        let (bright, mut dark) = (measured(), measured());
        // The same scene, two stops darker.
        dark.ranks = dark.ranks.map(|rank| rank - 2.0);
        let more = dark.exposure_for(bright.brightness(0.0));
        assert!((more - 2.0).abs() < 0.01, "{more} stops brighter, not 2");
        let less = bright.exposure_for(dark.brightness(0.5));
        assert!((less + 1.5).abs() < 0.01, "{less} stops, not -1.5");
        // Out of reach, it goes as far as it can.
        assert!(dark.exposure_for(2.0) > 3.99 && bright.exposure_for(0.0) < -3.99);
    }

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
            pixels: Pixels::Mosaic(Mosaic {
                samples,
                cfa: [0, 1, 1, 2],
                black: [512.0; 4],
                white: [15512.0; 4],
                full: [15512.0; 4],
            }),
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
