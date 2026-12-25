//! Takes the noise out of RAW photos, before anything else happens to them.
//!
//! The model wants all three colours at every place, in linear Rec. 2020 without
//! white balance, so each piece of the photo is converted for it and converted
//! back afterwards. The result is a mosaic again, just like the one from the
//! sensor, and everything that follows works as usual.

use anyhow::{Context, Result, ensure};
use half::f16;
use pm_raw::{Mosaic, RawPhoto};
use rayon::prelude::*;

use crate::net::{Net, Place, Tensor};
use crate::{Report, Runtime, Skill};

const FILE: &str = "treenet.onnx";
/// The side of the pieces the photo is cut into.
const TILE: usize = 512;
/// How far neighbouring pieces overlap. They fade into each other, as the model
/// judges each piece by all that is in it.
const OVERLAP: usize = 64;
/// The sizes that the model leaves open.
const SIZES: &[(&str, i64)] = &[("batch_size", 1), ("height", TILE as i64), ("width", TILE as i64)];
/// From here to there the original takes over, as the model has never seen light
/// that is brighter than white.
const BRIGHT: [f32; 2] = [0.85, 0.97];
/// The side of the areas over which the model may not change how much light
/// there is. Half of this follows the photo more closely, and is as good by
/// the numbers, but brings back the noise of each area as blotches of colour
/// once there is a lot of it.
const AREA: usize = 32;

type Mat3 = [[f32; 3]; 3];

/// XYZ to linear Rec. 2020, both under D65.
const TO_REC2020: Mat3 = [
    [1.716_663_4, -0.355_673_3, -0.253_368_1],
    [-0.666_673_8, 1.616_455_7, 0.015_768_3],
    [0.017_642_5, -0.042_777, 0.942_243_3],
];

/// The same photo without noise, as samples that can take the place of its own.
pub fn denoise(runtime: &Runtime, raw: &RawPhoto, report: Report<'_>) -> Result<Vec<u16>> {
    let mosaic = raw.mosaic().context("only RAW photos can be denoised")?;
    let (width, height) = (raw.width as usize, raw.height as usize);
    ensure!(width >= 64 && height >= 64, "the photo is too small");
    let job = Job::new(raw, mosaic);
    let iso = raw.info.iso.unwrap_or(800).clamp(50, 65535) as f32 / 6400.0;

    // For drivers that fail in ways that cannot be noticed here.
    let may_use_chip = std::env::var_os("PHOTOMAGIC_NO_CHIP").is_none();
    // Drivers can be wrong. The processor has the last word, which it says with
    // the first piece of the first photo.
    let tried = runtime.chip_is_right(Skill::Denoise, FILE, Place::Chip(SIZES));
    let open = || runtime.open(Skill::Denoise, FILE, Place::Chip(SIZES)).ok();
    let chip = (may_use_chip && tried != Some(false)).then(open).flatten();
    let mut trusted = tried == Some(true) || chip.is_none();
    let mut net = match chip {
        Some(net) => net,
        None => runtime.open(Skill::Denoise, FILE, Place::Processor)?,
    };
    let places: Vec<[usize; 2]> =
        starts(height).flat_map(|top| starts(width).map(move |left| [left, top])).collect();
    let mut sum = vec![[0.0f32; 2]; width * height];
    let mut done = 0;
    // While the model is at work on one piece, the next is cut out and the last
    // is added to the photo.
    std::thread::scope(|scope| -> Result<()> {
        let (to_model, pieces) = std::sync::mpsc::sync_channel(1);
        let (to_sum, answers) = std::sync::mpsc::sync_channel::<([usize; 2], Vec<f32>)>(1);
        let (job, places, sum) = (&job, &places, &mut sum);
        // Both end when nobody listens or speaks to them any more.
        scope.spawn(move || places.iter().all(|at| to_model.send(job.piece(*at)).is_ok()));
        scope.spawn(move || answers.iter().for_each(|(at, answer)| job.add(at, &answer, sum)));
        for (at, input) in places.iter().zip(pieces) {
            report(done as f32 / places.len() as f32)?;
            let again = (!trusted).then(|| input.clone());
            let mut output = run(&net, input, iso);
            if let Some(input) = again {
                let slow = runtime.open(Skill::Denoise, FILE, Place::Processor)?;
                let right = run(&slow, input, iso)?;
                let same = output.as_ref().is_ok_and(|output| alike(output, &right));
                runtime.chip_was_tried(Skill::Denoise, FILE, Place::Chip(SIZES), same);
                if !same {
                    net = slow;
                    output = Ok(right);
                }
                trusted = true;
            }
            to_sum.send((*at, output?)).ok().context("a piece could not be added")?;
            done += 1;
        }
        Ok(())
    })?;
    ensure!(done == places.len(), "not all of the photo was seen to");
    report(1.0)?;
    Ok(job.finish(&sum))
}

