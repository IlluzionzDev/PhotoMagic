//! A made-up world to photograph, and merging exposures of it.

use half::f16;

use crate::linear::{Mat3, inverse, project};
use crate::{Ghosts, HdrOptions, Light, Shot, merge_hdr};

/// Patches of many sizes and shades, with soft and hard edges.
pub struct Scene {
    seed: u64,
    bright: f32,
}

fn random(seed: u64, x: i64, y: i64) -> f32 {
    let mut v = seed ^ (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    v = (v ^ (v >> 31)).wrapping_mul(0xBF58_476D_1CE4_E5B9) ^ (y as u64).rotate_left(32);
    v = (v ^ (v >> 29)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((v ^ (v >> 32)) & 0xFFFF_FFFF) as f32 / u32::MAX as f32
}

impl Scene {
    pub fn new(seed: u64, bright: f32) -> Self {
        Self { seed, bright }
    }

    /// Smooth hills between random heights.
    fn hills(&self, layer: u64, x: f64, y: f64, size: f64) -> f32 {
        let (x, y) = (x / size, y / size);
        let (left, top) = (x.floor(), y.floor());
        let smooth = |t: f64| (t * t * (3.0 - 2.0 * t)) as f32;
        let (fx, fy) = (smooth(x - left), smooth(y - top));
        let at = |i: i64, j: i64| random(self.seed + layer, left as i64 + i, top as i64 + j);
        let upper = at(0, 0) * (1.0 - fx) + at(1, 0) * fx;
        let lower = at(0, 1) * (1.0 - fx) + at(1, 1) * fx;
        upper * (1.0 - fy) + lower * fy
    }

    pub fn light(&self, x: f64, y: f64) -> [f32; 3] {
        let large = self.hills(1, x, y, 150.0);
        let middle = self.hills(2, x, y, 28.0);
        let fine = self.hills(3, x, y, 7.0);
        // Tiles with hard edges, softened over a pixel or two.
        let tile = self.hills(4, x, y, 45.0) + 0.2 * middle;
        let edge = ((tile - 0.6) * 25.0).clamp(-1.0, 1.0);
        let stops = 3.0 * large + 1.6 * middle + 0.7 * fine + 0.8 * edge - 3.0;
        let light = self.bright * stops.exp2();
        let shade = 0.8 + 0.4 * self.hills(5, x, y, 60.0);
        [light * shade * 0.6, light, light / shade * 0.7]
    }
}

/// What a sensor makes of a view: brighter or darker, noisy, and full at 1.
pub fn noisy(
    width: usize,
    height: usize,
    bright: f32,
    light: impl Fn(f64, f64) -> [f32; 3],
) -> Light {
    let pixels = (0..width * height)
        .map(|i| {
            let (x, y) = (i % width, i / width);
            let seen = light(x as f64 + 0.5, y as f64 + 0.5);
            let mut most = 0.0f32;
            let rgb = [0, 1, 2].map(|c: usize| {
                let v = seen[c] * bright;
                let chance = random(c as u64 + (bright * 1000.0) as u64, x as i64, y as i64) - 0.5;
                let v = (v + chance * (0.0004 * v + 1e-6).sqrt()).clamp(-0.01, 1.0);
                most = most.max(v);
                v
            });
            let blown = ((most - 0.9) / 0.09).clamp(0.0, 1.0);
            [rgb[0], rgb[1], rgb[2], blown].map(f16::from_f32)
        })
        .collect();
    Light::new(width, height, pixels).unwrap()
}

const SIZE: (usize, usize) = (900, 600);
const TIMES: [f32; 3] = [0.25, 1.0, 4.0];

fn shots() -> Vec<Shot> {
    let shot = |time: f32| Shot {
        // Cameras round their exposure times.
        exposure: Some(f64::from(time) * 1.05),
        gathered: Some(f64::from(time)),
        wb: [1.6, 1.0, 1.4],
        ..Shot::default()
    };
    TIMES.map(shot).to_vec()
}

/// The median and 99th percentile of how far the light is off, in stops.
fn miss(found: &Light, real: impl Fn(f64, f64) -> [f32; 3], skip: usize) -> (f32, f32) {
    let mut off = Vec::new();
    for y in skip..found.height - skip {
        for x in skip..found.width - skip {
            let real = real(x as f64 + 0.5, y as f64 + 0.5);
            let found = found.pixels[y * found.width + x].map(f16::to_f32);
            for c in 0..3 {
                off.push(((found[c] + 0.005) / (real[c] + 0.005)).log2().abs());
            }
        }
    }
    off.sort_by(f32::total_cmp);
    (off[off.len() / 2], off[off.len() * 99 / 100])
}

fn merged(all: &[Light], options: HdrOptions) -> Light {
    let load = |i: usize| Light::new(all[i].width, all[i].height, all[i].pixels.clone());
    let merged = merge_hdr(&shots(), &load, options, &|_| Ok(())).unwrap();
    assert_eq!(merged.reference, 1);
    merged.light
}

#[test]
fn holds_more_light_than_any_exposure() {
    let scene = Scene::new(1, 1.2);
    let all = TIMES.map(|t| noisy(SIZE.0, SIZE.1, t, |x, y| scene.light(x, y)));
    let blown = all[1].pixels.iter().filter(|p| p[3] > f16::ZERO).count();
    assert!(blown > SIZE.0 * SIZE.1 / 20, "nothing is blown out: {blown}");
    let light = merged(&all, HdrOptions { align: false, ghosts: Ghosts::Off });
    let brightest = light.pixels.iter().map(|p| p[1].to_f32()).fold(0.0, f32::max);
    assert!(brightest > 2.5, "{brightest}");
    let (middle, most) = miss(&light, |x, y| scene.light(x, y), 0);
    println!("off by {middle} and {most} stops");
    assert!(middle < 0.015 && most < 0.05, "{middle} {most}");
    // Nothing moved, so looking for movement must not change much.
    let careful = merged(&all, HdrOptions::default());
    let same = light.pixels.iter().zip(&careful.pixels).filter(|(a, b)| a == b).count();
    assert!(same as f32 > 0.97 * light.pixels.len() as f32, "{same}");
    // Less noisy than the middle one alone, where only the longest adds to it.
    let dim = Scene::new(1, 0.05);
    let all = TIMES.map(|t| noisy(SIZE.0, SIZE.1, t, |x, y| dim.light(x, y)));
    let both = merged(&all, HdrOptions { align: false, ghosts: Ghosts::Off });
    let [both, alone] = [&both, &all[1]].map(|l| miss(l, |x, y| dim.light(x, y), 0).0);
    println!("{both} instead of {alone}");
    assert!(both < 0.6 * alone, "{both} instead of {alone}");
}

#[test]
fn lines_up_photos_from_an_unsteady_hand() {
    let scene = Scene::new(2, 0.8);
    // From the middle photo to where each camera pointed.
    let shake: [Mat3; 3] = [
        [[1.0003, 0.006, 5.3], [-0.006, 1.0002, -8.6], [1e-6, -2e-6, 1.0]],
        crate::linear::IDENTITY,
        [[0.9998, -0.004, -11.7], [0.004, 0.9999, 3.2], [-2e-6, 1e-6, 1.0]],
    ];
    let all = [0, 1, 2].map(|i| {
        let back = inverse(&shake[i]).unwrap();
        noisy(SIZE.0, SIZE.1, TIMES[i], |x, y| {
            let [x, y] = project(&back, [x, y]).unwrap();
            scene.light(x, y)
        })
    });
    let light = merged(&all, HdrOptions { align: true, ghosts: Ghosts::Off });
    let (middle, most) = miss(&light, |x, y| scene.light(x, y), 16);
    println!("off by {middle} and {most} stops");
    assert!(middle < 0.015 && most < 0.12, "{middle} {most}");
    let loose = merged(&all, HdrOptions { align: false, ghosts: Ghosts::Off });
    assert!(miss(&loose, |x, y| scene.light(x, y), 16).0 > 5.0 * middle);
}

#[test]
fn what_moved_is_there_once() {
    let scene = Scene::new(4, 0.6);
    // Someone in dark clothes walks through.
    let person = |x: f64, y: f64, at: f64| {
        if (x - at).abs() < 25.0 && (200.0..420.0).contains(&y) {
            [0.02, 0.03, 0.05]
        } else {
            scene.light(x, y)
        }
    };
    let places = [200.0, 400.0, 600.0];
    let all = [0, 1, 2].map(|i| noisy(SIZE.0, SIZE.1, TIMES[i], |x, y| person(x, y, places[i])));
    let real = |x: f64, y: f64| person(x, y, places[1]);
    let light = merged(&all, HdrOptions { align: false, ghosts: Ghosts::Medium });
    let (middle, most) = miss(&light, real, 0);
    println!("off by {middle} and {most} stops");
    assert!(middle < 0.015 && most < 0.15, "{middle} {most}");
    let naive = merged(&all, HdrOptions { align: false, ghosts: Ghosts::Off });
    assert!(miss(&naive, real, 0).1 > 4.0 * most);
}

#[test]
fn photos_have_to_fit_together() {
    let all = [noisy(100, 80, 1.0, |_, _| [0.1; 3]), noisy(100, 81, 1.0, |_, _| [0.1; 3])];
    let load = |i: usize| Light::new(all[i].width, all[i].height, all[i].pixels.clone());
    let merge = |shots: &[Shot]| merge_hdr(shots, &load, HdrOptions::default(), &|_| Ok(()));
    let error = |shots: &[Shot]| merge(shots).err().unwrap().to_string();
    assert!(error(&shots()[..2]).contains("same size"));
    assert!(error(&shots()[..1]).contains("at least two"));
    // Whoever watches can stop it.
    let stop = |_| anyhow::bail!("stopped");
    let stopped = merge_hdr(&vec![Shot::default(); 2], &|_| load(0), HdrOptions::default(), &stop);
    assert_eq!(stopped.err().unwrap().to_string(), "stopped");
}

/// A small photo of numbers that have nothing to do with their neighbours.
fn noise(width: usize, height: usize, seed: u64) -> Light {
    let value = |i: usize, c: i64| f16::from_f32(random(seed, i as i64, c) * 4.0 - 0.5);
    let pixels = (0..width * height).map(|i| [0, 1, 2, 3].map(|c| value(i, c))).collect();
    Light::new(width, height, pixels).unwrap()
}

#[test]
fn light_between_pixels_is_the_same_near_the_edges_and_away_from_them() {
    let light = noise(9, 7, 5);
    // The same reckoned one pixel at a time, as it is at the edges.
    let slowly = |x: f64, y: f64| {
        let (x, y) = (x - 0.5, y - 0.5);
        let (left, top) = (x.floor(), y.floor());
        let weights = |t: f32| {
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
        let mut sum = [0.0f32; 4];
        let mut range = [f32::MAX, f32::MIN];
        for (j, v) in down.into_iter().enumerate() {
            for (i, u) in across.into_iter().enumerate() {
                let texel = light.texel(left + i as isize, top + j as isize);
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
    };
    for i in 0..400 {
        let x = f64::from(random(1, i, 0)) * 11.0 - 1.0;
        let y = f64::from(random(2, i, 0)) * 9.0 - 1.0;
        let (quick, slow) = (light.sample(x, y), slowly(x, y));
        assert_eq!(quick.map(f32::to_bits), slow.map(f32::to_bits), "at {x}, {y}");
    }
}

#[test]
fn a_smaller_photo_is_the_mean_of_its_squares() {
    let light = noise(13, 10, 8);
    for cell in [1, 2, 3, 8] {
        let small = light.shrunk(cell);
        assert_eq!((small.width, small.height), (13usize.div_ceil(cell), 10usize.div_ceil(cell)));
        for (i, got) in small.data.iter().enumerate() {
            let (left, top) = (i % small.width * cell, i / small.width * cell);
            let mut sum = [0.0f32; 4];
            for y in top..(top + cell).min(10) {
                for x in left..(left + cell).min(13) {
                    for c in 0..4 {
                        sum[c] += light.pixels[y * 13 + x][c].to_f32();
                    }
                }
            }
            let count = ((top + cell).min(10) - top) * ((left + cell).min(13) - left);
            assert_eq!(*got, sum.map(|v| v / count as f32), "cell {cell}, place {i}");
        }
    }
}

#[test]
fn photos_are_kept_while_there_is_room_and_loaded_again_otherwise() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let bytes = std::mem::size_of_val(noise(4, 4, 0).pixels.as_slice());
    // Room for two photos and a bit.
    let kept = crate::Kept { room: bytes * 2 + 1, ..Default::default() };
    for photo in 0..4 {
        kept.keep(photo, noise(4, 4, photo as u64));
    }
    let loads = AtomicUsize::new(0);
    let load = |photo: usize| {
        loads.fetch_add(1, Ordering::Relaxed);
        Ok(noise(4, 4, photo as u64))
    };
    for (photo, loaded) in [(0, 0), (1, 0), (2, 1), (3, 2), (0, 3)] {
        let light = kept.load(&load, photo).unwrap();
        assert!(light.pixels == noise(4, 4, photo as u64).pixels, "photo {photo}");
        // Each is kept for one use, and the third and fourth never were.
        assert_eq!(loads.load(Ordering::Relaxed), loaded, "photo {photo}");
    }
    // Those that are not needed any more make room.
    kept.keep(5, noise(4, 4, 5));
    kept.keep(6, noise(4, 4, 6));
    kept.only(&[6]);
    kept.keep(7, noise(4, 4, 7));
    kept.load(&load, 6).unwrap();
    kept.load(&load, 7).unwrap();
    assert_eq!(loads.load(Ordering::Relaxed), 3);
}
