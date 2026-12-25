//! Fills the place of removed things with what could have been there.
//!
//! The model works on a small picture. To keep the result as sharp as the rest of
//! the photo, each filled place is then paired with one in the photo that looks the
//! same, whose finest detail is borrowed when it is shown.

use anyhow::{Context, Result, ensure};
use half::f16;
use pm_engine::{Develop, FILL_SIDE, Fill, Photo, Removal};
use rayon::prelude::*;

use crate::net::{Runtime, Tensor};
use crate::picture::{ALL, Area, scaled, scaled_plane};
use crate::{Report, Skill};

pub(crate) const FILE: &str = "lama.onnx";
const COUNT: usize = FILL_SIDE * FILL_SIDE;
/// How far beyond the painted edge the model may change things, in radii. Paint
/// rarely covers all of a thing's soft edge.
const MORE: f32 = 0.06;
/// Colours are compared over this many places in each direction.
const REACH: usize = 6;
/// Not every place in between is looked at, as neighbours hardly differ.
const STEP: usize = 2;
/// What a match loses for each place it is further away. What is close is more
/// likely to be lit and focused the same.
const FAR: f32 = 3e-4;
/// How much worse a match may be if the neighbours have the same one. Texture looks
/// right when it comes in large pieces.
const NEIGHBOURLY: f32 = 1.2;
/// And how much better one has to be that only this place has.
const LONELY: f32 = 0.75;
/// How often better matches are looked for.
const ROUNDS: usize = 5;

/// Works out what to put in the place of something. `earlier` are the fills of
/// what was removed before it, as listed in the removal.
pub(crate) fn fill(
    runtime: &Runtime,
    develop: &Develop,
    photo: &Photo,
    removal: &Removal,
    earlier: &[(&Removal, &Fill)],
    report: Report<'_>,
) -> Result<Fill> {
    let mut light = light(develop, photo, removal.area)?;
    for ((_, outline), (other, fill)) in removal.earlier_outlines().iter().zip(earlier) {
        light.par_iter_mut().enumerate().for_each(|(i, p)| {
            let at = place(i);
            if outline(at) < 0.0 {
                *p = fill.colour(moved(at, removal.area, other.area));
            }
        });
    }
    report(0.1)?;

    let outline = removal.outline();
    let hole: Vec<bool> = (0..COUNT).into_par_iter().map(|i| outline(place(i)) < MORE).collect();
    let look = Look::of(&light, &hole);
    let mut shown: Vec<[f32; 3]> = light.iter().map(|p| p.map(|v| look.shown(v))).collect();
    ensure!(hole.iter().any(|h| !h), "nothing would be left of the photo here");

    let side = FILL_SIDE as i64;
    let planes = (0..3).flat_map(|c| shown.iter().map(move |p| p[c])).collect();
    let mask = hole.iter().map(|h| f32::from(u8::from(*h))).collect();
    let inputs = vec![
        ("image", Tensor::float(&[1, 3, side, side], planes)),
        ("mask", Tensor::float(&[1, 1, side, side], mask)),
    ];
    let answer = runtime.run(Skill::Remove, FILE, inputs, &["output"])?;
    let answer = answer.into_iter().next().context("the model gave no answer")?;
    ensure!(answer.values.len() == 3 * COUNT, "the model gave an answer of another size");
    report(0.8)?;

    for i in (0..COUNT).filter(|i| hole[*i]) {
        shown[i] = [0, 1, 2].map(|c| (answer.values[c * COUNT + i] / 255.0).clamp(0.0, 1.0));
    }
    // The model is good at what goes where, and less so at texture. So everything
    // fine comes from places in the photo that look the same without it.
    let smooth = blurred(&shown);
    let field = matches(&smooth, &hole);
    for i in (0..COUNT).filter(|i| hole[*i]) {
        let [dx, dy] = field[i].unwrap_or_default();
        let there = (i as i32 + dx + dy * FILL_SIDE as i32) as usize;
        let fine = |c: usize| smooth[i][c] + shown[there][c] - smooth[there][c];
        light[i] = [0, 1, 2].map(|c| look.light(fine(c).clamp(0.0, 1.0)));
    }
    report(1.0)?;
    let colours = light.iter().map(|p| [p[0], p[1], p[2], 1.0].map(f16::from_f32)).collect();
    let step = |s: Option<[i32; 2]>| {
        s.map_or([0.0; 4], |[x, y]| [x as f32, y as f32, 1.0, 0.0]).map(f16::from_f32)
    };
    Ok(Fill { colours, field: field.into_iter().map(step).collect() })
}

