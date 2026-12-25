//! Finding the same places in two photos.
//!
//! This follows "Multi-Image Matching using Multi-Scale Oriented Patches" (Brown,
//! Szeliski and Winder, 2005) without the turning, because photos already say
//! which way up they are.

use rayon::prelude::*;

use crate::plane::Plane;

/// A patch has this many samples along each side, this far apart.
const SIDE: usize = 8;
const SPACING: f32 = 5.0;
const SAMPLES: usize = SIDE * SIDE;
/// Points this close to an edge have no complete patch.
const MARGIN: usize = 20;
const LEVELS: usize = 3;

/// What stands out in a photo.
pub struct Features {
    /// Where, as fractions of the plane's size, from its top left corner.
    pub places: Vec<[f64; 2]>,
    patches: Vec<[f32; SAMPLES]>,
}

impl Features {
    /// `most` is about how many to keep. The plane should hold the logarithm of
    /// light, so that photos with other exposures look the same.
    pub fn find(plane: &Plane, most: usize) -> Self {
        let mut found = Self { places: Vec::new(), patches: Vec::new() };
        let mut level = plane.clone();
        let mut most = most * 3 / 4;
        for _ in 0..LEVELS {
            if level.width < 4 * MARGIN || level.height < 4 * MARGIN {
                break;
            }
            found.add(&level, most);
            level = level.halved();
            most = (most / 3).max(50);
        }
        found
    }

    fn add(&mut self, plane: &Plane, most: usize) {
        let smooth = plane.blurred(1.0);
        let strength = corners(&smooth);
        let coarse = smooth.blurred(1.8);
        // The strongest of each part of the photo, so they are spread out.
        const PARTS: usize = 14;
        let each = most.div_ceil(PARTS * PARTS);
        let (w, h) = (plane.width - 2 * MARGIN, plane.height - 2 * MARGIN);
        let found: Vec<_> = (0..PARTS * PARTS)
            .into_par_iter()
            .flat_map_iter(|i| {
                let (px, py) = (i % PARTS, i / PARTS);
                let mut best: Vec<(f32, usize, usize)> = Vec::new();
                for y in MARGIN + h * py / PARTS..MARGIN + h * (py + 1) / PARTS {
                    for x in MARGIN + w * px / PARTS..MARGIN + w * (px + 1) / PARTS {
                        let here = strength.get(x, y);
                        if here > 1e-5 && is_peak(&strength, x, y) {
                            best.push((here, x, y));
                        }
                    }
                }
                best.sort_by(|a, b| b.0.total_cmp(&a.0));
                best.truncate(each);
                best.into_iter().filter_map(|(_, x, y)| {
                    let [x, y] = refined(&strength, x, y);
                    let place = [
                        (f64::from(x) + 0.5) / plane.width as f64,
                        (f64::from(y) + 0.5) / plane.height as f64,
                    ];
                    Some((place, patch(&coarse, x, y)?))
                })
            })
            .collect();
        for (place, patch) in found {
            self.places.push(place);
            self.patches.push(patch);
        }
    }

    /// Pairs of places that look alike and like nothing else. `reach` is how far
    /// apart they can be, as a fraction of the photo.
    pub fn matches(&self, other: &Self, reach: f64) -> Vec<([f64; 2], [f64; 2])> {
        // Alike is 1 for the same patch and 0 for unrelated ones.
        let best = |patch: &[f32; SAMPLES], at: [f64; 2], others: &Self| {
            let mut best = (usize::MAX, -1.0f32, -1.0f32);
            for (i, (p, to)) in others.patches.iter().zip(&others.places).enumerate() {
                if (at[0] - to[0]).abs() > reach || (at[1] - to[1]).abs() > reach {
                    continue;
                }
                let alike = alike(patch, p);
                if alike > best.1 {
                    // A neighbour of the best is the same thing on another level.
                    let same = best.0 != usize::MAX && close(others.places[best.0], *to);
                    best = (i, alike, if same { best.2 } else { best.1 });
                } else if alike > best.2 && !close(others.places[best.0], *to) {
                    best.2 = alike;
                }
            }
            best
        };
        let there: Vec<usize> = other
            .patches
            .par_iter()
            .zip(&other.places)
            .map(|(patch, at)| best(patch, *at, self).0)
            .collect();
        let one_of = |i: usize| {
            let at = self.places[i];
            let (to, first, second) = best(&self.patches[i], at, other);
            let clear = first > 0.7 && 1.0 - first < 0.65 * (1.0 - second);
            let mutual = to != usize::MAX
                && there[to] != usize::MAX
                && (there[to] == i || close(self.places[there[to]], at));
            (clear && mutual).then(|| (at, other.places[to]))
        };
        (0..self.places.len()).into_par_iter().filter_map(one_of).collect()
    }
}

