//! Photos taken side by side, joined into one wide one.

use std::f64::consts::{FRAC_PI_2, PI};

use anyhow::{Result, ensure};
use half::f16;
use half::slice::HalfFloatSliceExt;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::cameras::{Camera, solve_cameras};
use crate::features::Features;
use crate::linear::{Vec3, solve, unit};
use crate::plane::{Between, Plane};
use crate::seams::{Layer, NOBODY, choose};
use crate::{Kept, Light, Load, Merged, Report, Shot, Small, in_turn};

/// How the world around the camera is laid out flat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Projection {
    /// Whichever suits the width of the view.
    #[default]
    Auto,
    /// Keeps all lines straight, like a wide lens. Only for views that are not
    /// too wide.
    Perspective,
    /// Keeps upright lines straight, for wide views.
    Cylindrical,
    /// For views that are both wide and high.
    Spherical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanoramaOptions {
    pub projection: Projection,
    /// Cuts off the uneven edges.
    pub crop: bool,
    /// Pixels the result may have. It is made smaller to fit.
    #[serde(skip)]
    pub most_pixels: usize,
}

impl Default for PanoramaOptions {
    fn default() -> Self {
        Self { projection: Projection::Auto, crop: true, most_pixels: 100_000_000 }
    }
}

/// Graphics cards cannot take pictures wider than this.
pub const MAX_SIDE: usize = 16_384;
pub const MOST_PHOTOS: usize = 60;

/// Pixels along each side of the squares that photos are shrunk by for matching
/// brightness and choosing borders.
const CELL: usize = 8;
/// The long side of the whole panorama in small.
const SMALL: f64 = 1400.0;
/// Added before taking the logarithm, so that noise in the shadows stays small.
const FLOOR: f32 = 0.004;

struct Layout {
    projection: Projection,
    /// Pixels for each step of the projection.
    scale: f64,
    left: f64,
    top: f64,
    width: usize,
    height: usize,
}

impl Layout {
    fn onto(projection: Projection, [x, y, z]: Vec3) -> Option<[f64; 2]> {
        match projection {
            Projection::Spherical => Some([x.atan2(z), y.atan2(x.hypot(z))]),
            Projection::Cylindrical => {
                let far = x.hypot(z);
                (far > 0.05).then(|| [x.atan2(z), y / far])
            }
            _ => (z > 0.05).then_some([x / z, y / z]),
        }
    }

    /// The direction that a pixel of the panorama shows.
    fn direction(&self, x: f64, y: f64) -> Vec3 {
        self.towards(self.across(x), self.down(y))
    }

    /// What a column of the panorama has in common: how far across it is, and
    /// the sine and cosine of that where the panorama is bent. Reckoned once for
    /// a column rather than for each of its pixels.
    fn across(&self, x: f64) -> [f64; 3] {
        let u = x / self.scale + self.left;
        match self.projection {
            Projection::Spherical | Projection::Cylindrical => [u, u.sin(), u.cos()],
            _ => [u, 0.0, 0.0],
        }
    }

    /// The same for a row.
    fn down(&self, y: f64) -> [f64; 3] {
        let v = y / self.scale + self.top;
        match self.projection {
            Projection::Spherical => {
                let (across, along) = v.sin_cos();
                [v, across, along]
            }
            _ => [v, 0.0, 0.0],
        }
    }

    /// The direction where a column and a row meet.
    fn towards(&self, [u, sine, cosine]: [f64; 3], [v, across, along]: [f64; 3]) -> Vec3 {
        match self.projection {
            Projection::Spherical => [sine * along, across, cosine * along],
            Projection::Cylindrical => unit([sine, v, cosine]),
            _ => unit([u, v, 1.0]),
        }
    }

