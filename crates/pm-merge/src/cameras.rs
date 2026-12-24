//! Works out which way the camera pointed for each photo of a panorama.
//!
//! This follows "Automatic Panoramic Image Stitching using Invariant Features"
//! (Brown and Lowe, 2007): the camera only turns, so each photo has three
//! angles, and all share one focal length.

use std::sync::Arc;

use anyhow::{Result, ensure};
use pm_edit::LensCurve;
use rayon::prelude::*;

use crate::Shot;
use crate::features::Features;
use crate::linear::{
    IDENTITY, Mat3, Vec3, apply, cross, dot, eigen, mul, solve, transposed, turn, turn_between,
    unit,
};
use crate::lineup::{Pair, agree};

/// A photo as it was taken. Lengths are in half diagonals.
#[derive(Clone)]
pub struct Camera {
    /// From directions in the world to directions as the camera sees them: right,
    /// down and ahead, with the photo upright.
    pub turn: Mat3,
    pub focal: f64,
    /// Bends straight lines, for lenses that nobody has measured.
    pub bend: f64,
    pub lens: Option<Arc<LensCurve>>,
    pub quarter_turns: u32,
    /// Half the size of the stored photo.
    half: [f64; 2],
    /// Half the diagonal in pixels.
    unit: f64,
}

/// Clockwise by quarter turns, around the middle.
fn turned([x, y]: [f64; 2], quarter_turns: u32) -> [f64; 2] {
    match quarter_turns % 4 {
        1 => [-y, x],
        2 => [-x, -y],
        3 => [y, -x],
        _ => [x, y],
    }
}

impl Camera {
    fn new(shot: &Shot, (width, height): (usize, usize), focal: f64) -> Self {
        let (w, h) = (width as f64 / 2.0, height as f64 / 2.0);
        let unit = w.hypot(h);
        Self {
            turn: IDENTITY,
            focal,
            bend: 0.0,
            lens: shot.lens.clone(),
            quarter_turns: shot.quarter_turns,
            half: [w / unit, h / unit],
            unit,
        }
    }

    /// Pixels that one step of a panorama at its middle should have.
    pub fn sharpness(&self) -> f64 {
        self.focal * self.unit
    }

    /// Takes a place on the upright photo to where it would be without the lens
    /// bending it.
    fn straight(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        let far = x.hypot(y);
        let ratio = match &self.lens {
            Some(lens) if far > 1e-9 => f64::from(lens.shown_radius(far as f32)) / far,
            Some(_) => 1.0,
            None => 1.0 + self.bend * far * far,
        };
        [x * ratio, y * ratio]
    }

    /// From fractions of the upright photo to a place around its middle.
    fn centred(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        let [w, h] = turned(self.half, self.quarter_turns).map(f64::abs);
        [(2.0 * x - 1.0) * w, (2.0 * y - 1.0) * h]
    }

    /// The direction in the world that a place shows, as fractions of the
    /// upright photo.
    pub fn direction(&self, place: [f64; 2]) -> Vec3 {
        let [x, y] = self.straight(self.centred(place));
        unit(apply(&transposed(&self.turn), [x, y, self.focal]))
    }

    /// Where something in the world lands on the stored photo in pixels, for
    /// red, green and blue, and how much to brighten it. Nothing if it is outside.
    pub fn sees(&self, direction: Vec3) -> Option<([[f64; 2]; 3], f32)> {
        let [x, y, z] = apply(&self.turn, direction);
        if z <= 0.05 {
            return None;
        }
        let at = turned([x / z * self.focal, y / z * self.focal], 4 - self.quarter_turns % 4);
        let far = at[0].hypot(at[1]);
        if far > 1.45 {
            return None;
        }
        let ([red, green, blue], gain) = match &self.lens {
            Some(lens) => {
                let [red, green, blue, gain] = lens.at(far as f32);
                ([red, green, blue].map(f64::from), gain)
            }
            None => {
                // The way back from `straight`, found step by step.
                let mut landed = far;
                for _ in 0..4 {
                    landed = far / (1.0 + self.bend * landed * landed);
                }
                ([if far > 1e-9 { landed / far } else { 1.0 }; 3], 1.0)
            }
        };
        let pixel = |ratio: f64| {
            [(at[0] * ratio + self.half[0]) * self.unit, (at[1] * ratio + self.half[1]) * self.unit]
        };
        let middle = pixel(green);
        let inside =
            |c: usize| middle[c] >= 1.0 && middle[c] <= 2.0 * self.half[c] * self.unit - 1.0;
        (inside(0) && inside(1)).then(|| ([pixel(red), middle, pixel(blue)], gain))
    }
}