fn run(net: &std::sync::Mutex<Net>, input: Vec<f16>, iso: f32) -> Result<Vec<f32>> {
    let side = TILE as i64;
    let inputs = vec![
        ("input", Tensor::half(&[1, 3, side, side], input)),
        ("cond", Tensor::half(&[1, 1], vec![f16::from_f32(iso)])),
    ];
    let mut net = net.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let answer = net.run(inputs, &["output"])?.remove(0);
    ensure!(answer.shape == [1, 3, TILE, TILE], "an answer of another size");
    Ok(answer.values)
}

fn alike(a: &[f32], b: &[f32]) -> bool {
    let off: f32 = a.iter().zip(b).map(|(a, b)| (a - b).abs()).sum();
    // Also false if any of it is not a number.
    off / (a.len() as f32) < 0.002
}

/// Where pieces begin along one side. The last one ends with the photo.
fn starts(length: usize) -> impl Iterator<Item = usize> + Clone {
    let last = length.saturating_sub(TILE).next_multiple_of(2);
    (0..last).step_by(TILE - OVERLAP).chain([last])
}

struct Job<'a> {
    mosaic: &'a Mosaic,
    width: usize,
    height: usize,
    /// The camera's colours to those of the model, and back.
    there: Mat3,
    back: Mat3,
    /// How much of a place comes from a piece, by the distance from its edge.
    fade: Vec<f32>,
}

impl<'a> Job<'a> {
    fn new(raw: &RawPhoto, mosaic: &'a Mosaic) -> Self {
        let there = mul(&TO_REC2020, &invert(&raw.xyz_to_cam));
        let fade = |i: usize| {
            let from_edge = i.min(TILE - 1 - i) as f32 + 0.5;
            (from_edge / OVERLAP as f32).min(1.0)
        };
        Self {
            mosaic,
            width: raw.width as usize,
            height: raw.height as usize,
            there,
            back: invert(&there),
            fade: (0..TILE).map(fade).collect(),
        }
    }

    /// A sample from 0 (black) to 1 (the sensor is full). Beyond the edges, the
    /// photo is mirrored, which leaves the pattern of colours as it is.
    fn sample(&self, x: isize, y: isize) -> f32 {
        let (x, y) = (mirrored(x, self.width), mirrored(y, self.height));
        let at = (y % 2) * 2 + x % 2;
        let Mosaic { samples, black, white, .. } = self.mosaic;
        (f32::from(samples[y * self.width + x]) - black[at]) / (white[at] - black[at]).max(1.0)
    }

