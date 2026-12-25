//! Pixels of a sensor that are stuck bright or dark.
//!
//! Every sensor has a few, and long exposures add more. Filling in the mosaic
//! would spread each one into a small coloured cross, so they are mended first,
//! in the sensor's own numbers.
//!
//! A pixel is only mended when it is plainly one wrong value and not something
//! in the scene:
//!
//! 1. it is brighter, or darker, than all eight pixels of its colour around it;
//! 2. by more than those differ among themselves;
//! 3. and by far more than pixels differ from their neighbours anywhere near,
//!    so that busy texture and noise are left alone;
//! 4. the pixels right beside it show nothing of it: a lens spreads the light
//!    of a star or a glint over more than one pixel;
//! 5. and nothing beside it is nearly full, where a sensor does odd things, nor
//!    are those of its colour around it: a pixel that is not quite full among
//!    full ones is no fault.
//!
//! The mended pixel gets the median of the eight.

use rayon::prelude::*;

use crate::Mosaic;

/// The pixels of the same colour around one, two steps away.
const AROUND: [(isize, isize); 8] =
    [(-2, -2), (0, -2), (2, -2), (-2, 0), (2, 0), (-2, 2), (0, 2), (2, 2)];
/// The pixels right beside one.
const BESIDE: [(isize, isize); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
/// Pixels this near the edge are left alone: they have too few neighbours.
const EDGE: usize = 4;
/// How many pixels are looked at together for a first, quick test.
const RUN: usize = 64;

/// How far a pixel must stand out, in parts of what the sensor can hold.
const LEAST: f32 = 0.001;
/// How many times the spread of its eight neighbours it must stand out by.
const OVER_SPREAD: i32 = 3; // halves: one and a half times
/// How many times the usual difference between neighbours near it.
const OVER_USUAL: f32 = 6.0;
/// A pixel is scenery if those beside it rise by this much of what it does,
/// once the colours are balanced.
const SPILL: f32 = 0.04;
/// A pixel this far towards where its kind is full is nearly full.
const NEARLY_FULL: f32 = 0.9;

/// One pixel to mend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stuck {
    pub x: u32,
    pub y: u32,
    /// What the sensor said.
    pub was: u16,
    /// What it should have been.
    pub instead: u16,
}

/// Finds the stuck pixels of a mosaic `width` wide. `wb` balances its colours.
pub fn find(mosaic: &Mosaic, width: usize, wb: [f32; 3]) -> Vec<Stuck> {
    let samples = &mosaic.samples;
    let height = samples.len().checked_div(width).unwrap_or(0);
    if width < RUN + 2 * EDGE || height < 4 * EDGE {
        return Vec::new();
    }
    let range = |i: usize| (mosaic.white[i] - mosaic.black[i]).max(1.0);
    let least = (0..4).map(|i| range(i) * LEAST).fold(f32::MAX, f32::min).max(4.0) as u16;
    let sensor = Sensor {
        samples,
        width,
        least: i32::from(least),
        // What one step of a pixel's number is worth once balanced.
        worth: std::array::from_fn(|i| wb[mosaic.cfa[i] as usize % 3] / range(i)),
        nearly_full: std::array::from_fn(|i| {
            mosaic.black[i] + NEARLY_FULL * (mosaic.full[i] - mosaic.black[i])
        }),
    };
    (EDGE..height - EDGE)
        .into_par_iter()
        .flat_map_iter(|y| {
            let row = |dy: usize| &samples[(y + dy - 2) * width..][..width];
            let rows = [row(0), row(2), row(4)];
            let mut found = Vec::new();
            let mut x = EDGE;
            while x < width - EDGE {
                // The last run of a row goes over pixels a second time.
                x = x.min(width - EDGE - RUN);
                let part = |row: usize, dx: usize| -> &[u16; RUN] {
                    rows[row][x + dx - 2..][..RUN].try_into().expect("a run")
                };
                // The eight around each pixel of the run, and the pixels.
                let around = [(0, 0), (0, 2), (0, 4), (1, 0), (1, 4), (2, 0), (2, 2), (2, 4)]
                    .map(|(row, dx)| part(row, dx));
                let here = part(1, 2);
                if any_stands_out(around, here, least) {
                    for i in 0..RUN {
                        let place =
                            Stuck { x: (x + i) as u32, y: y as u32, was: here[i], instead: 0 };
                        if stands_out(around.map(|part| part[i]), here[i], least)
                            && found.last().is_none_or(|last: &Stuck| last.x < place.x)
                            && let Some(instead) = sensor.mended(x + i, y)
                        {
                            found.push(Stuck { instead, ..place });
                        }
                    }
                }
                x += RUN;
            }
            found
        })
        .collect()
}