/// The same places in two photos.
struct Link {
    a: usize,
    b: usize,
    /// Around the middle of the upright photos, as they were taken.
    pairs: Vec<Pair>,
    /// From the first photo to the second, without the lens.
    map: Mat3,
}

/// Lines up all photos that fit together, and says which do not.
pub fn solve_cameras(
    shots: &[Shot],
    sizes: &[(usize, usize)],
    features: &[Features],
) -> Result<(Vec<Option<Camera>>, Vec<usize>)> {
    let count = shots.len();
    let guess = |i: usize| shots[i].focal.unwrap_or(1.4);
    let mut cameras: Vec<Camera> =
        (0..count).map(|i| Camera::new(&shots[i], sizes[i], guess(i))).collect();
    let both: Vec<(usize, usize)> =
        (0..count).flat_map(|a| (a + 1..count).map(move |b| (a, b))).collect();
    let mut links: Vec<Link> =
        both.into_par_iter().filter_map(|(a, b)| link(&cameras, features, a, b)).collect();
    links.sort_by_key(|l| std::cmp::Reverse(l.pairs.len()));

    // The largest group that hangs together.
    let mut group: Vec<usize> = (0..count).collect();
    for link in &links {
        let (from, to) = (group[link.b], group[link.a]);
        group.iter_mut().filter(|g| **g == from).for_each(|g| *g = to);
    }
    let size = |g: usize| group.iter().filter(|o| **o == g).count();
    let main = (0..count).max_by_key(|g| (size(*g), std::cmp::Reverse(*g))).unwrap_or(0);
    ensure!(size(main) >= 2, "The photos do not overlap enough to be joined");
    let belongs: Vec<bool> = group.iter().map(|g| *g == main).collect();
    links.retain(|l| belongs[l.a]);

    if shots.iter().any(|s| s.focal.is_none()) {
        let focal = focal_from(&links).unwrap_or(1.4);
        cameras.iter_mut().for_each(|c| c.focal = focal);
    }
    let start = spread(&mut cameras, &links);
    refine(&mut cameras, &links, start, &belongs);
    straighten(&mut cameras, &belongs);

    let left_out = (0..count).filter(|i| !belongs[*i]).collect();
    let cameras =
        cameras.into_iter().zip(&belongs).map(|(c, belongs)| belongs.then_some(c)).collect();
    Ok((cameras, left_out))
}

fn link(cameras: &[Camera], features: &[Features], a: usize, b: usize) -> Option<Link> {
    let found = features[a].matches(&features[b], 1.0);
    let straight: Vec<Pair> = found
        .iter()
        .map(|(p, q)| {
            let (a, b) = (&cameras[a], &cameras[b]);
            (a.straight(a.centred(*p)), b.straight(b.centred(*q)))
        })
        .collect();
    let (map, good) = agree(&straight, 0.004)?;
    // As many as chance alone would hardly bring about.
    if (good.len() as f64) < 10.0 + 0.25 * found.len() as f64 {
        return None;
    }
    let pairs = found
        .iter()
        .zip(&straight)
        .filter(|(_, s)| crate::lineup::miss(&map, s) < 0.004)
        .map(|((p, q), _)| (cameras[a].centred(*p), cameras[b].centred(*q)))
        .collect();
    Some(Link { a, b, pairs, map })
}

/// The focal length that lets the maps between photos come from turning a camera.
///
/// Such a map is a turn between two scalings by the focal length. Rows and
/// columns of a turn are at right angles and equally long, which gives four
/// equations for each map.
fn focal_from(links: &[Link]) -> Option<f64> {
    let mut found = Vec::new();
    for link in links {
        let [[a, b, c], [d, e, f], [g, h, _]] = link.map;
        let ratios = [
            (-c * f, a * d + b * e),
            (f * f - c * c, a * a + b * b - d * d - e * e),
            (-(a * b + d * e), g * h),
            (a * a + d * d - b * b - e * e, h * h - g * g),
        ];
        // Only the clearer one of each two is worth something.
        for two in ratios.chunks(2) {
            let (top, bottom) = if two[0].1.abs() > two[1].1.abs() { two[0] } else { two[1] };
            let squared = top / bottom;
            if squared.is_finite() && (0.16..900.0).contains(&squared) {
                found.push(squared.sqrt());
            }
        }
    }
    found.sort_by(f64::total_cmp);
    found.get(found.len() / 2).copied()
}

