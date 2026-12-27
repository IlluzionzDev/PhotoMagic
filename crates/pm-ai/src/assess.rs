//! Judges photos to help with choosing between them: whether the subject is
//! sharp, whether eyes are open, and how much two photos look alike.

use anyhow::{Result, anyhow, ensure};
use fast_image_resize as resize;
use pm_raw::Large;
use rayon::prelude::*;
use resize::{PixelType, images::Image};

use crate::net::{Runtime, Tensor};
use crate::picture::{Area, fitted};
use crate::{Report, Skill};

/// Goes up whenever photos are judged differently from here on.
pub const ASSESSMENT: u8 = 1;

/// Sharpness is judged at this size, as on a large print or a 6K screen. What
/// only shows beyond that is no reason to throw a photo away.
const LONG_SIDE: usize = 3072;
/// Less than this says nothing about how sharp the photo itself is.
const TOO_SMALL: usize = 2200;
/// The long side of the picture that faces are looked for in.
const FACES: usize = 1280;
/// Sharpness is measured in squares of this many pixels.
const TILE: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub struct Assessment {
    /// How sharp the subject is, from 0 to 100. Not known for photos that hold
    /// nothing but a small preview, or nothing with any detail.
    pub sharp: Option<u8>,
    /// The people the photo is about, the largest first.
    pub faces: Vec<Face>,
    /// What it looks like in a few numbers. See [`likeness`].
    pub look: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    /// In fractions of the upright photo: left, top, right and bottom.
    pub area: Area,
    /// Not known if they are too small, or turned away.
    pub eyes_open: Option<bool>,
    pub sharp: Option<u8>,
}

impl Assessment {
    /// How many of them have their eyes closed.
    pub fn closed(&self) -> usize {
        self.faces.iter().filter(|f| f.eyes_open == Some(false)).count()
    }
}

/// An upright picture in ordinary sRGB, with four numbers for each pixel.
struct Seen {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Seen {
    fn new(picture: &Large, quarter_turns: u32) -> Result<Self> {
        let from = (picture.width as usize, picture.height as usize);
        let to = fitted(from, LONG_SIDE);
        let failed = |e: &dyn std::fmt::Display| anyhow!("the picture could not be resized: {e}");
        let (w, h) = (picture.width, picture.height);
        let source = resize::images::ImageRef::new(w, h, &picture.rgb, PixelType::U8x3);
        let source = source.map_err(|e| failed(&e))?;
        let mut target = Image::new(to.0 as u32, to.1 as u32, PixelType::U8x3);
        let options = resize::ResizeOptions::new()
            .resize_alg(resize::ResizeAlg::Convolution(resize::FilterType::Bilinear));
        resize::Resizer::new().resize(&source, &mut target, &options).map_err(|e| failed(&e))?;
        // The fourth number for each pixel only now, where there are far fewer.
        let mut pixels = vec![255; to.0 * to.1 * 4];
        let both = pixels.par_chunks_exact_mut(4).zip(target.buffer().par_chunks_exact(3));
        both.for_each(|(to, from)| to[..3].copy_from_slice(from));
        Ok(Self { width: to.0, height: to.1, pixels }.turned(quarter_turns))
    }

    /// Part of it in another size: left, top, width and height in pixels.
    fn cut(&self, area: [f64; 4], to: (usize, usize)) -> Result<Self> {
        self.cut_from(&self.pixels, area, to)
    }

    fn cut_from(
        &self,
        pixels: &[u8],
        [x, y, width, height]: [f64; 4],
        to: (usize, usize),
    ) -> Result<Self> {
        let failed = |e: &dyn std::fmt::Display| anyhow!("the picture could not be resized: {e}");
        let (w, h) = (self.width as u32, self.height as u32);
        let source = resize::images::ImageRef::new(w, h, pixels, PixelType::U8x4);
        let source = source.map_err(|e| failed(&e))?;
        let mut target = Image::new(to.0 as u32, to.1 as u32, PixelType::U8x4);
        let options = resize::ResizeOptions::new()
            .resize_alg(resize::ResizeAlg::Convolution(resize::FilterType::Bilinear))
            .crop(x, y, width, height)
            .use_alpha(false);
        resize::Resizer::new().resize(&source, &mut target, &options).map_err(|e| failed(&e))?;
        Ok(Self { width: to.0, height: to.1, pixels: target.into_vec() })
    }