    fn new(cameras: &[Camera], options: PanoramaOptions) -> Result<Self> {
        // Directions all along the edges of all photos.
        const STEPS: usize = 40;
        let edges: Vec<Vec<Vec3>> = cameras
            .iter()
            .map(|camera| {
                (0..STEPS)
                    .map(|i| i as f64 / STEPS as f64)
                    .flat_map(|t| [[t, 0.0], [1.0, t], [1.0 - t, 1.0], [0.0, 1.0 - t]])
                    .map(|place| camera.direction(place))
                    .collect()
            })
            .collect();
        let all = || edges.iter().flatten();
        let most = |f: fn(&Vec3) -> f64| all().map(f).fold(0.0, f64::max).to_degrees();
        let to_side = most(|[x, _, z]| x.atan2(*z).abs());
        let upwards = most(|[x, y, z]| y.atan2(x.hypot(*z)).abs());
        let projection = match options.projection {
            Projection::Auto if to_side < 42.0 && upwards < 42.0 => Projection::Perspective,
            Projection::Auto if upwards < 40.0 => Projection::Cylindrical,
            Projection::Auto => Projection::Spherical,
            chosen => chosen,
        };
        let fits = match projection {
            Projection::Perspective => to_side < 72.0 && upwards < 72.0,
            Projection::Cylindrical => upwards < 72.0,
            _ => true,
        };
        ensure!(fits, "This panorama is too wide for that. Choose Spherical or Automatic.");

        let (mut low, mut high) = ([f64::MAX; 2], [f64::MIN; 2]);
        for place in all().filter_map(|d| Self::onto(projection, *d)) {
            for c in 0..2 {
                low[c] = low[c].min(place[c]);
                high[c] = high[c].max(place[c]);
            }
        }
        // Looking straight up or down, all sides are there at once.
        if projection == Projection::Spherical {
            let is_seen = |y: f64| cameras.iter().any(|c| c.sees([0.0, y, 0.0]).is_some());
            let (up, down) = (is_seen(-1.0), is_seen(1.0));
            if up {
                low[1] = -FRAC_PI_2;
            }
            if down {
                high[1] = FRAC_PI_2;
            }
            if up || down {
                (low[0], high[0]) = (-PI, PI);
            }
        }
        // As many pixels as the photos have in their middle.
        let mut sharpness: Vec<f64> = cameras.iter().map(|c| c.sharpness()).collect();
        sharpness.sort_by(f64::total_cmp);
        let mut scale = sharpness[sharpness.len() / 2];
        let size = [high[0] - low[0], high[1] - low[1]];
        let long = size[0].max(size[1]);
        scale = scale.min(MAX_SIDE as f64 / long);
        scale = scale.min((options.most_pixels as f64 / (size[0] * size[1])).sqrt());
        let pixels = |v: f64| ((v * scale) as usize).clamp(1, MAX_SIDE);
        Ok(Self {
            projection,
            scale,
            left: low[0],
            top: low[1],
            width: pixels(size[0]),
            height: pixels(size[1]),
        })
    }
}

/// Photos that have been looked at and lined up. How they are laid out can still
/// be chosen, and tried out quickly.
pub struct Panorama {
    /// The photos that fit together, as numbers of the ones given.
    used: Vec<usize>,
    cameras: Vec<Camera>,
    looks: Vec<Small>,
    /// What to add to the logarithm of each, going by what the cameras say.
    said: Vec<f32>,
    left_out: Vec<usize>,
    /// The photos themselves, for when the panorama is made of them.
    kept: Kept,
}

/// Everything about a panorama but its pixels.
pub struct Plan<'a> {
    of: &'a Panorama,
    layout: Layout,
    cell: usize,
    first: usize,
    gains: Vec<f32>,
    corrections: Vec<Option<Correction>>,
    /// In pixels: left, top, width and height of what is kept.
    part: [usize; 4],
    preview: Light,
}

pub fn merge_panorama(
    shots: &[Shot],
    load: Load<'_>,
    options: PanoramaOptions,
    report: Report<'_>,
) -> Result<Merged> {
    let panorama = Panorama::line_up(shots, load, &|done| report(done * 0.45))?;
    let plan = panorama.lay_out(options)?;
    plan.render(load, &|done| report(0.5 + done * 0.5))
}

impl Panorama {
    pub fn line_up(shots: &[Shot], load: Load<'_>, report: Report<'_>) -> Result<Self> {
        let count = shots.len();
        ensure!(count >= 2, "A panorama needs at least two photos");
        ensure!(count <= MOST_PHOTOS, "More than {MOST_PHOTOS} photos cannot be joined at once");
        let (mut looks, mut sizes, mut features) = (Vec::new(), Vec::new(), Vec::new());
        let kept = Kept::default();
        in_turn(load, 0..count, |i, light| {
            sizes.push((light.width, light.height));
            let look = light.shrunk(3).turned(shots[i].quarter_turns).seen();
            features.push(Features::find(&look, 1200));
            looks.push(light.shrunk(CELL));
            kept.keep(i, light);
            report(0.9 * (i + 1) as f32 / count as f32)
        })?;
        let (cameras, left_out) = solve_cameras(shots, &sizes, &features)?;
        let used: Vec<usize> = (0..count).filter(|i| cameras[*i].is_some()).collect();
        kept.only(&used);
        // A result needs one white balance, but photos keep their brightness.
        let known: Option<Vec<f64>> =
            used.iter().map(|i| shots[*i].exposure.filter(|e| *e > 0.0)).collect();
        let said = known.map_or_else(
            || vec![0.0; used.len()],
            |all| all.iter().map(|e| (all[0] / e).ln() as f32).collect(),
        );
        let looks = looks.into_iter().zip(&cameras).filter_map(|(l, c)| c.is_some().then_some(l));
        let looks = looks.collect();
        report(1.0)?;
        let cameras = cameras.into_iter().flatten().collect();
        Ok(Self { used, cameras, looks, said, left_out, kept })
    }

    /// The photos that did not fit the others.
    pub fn left_out(&self) -> &[usize] {
        &self.left_out
    }