/// The middle of a texel as a fraction of the area.
fn place(i: usize) -> [f32; 2] {
    [i % FILL_SIDE, i / FILL_SIDE].map(|v| (v as f32 + 0.5) / FILL_SIDE as f32)
}

/// A place in one area as a place in another one.
fn moved([x, y]: [f32; 2], from: Area, to: Area) -> [f32; 2] {
    let along = |v: f32, i: usize| {
        let at = from[i] + v * (from[i + 2] - from[i]);
        (at - to[i]) / (to[i + 2] - to[i])
    };
    [along(x, 0), along(y, 1)]
}

/// An area of the photo in the size that the model needs.
fn light(develop: &Develop, photo: &Photo, area: Area) -> Result<Vec<[f32; 3]>> {
    let side = (FILL_SIDE, FILL_SIDE);
    let (small, covers) = develop.part(photo, area, FILL_SIDE as u32)?;
    let [left, top] = moved([0.0, 0.0], area, covers);
    let [right, bottom] = moved([1.0, 1.0], area, covers);
    let part = [left, top, right, bottom].map(|v| v.clamp(ALL[0], ALL[2]));
    let size = (small.width, small.height);
    let mut light = scaled(&small.pixels, size, part, side)?;
    let blown = scaled_area(&small.blown, size, part)?;
    for (p, blown) in light.iter_mut().zip(blown) {
        // Where the sensor was full, there is no colour left but white.
        let most = p[0].max(p[1]).max(p[2]);
        *p = p.map(|v| (v + (most - v) * blown.clamp(0.0, 1.0)).max(0.0));
    }
    Ok(light)
}

fn scaled_area(values: &[f32], size: (usize, usize), part: Area) -> Result<Vec<f32>> {
    let wide: Vec<[f32; 3]> = values.iter().map(|v| [*v; 3]).collect();
    if part == ALL {
        return scaled_plane(values, size, (FILL_SIDE, FILL_SIDE));
    }
    Ok(scaled(&wide, size, part, (FILL_SIDE, FILL_SIDE))?.iter().map(|v| v[0]).collect())
}

/// Turns light into something like an ordinary picture, and back again.
struct Look {
    gain: f32,
    power: f32,
}

/// From here on bright light is squeezed together, so that all of it fits.
const KNEE: f32 = 0.7;

impl Look {
    fn of(light: &[[f32; 3]], hole: &[bool]) -> Self {
        let rest = light.iter().zip(hole).filter(|(_, hole)| !**hole);
        let mut levels: Vec<f32> = rest.map(|(p, _)| p[0].max(p[1]).max(p[2])).collect();
        if levels.is_empty() {
            return Self { gain: 1.0, power: 1.0 / 2.2 };
        }
        levels.sort_unstable_by(f32::total_cmp);
        let part = |share: f32| levels[((levels.len() - 1) as f32 * share) as usize];
        let gain = 1.0 / part(0.98).max(1e-4);
        let middle = (part(0.5) * gain).clamp(1e-3, 0.99);
        Self { gain, power: (0.45f32.ln() / middle.ln()).clamp(1.0 / 3.5, 1.0 / 1.8) }
    }

    fn shown(&self, light: f32) -> f32 {
        let v = (light * self.gain).max(0.0);
        let v = if v <= KNEE { v } else { 1.0 - (1.0 - KNEE) * (-(v - KNEE) / (1.0 - KNEE)).exp() };
        v.powf(self.power)
    }

    fn light(&self, shown: f32) -> f32 {
        let v = shown.clamp(0.0, 0.999).powf(1.0 / self.power);
        let v = if v <= KNEE { v } else { KNEE - (1.0 - KNEE) * ((1.0 - v) / (1.0 - KNEE)).ln() };
        v / self.gain
    }
}