    fn turned(self, quarter_turns: u32) -> Self {
        let (w, h) = (self.width, self.height);
        let turns = quarter_turns % 4;
        if turns == 0 {
            return self;
        }
        let (width, height) = if turns == 2 { (w, h) } else { (h, w) };
        let from = self.pixels.as_chunks::<4>().0;
        let mut pixels = Vec::with_capacity(self.pixels.len());
        for y in 0..height {
            for x in 0..width {
                let at = match turns {
                    1 => (h - 1 - x) * w + y,
                    2 => (h - 1 - y) * w + w - 1 - x,
                    _ => x * w + w - 1 - y,
                };
                pixels.extend_from_slice(&from[at]);
            }
        }
        Self { width, height, pixels }
    }

    /// A rectangle around a point that may lie at any angle, from 0 to 1 with the
    /// colours one after the other. `across` is the direction of its rows.
    fn patch(
        &self,
        middle: [f32; 2],
        across: [f32; 2],
        size: (f32, f32),
        to: (usize, usize),
    ) -> Vec<f32> {
        // Several points for each pixel, if it is made smaller.
        let many = (size.0 / to.0 as f32).ceil().max(1.0) as usize;
        let (columns, rows) = (to.0 * many, to.1 * many);
        let mut patch = vec![0.0; 3 * to.0 * to.1];
        for y in 0..rows {
            let v = ((y as f32 + 0.5) / rows as f32 - 0.5) * size.1;
            for x in 0..columns {
                let u = ((x as f32 + 0.5) / columns as f32 - 0.5) * size.0;
                let place = |at: f32, side: usize| at.clamp(0.0, side as f32 - 1.0) as usize;
                let px = place(middle[0] + u * across[0] - v * across[1], self.width);
                let py = place(middle[1] + u * across[1] + v * across[0], self.height);
                let at = y / many * to.0 + x / many;
                for c in 0..3 {
                    patch[c * to.0 * to.1 + at] +=
                        f32::from(self.pixels[(py * self.width + px) * 4 + c]);
                }
            }
        }
        let all = 255.0 * (many * many) as f32;
        patch.iter_mut().for_each(|v| *v /= all);
        patch
    }

    /// Brightness from 0 to 1.
    fn light(&self) -> Vec<f32> {
        let weigh = |p: &[u8; 4]| {
            (0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2])) / 255.0
        };
        self.pixels.as_chunks::<4>().0.iter().map(weigh).collect()
    }
}

/// Judges one photo by the largest picture that the camera has put into it.
/// `long_side` is that of the photo itself.
pub fn assess(
    runtime: &Runtime,
    picture: &Large,
    quarter_turns: u32,
    long_side: u32,
    report: Report<'_>,
) -> Result<Assessment> {
    let is_large = picture.width.max(picture.height) as usize >= TOO_SMALL
        || picture.width.max(picture.height) * 10 >= long_side * 9;
    let seen = Seen::new(picture, quarter_turns)?;
    report(0.3)?;
    let detail = is_large.then(|| Detail::new(&seen.light(), seen.width, seen.height));
    report(0.5)?;
    let faces = faces(runtime, &seen, detail.as_ref())?;
    let whole = detail.as_ref().and_then(|d| d.sharpness([0.0, 0.0, 1.0, 1.0], 0.9));
    // Who the photo is about counts more than what is behind them.
    let sharp = faces.iter().filter_map(|f| f.sharp).max().or(whole);
    Ok(Assessment { sharp, faces, look: look(&seen)? })
}

/// How much detail there is in each tile, from fine to coarse, across and up and
/// down on its own: a shaken photo is sharp in one of the two.
struct Detail {
    columns: usize,
    rows: usize,
    /// By size and then by direction.
    levels: [[Level; 2]; 3],
}

struct Level {
    tiles: Vec<f32>,
    /// What is there even where there is nothing.
    noise: f32,
}