    pub fn lay_out(&self, options: PanoramaOptions) -> Result<Plan<'_>> {
        let count = self.used.len();
        let layout = Layout::new(&self.cameras, options)?;
        let long = layout.width.max(layout.height) as f64;
        let cell = ((long / SMALL).ceil() as usize).max(CELL);
        let small = (layout.width.div_ceil(cell), layout.height.div_ceil(cell));
        let layers: Vec<Layer> = (0..count)
            .into_par_iter()
            .map(|i| laid_out(&self.looks[i], &self.cameras[i], &layout, cell, small))
            .collect();
        let first = nearest_middle(&layers, small);
        let gains = even_out(&layers, &self.said, first);
        let owner = choose(&layers, &gains, &in_order(&layers, first), small);
        let corrections: Vec<Option<Correction>> = (0..count)
            .into_par_iter()
            .map(|i| Correction::new(&layers, &gains, &owner, i, small))
            .collect();
        let part =
            if options.crop { largest_part(&owner, small) } else { [0, 0, small.0, small.1] };
        let (left, top) = (part[0] * cell, part[1] * cell);
        let width = (part[2] * cell).min(layout.width - left);
        let height = (part[3] * cell).min(layout.height - top);
        ensure!(width >= 64 && height >= 64, "The photos do not overlap enough to be joined");
        let preview = composite(&layers, &gains, &corrections, small, part);
        let part = [left, top, width, height];
        Ok(Plan { of: self, layout, cell, first, gains, corrections, part, preview })
    }
}

/// The panorama in small. Places without a photo stay black.
fn composite(
    layers: &[Layer],
    gains: &[f32],
    corrections: &[Option<Correction>],
    (width, height): (usize, usize),
    [left, top, w, h]: [usize; 4],
) -> Light {
    debug_assert!(left + w <= width && top + h <= height);
    let texel = |i: usize| {
        let (x, y) = (left + i % w, top + i / w);
        let mut sum = [0.0f32; 4];
        for ((layer, gain), correction) in layers.iter().zip(gains).zip(corrections) {
            let Some(correction) = correction else { continue };
            let Some((share, more)) = correction.at([x as f32, y as f32]) else { continue };
            let Some(log) = layer.get(x, y) else { continue };
            for c in 0..3 {
                sum[c] += ((log[c] + gain + more[c]).exp() - FLOOR).max(0.0) * share;
            }
            sum[3] += share;
        }
        let up = if sum[3] > 1e-3 { 1.0 / sum[3] } else { 0.0 };
        [sum[0] * up, sum[1] * up, sum[2] * up, 0.0].map(f16::from_f32)
    };
    Light { width: w, height: h, pixels: (0..w * h).into_par_iter().map(texel).collect() }
}

impl Plan<'_> {
    /// Pixels of the finished panorama.
    pub fn size(&self) -> (usize, usize) {
        (self.part[2], self.part[3])
    }

    /// What was chosen, if that was left open.
    pub fn projection(&self) -> Projection {
        self.layout.projection
    }

    /// The photo whose white balance the panorama has.
    pub fn reference(&self) -> usize {
        self.of.used[self.first]
    }

    /// The panorama in small.
    pub fn preview(&self) -> &Light {
        &self.preview
    }

    pub fn render(&self, load: Load<'_>, report: Report<'_>) -> Result<Merged> {
        let Self { layout, cell, corrections, gains, .. } = self;
        let [left, top, width, height] = self.part;
        // Whatever was blown out has to be at least as bright as anything else, or
        // it would later pass for a colour.
        let brightest = corrections
            .iter()
            .zip(gains)
            .filter_map(|(c, gain)| c.as_ref().map(|c| (gain + c.most).exp()))
            .fold(1.0, f32::max);
        let mut left_out = self.of.left_out.clone();
        let mut sums = vec![[f16::ZERO; 4]; width * height];
        // Of some photos, others show all that they do.
        let (needed, spare): (Vec<usize>, Vec<usize>) =
            (0..corrections.len()).partition(|i| corrections[*i].is_some());
        left_out.extend(spare.iter().map(|i| self.of.used[*i]));
        let mut done = 0;
        let files: Vec<usize> = needed.iter().map(|i| self.of.used[*i]).collect();
        // Of the others, nothing is needed any more.
        self.of.kept.only(&files);
        let again = |photo: usize| self.of.kept.load(load, photo);
        let columns: Vec<[f64; 3]> =
            (0..width).map(|x| layout.across((left + x) as f64 + 0.5)).collect();
        // The sums are kept as short numbers, and each row is made longer only
        // while it is added to.
        let scratch = || vec![[0.0f32; 4]; width];
        in_turn(&again, files.into_iter(), |_, light| {
            let i = needed[done];
            let Some(correction) = &corrections[i] else { return Ok(()) };
            let camera = &self.of.cameras[i];
            // Most of the panorama is nowhere near this photo, and is not even
            // asked about.
            let (across, rows) = (correction.across(*cell, left), correction.down(*cell, top));
            let across = across.start.min(width)..across.end.min(width);
            sums.par_chunks_mut(width).enumerate().for_each_init(scratch, |long, (y, row)| {
                if !rows.contains(&y) {
                    return;
                }
                let py = (top + y) as f64 + 0.5;
                let down = layout.down(py);
                let mut any = false;
                for (x, column) in columns.iter().enumerate().take(across.end).skip(across.start) {
                    let px = (left + x) as f64 + 0.5;
                    let at = [px, py].map(|v| (v / *cell as f64 - 0.5) as f32);
                    let Some((share, gain)) = correction.at(at) else { continue };
                    let Some((places, lens)) = camera.sees(layout.towards(*column, down)) else {
                        continue;
                    };
                    if !any {
                        row.as_flattened().convert_to_f32_slice(long.as_flattened_mut());
                        any = true;
                    }
                    let gain = gain.map(|g| (g + gains[i]).exp() * lens);
                    let rgb = taken(&light, places, gain, brightest);
                    let sum = &mut long[x];
                    // Each sum is rounded to a short number, as it is kept.
                    let short = |v: f32| f16::from_f32(v).to_f32();
                    for c in 0..3 {
                        sum[c] = short(sum[c] + rgb[c] * share);
                    }
                    sum[3] = short(sum[3] + share);
                }
                if any {
                    row.as_flattened_mut().convert_from_f32_slice(long.as_flattened());
                }
            });
            done += 1;
            report(0.95 * done as f32 / needed.len() as f32)
        })?;
        sums.par_chunks_mut(width).for_each_init(scratch, |long, row| {
            row.as_flattened().convert_to_f32_slice(long.as_flattened_mut());
            for sum in long.iter_mut() {
                let [r, g, b, share] = *sum;
                let up = if share > 1e-3 { 1.0 / share } else { 0.0 };
                *sum = [r * up, g * up, b * up, 0.0];
            }
            row.as_flattened_mut().convert_from_f32_slice(long.as_flattened());
        });
        left_out.sort_unstable();
        report(1.0)?;
        let light = Light::new(width, height, sums)?;
        Ok(Merged { light, reference: self.reference(), quarter_turns: 0, left_out })
    }
}