/// How far away it looks the same, for each place in the hole. Places outside of
/// it are their own match. This is "PatchMatch" by Barnes et al., 2009.
/// Three passes of a running average, which come close to a bell curve that is two
/// places wide.
fn blurred(shown: &[[f32; 3]]) -> Vec<[f32; 3]> {
    let reach = 2;
    let side = FILL_SIDE as i32;
    let mut out = shown.to_vec();
    for _ in 0..3 {
        for step in [1, FILL_SIDE] {
            let from = out.clone();
            out.par_iter_mut().enumerate().for_each(|(i, p)| {
                let at = (i / step % FILL_SIDE) as i32;
                let first = i - at as usize * step;
                let mut sum = [0.0; 3];
                for d in -reach..=reach {
                    let q = from[first + (at + d).clamp(0, side - 1) as usize * step];
                    sum = std::array::from_fn(|c| sum[c] + q[c]);
                }
                *p = sum.map(|v| v / (2 * reach + 1) as f32);
            });
        }
    }
    out
}

fn matches(shown: &[[f32; 3]], hole: &[bool]) -> Vec<Option<[i32; 2]>> {
    let side = FILL_SIDE as i32;
    let reach = REACH as i32;
    let index = |x: i32, y: i32| (y * side + x) as usize;
    // Where a whole patch fits into the picture and beside the hole.
    let good: Vec<bool> = (0..COUNT)
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i as i32 % side, i as i32 / side);
            let inside = |v: i32| (reach..side - reach).contains(&v);
            let clear = |dy: i32| (-reach..=reach).all(|dx| !hole[index(x + dx, y + dy)]);
            inside(x) && inside(y) && (-reach..=reach).all(clear)
        })
        .collect();
    let sources: Vec<[i32; 2]> =
        (0..COUNT).filter(|i| good[*i]).map(|i| [i as i32 % side, i as i32 / side]).collect();
    let own = |i: usize| if hole[i] { None } else { Some([0, 0]) };
    let mut out: Vec<Option<[i32; 2]>> = (0..COUNT).map(own).collect();
    if sources.is_empty() {
        return out;
    }
    // The hole is cut into bands that are worked on at the same time. They look at
    // each other's matches between the rounds.
    let rows: Vec<i32> = (0..side).filter(|y| (0..side).any(|x| hole[index(x, *y)])).collect();
    let bands: Vec<&[i32]> = rows.chunks(rows.len().div_ceil(8).max(16)).collect();

    let apart = |[x, y]: [i32; 2], [sx, sy]: [i32; 2], limit: f32| {
        let far = FAR;
        let mut sum = far * ((x - sx) as f32).hypot((y - sy) as f32);
        for dy in (-reach..=reach).step_by(STEP) {
            let row = (y + dy).clamp(0, side - 1);
            for dx in (-reach..=reach).step_by(STEP) {
                let a = shown[index((x + dx).clamp(0, side - 1), row)];
                let b = shown[index(sx + dx, sy + dy)];
                sum += (0..3).map(|c| (a[c] - b[c]) * (a[c] - b[c])).sum::<f32>();
            }
            if sum >= limit {
                return f32::MAX;
            }
        }
        sum
    };
    let known =
        |[x, y]: [i32; 2]| (0..side).contains(&x) && (0..side).contains(&y) && good[index(x, y)];
    let mut best = vec![f32::MAX; COUNT];
    for round in 0..ROUNDS {
        let before = out.clone();
        let done: Vec<Vec<(usize, [i32; 2], f32)>> = bands
            .par_iter()
            .enumerate()
            .map(|(band, rows)| {
                let mut chance = Chance::new((round * 100 + band) as u32);
                let (first, last) = (rows[0], rows[rows.len() - 1]);
                // Only this band's own places are changed.
                let width = side as usize;
                let from = first as usize * width;
                let mut mine = before[from..(last as usize + 1) * width].to_vec();
                let mut cost = best[from..(last as usize + 1) * width].to_vec();
                let forward = round % 2 == 0;
                let step = if forward { -1 } else { 1 };
                let ordered = |i: i32, count: i32| if forward { i } else { count - 1 - i };
                let mut found = Vec::new();
                for row in 0..rows.len() as i32 {
                    let y = rows[ordered(row, rows.len() as i32) as usize];
                    for column in 0..side {
                        let x = ordered(column, side);
                        let i = index(x, y);
                        if !hole[i] {
                            continue;
                        }
                        let here = i - from;
                        let mut attempt =
                            |at: [i32; 2], shift: &mut Option<[i32; 2]>, bias: f32| {
                                if known(at) {
                                    let limit = cost[here] * bias;
                                    let now = apart([x, y], at, limit);
                                    if now < limit {
                                        cost[here] = now;
                                        *shift = Some([at[0] - x, at[1] - y]);
                                    }
                                }
                            };
                        let mut shift = mine[here];
                        if shift.is_none() {
                            attempt(sources[chance.below(sources.len())], &mut shift, 1.0);
                        }
                        // What is right for a neighbour is likely right here too.
                        for [nx, ny] in [[x + step, y], [x, y + step]] {
                            if !(0..side).contains(&nx) || !(0..side).contains(&ny) {
                                continue;
                            }
                            let there = index(nx, ny);
                            let near = if (first..=last).contains(&ny) {
                                mine[there - from]
                            } else {
                                before[there]
                            };
                            if let Some([dx, dy]) = near.filter(|_| hole[there]) {
                                attempt([x + dx, y + dy], &mut shift, NEIGHBOURLY);
                            }
                        }
                        // And then anywhere, closer and closer to the best so far.
                        let mut around = side;
                        while around > 1 {
                            let [dx, dy] = shift.unwrap_or_default();
                            let mut any = || chance.below(2 * around as usize + 1) as i32 - around;
                            let at = [x + dx + any(), y + dy + any()];
                            attempt(at, &mut shift, LONELY);
                            around /= 2;
                        }
                        mine[here] = shift;
                        if let Some(shift) = shift {
                            found.push((i, shift, cost[here]));
                        }
                    }
                }
                found
            })
            .collect();
        for (i, shift, cost) in done.into_iter().flatten() {
            out[i] = Some(shift);
            best[i] = cost;
        }
    }
    out
}