/// The mean squared bend of the brightness in each tile, across and down.
fn bends(light: &[f32], width: usize, height: usize, tile: usize) -> [Vec<f32>; 2] {
    let (columns, rows) = (width / tile, height / tile);
    let mut sums = [vec![0.0f32; columns * rows], vec![0.0f32; columns * rows]];
    for y in 1..(rows * tile).min(height - 1) {
        let row = |y: usize| &light[y * width..(y + 1) * width];
        let (above, here, below) = (row(y - 1), row(y), row(y + 1));
        for column in 0..columns {
            let xs = (column * tile).max(1)..((column + 1) * tile).min(width - 1);
            let (mut across, mut down) = (0.0, 0.0);
            for x in xs {
                let twice = 2.0 * here[x];
                across += (here[x - 1] + here[x + 1] - twice).powi(2);
                down += (above[x] + below[x] - twice).powi(2);
            }
            let at = y / tile * columns + column;
            sums[0][at] += across;
            sums[1][at] += down;
        }
    }
    let area = (tile * tile) as f32;
    sums.map(|sum| sum.into_iter().map(|v| v / area).collect())
}

fn halved(light: &[f32], width: usize, height: usize) -> (Vec<f32>, usize, usize) {
    let (w, h) = (width / 2, height / 2);
    let at = |x: usize, y: usize| light[y * width + x];
    let four = |x: usize, y: usize| at(x, y) + at(x + 1, y) + at(x, y + 1) + at(x + 1, y + 1);
    let small = (0..w * h).map(|i| four(i % w * 2, i / w * 2) / 4.0).collect();
    (small, w, h)
}

fn part(mut values: Vec<f32>, share: f32) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let at = ((values.len() - 1) as f32 * share) as usize;
    *values.select_nth_unstable_by(at, f32::total_cmp).1
}

impl Detail {
    fn new(light: &[f32], width: usize, height: usize) -> Self {
        let (half, half_width, half_height) = halved(light, width, height);
        let (quarter, quarter_width, quarter_height) = halved(&half, half_width, half_height);
        let level = |tiles: Vec<f32>| {
            // Nearly every photo has some smooth places, which show the noise.
            let noise = part(tiles.clone(), 0.05).min(0.008f32.powi(2));
            Level { tiles, noise }
        };
        let levels = [
            bends(light, width, height, TILE),
            bends(&half, half_width, half_height, TILE / 2),
            bends(&quarter, quarter_width, quarter_height, TILE / 4),
        ];
        let levels = levels.map(|both| both.map(level));
        Self { columns: width / TILE, rows: height / TILE, levels }
    }

    /// From 0 to 100, going by the sharpest places in an area. `share` is that of
    /// the tiles with detail which may be less sharp than the answer.
    fn sharpness(&self, area: Area, share: f32) -> Option<u8> {
        const FAINT: f32 = 0.018;
        let span = |from: f32, to: f32, count: usize| {
            let first = (from * count as f32).floor().max(0.0) as usize;
            first..((to * count as f32).ceil() as usize).min(count)
        };
        let (xs, ys) = (span(area[0], area[2], self.columns), span(area[1], area[3], self.rows));
        let tiles = xs.len() * ys.len();
        let either = [0, 1].map(|way| {
            let [fine, middle, coarse] = [0, 1, 2].map(|i| &self.levels[i][way]);
            let mut found = Vec::new();
            for y in ys.clone() {
                for at in xs.clone().map(|x| y * self.columns + x) {
                    let of = |level: &Level| (level.tiles[at] - level.noise).max(0.0);
                    if of(coarse) > FAINT.powi(2).max(coarse.noise * 3.0) {
                        // Of an edge as sharp as can be, each finer level has half as
                        // much, and of something entirely soft a sixteenth.
                        let score = |fine: f32, coarse: f32| {
                            let ratio = fine / coarse.max(1e-9);
                            ((ratio.max(1e-3) * 16.0).log2() / 3.0).clamp(0.0, 1.0)
                        };
                        let first = score(of(middle), of(coarse));
                        // Fine detail without any coarser is noise.
                        let second = score(of(fine), of(middle)).min(first);
                        found.push((first + second) / 2.0);
                    }
                }
            }
            (found.len() * 400 > tiles.max(1000)).then(|| part(found, share))
        });
        let least = either.into_iter().flatten().min_by(f32::total_cmp)?;
        Some((least * 100.0).round() as u8)
    }
}