/// Light from the places where each colour landed.
fn taken(light: &Light, places: [[f64; 2]; 3], gain: [f32; 3], brightest: f32) -> [f32; 3] {
    let [red, green, blue] = places;
    let apart = |p: [f64; 2]| (p[0] - green[0]).abs() + (p[1] - green[1]).abs() > 0.15;
    let mut found = light.sample(green[0], green[1]);
    if apart(red) {
        found[0] = light.sample(red[0], red[1])[0];
    }
    if apart(blue) {
        found[2] = light.sample(blue[0], blue[1])[2];
    }
    let rgb = [0, 1, 2].map(|c| found[c] * gain[c]);
    let blown = found[3].clamp(0.0, 1.0);
    if blown <= 0.0 {
        return rgb;
    }
    let most = rgb[0].max(rgb[1]).max(rgb[2]).max(0.1);
    let up = 1.0 + (brightest / most - 1.0).max(0.0) * blown;
    rgb.map(|v| v * up)
}

impl Small {
    fn turned(self, quarter_turns: u32) -> Self {
        let turns = quarter_turns % 4;
        if turns == 0 {
            return self;
        }
        let (w, h) = (self.width, self.height);
        let (width, height) = if turns == 2 { (w, h) } else { (h, w) };
        let mut data = Vec::with_capacity(w * h);
        for y in 0..height {
            for x in 0..width {
                let (u, v) = match turns {
                    1 => (y, h - 1 - x),
                    2 => (w - 1 - x, h - 1 - y),
                    _ => (w - 1 - y, x),
                };
                data.push(self.data[v * w + u]);
            }
        }
        Self { width, height, data }
    }
}

/// A photo at its place in the small panorama.
fn laid_out(
    look: &Small,
    camera: &Camera,
    layout: &Layout,
    cell: usize,
    (width, height): (usize, usize),
) -> Layer {
    let sees = |x: usize, y: usize| {
        let middle = |v: usize| (v as f64 + 0.5) * cell as f64;
        camera.sees(layout.direction(middle(x), middle(y)))
    };
    let rows: Vec<Option<(usize, usize)>> = (0..height)
        .into_par_iter()
        .map(|y| {
            let mut there = (0..width).filter(|x| sees(*x, y).is_some());
            let first = there.next()?;
            Some((first, there.next_back().unwrap_or(first)))
        })
        .collect();
    let known = || rows.iter().flatten();
    let left = known().map(|r| r.0).min().unwrap_or(0);
    let right = known().map(|r| r.1 + 1).max().unwrap_or(0).max(left);
    let top = rows.iter().position(Option::is_some).unwrap_or(0);
    let bottom = rows.iter().rposition(Option::is_some).map_or(top, |b| b + 1);
    let size = (right - left, bottom - top);
    let mut data = vec![[0.0; 4]; size.0 * size.1];
    data.par_chunks_mut(size.0.max(1)).enumerate().for_each(|(y, row)| {
        for (x, out) in row.iter_mut().enumerate() {
            let Some((places, gain)) = sees(left + x, top + y) else { continue };
            let [u, v] = places[1].map(|v| (v / CELL as f64 - 0.5) as f32);
            let [r, g, b, blown] = look.between(u, v);
            let log = [r, g, b].map(|v| (v.max(0.0) * gain + FLOOR).ln());
            // Blown out places are there, but say nothing about brightness.
            let there = if blown > 0.02 { 0.5 } else { 1.0 };
            *out = [log[0], log[1], log[2], there];
        }
    });
    Layer { left, top, width: size.0, height: size.1, data }
}