    /// The colours of a 2×2 cell as the model knows them, at the same places.
    fn cell(&self, x: isize, y: isize) -> [f32; 4] {
        let s = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(dx, dy)| self.sample(x + dx, y + dy));
        let cfa = self.mosaic.cfa;
        let mean = |colour: u32| {
            let all = || (0..4).filter(|i| cfa[*i] == colour);
            all().map(|i| s[i]).sum::<f32>() / all().count().max(1) as f32
        };
        let (red, green, blue) = (mean(0), mean(1), mean(2));
        std::array::from_fn(|i| {
            let row = self.there[cfa[i] as usize % 3];
            // Each green place keeps a green of its own.
            let green = if cfa[i] == 1 { s[i] } else { green };
            row[0] * red + row[1] * green + row[2] * blue
        })
    }

    /// One piece of the photo in the model's colours, one colour after the other.
    fn piece(&self, [left, top]: [usize; 2]) -> Vec<f16> {
        // The demosaicing looks two pixels further.
        const MORE: usize = 2;
        let side = TILE + 2 * MORE;
        let cells: Vec<[f32; 4]> = (0..side * side / 4)
            .into_par_iter()
            .map(|i| {
                let (x, y) = (i % (side / 2) * 2, i / (side / 2) * 2);
                self.cell((left + x) as isize - MORE as isize, (top + y) as isize - MORE as isize)
            })
            .collect();
        let value = |x: usize, y: usize| cells[y / 2 * (side / 2) + x / 2][y % 2 * 2 + x % 2];
        let mut out = vec![f16::ZERO; 3 * TILE * TILE];
        let (red, rest) = out.split_at_mut(TILE * TILE);
        let (green, blue) = rest.split_at_mut(TILE * TILE);
        let rows = red.par_chunks_mut(TILE).zip(green.par_chunks_mut(TILE));
        rows.zip(blue.par_chunks_mut(TILE)).enumerate().for_each(|(y, ((red, green), blue))| {
            for x in 0..TILE {
                let near = |dx: usize, dy: usize| value(x + dx, y + dy);
                let rgb = demosaic(&near, self.mosaic.cfa, x % 2, y % 2);
                let [r, g, b] = rgb.map(|v| f16::from_f32(v.clamp(0.0, 1.0)));
                (red[x], green[x], blue[x]) = (r, g, b);
            }
        });
        out
    }

    /// Adds what the model made of a piece to the photo.
    fn add(&self, [left, top]: [usize; 2], piece: &[f32], sum: &mut [[f32; 2]]) {
        let area = TILE * TILE;
        let rows = sum.par_chunks_mut(self.width).skip(top).take(TILE);
        rows.enumerate().for_each(|(y, row)| {
            for (x, to) in row[left..].iter_mut().take(TILE).enumerate() {
                let i = y * TILE + x;
                let rgb = [piece[i], piece[area + i], piece[2 * area + i]];
                let colour = self.mosaic.cfa[(y % 2) * 2 + x % 2] as usize % 3;
                let row = self.back[colour];
                let value: f32 = (0..3).map(|c| row[c] * rgb[c]).sum();
                let weight = self.fade[x] * self.fade[y];
                to[0] += value * weight;
                to[1] += weight;
            }
        });
    }

    fn finish(&self, sum: &[[f32; 2]]) -> Vec<u16> {
        let Mosaic { samples, black, white, .. } = self.mosaic;
        let place = |i: usize| {
            let (x, y) = (i % self.width, i / self.width);
            let at = (y % 2) * 2 + x % 2;
            let clean = sum[i][0] / sum[i][1].max(1e-9);
            // The brightest colour of the cell counts, also after the conversion.
            let (x, y) = ((x & !1) as isize, (y & !1) as isize);
            let own = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(dx, dy)| self.sample(x + dx, y + dy));
            let most = own.into_iter().chain(self.cell(x, y)).fold(0.0, f32::max);
            let keep = ((most - BRIGHT[0]) / (BRIGHT[1] - BRIGHT[0])).clamp(0.0, 1.0);
            let own = f32::from(samples[i]);
            let clean = clean * (white[at] - black[at]) + black[at];
            clean + (own - clean) * keep
        };
        let mut clean: Vec<f32> = (0..samples.len()).into_par_iter().map(place).collect();
        keep_levels(&mut clean, samples, self.width);
        clean.into_par_iter().map(|v| v.round().clamp(0.0, 65535.0) as u16).collect()
    }
}

/// Gives every area of the photo the light it had before the noise went.
///
/// Noise differs from one pixel to the next, and that is all a model has to
/// take away. What it changes over a whole area is its own doing: it has never
/// seen the half of the noise that lies below black, so the darkest parts come
/// out lighter, by a different amount in each colour, and the two greens of the
/// sensor drift apart. So what was taken away is averaged over areas, for each
/// of the four places of the mosaic's pattern, and added back.
fn keep_levels(clean: &mut [f32], own: &[u16], width: usize) {
    let height = own.len() / width;
    let (across, down) = (width.div_ceil(AREA), height.div_ceil(AREA));
    let mut taken = vec![[0.0f32; 4]; across * down];
    let rows = clean.par_chunks(width * AREA).zip(own.par_chunks(width * AREA));
    taken.par_chunks_mut(across).zip(rows).for_each(|(taken, (clean, own))| {
        let mut count = vec![[0.0f32; 4]; across];
        for (y, (clean, own)) in clean.chunks(width).zip(own.chunks(width)).enumerate() {
            for (x, (clean, own)) in clean.iter().zip(own).enumerate() {
                let kind = (y % 2) * 2 + x % 2;
                taken[x / AREA][kind] += f32::from(*own) - clean;
                count[x / AREA][kind] += 1.0;
            }
        }
        for (taken, count) in taken.iter_mut().zip(count) {
            (0..4).for_each(|kind| taken[kind] /= count[kind].max(1.0));
        }
    });
    // Over a few areas, or the noise of each would come back as blotches.
    for _ in 0..3 {
        taken = smoothed(&taken, across, down);
    }
    // Where a pixel lies between the middles of the areas around it.
    let between = |at: usize, areas: usize| {
        let place = ((at as f32 + 0.5) / AREA as f32 - 0.5).clamp(0.0, (areas - 1) as f32);
        (place as usize, (place as usize + 1).min(areas - 1), place.fract())
    };
    clean.par_chunks_mut(width).enumerate().for_each(|(y, row)| {
        let (above, below, down_by) = between(y, down);
        for (x, value) in row.iter_mut().enumerate() {
            let (left, right, along) = between(x, across);
            let kind = (y % 2) * 2 + x % 2;
            let at = |x: usize, y: usize| taken[y * across + x][kind];
            let upper = at(left, above) + (at(right, above) - at(left, above)) * along;
            let lower = at(left, below) + (at(right, below) - at(left, below)) * along;
            *value += upper + (lower - upper) * down_by;
        }
    });
}