struct Found {
    score: f32,
    /// Left, top, right and bottom, and the eyes and the nose, in pixels.
    area: [f32; 4],
    eyes: [[f32; 2]; 2],
    nose: [f32; 2],
}

/// The people a photo is about, and not those who happen to be in the background.
fn faces(runtime: &Runtime, seen: &Seen, detail: Option<&Detail>) -> Result<Vec<Face>> {
    const STEP: usize = 32;
    let (width, height) = fitted((seen.width, seen.height), FACES);
    let small = seen.cut([0.0, 0.0, seen.width as f64, seen.height as f64], (width, height))?;
    let (w, h) = (width.next_multiple_of(STEP), height.next_multiple_of(STEP));
    // Blue comes first, from 0 to 255.
    let mut input = vec![0.0f32; 3 * w * h];
    for (i, p) in small.pixels.as_chunks::<4>().0.iter().enumerate() {
        let at = i / width * w + i % width;
        for c in 0..3 {
            input[c * w * h + at] = f32::from(p[2 - c]);
        }
    }
    let input = Tensor::float(&[1, 3, h as i64, w as i64], input);
    let wanted = [
        "cls_8", "cls_16", "cls_32", "obj_8", "obj_16", "obj_32", "bbox_8", "bbox_16", "bbox_32",
        "kps_8", "kps_16", "kps_32",
    ];
    // Photos come by the hundred, and nearly all of them in one of two shapes.
    const WIDE: &[(&str, i64)] = &[("height", 864), ("width", FACES as i64)];
    const TALL: &[(&str, i64)] = &[("height", FACES as i64), ("width", 864)];
    let inputs = vec![("input", input)];
    let shape = [WIDE, TALL].into_iter().find(|s| (s[0].1, s[1].1) == (h as i64, w as i64));
    let answers = match shape {
        Some(sizes) => runtime.run_on_chip(Skill::Cull, "faces.onnx", sizes, inputs, &wanted)?,
        None => runtime.run(Skill::Cull, "faces.onnx", inputs, &wanted)?,
    };
    let mut found = Vec::new();
    for (i, stride) in [8usize, 16, 32].into_iter().enumerate() {
        let [kinds, things, boxes, points] = [0, 3, 6, 9].map(|k| &answers[k + i].values);
        let columns = w / stride;
        let count = columns * (h / stride);
        ensure!(
            kinds.len() == count && things.len() == count && points.len() == count * 10,
            "an answer of another size"
        );
        for at in 0..count {
            let score = (kinds[at].clamp(0.0, 1.0) * things[at].clamp(0.0, 1.0)).sqrt();
            if score < 0.7 {
                continue;
            }
            let (corner, s) = ([(at % columns) as f32, (at / columns) as f32], stride as f32);
            let place = |v: &[f32]| [(corner[0] + v[0]) * s, (corner[1] + v[1]) * s];
            let [x, y] = place(&boxes[at * 4..]);
            let [half_w, half_h] = [2, 3].map(|k| boxes[at * 4 + k].exp() * s / 2.0);
            let point = |k: usize| place(&points[at * 10 + k * 2..]);
            found.push(Found {
                score,
                area: [x - half_w, y - half_h, x + half_w, y + half_h],
                eyes: [point(0), point(1)],
                nose: point(2),
            });
        }
    }
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Found> = Vec::new();
    for face in found {
        if kept.iter().all(|k| crate::find::shared(&k.area, &face.area) < 0.3) {
            kept.push(face);
        }
    }
    let size = |f: &Found| (f.area[2] - f.area[0]).max(f.area[3] - f.area[1]);
    kept.sort_by(|a, b| size(b).total_cmp(&size(a)));
    let largest = kept.first().map_or(0.0, size);
    kept.retain(|f| size(f) > largest * 0.45 && size(f) > FACES as f32 * 0.02);
    let scale = seen.width as f32 / width as f32;
    let shape = [width as f32, height as f32];
    let judge = |face: &Found| -> Result<Face> {
        let [l, t, r, b] = face.area;
        let area = [l / shape[0], t / shape[1], r / shape[0], b / shape[1]];
        let sharp = detail
            .filter(|_| size(face) * scale > 90.0)
            .and_then(|d| d.sharpness(area.map(|v| v.clamp(0.0, 1.0)), 0.8));
        Ok(Face {
            area: area.map(|v| v.clamp(0.0, 1.0)),
            eyes_open: open(runtime, seen, face, scale)?,
            sharp,
        })
    };
    kept.iter().map(judge).collect()
}