/// Mends the stuck pixels of a mosaic and says how many there were.
pub fn mend(mosaic: &mut Mosaic, width: usize, wb: [f32; 3]) -> usize {
    let found = find(mosaic, width, wb);
    for stuck in &found {
        mosaic.samples[stuck.y as usize * width + stuck.x as usize] = stuck.instead;
    }
    found.len()
}

/// Tests 1 and 2, quickly: whether a pixel is beyond all eight around it by
/// more than one and a half times what they differ by among themselves.
#[inline(always)]
fn stands_out(around: [u16; 8], value: u16, least: u16) -> bool {
    let [a, b, c, d, e, f, g, h] = around;
    let high = a.max(b).max(c.max(d)).max(e.max(f).max(g.max(h)));
    let low = a.min(b).min(c.min(d)).min(e.min(f).min(g.min(h)));
    let spread = high - low;
    let far = spread.saturating_add(spread / 2).max(least.saturating_add(1));
    value.saturating_sub(high) >= far || low.saturating_sub(value) >= far
}

/// Whether any pixel of a run does. Arrays of one length, and no way out
/// early, so that the compiler tests many pixels at once.
fn any_stands_out(around: [&[u16; RUN]; 8], here: &[u16; RUN], least: u16) -> bool {
    let mut any = 0u16;
    for i in 0..RUN {
        any |= u16::from(stands_out(around.map(|part| part[i]), here[i], least));
    }
    any != 0
}

struct Sensor<'a> {
    samples: &'a [u16],
    width: usize,
    least: i32,
    worth: [f32; 4],
    nearly_full: [f32; 4],
}

