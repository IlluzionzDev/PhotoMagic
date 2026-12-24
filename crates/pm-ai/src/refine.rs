//! Fits what a model has found to the edges in the photo.
//!
//! Models answer with something blurry. Close to any place, how much is covered
//! nearly always goes with the colour: "Guided Image Filtering" (He, Sun and Tang,
//! 2010) finds out how, and the engine then applies it to each pixel of the photo.

use anyhow::{Result, ensure};
use half::f16;
use pm_engine::Map;
use rayon::prelude::*;

use crate::picture::{Picture, scaled_plane};

/// Differences in colour smaller than this are taken for noise. It is the square of
/// a distance between cube roots.
const NOISE: f32 = 4e-4;

/// How far to look for edges, in pixels of the picture.
const NEAR: [f32; 2] = [5.0, 20.0];

/// Turns how much is covered, from 0 to 1 in any size, into a map.
pub(crate) fn refine(picture: &Picture, found: &[f32], size: (usize, usize)) -> Result<Map> {
    ensure!(found.len() == size.0 * size.1, "an incomplete answer");
    let (width, height) = (picture.width, picture.height);
    let found = scaled_plane(found, size, (width, height))?;
    // The coarser the answer, the farther away its edges can be from the real ones.
    let coarse = (width as f32 / size.0 as f32).max(height as f32 / size.1 as f32);
    let near = (3.0 * coarse + 2.0).clamp(NEAR[0], NEAR[1]) as usize;
    let mean = |value: &(dyn Fn(usize) -> f32 + Sync)| {
        blurred((0..width * height).into_par_iter().map(value).collect(), (width, height), near)
    };

    let guide = &picture.guide;
    let colour: [_; 3] = std::array::from_fn(|c| mean(&|i| guide[i][c]));
    let cover = mean(&|i| found[i]);
    let both: [_; 3] = std::array::from_fn(|c| mean(&|i| guide[i][c] * found[i]));
    // Red with red, green and blue, then green with green and blue, then blue.
    const PAIRS: [(usize, usize); 6] = [(0, 0), (0, 1), (0, 2), (1, 1), (1, 2), (2, 2)];
    let pairs: [_; 6] = std::array::from_fn(|k| {
        let (a, b) = PAIRS[k];
        mean(&|i| guide[i][a] * guide[i][b])
    });

    let solved: Vec<[f32; 4]> = (0..width * height)
        .into_par_iter()
        .map(|i| {
            let [xx, xy, xz, yy, yz, zz]: [f32; 6] = std::array::from_fn(|k| {
                let (a, b) = PAIRS[k];
                pairs[k][i] - colour[a][i] * colour[b][i] + if a == b { NOISE } else { 0.0 }
            });
            let with: [f32; 3] = std::array::from_fn(|c| both[c][i] - colour[c][i] * cover[i]);
            // The inverse of a symmetric matrix.
            let (a, b, c) = (yy * zz - yz * yz, xz * yz - xy * zz, xy * yz - xz * yy);
            let (e, f, k) = (xx * zz - xz * xz, xy * xz - xx * yz, xx * yy - xy * xy);
            let det = (xx * a + xy * b + xz * c).max(1e-14);
            let slope = [
                (a * with[0] + b * with[1] + c * with[2]) / det,
                (b * with[0] + e * with[1] + f * with[2]) / det,
                (c * with[0] + f * with[1] + k * with[2]) / det,
            ];
            let level: f32 = cover[i] - (0..3).map(|c| slope[c] * colour[c][i]).sum::<f32>();
            [slope[0], slope[1], slope[2], level]
        })
        .collect();
    let smooth: [_; 4] = std::array::from_fn(|c| mean(&|i| solved[i][c]));
    let texel = |i: usize| std::array::from_fn(|c| f16::from_f32(smooth[c][i]));
    let texels = (0..width * height).into_par_iter().map(texel).collect();
    Ok(Map { width, height, texels, focus: 0.0 })
}

/// The mean of all values up to `near` pixels away. At the edges there are fewer.
fn blurred(values: Vec<f32>, (width, height): (usize, usize), near: usize) -> Vec<f32> {
    let across = turned(&rows_blurred(&values, width, near), width, height);
    turned(&rows_blurred(&across, height, near), height, width)
}

fn rows_blurred(values: &[f32], width: usize, near: usize) -> Vec<f32> {
    let mut out = vec![0.0; values.len()];
    out.par_chunks_mut(width).zip(values.par_chunks(width)).for_each(|(out, row)| {
        let mut sum: f64 = row[..near.min(width)].iter().map(|v| f64::from(*v)).sum();
        for x in 0..width {
            if x + near < width {
                sum += f64::from(row[x + near]);
            }
            if x > near {
                sum -= f64::from(row[x - near - 1]);
            }
            let count = (x + near).min(width - 1) - x.saturating_sub(near) + 1;
            out[x] = (sum / count as f64) as f32;
        }
    });
    out
}

/// Rows become columns.
fn turned(values: &[f32], width: usize, height: usize) -> Vec<f32> {
    let mut out = vec![0.0; values.len()];
    out.par_chunks_mut(height).enumerate().for_each(|(x, column)| {
        for (y, to) in column.iter_mut().enumerate() {
            *to = values[y * width + x];
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blurring_takes_the_mean_of_what_is_near() {
        let (width, height) = (13, 9);
        let values: Vec<f32> = (0..width * height).map(|i| ((i * 37) % 11) as f32).collect();
        for near in [1, 3, 20] {
            let fast = blurred(values.clone(), (width, height), near);
            for y in 0..height {
                for x in 0..width {
                    let mut all = Vec::new();
                    for (i, v) in values.iter().enumerate() {
                        let (u, w) = (i % width, i / width);
                        if u.abs_diff(x) <= near && w.abs_diff(y) <= near {
                            all.push(*v);
                        }
                    }
                    let slow = all.iter().sum::<f32>() / all.len() as f32;
                    assert!((fast[y * width + x] - slow).abs() < 1e-3, "{x} {y} {near}");
                }
            }
        }
    }

    /// The answer is blurry and a few pixels off, but the photo has a clear edge.
    #[test]
    fn a_blurry_answer_snaps_to_the_edge() {
        let (width, height) = (600, 400);
        let bright = |x: usize| x >= 307;
        let shown: Vec<[f32; 3]> = (0..width * height)
            .map(|i| if bright(i % width) { [0.7, 0.6, 0.5] } else { [0.3, 0.35, 0.4] })
            .collect();
        let picture = Picture { width, height, guide: shown.clone(), shown };
        // 60 × 40, half covered from about 300 on.
        let found: Vec<f32> =
            (0..60 * 40).map(|i| ((i % 60) as f32 - 29.0).clamp(0.0, 2.0) / 2.0).collect();
        let map = refine(&picture, &found, (60, 40)).unwrap();
        let covered = |x: usize| {
            let i = 200 * width + x;
            let texel = map.texels[i].map(f16::to_f32);
            (0..3).map(|c| texel[c] * picture.guide[i][c]).sum::<f32>() + texel[3]
        };
        let (left, right) = (covered(304), covered(310));
        assert!(left < 0.25 && right > 0.75, "{left} {right}");
        assert!(covered(100).abs() < 0.01 && (covered(500) - 1.0).abs() < 0.01);
    }
}