/// Each area with a quarter of its neighbours on either side, both ways.
fn smoothed(areas: &[[f32; 4]], across: usize, down: usize) -> Vec<[f32; 4]> {
    let mixed = |a: [f32; 4], b: [f32; 4], c: [f32; 4]| -> [f32; 4] {
        std::array::from_fn(|k| 0.25 * a[k] + 0.5 * b[k] + 0.25 * c[k])
    };
    let sideways: Vec<[f32; 4]> = (0..areas.len())
        .map(|i| {
            let (x, row) = (i % across, i - i % across);
            mixed(areas[row + x.saturating_sub(1)], areas[i], areas[row + (x + 1).min(across - 1)])
        })
        .collect();
    (0..areas.len())
        .map(|i| {
            let (x, y) = (i % across, i / across);
            let at = |y: usize| sideways[y * across + x];
            mixed(at(y.saturating_sub(1)), at(y), at((y + 1).min(down - 1)))
        })
        .collect()
}

fn mirrored(at: isize, length: usize) -> usize {
    let last = length as isize - 1;
    let at = if at < 0 { -at } else { at };
    (if at > last { 2 * last - at } else { at }).clamp(0, last) as usize
}

/// All three colours at one place, from those around it (Malvar, He and Cutler,
/// 2004). `near` starts two pixels to the left and above.
fn demosaic(near: &impl Fn(usize, usize) -> f32, cfa: [u32; 4], x: usize, y: usize) -> [f32; 3] {
    let own = near(2, 2);
    let across = near(1, 2) + near(3, 2);
    let down = near(2, 1) + near(2, 3);
    let far_across = near(0, 2) + near(4, 2);
    let far_down = near(2, 0) + near(2, 4);
    let corners = near(1, 1) + near(3, 1) + near(1, 3) + near(3, 3);
    let here = cfa[y * 2 + x];
    let mut rgb = [0.0; 3];
    if here == 1 {
        let beside = cfa[y * 2 + 1 - x] as usize % 3;
        let above = cfa[(1 - y) * 2 + x] as usize % 3;
        rgb[1] = own;
        let line = |near: f32, far: f32, other: f32| {
            (5.0 * own + 4.0 * near - corners - far + 0.5 * other) / 8.0
        };
        rgb[beside] = line(across, far_across, far_down);
        rgb[above] = line(down, far_down, far_across);
    } else {
        let (here, other) = (here as usize % 3, 2 - here as usize % 3);
        let far = far_across + far_down;
        rgb[here] = own;
        rgb[1] = (4.0 * own + 2.0 * (across + down) - far) / 8.0;
        rgb[other] = (6.0 * own + 2.0 * corners - 1.5 * far) / 8.0;
    }
    rgb
}

fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