impl Sensor<'_> {
    fn at(&self, x: usize, y: usize, (dx, dy): (isize, isize)) -> i32 {
        let (x, y) = ((x as isize + dx) as usize, (y as isize + dy) as usize);
        i32::from(self.samples[y * self.width + x])
    }

    /// Which of the four kinds of pixel is at a place.
    fn kind(x: usize, y: usize, (dx, dy): (isize, isize)) -> usize {
        (((y as isize + dy) & 1) * 2 + ((x as isize + dx) & 1)) as usize
    }

    /// What a pixel should have been, if it is stuck. The caller keeps away
    /// from the edges.
    fn mended(&self, x: usize, y: usize) -> Option<u16> {
        let value = self.at(x, y, (0, 0));
        let mut around = AROUND.map(|to| self.at(x, y, to));
        around.sort_unstable();
        let (lowest, highest) = (around[0], around[7]);
        // 1 and 2.
        let (hot, by) = if value > highest {
            (true, value - highest)
        } else if value < lowest {
            (false, lowest - value)
        } else {
            return None;
        };
        if by <= self.least || 2 * by < OVER_SPREAD * (highest - lowest) {
            return None;
        }
        // 5, for those of its own colour.
        if around[4] as f32 >= self.nearly_full[Self::kind(x, y, (0, 0))] {
            return None;
        }
        // 3. Twenty-five pixels of this colour, and how neighbours among them
        // differ, the stuck one aside.
        let grid = |i: isize, j: isize| self.at(x, y, (2 * i, 2 * j));
        let mut differences = 0;
        for j in -2..=2 {
            for i in -2..2 {
                if j != 0 || (i != -1 && i != 0) {
                    differences += (grid(i, j) - grid(i + 1, j)).abs();
                }
                if j != 0 || (i != -1 && i != 0) {
                    differences += (grid(j, i) - grid(j, i + 1)).abs();
                }
            }
        }
        if (by as f32) < OVER_USUAL * differences as f32 / 36.0 {
            return None;
        }
        // 5.
        let full =
            |to: (isize, isize)| self.at(x, y, to) as f32 >= self.nearly_full[Self::kind(x, y, to)];
        let beside_and_corners = (-1..=1).flat_map(|dy| (-1..=1).map(move |dx| (dx, dy)));
        if hot && beside_and_corners.into_iter().any(|to| to != (0, 0) && full(to)) {
            return None;
        }
        // 4. How far each pixel beside it is above pixels of its own colour
        // that are further from the stuck one.
        let instead = (around[3] + around[4] + 1) / 2;
        let mut spilt = 0.0;
        for (dx, dy) in BESIDE {
            // Along the line away from the pixel, and to both sides of it.
            let (ax, ay) = (dy, dx);
            let further = [
                (3 * dx, 3 * dy),
                (dx + 2 * ax, dy + 2 * ay),
                (dx - 2 * ax, dy - 2 * ay),
                (3 * dx + 2 * ax, 3 * dy + 2 * ay),
                (3 * dx - 2 * ax, 3 * dy - 2 * ay),
                (-dx + 2 * ax, -dy + 2 * ay),
                (-dx - 2 * ax, -dy - 2 * ay),
            ];
            let usual = further.iter().map(|&to| self.at(x, y, to)).sum::<i32>() as f32 / 7.0;
            spilt +=
                (self.at(x, y, (dx, dy)) as f32 - usual) * self.worth[Self::kind(x, y, (dx, dy))];
        }
        let out = (value - instead) as f32 * self.worth[Self::kind(x, y, (0, 0))];
        // Both have the sign of the pixel: above or below what is around.
        if spilt / 4.0 * out.signum() > SPILL * out.abs() {
            return None;
        }
        Some(instead as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 240;
    const HEIGHT: usize = 160;
    const WB: [f32; 3] = [2.0, 1.0, 1.5];

    /// Numbers that look random and are the same every time.
    struct Chance(u64);

    impl Chance {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }

        /// From a bell curve one wide.
        fn bell(&mut self) -> f32 {
            let (a, b) = (self.next().max(1e-7), self.next());
            (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
        }
    }

    /// A sensor's view of a scene of balanced light, with the noise of a
    /// sensor: `grain` at black, growing with the light.
    fn sensor(scene: impl Fn(usize, usize) -> f32, grain: f32) -> Mosaic {
        let cfa = [0, 1, 1, 2];
        let mut chance = Chance(0x2545_f491_4f6c_dd1d);
        let samples: Vec<u16> = (0..WIDTH * HEIGHT)
            .map(|i| {
                let (x, y) = (i % WIDTH, i / WIDTH);
                let colour = cfa[(y & 1) * 2 + (x & 1)] as usize;
                let level = scene(x, y) / WB[colour] * 15000.0;
                let noise = chance.bell() * (grain * grain + level.max(0.0) * 0.5).sqrt();
                (512.0 + level + noise).round().clamp(0.0, 16383.0) as u16
            })
            .collect();
        let (black, white) = ([512.0; 4], [15512.0; 4]);
        let full = crate::full::measure(&samples, WIDTH, black, white);
        Mosaic { samples, cfa, black, white, full }
    }

    fn places(found: &[Stuck]) -> Vec<(u32, u32)> {
        let mut places: Vec<_> = found.iter().map(|s| (s.x, s.y)).collect();
        places.sort_unstable();
        places
    }

    #[test]
    fn noise_alone_has_no_stuck_pixels() {
        for (light, grain) in [(0.0, 3.0), (0.002, 8.0), (0.05, 40.0), (0.4, 5.0), (0.02, 120.0)] {
            let found = find(&sensor(|_, _| light, grain), WIDTH, WB);
            assert!(found.is_empty(), "light {light}, grain {grain}: {found:?}");
        }
    }

    #[test]
    fn bright_and_dark_pixels_on_their_own_are_mended() {
        // In the dark, in the light, on each colour, in noise and without.
        for (light, grain) in [(0.003, 4.0), (0.2, 4.0), (0.01, 40.0)] {
            let mut mosaic = sensor(|x, _| light * (1.0 + x as f32 / WIDTH as f32), grain);
            // Some a little too bright, one full and one that sees nothing.
            let stuck = [(40, 40, 900), (81, 40, 2500), (120, 41, 16000), (161, 81, -16000)];
            let before = mosaic.samples.clone();
            for (x, y, more) in stuck {
                let value = i32::from(mosaic.samples[y * WIDTH + x]) + more;
                mosaic.samples[y * WIDTH + x] = value.clamp(0, 16383) as u16;
            }
            let found = find(&mosaic, WIDTH, WB);
            let seen: Vec<_> = stuck.iter().map(|s| (s.0 as u32, s.1 as u32)).collect();
            assert_eq!(places(&found), seen, "light {light}, grain {grain}");
            assert_eq!(mend(&mut mosaic, WIDTH, WB), seen.len());
            for (x, y, _) in stuck {
                let (was, is) = (before[y * WIDTH + x], mosaic.samples[y * WIDTH + x]);
                let near = 6.0 * (grain * grain + f32::from(was)).sqrt();
                assert!(f32::from(was.abs_diff(is)) < near, "{was} became {is} at {x}, {y}");
            }
        }
    }

    /// A point of light as a lens draws it: most in one pixel, some around.
    fn star(x: usize, y: usize, (sx, sy): (usize, usize), spread: f32) -> f32 {
        let far = ((x as f32 - sx as f32).powi(2) + (y as f32 - sy as f32).powi(2)) / 2.0;
        (-far / (spread * spread)).exp()
    }

    #[test]
    fn stars_and_glints_are_kept() {
        // From a soft lens to the sharpest one, bright and faint, on each colour.
        for spread in [0.45, 0.6, 1.0] {
            for strength in [0.02, 0.2, 2.0] {
                let stars = [(40, 40), (81, 40), (120, 41), (161, 81)];
                let scene = |x: usize, y: usize| {
                    let lit: f32 = stars.iter().map(|&s| star(x, y, s, spread)).sum();
                    0.004 + strength * lit
                };
                let found = find(&sensor(scene, 4.0), WIDTH, WB);
                assert!(found.is_empty(), "spread {spread}, strength {strength}: {found:?}");
            }
        }
    }

    #[test]
    fn fine_lines_edges_and_texture_are_kept() {
        type Scene = fn(usize, usize) -> f32;
        let scenes: [(&str, Scene); 5] = [
            ("lines", |x, y| if x % 37 == 5 || y % 29 == 7 { 0.5 } else { 0.01 }),
            ("slanted", |x, y| if (x + 2 * y) % 41 < 2 { 0.4 } else { 0.02 }),
            ("edges", |x, y| if (x / 20 + y / 20) % 2 == 0 { 0.3 } else { 0.005 }),
            ("dots", |x, y| if x % 16 < 2 && y % 16 < 2 { 0.6 } else { 0.01 }),
            ("weave", |x, y| 0.1 + 0.08 * ((x as f32 * 1.3).sin() * (y as f32 * 1.7).cos())),
        ];
        for (name, scene) in scenes {
            let found = find(&sensor(scene, 4.0), WIDTH, WB);
            assert!(found.is_empty(), "{name}: {found:?}");
        }
    }

    #[test]
    fn a_bright_pixel_beside_a_full_one_is_kept() {
        let mut mosaic = sensor(|x, _| if x < 60 { 3.0 } else { 0.01 }, 4.0);
        mosaic.samples[40 * WIDTH + 61] = 12000;
        mosaic.samples[80 * WIDTH + 100] = 12000;
        assert_eq!(places(&find(&mosaic, WIDTH, WB)), [(100, 80)]);
    }

    #[test]
    fn a_pixel_that_is_not_quite_full_among_full_ones_is_kept() {
        // The sensor is full at less than the file says it can hold.
        let mut mosaic = sensor(|_, _| 3.0, 4.0);
        for sample in &mut mosaic.samples {
            *sample = (*sample).min(13416);
        }
        mosaic.full = crate::full::measure(&mosaic.samples, WIDTH, mosaic.black, mosaic.white);
        assert_eq!(mosaic.full, [13416.0; 4]);
        for (x, y, less) in [(40, 40, 150), (81, 40, 300), (120, 41, 700), (161, 81, 60)] {
            mosaic.samples[y * WIDTH + x] -= less;
        }
        assert_eq!(find(&mosaic, WIDTH, WB), []);
    }

    #[test]
    fn a_tiny_sensor_is_left_alone() {
        let mosaic = Mosaic { samples: vec![600; 12 * 12], ..sensor(|_, _| 0.1, 0.0) };
        assert!(find(&mosaic, 12, WB).is_empty());
    }
}