fn nearest_middle(layers: &[Layer], (width, height): (usize, usize)) -> usize {
    let far = |l: &Layer| {
        let x = l.left as f64 + l.width as f64 / 2.0 - width as f64 / 2.0;
        let y = l.top as f64 + l.height as f64 / 2.0 - height as f64 / 2.0;
        x.hypot(y)
    };
    (0..layers.len()).min_by(|a, b| far(&layers[*a]).total_cmp(&far(&layers[*b]))).unwrap_or(0)
}

/// The nearest to those already there comes next.
fn in_order(layers: &[Layer], first: usize) -> Vec<usize> {
    let middle = |l: &Layer| (l.left + l.width / 2, l.top + l.height / 2);
    let far = |a: usize, b: usize| {
        let (a, b) = (middle(&layers[a]), middle(&layers[b]));
        a.0.abs_diff(b.0).pow(2) + a.1.abs_diff(b.1).pow(2)
    };
    let mut order = vec![first];
    let mut left: Vec<usize> = (0..layers.len()).filter(|i| *i != first).collect();
    while !left.is_empty() {
        let nearest = |i: usize| order.iter().map(|o| far(i, *o)).min().unwrap_or(0);
        let next = (0..left.len()).min_by_key(|at| nearest(left[*at])).unwrap_or(0);
        order.push(left.swap_remove(next));
    }
    order
}

/// What to add to the logarithm of each photo so that all are equally bright.
fn even_out(layers: &[Layer], said: &[f32], first: usize) -> Vec<f32> {
    let count = layers.len();
    let both: Vec<(usize, usize)> =
        (0..count).flat_map(|a| (a + 1..count).map(move |b| (a, b))).collect();
    let differences: Vec<(usize, usize, f64, f64)> = both
        .into_par_iter()
        .filter_map(|(a, b)| {
            let sure = |l: &Layer, x: usize, y: usize| {
                let (u, v) = (x.checked_sub(l.left)?, y.checked_sub(l.top)?);
                let inside = u < l.width && v < l.height;
                let p = inside.then(|| l.data[v * l.width + u])?;
                (p[3] == 1.0 && p[1] > 0.012f32.ln()).then_some(p[1])
            };
            let mut found: Vec<f32> = layers[a]
                .places()
                .filter_map(|(x, y)| Some(sure(&layers[b], x, y)? - sure(&layers[a], x, y)?))
                .collect();
            if found.len() < 30 {
                return None;
            }
            let middle = found.len() / 2;
            let median = *found.select_nth_unstable_by(middle, f32::total_cmp).1;
            Some((a, b, f64::from(median), (found.len() as f64).sqrt()))
        })
        .collect();
    let mut rows = vec![vec![0.0; count + 1]; count];
    for (i, row) in rows.iter_mut().enumerate() {
        // Photos that share too little are believed instead.
        (row[i], row[count]) = (0.1, 0.1 * f64::from(said[i]));
    }
    for (a, b, difference, weight) in differences {
        for (i, j, d) in [(a, b, difference), (b, a, -difference)] {
            rows[i][i] += weight;
            rows[i][j] -= weight;
            rows[i][count] += weight * d;
        }
    }
    let Some(gains) = solve(&mut rows) else { return said.to_vec() };
    gains.iter().map(|g| (g - gains[first]) as f32).collect()
}

/// How much of a photo is used at each place, and how to change its brightness
/// so that no step is left at its borders.
struct Correction {
    left: usize,
    top: usize,
    share: Plane,
    gain: [Plane; 3],
    most: f32,
}

