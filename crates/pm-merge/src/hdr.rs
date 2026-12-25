//! Several exposures of one scene, merged into one that holds all of its light.
//!
//! Each place gets the mean of all photos that measured it properly, and those
//! that gathered more light count more, because they are less noisy. Where
//! something moved, one photo alone is used.

use anyhow::{Context, Result, ensure};
use half::f16;
use half::slice::HalfFloatSliceExt;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::features::Features;
use crate::linear::{IDENTITY, Mat3, project};
use crate::lineup::{agree, in_pixels};
use crate::plane::Plane;
use crate::{Kept, Light, Load, Merged, Report, Shot, Small, in_turn};

/// How readily a difference between the photos is taken for something that moved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ghosts {
    Off,
    Low,
    #[default]
    Medium,
    High,
}

impl Ghosts {
    /// The difference that is still put down to chance, as a share of the light.
    fn allowed(self) -> Option<f32> {
        match self {
            Self::Off => None,
            Self::Low => Some(0.45),
            Self::Medium => Some(0.25),
            Self::High => Some(0.12),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HdrOptions {
    /// Lines the photos up, for ones that were not taken on a tripod.
    pub align: bool,
    pub ghosts: Ghosts,
}

impl Default for HdrOptions {
    fn default() -> Self {
        Self { align: true, ghosts: Ghosts::default() }
    }
}

pub const MOST_EXPOSURES: usize = 15;

/// Pixels along each side of the squares that are searched for movement.
const CELL: usize = 8;
/// Counts for almost nothing, but still for something where nothing else does.
const LAST_RESORT: f32 = 1e-4;
/// Two photos that are this far apart at most lie on top of each other already.
const STILL: f64 = 0.35;

pub fn merge_hdr(
    shots: &[Shot],
    load: Load<'_>,
    options: HdrOptions,
    report: Report<'_>,
) -> Result<Merged> {
    let count = shots.len();
    ensure!(count >= 2, "An HDR photo needs at least two photos");
    ensure!(count <= MOST_EXPOSURES, "More than {MOST_EXPOSURES} photos cannot be merged at once");

    // First everything is looked at in small.
    let kept = Kept::default();
    let mut size = None;
    let mut looks = Vec::new();
    in_turn(load, 0..count, |i, light| {
        let here = (light.width, light.height);
        ensure!(*size.get_or_insert(here) == here, "The photos do not all have the same size");
        let features = options.align.then(|| Features::find(&light.shrunk(2).seen(), 1500));
        looks.push((light.shrunk(CELL), features));
        kept.keep(i, light);
        report(0.45 * (i + 1) as f32 / count as f32)
    })?;
    let (width, height) = size.context("no photos")?;

    let order = by_exposure(shots, &looks.iter().map(|l| &l.0).collect::<Vec<_>>());
    // Of two in the middle, the darker one, which has more that is not blown out.
    let reference = order[(count - 1) / 2];
    let maps: Vec<Mat3> = (0..count)
        .map(|i| match (&looks[reference].1, &looks[i].1) {
            (Some(to), Some(from)) if i != reference => {
                movement(to, from, (width, height)).unwrap_or(IDENTITY)
            }
            _ => IDENTITY,
        })
        .collect();

    // The same view as the reference, still at its own brightness.
    let views: Vec<Small> =
        looks.iter().zip(&maps).map(|((small, _), map)| small.moved(map)).collect();
    drop(looks);
    let brightness = measured(shots, &views, &order, reference)?;
    let darkest = order[0];
    let gathered = |i: usize| {
        let share = shots[i].gathered.zip(shots[darkest].gathered).map(|(a, b)| a / b);
        (share.unwrap_or(brightness[i] / brightness[darkest]) as f32).max(1.0)
    };
    let gathered: Vec<f32> = (0..count).map(gathered).collect();
    let moving = options.ghosts.allowed().and_then(|allowed| {
        Moving::find(&views, &brightness, &gathered, reference, darkest, allowed)
    });
    drop(views);

    let mut sums = vec![[0.0f32; 4]; width * height];
    let again = |photo: usize| kept.load(load, photo);
    in_turn(&again, 0..count, |i, light| {
        let gain = 1.0 / brightness[i] as f32;
        let still = maps[i] == IDENTITY;
        let white = neutral(shots[i].wb);
        // A photo that needs no lining up is read a row at a time.
        let scratch = || vec![[0.0f32; 4]; if still { width } else { 0 }];
        sums.par_chunks_mut(width).enumerate().for_each_init(scratch, |here, (y, row)| {
            if still {
                let from = &light.pixels[y * width..][..width];
                from.as_flattened().convert_to_f32_slice(here.as_flattened_mut());
            }
            for (x, sum) in row.iter_mut().enumerate() {
                let (share, resort) = match &moving {
                    Some(moving) => moving.shares(i, x, y),
                    None => (1.0, if i == darkest { 1.0 } else { 0.0 }),
                };
                if share + resort <= 0.0 {
                    continue;
                }
                let [r, g, b, blown] = if still {
                    here[x]
                } else {
                    let place = project(&maps[i], [x as f64 + 0.5, y as f64 + 0.5]);
                    let inside = |[u, v]: &[f64; 2]| {
                        *u >= 0.0 && *v >= 0.0 && *u <= width as f64 && *v <= height as f64
                    };
                    match place.filter(inside) {
                        Some([u, v]) => light.sample(u, v),
                        // The reference itself reaches everywhere.
                        None => continue,
                    }
                };
                let most = r.max(g).max(b);
                let trust = (1.0 - smoothstep(0.75, 0.93, most)) * (1.0 - blown).max(0.0);
                let weight = gathered[i] * trust * share + LAST_RESORT * resort;
                let mut rgb = [r, g, b];
                if i != darkest && blown > 0.0 {
                    // Blown out here, although another photo may have more. The
                    // colour means nothing then.
                    let blown = blown.min(1.0);
                    for c in 0..3 {
                        rgb[c] += (most * white[c] - rgb[c]) * blown;
                    }
                }
                for c in 0..3 {
                    sum[c] += rgb[c] * gain * weight;
                }
                sum[3] += weight;
            }
        });
        report(0.45 + 0.5 * (i + 1) as f32 / count as f32)
    })?;

    let mut pixels = vec![[f16::ZERO; 4]; sums.len()];
    pixels.par_chunks_mut(width).zip(sums.par_chunks_mut(width)).for_each(|(out, row)| {
        for sum in row.iter_mut() {
            let [r, g, b, weight] = *sum;
            let share = if weight > 0.0 { 1.0 / weight } else { 0.0 };
            *sum = [r * share, g * share, b * share, 0.0];
        }
        out.as_flattened_mut().convert_from_f32_slice(row.as_flattened());
    });
    drop(sums);
    report(1.0)?;
    Ok(Merged {
        light: Light::new(width, height, pixels)?,
        reference,
        quarter_turns: shots[reference].quarter_turns,
        left_out: Vec::new(),
    })
}

fn smoothstep(from: f32, to: f32, v: f32) -> f32 {
    let t = ((v - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The colour of something white, in the camera's own numbers up to 1.
fn neutral(wb: [f32; 3]) -> [f32; 3] {
    let least = wb.into_iter().fold(f32::MAX, f32::min).max(0.01);
    wb.map(|gain| least / gain.max(0.01))
}

/// Darkest first, as the camera says, or else as the photos look.
fn by_exposure(shots: &[Shot], looks: &[&Small]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..shots.len()).collect();
    let known: Option<Vec<f64>> = shots.iter().map(|s| s.exposure).collect();
    let bright = known.unwrap_or_else(|| {
        let mean = |small: &Small| {
            let sum: f64 = small.data.iter().map(|p| f64::from(p[0] + p[1] + p[2])).sum();
            sum / small.data.len() as f64
        };
        looks.iter().map(|small| mean(small)).collect()
    });
    order.sort_by(|a, b| bright[*a].total_cmp(&bright[*b]));
    order
}

/// From pixels of one photo to pixels of another.
fn movement(to: &Features, from: &Features, (width, height): (usize, usize)) -> Option<Mat3> {
    let (w, h) = (width as f64, height as f64);
    let unit = w.hypot(h) / 2.0;
    let centred = |[x, y]: [f64; 2]| [(x - 0.5) * w / unit, (y - 0.5) * h / unit];
    let pairs: Vec<_> =
        to.matches(from, 0.12).into_iter().map(|(a, b)| (centred(a), centred(b))).collect();
    let (map, _) = agree(&pairs, 2.0 / unit)?;
    let map = in_pixels(&map, [w / 2.0, h / 2.0], unit)?;
    let far =
        |[x, y]: [f64; 2]| project(&map, [x, y]).map_or(f64::MAX, |[u, v]| (u - x).hypot(v - y));
    let most = [[0.0, 0.0], [w, 0.0], [0.0, h], [w, h]].map(far).into_iter().fold(0.0, f64::max);
    // Left alone, the photo stays as sharp as it is.
    (most > STILL && most < 0.25 * w).then_some(map)
}

/// How much brighter than the reference each photo is. Cameras round what they
/// say about exposure, so what the photos show is preferred.
fn measured(
    shots: &[Shot],
    views: &[Small],
    order: &[usize],
    reference: usize,
) -> Result<Vec<f64>> {
    let mut stops = vec![0.0f64; shots.len()];
    for pair in order.windows(2) {
        let (dark, bright) = (pair[0], pair[1]);
        let said = shots[bright]
            .exposure
            .zip(shots[dark].exposure)
            .map(|(a, b)| (a / b).log2())
            .filter(|s| s.is_finite());
        let mut ratios: Vec<f32> = views[dark]
            .data
            .iter()
            .zip(&views[bright].data)
            .filter(|(d, b)| {
                let usable = |p: &[f32; 4]| p[3] == 0.0 && p[0].max(p[1]).max(p[2]) < 0.7;
                usable(d) && usable(b) && d[1] > 0.01 && b[1] > 0.02
            })
            .map(|(d, b)| (b[1] / d[1]).log2())
            .collect();
        let seen = (ratios.len() >= 200).then(|| {
            let middle = ratios.len() / 2;
            f64::from(*ratios.select_nth_unstable_by(middle, f32::total_cmp).1)
        });
        stops[bright] = stops[dark]
            + match (said, seen) {
                (Some(said), Some(seen)) if (said - seen).abs() < 0.4 => seen,
                (Some(said), _) => said,
                (None, Some(seen)) => seen,
                (None, None) => {
                    anyhow::bail!("The photos do not say how they were exposed")
                }
            };
    }
    let base = stops[reference];
    Ok(stops.into_iter().map(|s| (s - base).exp2()).collect())
}

impl Small {
    /// As seen from the reference. Places outside count as blown out, so that
    /// nobody believes them.
    fn moved(&self, map: &Mat3) -> Self {
        if *map == IDENTITY {
            let (width, height) = (self.width, self.height);
            return Self { width, height, data: self.data.clone() };
        }
        let cell = CELL as f64;
        let mut data = vec![[1.0; 4]; self.data.len()];
        data.par_chunks_mut(self.width).enumerate().for_each(|(y, row)| {
            for (x, out) in row.iter_mut().enumerate() {
                let place = project(map, [(x as f64 + 0.5) * cell, (y as f64 + 0.5) * cell]);
                let Some([u, v]) = place.map(|p| p.map(|v| v / cell)) else { continue };
                if u >= 0.0 && v >= 0.0 && u <= self.width as f64 && v <= self.height as f64 {
                    *out = self.between(u as f32 - 0.5, v as f32 - 0.5);
                }
            }
        });
        Self { width: self.width, height: self.height, data }
    }
}

/// Where things moved between the photos, and which photo to believe there.
struct Moving {
    /// From 0, where all photos agree, to 1.
    amount: Plane,
    chosen: Vec<u8>,
    darkest: usize,
}

impl Moving {
    fn find(
        views: &[Small],
        brightness: &[f64],
        gathered: &[f32],
        reference: usize,
        darkest: usize,
        allowed: f32,
    ) -> Option<Self> {
        let (width, height) = (views[0].width, views[0].height);
        let around = |x: usize, y: usize, reach: usize| {
            let across = x.saturating_sub(reach)..(x + reach + 1).min(width);
            (y.saturating_sub(reach)..(y + reach + 1).min(height))
                .flat_map(move |v| across.clone().map(move |u| v * width + u))
        };
        let base = &views[reference];
        let is_blown = |p: &[f32; 4]| p[3] > 0.05 || p[0].max(p[1]).max(p[2]) > 0.9;
        // What the reference shows in and next to each square. Edges that are not
        // lined up perfectly stay within that.
        let range: Vec<([f32; 3], [f32; 3])> = (0..width * height)
            .into_par_iter()
            .map(|i| {
                let (mut low, mut high) = ([f32::MAX; 3], [0.0f32; 3]);
                for n in around(i % width, i / width, 1) {
                    let p = &base.data[n];
                    for c in 0..3 {
                        low[c] = low[c].min(p[c]);
                        high[c] = if is_blown(p) { f32::MAX } else { high[c].max(p[c]) };
                    }
                }
                (low, high)
            })
            .collect();
        // Noise in the shadows is no movement.
        const NOISE: f32 = 0.004;
        let differs = |view: &Small, gain: f32, at: usize| {
            let p = &view.data[at];
            let (low, high) = &range[at];
            let noise = NOISE * gain.max(1.0);
            let is_off = |c: usize| {
                let v = p[c] * gain;
                v < low[c] * (1.0 - allowed) - noise || v > high[c] * (1.0 + allowed) + noise
            };
            !is_blown(p) && (0..3).any(is_off)
        };
        // For each photo, where it does not show what the reference does.
        let other: Vec<Vec<bool>> = views
            .iter()
            .zip(brightness)
            .enumerate()
            .map(|(i, (view, brightness))| {
                if i == reference {
                    return vec![false; width * height];
                }
                let gain = 1.0 / *brightness as f32;
                let found: Vec<bool> =
                    (0..width * height).into_par_iter().map(|at| differs(view, gain, at)).collect();
                // A single square is noise.
                let near = |at: usize| {
                    around(at % width, at / width, 1).filter(|n| found[*n]).count() >= 3
                };
                (0..width * height).into_par_iter().map(|at| found[at] && near(at)).collect()
            })
            .collect();
        let moved: Vec<bool> =
            (0..width * height).into_par_iter().map(|at| other.iter().any(|o| o[at])).collect();
        if !moved.contains(&true) {
            return None;
        }
        let wider: Vec<bool> = (0..width * height)
            .into_par_iter()
            .map(|at| around(at % width, at / width, 3).any(|n| moved[n]))
            .collect();

        // Each connected area comes from one photo as a whole.
        let mut chosen = vec![u8::MAX; width * height];
        let mut seen = vec![false; width * height];
        for start in 0..width * height {
            if !wider[start] || seen[start] {
                continue;
            }
            seen[start] = true;
            let mut area = vec![start];
            let mut next = 0;
            while next < area.len() {
                let at = area[next];
                next += 1;
                for n in around(at % width, at / width, 1) {
                    if wider[n] && !seen[n] {
                        seen[n] = true;
                        area.push(n);
                    }
                }
            }
            let share = |test: &dyn Fn(usize) -> bool| {
                area.iter().filter(|at| test(**at)).count() as f32 / area.len() as f32
            };
            let blown = |i: usize| share(&|at| is_blown(&views[i].data[at]));
            // The reference, unless it is blown out and another photo is not that
            // shows the same as far as can be told.
            let best = if blown(reference) <= 0.02 {
                reference
            } else {
                let good = |i: &usize| blown(*i) <= 0.005 && share(&|at| other[*i][at]) <= 0.02;
                let good = (0..views.len()).filter(good);
                good.max_by(|a, b| gathered[*a].total_cmp(&gathered[*b])).unwrap_or(reference)
            };
            for at in area {
                chosen[at] = best as u8;
            }
        }
        // Soft edges reach a little further, where the choice has to be known too.
        let further = (0..width * height)
            .into_par_iter()
            .map(|at| match chosen[at] {
                u8::MAX => around(at % width, at / width, 4)
                    .map(|n| chosen[n])
                    .find(|c| *c != u8::MAX)
                    .unwrap_or(reference as u8),
                known => known,
            })
            .collect();
        let amount = Plane::new(width, height, |x, y| f32::from(u8::from(wider[y * width + x])))
            .blurred(1.0);
        Some(Self { amount, chosen: further, darkest })
    }

    /// How much a photo counts at a pixel, and how much it does so in case no
    /// photo can be trusted there.
    fn shares(&self, photo: usize, x: usize, y: usize) -> (f32, f32) {
        let cell = CELL as f32;
        let (u, v) = ((x as f32 + 0.5) / cell - 0.5, (y as f32 + 0.5) / cell - 0.5);
        let amount = self.amount.between(u, v);
        let is_darkest = if photo == self.darkest { 1.0 } else { 0.0 };
        if amount <= 0.0 {
            return (1.0, is_darkest);
        }
        let amount = amount.min(1.0);
        let is_chosen = usize::from(self.chosen[y / CELL * self.amount.width + x / CELL]) == photo;
        let resort = is_darkest * (1.0 - amount) + if is_chosen { amount } else { 0.0 };
        (if is_chosen { 1.0 } else { 1.0 - amount }, resort)
    }
}