/// Gives each camera a first direction, from one neighbour to the next, and
/// returns the one it began with.
fn spread(cameras: &mut [Camera], links: &[Link]) -> usize {
    let mut weight = vec![0; cameras.len()];
    for link in links {
        weight[link.a] += link.pairs.len();
        weight[link.b] += link.pairs.len();
    }
    let start = (0..cameras.len()).max_by_key(|i| weight[*i]).unwrap_or(0);
    let mut known = vec![false; cameras.len()];
    known[start] = true;
    // The links are sorted, so the first that fits is the best.
    while let Some(link) = links.iter().find(|l| known[l.a] != known[l.b]) {
        let ray = |camera: &Camera, place: [f64; 2]| {
            let [x, y] = camera.straight(place);
            unit([x, y, camera.focal])
        };
        let (a, b) = (&cameras[link.a], &cameras[link.b]);
        let step = turn_between(link.pairs.iter().map(|(p, q)| (ray(a, *p), ray(b, *q))));
        if known[link.a] {
            cameras[link.b].turn = mul(&step, &cameras[link.a].turn);
        } else {
            cameras[link.a].turn = mul(&transposed(&step), &cameras[link.b].turn);
        }
        (known[link.a], known[link.b]) = (true, true);
    }
    start
}

/// How far apart two photos show the same thing, on the second one.
fn off(a: &Camera, b: &Camera, (p, q): &Pair) -> [f64; 2] {
    let [x, y] = a.straight(*p);
    let world = apply(&transposed(&a.turn), [x, y, a.focal]);
    let [u, v, w] = apply(&b.turn, world);
    let [s, t] = b.straight(*q);
    let w = w.max(1e-3);
    [u / w * b.focal - s, v / w * b.focal - t]
}

fn moved(camera: &Camera, axis: Vec3, focal: f64, bend: f64) -> Camera {
    Camera {
        turn: mul(&turn(axis), &camera.turn),
        focal: camera.focal * focal.exp(),
        bend: camera.bend + bend,
        ..camera.clone()
    }
}