fn close(a: [f64; 2], b: [f64; 2]) -> bool {
    (a[0] - b[0]).abs() < 0.004 && (a[1] - b[1]).abs() < 0.004
}

fn alike(a: &[f32; SAMPLES], b: &[f32; SAMPLES]) -> f32 {
    let mut sums = [0.0f32; 8];
    for (a, b) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0) {
        for i in 0..8 {
            sums[i] += a[i] * b[i];
        }
    }
    sums.iter().sum::<f32>() / SAMPLES as f32
}

/// How much each place is a corner: it has to change in both directions.
fn corners(plane: &Plane) -> Plane {
    let (width, height) = (plane.width, plane.height);
    // The slope across and down at each place, as squares and as their product.
    let slopes = |y: usize, [xx, yy, xy]: &mut [Vec<f32>; 3]| {
        let row = |y: usize| &plane.data[y * width..][..width];
        let (above, here, below) = (row(y.saturating_sub(1)), row(y), row((y + 1).min(height - 1)));
        let mut set = |x: usize, before: f32, after: f32| {
            let (across, down) = ((after - before) / 2.0, (below[x] - above[x]) / 2.0);
            (xx[x], yy[x], xy[x]) = (across * across, down * down, across * down);
        };
        // The ends have themselves for a neighbour.
        for x in [0, width - 1] {
            set(x, here[x.saturating_sub(1)], here[(x + 1).min(width - 1)]);
        }
        for (x, three) in here.windows(3).enumerate() {
            set(x + 1, three[0], three[2]);
        }
    };
    // Each is blurred, so that a corner counts for its surroundings.
    Plane::of_blurred((width, height), 1.5, slopes, |[xx, yy, xy], out| {
        for (((out, xx), yy), xy) in out.iter_mut().zip(xx).zip(yy).zip(xy) {
            *out = (xx * yy - xy * xy) / (xx + yy + 1e-6);
        }
    })
}

fn is_peak(plane: &Plane, x: usize, y: usize) -> bool {
    let here = plane.get(x, y);
    (y - 1..=y + 1).all(|v| (x - 1..=x + 1).all(|u| (u, v) == (x, y) || plane.get(u, v) < here))
}

/// The top of the hill that has its highest pixel here.
fn refined(plane: &Plane, x: usize, y: usize) -> [f32; 2] {
    let top = |before: f32, here: f32, after: f32| {
        let bend = before - 2.0 * here + after;
        if bend < 0.0 { (0.5 * (before - after) / bend).clamp(-0.5, 0.5) } else { 0.0 }
    };
    let here = plane.get(x, y);
    [
        x as f32 + top(plane.get(x - 1, y), here, plane.get(x + 1, y)),
        y as f32 + top(plane.get(x, y - 1), here, plane.get(x, y + 1)),
    ]
}

/// What surrounds a place, regardless of brightness and contrast.
fn patch(plane: &Plane, x: f32, y: f32) -> Option<[f32; SAMPLES]> {
    let middle = (SIDE - 1) as f32 / 2.0;
    let mut patch: [f32; SAMPLES] = std::array::from_fn(|i| {
        let (u, v) = ((i % SIDE) as f32 - middle, (i / SIDE) as f32 - middle);
        plane.between(x + u * SPACING, y + v * SPACING)
    });
    let mean = patch.iter().sum::<f32>() / SAMPLES as f32;
    let spread = (patch.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / SAMPLES as f32).sqrt();
    // Noise in a clear sky is not worth remembering.
    (spread > 0.02).then(|| {
        for v in &mut patch {
            *v = (*v - mean) / spread;
        }
        patch
    })
}