/// Whether someone's eyes are open. Looking down counts as closed, as that is
/// what it looks like. Nothing for faces from the side and doubtful cases.
fn open(runtime: &Runtime, seen: &Seen, face: &Found, scale: f32) -> Result<Option<bool>> {
    const SIZE: (usize, usize) = (40, 24);
    // A single look at an eye is often wrong, but several rarely agree on it.
    const WIDTHS: [f32; 4] = [0.5, 0.6, 0.75, 0.9];
    const HEIGHTS: [f32; 2] = [0.6, 0.8];
    const LOOKS: usize = WIDTHS.len() * HEIGHTS.len();
    let [a, b] = face.eyes.map(|e| e.map(|v| v * scale));
    let nose = face.nose.map(|v| v * scale);
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let apart = dx.hypot(dy).max(1.0);
    // Where the nose is along the line from one eye to the other.
    let along = ((nose[0] - a[0]) * dx + (nose[1] - a[1]) * dy) / (apart * apart);
    // The face is a better measure of size than the eyes when it is turned.
    let unit = apart.max((face.area[2] - face.area[0]) * scale * 0.42);
    if unit < 40.0 || !(0.1..0.9).contains(&along) {
        return Ok(None);
    }
    // Level with the eyes, however the head is held.
    let across = [dx / apart, dy / apart];
    let mut input = Vec::with_capacity(2 * LOOKS * 3 * SIZE.0 * SIZE.1);
    for eye in [a, b] {
        for width in WIDTHS.map(|w| w * unit) {
            for height in HEIGHTS.map(|h| h * width) {
                input.extend(seen.patch(eye, across, (width, height), SIZE));
            }
        }
    }
    let shape = [2 * LOOKS as i64, 3, SIZE.1 as i64, SIZE.0 as i64];
    let inputs = vec![("images", Tensor::float(&shape, input))];
    let answers = runtime.run(Skill::Cull, "eyes.onnx", inputs, &["prob_open"])?;
    ensure!(answers[0].values.len() == 2 * LOOKS, "an answer of another size");
    let means = answers[0].values.chunks(LOOKS).map(|v| v.iter().sum::<f32>() / LOOKS as f32);
    // Someone who winks has not closed their eyes.
    let most = means.fold(0.0, f32::max);
    Ok(match most {
        ..0.2 => Some(false),
        0.4.. => Some(true),
        _ => None,
    })
}

/// How many places across and down the brightness and the colours are kept for.
const PLACES: usize = 16;
const COLOURS: usize = 4;

const LENGTH: usize = PLACES * PLACES + COLOURS * COLOURS * 2 + 1;

fn look(seen: &Seen) -> Result<Vec<u8>> {
    let whole = [0.0, 0.0, seen.width as f64, seen.height as f64];
    let light = seen.cut(whole, (PLACES, PLACES))?.light();
    let colours = seen.cut(whole, (COLOURS, COLOURS))?;
    let mut numbers: Vec<u8> = light.iter().map(|v| (v * 255.0).round() as u8).collect();
    for p in colours.pixels.as_chunks::<4>().0 {
        let [r, g, b] = [p[0], p[1], p[2]].map(f32::from);
        numbers.extend([r - g, b - g].map(|v| (v / 2.0 + 128.0).clamp(0.0, 255.0) as u8));
    }
    // Standing and lying photos are never the same shot.
    numbers.push(u8::from(seen.height > seen.width));
    Ok(numbers)
}