fn invert(m: &Mat3) -> Mat3 {
    let cofactor = |r: usize, c: usize| {
        let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
        let (c1, c2) = ((c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let det: f32 = (0..3).map(|c| m[0][c] * cofactor(0, c)).sum();
    std::array::from_fn(|r| std::array::from_fn(|c| cofactor(c, r) / det))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_cover_the_whole_photo() {
        for length in [64, 512, 514, 1000, 4000, 6000] {
            let starts: Vec<usize> = starts(length).collect();
            assert_eq!(starts[0], 0);
            assert!(starts.iter().all(|s| s % 2 == 0));
            assert!(starts.windows(2).all(|w| w[0] < w[1] && w[1] <= w[0] + TILE - OVERLAP + 1));
            assert!(starts.last().unwrap() + TILE >= length, "{length}");
        }
    }

    #[test]
    fn an_even_colour_stays_what_it_is() {
        for cfa in [[0, 1, 1, 2], [2, 1, 1, 0], [1, 0, 2, 1], [1, 2, 0, 1]] {
            let colour = [0.2, 0.5, 0.3];
            for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let near =
                    |dx: usize, dy: usize| colour[cfa[((y + dy) % 2) * 2 + (x + dx) % 2] as usize];
                let rgb = demosaic(&near, cfa, x, y);
                assert!((0..3).all(|c| (rgb[c] - colour[c]).abs() < 1e-6), "{cfa:?} {rgb:?}");
            }
        }
    }

    #[test]
    fn what_a_model_changes_over_an_area_is_put_back() {
        let (width, height) = (800, 416);
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut noise = move || {
            // The sum of four dice is close enough to how noise is spread.
            let mut sum = 0.0;
            for _ in 0..4 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                sum += (seed >> 40) as f32 / (1u64 << 24) as f32 - 0.5;
            }
            sum * 40.0
        };
        // Dark on the left and light on the right, with an edge between them.
        let scene = |x: usize| if x < 400 { 2060.0 } else { 6000.0 + x as f32 };
        let own: Vec<u16> =
            (0..width * height).map(|i| (scene(i % width) + noise()) as u16).collect();
        // A model that takes all the noise away, but makes the dark part
        // lighter, and each place of the pattern a little different.
        let wrong = |x: usize, y: usize| {
            let lift = if x < 400 { 9.0 } else { 0.0 };
            lift + [4.0, 12.0, -10.0, 3.0][(y % 2) * 2 + x % 2]
        };
        let model: Vec<f32> =
            (0..width * height).map(|i| scene(i % width) + wrong(i % width, i / width)).collect();
        let mut clean = model.clone();
        keep_levels(&mut clean, &own, width);
        let (mut worst, mut rough, mut count) = ([0.0f32; 2], 0.0, 0.0);
        for y in 0..height {
            // The areas beside the edge share what is on either side of it.
            for x in (0..width).filter(|x| x.abs_diff(400) > 3 * AREA) {
                let i = y * width + x;
                let off = clean[i] - scene(x);
                worst[0] = worst[0].max(off.abs());
                worst[1] = worst[1].max((model[i] - scene(x)).abs());
                rough += off * off;
                count += 1.0;
            }
        }
        let rough = (rough / count).sqrt();
        // Off by up to 21 before, and the noise of 23 stays away.
        assert!(worst[1] > 20.0 && worst[0] < 3.0 && rough < 0.9, "{worst:?} {rough}");
        // Next to the edge it is no worse than it was.
        let beside = (0..height).map(|y| (clean[y * width + 390] - scene(390)).abs());
        assert!(beside.fold(0.0, f32::max) < 22.0);
    }

    /// A model that changes nothing would give back the same photo.
    #[test]
    fn colours_survive_the_way_there_and_back() {
        let raw = RawPhoto {
            width: 700,
            height: 600,
            pixels: pm_raw::Pixels::Mosaic(Mosaic {
                samples: (0..700 * 600)
                    .map(|i| [3000, 6000, 6000, 4000][(i / 700) % 2 * 2 + i % 700 % 2])
                    .collect(),
                cfa: [0, 1, 1, 2],
                black: [512.0; 4],
                white: [16383.0; 4],
                full: [16383.0; 4],
            }),
            wb: [2.0, 1.0, 1.5],
            xyz_to_cam: [[0.8, -0.2, -0.05], [-0.4, 1.2, 0.2], [-0.08, 0.24, 0.7]],
            quarter_turns: 0,
            reduced: 1.0,
            info: Default::default(),
        };
        let mosaic = raw.mosaic().unwrap();
        let job = Job::new(&raw, mosaic);
        let mut sum = vec![[0.0; 2]; 700 * 600];
        for top in starts(600) {
            for left in starts(700) {
                let piece: Vec<f32> = job.piece([left, top]).iter().map(|v| v.to_f32()).collect();
                job.add([left, top], &piece, &mut sum);
            }
        }
        let clean = job.finish(&sum);
        let off = clean.iter().zip(&mosaic.samples).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(off <= 12, "{off}");
    }

    /// Adds noise to a clean photo and measures how much of it is gone after. Run
    /// by hand, with PHOTOMAGIC_MODELS, PHOTOMAGIC_PHOTO (at a low ISO) and
    /// PHOTOMAGIC_OUT set.
    #[test]
    #[ignore = "needs a photo and the model"]
    fn noise_goes_and_detail_stays() {
        let folder = |name| std::path::PathBuf::from(std::env::var(name).unwrap());
        let runtime = Runtime::new(crate::Models::new(folder("PHOTOMAGIC_MODELS")));
        let file = pm_raw::PhotoFile::open(&folder("PHOTOMAGIC_PHOTO")).unwrap();
        let mut raw = file.decode().unwrap();
        // A piece from the middle is enough.
        let (width, height) = (1472usize, 960usize);
        let (left, top) =
            ((raw.width as usize - width) / 4 * 2, (raw.height as usize - height) / 4 * 2);
        let whole = raw.mosaic().unwrap().clone();
        let truth: Vec<u16> = (0..height)
            .flat_map(|y| {
                let from = (top + y) * raw.width as usize + left;
                whole.samples[from..from + width].to_vec()
            })
            .collect();
        (raw.width, raw.height) = (width as u32, height as u32);
        let level = |i: usize| {
            let at = (i / width % 2) * 2 + i % width % 2;
            (whole.black[at], whole.white[at] - whole.black[at])
        };
        let shown = |samples: &[u16], i: usize| {
            let (black, range) = level(i);
            ((f32::from(samples[i]) - black) / range).clamp(0.0, 1.0).powf(1.0 / 2.2)
        };
        let quality = |samples: &[u16]| {
            let off = |i| f64::from(shown(samples, i) - shown(&truth, i)).powi(2);
            let mean = (0..truth.len()).map(off).sum::<f64>() / truth.len() as f64;
            -10.0 * mean.log10()
        };
        for iso in [800u32, 3200, 12800, 25600] {
            let mut state = 88_172_645_463_325_252u64;
            let mut even = || {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 11) as f64 / (1u64 << 53) as f64
            };
            let gain = f64::from(iso) / 100.0;
            let noisy: Vec<u16> = (0..truth.len())
                .map(|i| {
                    let (black, range) = level(i);
                    let light = f64::from((f32::from(truth[i]) - black) / range).max(0.0);
                    // Light comes in portions, and reading the sensor adds some more.
                    let spread = (light * 4e-5 * gain + (1.2e-4 * gain).powi(2)).sqrt();
                    let bell = (-2.0 * even().max(1e-12).ln()).sqrt()
                        * (std::f64::consts::TAU * even()).cos();
                    let value = (light + spread * bell) as f32 * range + black;
                    value.round().clamp(0.0, 16383.0) as u16
                })
                .collect();
            raw.info.iso = Some(iso);
            raw.pixels = pm_raw::Pixels::Mosaic(Mosaic { samples: noisy.clone(), ..whole.clone() });
            let start = std::time::Instant::now();
            let clean = denoise(&runtime, &raw, &|_| Ok(())).unwrap();
            println!(
                "ISO {iso}: {:.1} dB with noise, {:.1} dB without, in {:.1} s",
                quality(&noisy),
                quality(&clean),
                start.elapsed().as_secs_f32()
            );
            // Truth, noise and result next to each other.
            let mut out = format!("P6 {} {} 255\n", 3 * 480, 480).into_bytes();
            for y in 240..720 {
                for samples in [&truth, &noisy, &clean] {
                    for x in 496..976 {
                        let near = |dx: usize, dy: usize| {
                            let i = (y + dy - 2) * width + x + dx - 2;
                            let (black, range) = level(i);
                            (f32::from(samples[i]) - black) / range
                        };
                        let rgb = demosaic(&near, whole.cfa, x % 2, y % 2);
                        out.extend((0..3).map(|c| {
                            ((rgb[c] * raw.wb[c]).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8
                        }));
                    }
                }
            }
            std::fs::write(folder("PHOTOMAGIC_OUT").join(format!("iso-{iso}.ppm")), out).unwrap();
            assert!(quality(&clean) > quality(&noisy) + 3.0);
        }
    }
}