/// Shifts all directions, the focal length and the bend a little at a time, until
/// the photos agree as well as they can. The method is Levenberg and Marquardt's.
fn refine(cameras: &mut [Camera], links: &[Link], start: usize, belongs: &[bool]) {
    // Each camera but the first has three numbers. The last two are shared.
    let mut place = vec![usize::MAX; cameras.len()];
    let mut size = 0;
    for i in (0..cameras.len()).filter(|i| *i != start && belongs[*i]) {
        place[i] = size;
        size += 3;
    }
    let has_bend = cameras.iter().any(|c| c.lens.is_none());
    let (focal, bend) = (size, size + 1);
    size += 2;

    // Pairs further off than this count less and less.
    let share = |off: [f64; 2], scale: f64| {
        1.0 / (1.0 + (off[0] * off[0] + off[1] * off[1]) / (scale * scale))
    };
    let error = |cameras: &[Camera], scale: f64| -> f64 {
        links
            .par_iter()
            .map(|l| {
                let each = l.pairs.iter().map(|pair| {
                    let [x, y] = off(&cameras[l.a], &cameras[l.b], pair);
                    (1.0 + (x * x + y * y) / (scale * scale)).ln()
                });
                each.sum::<f64>()
            })
            .sum()
    };
    let mut damping = 1e-3;
    for scale in [0.01, 0.003, 0.001] {
        let mut now = error(cameras, scale);
        for _ in 0..25 {
            const STEP: f64 = 1e-6;
            let parts: Vec<Vec<Vec<f64>>> = links
                .par_iter()
                .map(|l| {
                    let mut sums = vec![vec![0.0; size + 1]; size];
                    let (a, b) = (&cameras[l.a], &cameras[l.b]);
                    // Every change of a number, and what it does to both cameras.
                    let mut changes: Vec<(usize, Camera, Camera)> = Vec::new();
                    for axis in 0..3 {
                        let step = std::array::from_fn(|i| if i == axis { STEP } else { 0.0 });
                        if place[l.a] != usize::MAX {
                            let changed = moved(a, step, 0.0, 0.0);
                            changes.push((place[l.a] + axis, changed, b.clone()));
                        }
                        if place[l.b] != usize::MAX {
                            let changed = moved(b, step, 0.0, 0.0);
                            changes.push((place[l.b] + axis, a.clone(), changed));
                        }
                    }
                    let still = [0.0; 3];
                    changes.push((focal, moved(a, still, STEP, 0.0), moved(b, still, STEP, 0.0)));
                    if has_bend {
                        let both = [a, b].map(|c| moved(c, still, 0.0, STEP));
                        let [a, b] = both;
                        changes.push((bend, a, b));
                    }
                    for pair in &l.pairs {
                        let here = off(a, b, pair);
                        let weight = share(here, scale);
                        let slopes: Vec<(usize, [f64; 2])> = changes
                            .iter()
                            .map(|(i, a, b)| {
                                let there = off(a, b, pair);
                                (*i, [0, 1].map(|c| (there[c] - here[c]) / STEP))
                            })
                            .collect();
                        for (i, s) in &slopes {
                            for (j, t) in &slopes {
                                sums[*i][*j] += weight * (s[0] * t[0] + s[1] * t[1]);
                            }
                            sums[*i][size] -= weight * (s[0] * here[0] + s[1] * here[1]);
                        }
                    }
                    sums
                })
                .collect();
            let mut sums = vec![vec![0.0; size + 1]; size];
            for (to, from) in parts.iter().flat_map(|p| p.iter().enumerate()) {
                for (s, v) in sums[to].iter_mut().zip(from) {
                    *s += v;
                }
            }
            let mut better = false;
            for _ in 0..8 {
                let mut rows = sums.clone();
                for (i, row) in rows.iter_mut().enumerate() {
                    row[i] += damping * row[i] + 1e-9;
                }
                let Some(step) = solve(&mut rows) else { break };
                let next: Vec<Camera> = cameras
                    .iter()
                    .zip(&place)
                    .map(|(camera, at)| {
                        let axis = match *at {
                            usize::MAX => [0.0; 3],
                            at => [step[at], step[at + 1], step[at + 2]],
                        };
                        let bend = if has_bend { step[bend] } else { 0.0 };
                        moved(camera, axis, step[focal].clamp(-0.2, 0.2), bend)
                    })
                    .collect();
                let then = error(&next, scale);
                if then < now {
                    better = now - then > 1e-7 * now;
                    now = then;
                    cameras.clone_from_slice(&next);
                    damping = (damping * 0.2).max(1e-9);
                    break;
                }
                damping *= 8.0;
            }
            if !better {
                break;
            }
        }
    }
}

/// Turns the world so that the horizon is level and the middle is ahead.
fn straighten(cameras: &mut [Camera], belongs: &[bool]) {
    let turns = || cameras.iter().zip(belongs).filter(|(_, b)| **b).map(|(c, _)| &c.turn);
    let mean = |row: usize| {
        let sum = turns().fold([0.0; 3], |s, t| std::array::from_fn(|i| s[i] + t[row][i]));
        unit(sum)
    };
    // Whoever turns a camera keeps its sides level, so what is at right angles to
    // all of them is upright.
    let mut sides = [[0.0; 3]; 3];
    let mut count = 0.0;
    for turn in turns() {
        count += 1.0;
        for r in 0..3 {
            for c in 0..3 {
                sides[r][c] += turn[0][r] * turn[0][c];
            }
        }
    }
    let found = eigen(sides);
    let mut down = mean(1);
    // Without much turning to the side, that says nothing.
    if found[1].0 / count > 0.003 {
        let upright = found[2].1;
        let sign = dot(upright, down).signum();
        down = upright.map(|v| v * sign);
    }
    let ahead = mean(2);
    let right = unit(cross(down, ahead));
    let ahead = cross(right, down);
    let world = transposed(&[right, down, ahead]);
    for camera in cameras {
        camera.turn = mul(&camera.turn, &world);
    }
}