/// Numbers that look random, but are the same each time.
struct Chance(u32);

impl Chance {
    fn new(seed: u32) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9) | 1)
    }

    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as usize % limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_comes_back_as_it_was() {
        let light: Vec<[f32; 3]> = (0..1000).map(|i| [i as f32 / 2000.0; 3]).collect();
        let look = Look::of(&light, &vec![false; 1000]);
        assert!(look.gain > 1.0);
        for v in [0.0, 0.001, 0.05, 0.3, 0.5, 0.8] {
            let back = look.light(look.shown(v));
            assert!((back - v).abs() < 1e-3 + v * 0.01, "{v} became {back}");
        }
    }

    #[test]
    fn matches_come_from_outside_and_look_the_same() {
        // Stripes that repeat every 16 places.
        let stripe = |i: usize| [((i % FILL_SIDE) % 16) as f32 / 16.0; 3];
        let shown: Vec<[f32; 3]> = (0..COUNT).map(stripe).collect();
        let round = |i: usize| {
            let [x, y] = place(i);
            (x - 0.5).hypot(y - 0.5) < 0.1
        };
        let hole: Vec<bool> = (0..COUNT).map(round).collect();
        let found = matches(&shown, &hole);
        let mut good = 0;
        for i in (0..COUNT).filter(|i| hole[*i]) {
            let [dx, dy] = found[i].unwrap();
            let there = (i as i32 + dx + dy * FILL_SIDE as i32) as usize;
            assert!(!hole[there]);
            good += usize::from(shown[there] == shown[i]);
        }
        assert!(good * 100 > hole.iter().filter(|h| **h).count() * 95, "{good}");
        assert_eq!(found[0], Some([0, 0]));
    }

    #[test]
    fn places_move_between_areas() {
        let [x, y] = moved([0.5, 0.0], [0.0, 0.5, 1.0, 1.0], [0.25, 0.0, 0.75, 1.0]);
        assert_eq!([x, y], [0.5, 0.5]);
    }
}