impl Correction {
    fn new(
        layers: &[Layer],
        gains: &[f32],
        owner: &[u8],
        photo: usize,
        (width, height): (usize, usize),
    ) -> Option<Self> {
        let is_mine = |x: usize, y: usize| owner[y * width + x] == photo as u8;
        let mut range = [usize::MAX, usize::MAX, 0, 0];
        for (x, y) in layers[photo].places().filter(|(x, y)| is_mine(*x, *y)) {
            range = [range[0].min(x), range[1].min(y), range[2].max(x), range[3].max(y)];
        }
        if range[0] == usize::MAX {
            return None;
        }
        let (left, top) = (range[0].saturating_sub(2), range[1].saturating_sub(2));
        let (right, bottom) = ((range[2] + 3).min(width), (range[3] + 3).min(height));
        let size = (right - left, bottom - top);
        let share =
            Plane::new(size.0, size.1, |x, y| f32::from(u8::from(is_mine(left + x, top + y))));

        // Along the borders, how much brighter the photo on the other side is.
        let mut steps = vec![[0.0f32; 4]; size.0 * size.1];
        for y in 0..size.1 {
            for x in 0..size.0 {
                let (px, py) = (left + x, top + y);
                if !is_mine(px, py) {
                    continue;
                }
                let around = [
                    (px.wrapping_sub(1), py),
                    (px + 1, py),
                    (px, py.wrapping_sub(1)),
                    (px, py + 1),
                ];
                for (u, v) in around.into_iter().filter(|(u, v)| *u < width && *v < height) {
                    let other = owner[v * width + u];
                    if other == photo as u8 || other == NOBODY {
                        continue;
                    }
                    let other = other as usize;
                    // Neither place alone has both photos for certain.
                    for (s, t) in [(px, py), (u, v)] {
                        let both = layers[photo].get(s, t).zip(layers[other].get(s, t));
                        let Some((mine, theirs)) = both else { continue };
                        let step = &mut steps[y * size.0 + x];
                        for c in 0..3 {
                            let gap = theirs[c] + gains[other] - mine[c] - gains[photo];
                            // More than this is something that moved.
                            step[c] += gap.clamp(-0.3, 0.3) * 0.5;
                        }
                        step[3] += 1.0;
                    }
                }
            }
        }
        // The step fades out across the photo, and is evened out along the border,
        // because single squares differ for many reasons.
        let reach = (width.max(height) as f32 / 40.0).max(4.0);
        let spread = |c: usize| Plane {
            width: size.0,
            height: size.1,
            data: steps.iter().map(|s| s[c]).collect(),
        };
        let weight = spread(3).blurred(reach);
        let far = distance(&steps, size);
        let fade = reach * 4.0;
        let gain = [0, 1, 2].map(|c| {
            let sum = spread(c).blurred(reach);
            Plane::new(size.0, size.1, |x, y| {
                let there = weight.get(x, y);
                if there < 1e-9 {
                    return 0.0;
                }
                sum.get(x, y) / there * (-(far[y * size.0 + x] / fade).powi(2)).exp()
            })
        });
        let most = gain.iter().flat_map(|p| &p.data).fold(0.0f32, |a, b| a.max(*b));
        Some(Self { left, top, share: share.blurred(0.7), gain, most })
    }

    /// The columns of the panorama that can have any of the photo, where the
    /// panorama starts at `first` and a place in small is `cell` pixels wide.
    /// A few more than that, to be on the safe side of rounding.
    fn across(&self, cell: usize, first: usize) -> std::ops::Range<usize> {
        Self::reach(self.left, self.share.width, cell, first)
    }

    /// The same for rows.
    fn down(&self, cell: usize, first: usize) -> std::ops::Range<usize> {
        Self::reach(self.top, self.share.height, cell, first)
    }

    fn reach(start: usize, length: usize, cell: usize, first: usize) -> std::ops::Range<usize> {
        // [`Self::at`] is asked about middles of pixels, and has something from one
        // place before the first to the end of the last.
        let from = (start * cell).saturating_sub(cell / 2 + 2 + first);
        let to = ((start + length + 1) * cell + 2).saturating_sub(first);
        from..to
    }

    /// The share of the photo at a place in small, and what to add to its light.
    fn at(&self, [x, y]: [f32; 2]) -> Option<(f32, [f32; 3])> {
        let (x, y) = (x - self.left as f32, y - self.top as f32);
        let (width, height) = (self.share.width, self.share.height);
        if !(x > -1.0 && y > -1.0 && x < width as f32 && y < height as f32) {
            return None;
        }
        // All four planes are of one size.
        let between = Between::new(x, y, width, height);
        let share = between.of(&self.share);
        (share > 1e-3).then(|| (share, [0, 1, 2].map(|c| between.of(&self.gain[c]))))
    }
}

/// About how far each place is from the nearest border.
fn distance(steps: &[[f32; 4]], (width, height): (usize, usize)) -> Vec<f32> {
    let mut far: Vec<f32> = steps.iter().map(|s| if s[3] > 0.0 { 0.0 } else { 1e9 }).collect();
    const ACROSS: f32 = std::f32::consts::SQRT_2;
    let mut relax = |x: usize, y: usize, ways: [(isize, isize, f32); 4]| {
        for (dx, dy, step) in ways {
            let (u, v) = (x.wrapping_add_signed(dx), y.wrapping_add_signed(dy));
            if u < width && v < height {
                far[y * width + x] = far[y * width + x].min(far[v * width + u] + step);
            }
        }
    };
    for y in 0..height {
        for x in 0..width {
            relax(x, y, [(-1, 0, 1.0), (0, -1, 1.0), (-1, -1, ACROSS), (1, -1, ACROSS)]);
        }
    }
    for y in (0..height).rev() {
        for x in (0..width).rev() {
            relax(x, y, [(1, 0, 1.0), (0, 1, 1.0), (1, 1, ACROSS), (-1, 1, ACROSS)]);
        }
    }
    far
}