/// How much two photos look alike by the numbers kept for them: from 0 for nothing
/// in common to 1 for the same.
pub fn likeness(a: &[u8], b: &[u8]) -> f32 {
    if a.len() != LENGTH || b.len() != LENGTH || a.last() != b.last() {
        return 0.0;
    }
    let light = |v: &[u8], x: usize, y: usize| f32::from(v[y * PLACES + x]);
    // The camera moves a little from one shot to the next.
    let mut best = 0.0f32;
    for shift_y in -2i32..=2 {
        for shift_x in -2i32..=2 {
            let (mut n, mut sa, mut sb) = (0.0, 0.0, 0.0);
            let (mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0);
            for y in 0..PLACES as i32 {
                for x in 0..PLACES as i32 {
                    let (u, v) = (x + shift_x, y + shift_y);
                    let inside = 0..PLACES as i32;
                    if inside.contains(&u) && inside.contains(&v) {
                        let p = light(a, x as usize, y as usize);
                        let q = light(b, u as usize, v as usize);
                        n += 1.0;
                        (sa, sb) = (sa + p, sb + q);
                        (saa, sbb, sab) = (saa + p * p, sbb + q * q, sab + p * q);
                    }
                }
            }
            let (va, vb) = (saa - sa * sa / n, sbb - sb * sb / n);
            // Flat pictures are alike if they are both flat.
            let floor = 16.0 * n;
            let together = (sab - sa * sb / n + floor) / ((va + floor) * (vb + floor)).sqrt();
            best = best.max(together);
        }
    }
    let range = PLACES * PLACES..LENGTH - 1;
    let apart: f32 = a[range.clone()]
        .iter()
        .zip(&b[range.clone()])
        .map(|(a, b)| f32::from(a.abs_diff(*b)))
        .sum::<f32>()
        / range.len() as f32;
    (best - apart / 40.0).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (usize, usize) = (640, 480);

    /// Dark and light squares, softened by averaging over so many pixels.
    fn squares(across: usize, down: usize) -> Vec<f32> {
        let at = |x: usize, y: usize| if (x / 37 + y / 41).is_multiple_of(2) { 0.2 } else { 0.7 };
        let one = |i: usize| {
            let (x, y) = (i % SIZE.0, i / SIZE.0);
            let all = (0..across).flat_map(|u| (0..down).map(move |v| (u, v)));
            all.map(|(u, v)| at(x + u, y + v)).sum::<f32>() / (across * down) as f32
        };
        (0..SIZE.0 * SIZE.1).map(one).collect()
    }

    fn sharpness(light: &[f32]) -> Option<u8> {
        Detail::new(light, SIZE.0, SIZE.1).sharpness(crate::picture::ALL, 0.5)
    }

    #[test]
    fn soft_and_shaken_photos_are_told_from_sharp_ones() {
        let [sharp, softer, soft] = [1, 4, 14].map(|n| sharpness(&squares(n, n)).unwrap());
        assert!(sharp > 75 && soft < 40, "{sharp} {softer} {soft}");
        assert!((soft + 10..sharp - 10).contains(&softer), "{sharp} {softer} {soft}");
        // Moved to one side while the shutter was open.
        let shaken = sharpness(&squares(14, 1)).unwrap();
        assert!(shaken < 40, "{shaken}");
        assert_eq!(sharpness(&vec![0.4; SIZE.0 * SIZE.1]), None);
    }

    #[test]
    fn noise_does_not_pass_for_detail() {
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 8) as f32 / (1 << 24) as f32 - 0.5) * 0.02
        };
        let flat: Vec<f32> = (0..SIZE.0 * SIZE.1).map(|_| 0.4 + noise()).collect();
        assert_eq!(sharpness(&flat), None);
        let soft: Vec<f32> = squares(14, 14).into_iter().map(|v| v + noise()).collect();
        let found = sharpness(&soft).unwrap();
        assert!(found < 50, "{found}");
    }

    /// Coloured by place, so that turning and cutting can be checked.
    fn scene(width: u32, height: u32, shift: u32) -> Large {
        let pixel = |i: u32| {
            let (x, y) = (i % width + shift, i / width);
            let block = if (x / 60 + y / 50).is_multiple_of(3) { 90 } else { 0 };
            [x * 160 / width + block, y * 160 / height + block, 60].map(|v| v.min(255) as u8)
        };
        Large { width, height, rgb: (0..width * height).flat_map(pixel).collect() }
    }

    /// A fourth number for each pixel makes no difference to the other three,
    /// whether it is added before the picture is made smaller or after.
    #[test]
    fn a_picture_is_made_smaller_as_it_would_be_with_four_numbers() {
        let mut state = 7u32;
        let mut noise = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        for (width, height) in [(4000u32, 2600u32), (3100, 4100), (700, 500)] {
            let smooth = scene(width, height, 3);
            let rgb: Vec<u8> = smooth.rgb.iter().map(|v| v / 2 + noise() / 2).collect();
            let rgba = rgb.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]);
            let rgba: Vec<u8> = rgba.collect();
            let (from, to) = (
                (width as usize, height as usize),
                fitted((width as usize, height as usize), LONG_SIDE),
            );
            let whole = Seen { width: from.0, height: from.1, pixels: Vec::new() };
            let four = whole.cut_from(&rgba, [0.0, 0.0, from.0 as f64, from.1 as f64], to).unwrap();
            let three = Seen::new(&Large { width, height, rgb }, 0).unwrap();
            assert_eq!((three.width, three.height), (four.width, four.height));
            assert!(three.pixels == four.pixels, "{width} × {height}");
        }
    }

    #[test]
    fn photos_are_judged_upright() {
        let stored = scene(600, 400, 0);
        let plain = Seen::new(&stored, 0).unwrap();
        for turns in 1..4 {
            let turned = Seen::new(&stored, turns).unwrap();
            let size = if turns == 2 { (600, 400) } else { (400, 600) };
            assert_eq!((turned.width, turned.height), size);
            // Where the upper left corner has gone.
            let corner = match turns {
                1 => 400 - 1,
                2 => 600 * 400 - 1,
                _ => 400 * 599,
            };
            assert_eq!(turned.pixels[corner * 4..][..4], plain.pixels[..4], "{turns}");
            // All the way round.
            let back = turned.turned(4 - turns);
            assert!(back.pixels == plain.pixels && back.width == 600);
        }
    }

    #[test]
    fn a_patch_follows_the_tilt_of_a_head() {
        let seen = Seen::new(&scene(600, 400, 0), 0).unwrap();
        let level = seen.patch([300.0, 200.0], [1.0, 0.0], (80.0, 40.0), (8, 4));
        // Red grows to the right, and green downwards.
        assert!(level[0] < level[7] && level[32] < level[32 + 24]);
        // Of a head that lies on its side, across is down.
        let lying = seen.patch([300.0, 200.0], [0.0, 1.0], (80.0, 40.0), (8, 4));
        assert!(lying[32] < lying[32 + 7] && lying[0] > lying[24]);
        // Nothing breaks at the edge.
        seen.patch([0.0, 399.0], [0.7, 0.7], (300.0, 200.0), (8, 4));
    }

    #[test]
    fn photos_of_one_scene_look_alike() {
        let look = |scene: &Large, turns| look(&Seen::new(scene, turns).unwrap()).unwrap();
        let first = look(&scene(600, 400, 0), 0);
        assert!(likeness(&first, &first) > 0.999);
        let next = likeness(&first, &look(&scene(600, 400, 25), 0));
        let other = likeness(&first, &look(&squares_as_photo(), 0));
        assert!(next > 0.85 && other < 0.6, "{next} {other}");
        assert_eq!(likeness(&first, &look(&scene(600, 400, 0), 1)), 0.0);
        assert_eq!(likeness(&first, &[]), 0.0);
    }

    fn squares_as_photo() -> Large {
        let light = squares(1, 1);
        let rgb = light.iter().flat_map(|v| [(v * 255.0) as u8; 3]).collect();
        Large { width: SIZE.0 as u32, height: SIZE.1 as u32, rgb }
    }
}