/// The largest rectangle without empty places: left, top, width and height.
fn largest_part(owner: &[u8], (width, height): (usize, usize)) -> [usize; 4] {
    // The outermost squares may be there only in part.
    let is_full = |x: usize, y: usize| {
        x > 0
            && y > 0
            && x + 1 < width
            && y + 1 < height
            && (y - 1..=y + 1).all(|v| (x - 1..=x + 1).all(|u| owner[v * width + u] != NOBODY))
    };
    let mut above = vec![0usize; width];
    let mut best = [0; 4];
    for y in 0..height {
        for (x, count) in above.iter_mut().enumerate() {
            *count = if is_full(x, y) { *count + 1 } else { 0 };
        }
        // Columns that are still open, lower ones first.
        let mut open: Vec<(usize, usize)> = Vec::new();
        for x in 0..=width {
            let high = above.get(x).copied().unwrap_or(0);
            let mut start = x;
            while let Some((from, tall)) = open.pop_if(|(_, tall)| *tall >= high) {
                if tall * (x - from) > best[2] * best[3] {
                    best = [from, y + 1 - tall, x - from, tall];
                }
                start = from;
            }
            if high > 0 {
                open.push((start, high));
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linear::{Mat3, apply, mul, transposed, turn};
    use crate::tests::{Scene, noisy};

    const FOCAL: f64 = 1.3;

    /// First to the side, then upwards, then askew.
    fn to_camera([up, side, roll]: Vec3) -> Mat3 {
        mul(&turn([0.0, 0.0, roll]), &mul(&turn([up, 0.0, 0.0]), &turn([0.0, side, 0.0])))
    }

    fn seen(scene: &Scene, direction: Vec3) -> [f32; 3] {
        let [x, y, z] = unit(direction);
        scene.light(x.atan2(z) * 900.0, y.asin() * 900.0)
    }

    /// Photos of the world around a camera, each with its own turn and brightness.
    fn photos(scene: &Scene, turns: &[Vec3], bright: &[f32], (w, h): (usize, usize)) -> Vec<Light> {
        let half = (w as f64).hypot(h as f64) / 2.0;
        let one = |(turned, bright): (&Vec3, &f32)| {
            let to_world = transposed(&to_camera(*turned));
            noisy(w, h, *bright, |x, y| {
                let ray = [x - w as f64 / 2.0, y - h as f64 / 2.0, FOCAL * half];
                seen(scene, apply(&to_world, ray))
            })
        };
        turns.iter().zip(bright).map(one).collect()
    }

    /// How far the panorama is from the world, as a share of the light: the
    /// median and the 95th percentile.
    fn miss(scene: &Scene, plan: &Plan<'_>, light: &Light, turned: Vec3) -> (f32, f32) {
        // A panorama has its own idea of ahead and level.
        let back = mul(&transposed(&to_camera(turned)), &plan.of.cameras[plan.first].turn);
        let mut all = Vec::new();
        for y in (0..light.height).step_by(7) {
            for x in (0..light.width).step_by(7) {
                let at = [x + plan.part[0], y + plan.part[1]].map(|v| v as f64 + 0.5);
                let real = seen(scene, apply(&back, plan.layout.direction(at[0], at[1])));
                let found = light.pixels[y * light.width + x].map(f16::to_f32);
                all.push(((found[1] + 0.01) / (real[1] + 0.01)).ln());
            }
        }
        all.sort_by(f32::total_cmp);
        let middle = all[all.len() / 2];
        let mut off: Vec<f32> = all.iter().map(|v| (v - middle).abs()).collect();
        off.sort_by(f32::total_cmp);
        (off[off.len() / 2], off[off.len() * 95 / 100])
    }

    #[test]
    fn joins_photos_all_around_the_middle() {
        let scene = Scene::new(3, 0.25);
        let turns = [
            [0.01, -0.8, 0.02],
            [-0.02, -0.4, -0.01],
            [0.02, 0.0, 0.015],
            [0.0, 0.42, -0.02],
            [-0.01, 0.8, 0.0],
        ];
        let bright = [1.0, 0.8, 1.1, 1.0, 0.7];
        let all = photos(&scene, &turns, &bright, (900, 600));
        // The camera knows its focal length only roughly, and nothing of exposure.
        let shots = vec![Shot { focal: Some(1.25), wb: [1.0; 3], ..Shot::default() }; 5];
        let load = |i: usize| Light::new(all[i].width, all[i].height, all[i].pixels.clone());
        let panorama = Panorama::line_up(&shots, &load, &|_| Ok(())).unwrap();
        assert!(panorama.left_out().is_empty());
        let focal = panorama.cameras[0].focal;
        assert!((focal / FOCAL - 1.0).abs() < 0.004, "{focal} instead of {FOCAL}");
        for projection in [Projection::Auto, Projection::Spherical] {
            let options = PanoramaOptions { projection, ..PanoramaOptions::default() };
            let plan = panorama.lay_out(options).unwrap();
            let light = plan.render(&load, &|_| Ok(())).unwrap().light;
            if projection == Projection::Auto {
                assert_eq!(plan.projection(), Projection::Cylindrical);
            }
            assert_eq!((light.width, light.height), plan.size());
            assert!(light.width > 1500 && light.height > 450, "{:?}", plan.size());
            assert_eq!(plan.reference(), 2);
            let off = miss(&scene, &plan, &light, turns[2]);
            println!("{:?}, off by {off:?}", plan.size());
            assert!(off.0 < 0.03 && off.1 < 0.12, "{off:?}");
        }
        let straight =
            PanoramaOptions { projection: Projection::Perspective, ..PanoramaOptions::default() };
        assert!(panorama.lay_out(straight).err().unwrap().to_string().contains("too wide"));
    }

    #[test]
    fn leaves_out_what_does_not_belong() {
        let (scene, other) = (Scene::new(3, 0.25), Scene::new(99, 0.25));
        let turns = [[0.0, -0.13, 0.0], [0.0, 0.13, 0.0]];
        let mut all = photos(&scene, &turns, &[1.0; 2], (600, 400));
        all.insert(1, photos(&other, &[[0.0; 3]], &[1.0], (600, 400)).remove(0));
        // Nor does this camera say what its focal length is.
        let shots = vec![Shot { wb: [1.0; 3], ..Shot::default() }; 3];
        let load = |i: usize| Light::new(600, 400, all[i].pixels.clone());
        let options = PanoramaOptions::default();
        let panorama = Panorama::line_up(&shots, &load, &|_| Ok(())).unwrap();
        assert_eq!(panorama.left_out(), [1]);
        let plan = panorama.lay_out(options).unwrap();
        assert_eq!(plan.projection(), Projection::Perspective);
        assert_eq!(plan.render(&load, &|_| Ok(())).unwrap().left_out, [1]);
        let error = merge_panorama(&shots[..2], &load, options, &|_| Ok(()));
        assert!(error.is_err_and(|e| e.to_string().contains("overlap")));
    }

    #[test]
    fn upright_photos_are_joined_the_right_way_up() {
        let scene = Scene::new(5, 0.25);
        let turns = [[0.0, -0.18, 0.0], [0.0, 0.18, 0.0], [0.0, 0.5, 0.0]];
        let upright = photos(&scene, &turns, &[1.0; 3], (600, 900));
        // As the sensor saw it, lying on its side.
        let lying: Vec<Vec<[f16; 4]>> = upright
            .iter()
            .map(|l| {
                (0..600usize)
                    .flat_map(|y| (0..900usize).map(move |x| (x, y)))
                    .map(|(x, y)| l.pixels[x * 600 + (599 - y)])
                    .collect()
            })
            .collect();
        let shot = Shot { quarter_turns: 1, focal: Some(FOCAL), wb: [1.0; 3], ..Shot::default() };
        let load = |i: usize| Light::new(900, 600, lying[i].clone());
        let panorama = Panorama::line_up(&vec![shot; 3], &load, &|_| Ok(())).unwrap();
        let plan = panorama.lay_out(PanoramaOptions::default()).unwrap();
        let merged = plan.render(&load, &|_| Ok(())).unwrap();
        assert!(merged.light.height > 700, "{:?}", plan.size());
        assert_eq!(merged.quarter_turns, 0);
        let off = miss(&scene, &plan, &merged.light, turns[plan.first]);
        assert!(off.0 < 0.03, "{off:?}");
    }

    #[test]
    fn finds_the_largest_part() {
        // Full except for the top row and a notch at the left.
        let (w, h) = (20, 12);
        let owner: Vec<u8> = (0..w * h)
            .map(|i| if i / w == 0 || (i % w < 5 && i / w < 6) { NOBODY } else { 0 })
            .collect();
        let [x, y, pw, ph] = largest_part(&owner, (w, h));
        assert_eq!([x, y, pw, ph], [6, 2, 13, 9]);
        assert_eq!(largest_part(&[NOBODY; 12], (4, 3)), [0; 4]);
    }

    #[test]
    fn projections_can_be_undone() {
        for projection in [Projection::Perspective, Projection::Cylindrical, Projection::Spherical]
        {
            let layout =
                Layout { projection, scale: 100.0, left: -0.5, top: -0.4, width: 100, height: 80 };
            for (x, y) in [(0.0, 0.0), (50.0, 40.0), (93.0, 71.0)] {
                let [u, v] = Layout::onto(projection, layout.direction(x, y)).unwrap();
                let back = [(u + 0.5) * 100.0, (v + 0.4) * 100.0];
                assert!((back[0] - x).abs() < 1e-9 && (back[1] - y).abs() < 1e-9, "{back:?}");
            }
        }
    }
}
