//! Finds things in a photo: how much of each place they cover, from 0 to 1.

use std::sync::{Arc, Mutex};

use anyhow::{Result, ensure};
use pm_edit::{Body, Find, Pick};
use pm_engine::Map;

use crate::net::{Answer, Tensor};
use crate::picture::{ALL, Area, Picture, USUAL, scaled_plane};
use crate::refine::refine;
use crate::{Content, Runtime, Skill};

/// How sure a model has to be that there is a person. That is not much, as another
/// one then looks closely at what is really there.
const SURE: f32 = 0.2;
/// Two areas that share more than this are the same person.
const SAME: f32 = 0.6;
/// Most people in one photo. Each takes a moment.
const MOST_PEOPLE: usize = 24;
/// The model for people was trained with 80 kinds of things. This is the first.
const PERSON: usize = 0;
const KINDS: usize = 80;

/// The model that this needs.
pub fn skill(find: &Find) -> Skill {
    match find {
        Find::Subject => Skill::Subject,
        Find::Sky => Skill::Sky,
        Find::People(_) => Skill::People,
        Find::Object { .. } => Skill::Objects,
        Find::Depth => Skill::Depth,
    }
}

/// How much is covered at each place, in rows, and the size.
type Found = (Vec<f32>, (usize, usize));

/// What the model for objects made of the last photo. That takes a second or two,
/// and after it each click is quick.
#[derive(Default)]
pub(crate) struct Studied(Mutex<Option<(Content, Arc<Vec<Answer>>)>>);

impl Studied {
    pub fn forget(&self) {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

pub(crate) fn find(
    runtime: &Runtime,
    studied: &Studied,
    content: &Content,
    picture: &Picture,
    what: &Find,
) -> Result<Map> {
    let (found, size) = match what {
        Find::Subject => subject(runtime, picture)?,
        Find::Sky => sky(runtime, picture)?,
        Find::People(parts) => people(runtime, picture, parts)?,
        Find::Object { area, picks } => object(runtime, studied, content, picture, *area, picks)?,
        Find::Depth => depth(runtime, picture)?,
    };
    ensure!(found.iter().all(|v| v.is_finite()), "the model has failed");
    let mut map = refine(picture, &found, size)?;
    if *what == Find::Depth {
        map.focus = likely_focus(&found, size);
    }
    Ok(map)
}

/// The distance that most of the middle of the photo has in common. Ground gets
/// further away little by little, while whatever stands on it is all in one place.
fn likely_focus(depth: &[f32], (width, height): (usize, usize)) -> f32 {
    const STEPS: usize = 50;
    let mut counts = [0.0f32; STEPS + 1];
    for (i, depth) in depth.iter().enumerate() {
        let x = (i % width) as f32 / width as f32 - 0.5;
        let y = (i / width) as f32 / height as f32 - 0.5;
        let central = (-(x * x + y * y) / (2.0 * 0.17 * 0.17)).exp();
        // What is far away is rarely what a photo is about.
        counts[(depth * STEPS as f32).round() as usize] += central * (1.05 - depth);
    }
    let around = |i: usize| -> f32 {
        let near = |d: usize, weight: f32| {
            let below = i.checked_sub(d).map_or(0.0, |j| counts[j]);
            weight * (below + counts.get(i + d).copied().unwrap_or(0.0))
        };
        counts[i] + near(1, 0.7) + near(2, 0.3)
    };
    let best = (0..=STEPS).max_by(|a, b| around(*a).total_cmp(&around(*b)));
    best.unwrap_or(0) as f32 / STEPS as f32
}

fn subject(runtime: &Runtime, picture: &Picture) -> Result<Found> {
    const SIDE: usize = 1024;
    let input = picture.planes(ALL, (SIDE, SIDE), [[0.5; 3], [1.0; 3]])?;
    let input = Tensor::float(&[1, 3, SIDE as i64, SIDE as i64], input);
    let inputs = vec![("input_image", input)];
    let mut answers = runtime.run(Skill::Subject, "isnet.onnx", inputs, &["output_image"])?;
    let mut found = answers.remove(0).values;
    // It is meant to be spread out to its full range, unless there is nothing.
    let most = found.iter().copied().fold(0.0, f32::max);
    let least = found.iter().copied().fold(1.0, f32::min);
    if most > 0.3 {
        found.iter_mut().for_each(|v| *v = (*v - least) / (most - least));
    }
    Ok((found, (SIDE, SIDE)))
}

fn sky(runtime: &Runtime, picture: &Picture) -> Result<Found> {
    const SIDE: usize = 320;
    let input = picture.planes(ALL, (SIDE, SIDE), USUAL)?;
    let input = Tensor::float(&[1, 3, SIDE as i64, SIDE as i64], input);
    let mut answers = runtime.run(Skill::Sky, "sky.onnx", vec![("input.1", input)], &["1959"])?;
    Ok((answers.remove(0).values, (SIDE, SIDE)))
}

/// Finds each person first, and then looks at them one by one from close up, as
/// the model for their parts only has 256 × 256 pixels.
fn people(runtime: &Runtime, picture: &Picture, parts: &[Body]) -> Result<Found> {
    const SIDE: usize = 640;
    const CLOSE: usize = 256;
    let plain = [[0.0; 3], [1.0; 3]];
    let input = picture.planes(ALL, (SIDE, SIDE), plain)?;
    let input = Tensor::float(&[1, 3, SIDE as i64, SIDE as i64], input);
    let inputs = vec![("pixel_values", input)];
    let wanted = ["logits", "pred_boxes"];
    let answers = runtime.run(Skill::People, "people.onnx", inputs, &wanted)?;
    let areas = persons(&answers[0].values, &answers[1].values);

    let (width, height) = (picture.width, picture.height);
    let mut found = vec![0.0f32; width * height];
    for area in areas {
        let area = roomy(area, (width, height));
        let pixels = picture.pixels(area, (CLOSE, CLOSE))?;
        let input = Tensor::float(
            &[1, CLOSE as i64, CLOSE as i64, 3],
            pixels.into_iter().flatten().collect(),
        );
        let inputs = vec![("input_29", input)];
        let answer = runtime.run(Skill::People, "parts.onnx", inputs, &["Identity"])?.remove(0);
        let close = body(&answer.values, parts);
        // Back to where it was cut out.
        let [left, top, right, bottom] = pixel_area(area, (width, height));
        let size = (right - left, bottom - top);
        let close = scaled_plane(&close, (CLOSE, CLOSE), size)?;
        for (y, row) in close.chunks_exact(size.0).enumerate() {
            let to = &mut found[(top + y) * width + left..][..size.0];
            to.iter_mut().zip(row).for_each(|(to, v)| *to = to.max(*v));
        }
    }
    Ok((found, (width, height)))
}

/// Where there are people, from what the model says about 300 places.
fn persons(kinds: &[f32], boxes: &[f32]) -> Vec<Area> {
    let threshold = (SURE / (1.0 - SURE)).ln();
    let kinds = kinds.as_chunks::<KINDS>().0;
    let boxes = boxes.as_chunks::<4>().0;
    let mut found: Vec<(f32, Area)> = kinds
        .iter()
        .zip(boxes)
        .filter(|(kinds, _)| kinds[PERSON] > threshold)
        .map(|(kinds, [x, y, w, h])| {
            let area = [x - w / 2.0, y - h / 2.0, x + w / 2.0, y + h / 2.0];
            (kinds[PERSON], area.map(|v| v.clamp(0.0, 1.0)))
        })
        .filter(|(_, a)| a[2] - a[0] > 0.005 && a[3] - a[1] > 0.005)
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut areas: Vec<Area> = Vec::new();
    for (_, area) in found {
        if areas.len() < MOST_PEOPLE && areas.iter().all(|known| shared(known, &area) < SAME) {
            areas.push(area);
        }
    }
    areas
}

/// How much two areas have in common, from 0 to 1.
pub(crate) fn shared(a: &Area, b: &Area) -> f32 {
    let size = |a: &Area| (a[2] - a[0]).max(0.0) * (a[3] - a[1]).max(0.0);
    let both = size(&[a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]);
    both / (size(a) + size(b) - both).max(1e-9)
}

/// A little more than an area, and closer to a square, on whole pixels.
fn roomy(area: Area, (width, height): (usize, usize)) -> Area {
    let (w, h) = (width as f32, height as f32);
    let size = [(area[2] - area[0]) * w * 1.15, (area[3] - area[1]) * h * 1.1];
    // Stretching a tall person to a square a little does no harm.
    let least = size[0].max(size[1]) * 0.6;
    let size = size.map(|s| s.max(least));
    let centre = [(area[0] + area[2]) / 2.0 * w, (area[1] + area[3]) / 2.0 * h];
    let low = |i: usize, most: f32| (centre[i] - size[i] / 2.0).floor().clamp(0.0, most - 1.0);
    let high = |i: usize, most: f32| (centre[i] + size[i] / 2.0).ceil().clamp(1.0, most);
    [low(0, w) / w, low(1, h) / h, high(0, w) / w, high(1, h) / h]
}

fn pixel_area(area: Area, (width, height): (usize, usize)) -> [usize; 4] {
    let [left, top, right, bottom] = area;
    let at = |v: f32, n: usize| ((v * n as f32).round() as usize).min(n);
    let (left, top) = (at(left, width).min(width - 1), at(top, height).min(height - 1));
    [left, top, at(right, width).max(left + 1), at(bottom, height).max(top + 1)]
}

/// How likely each place belongs to one of these parts of a body, or to any.
fn body(values: &[f32], parts: &[Body]) -> Vec<f32> {
    // What the model tells apart, after the background.
    const ORDER: [Body; 5] = [Body::Hair, Body::Skin, Body::Face, Body::Clothes, Body::Extras];
    values
        .as_chunks::<6>()
        .0
        .iter()
        .map(|kinds| {
            // These are not shares yet.
            let most = kinds.iter().copied().fold(f32::MIN, f32::max);
            let shares = kinds.map(|v| (v - most).exp());
            let wanted = |i: usize| parts.is_empty() || parts.contains(&ORDER[i - 1]);
            let of_these: f32 = (1..6).filter(|i| wanted(*i)).map(|i| shares[i]).sum();
            // It is hardly ever quite sure. A little doubt counts for nothing.
            ((of_these / shares.iter().sum::<f32>() - 0.2) / 0.6).clamp(0.0, 1.0)
        })
        .collect()
}

fn object(
    runtime: &Runtime,
    studied: &Studied,
    content: &Content,
    picture: &Picture,
    area: Option<Area>,
    picks: &[Pick],
) -> Result<Found> {
    const SIDE: f32 = 1024.0;
    const LAYERS: [&str; 3] = ["image_embeddings.0", "image_embeddings.1", "image_embeddings.2"];
    let mut last = studied.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let known = last.as_ref().filter(|(of, _)| of == content).map(|(_, known)| known.clone());
    let known = match known {
        Some(known) => known,
        None => {
            let input = picture.planes(ALL, (SIDE as usize, SIDE as usize), USUAL)?;
            let input = Tensor::float(&[1, 3, SIDE as i64, SIDE as i64], input);
            let inputs = vec![("pixel_values", input)];
            let known = runtime.run(Skill::Objects, "vision_encoder.onnx", inputs, &LAYERS)?;
            let known = Arc::new(known);
            *last = Some((*content, known.clone()));
            known
        }
    };
    drop(last);

    // An area is given as its upper left and lower right corner.
    let corners = area.map(|[l, t, r, b]| [([l, t], 2), ([r, b], 3)]);
    let clicks = picks.iter().map(|p| (p.at, i64::from(p.inside)));
    let (places, kinds): (Vec<[f32; 2]>, Vec<i64>) =
        corners.into_iter().flatten().chain(clicks).unzip();
    let count = places.len() as i64;
    let places: Vec<f32> = places.into_iter().flatten().map(|v| v * SIDE).collect();
    let mut inputs = vec![
        ("input_points", Tensor::float(&[1, 1, count, 2], places)),
        ("input_labels", Tensor::whole(&[1, 1, count], kinds)),
        ("input_boxes", Tensor::float(&[1, 0, 4], Vec::new())),
    ];
    for (name, layer) in LAYERS.into_iter().zip(known.iter()) {
        let shape: Vec<i64> = layer.shape.iter().map(|v| *v as i64).collect();
        inputs.push((name, Tensor::float(&shape, layer.values.clone())));
    }
    let wanted = ["iou_scores", "pred_masks"];
    let file = "prompt_encoder_mask_decoder.onnx";
    let answers = runtime.run(Skill::Objects, file, inputs, &wanted)?;
    // It offers a part, a larger part and the whole, and says how good each is.
    let (scores, masks) = (&answers[0].values, &answers[1]);
    let [.., rows, columns] = masks.shape[..] else { anyhow::bail!("an odd answer") };
    let best = (0..scores.len()).max_by(|a, b| scores[*a].total_cmp(&scores[*b])).unwrap_or(0);
    let mask = masks.values.chunks_exact(rows * columns).nth(best);
    let mask = mask.map(|m| m.iter().map(|v| 1.0 / (1.0 + (-v).exp())).collect());
    Ok((mask.unwrap_or_else(|| vec![0.0; rows * columns]), (columns, rows)))
}

/// From 0 for the nearest thing to 1 for the farthest.
fn depth(runtime: &Runtime, picture: &Picture) -> Result<Found> {
    const SHORT_SIDE: f32 = 518.0;
    const STEP: usize = 14;
    let scale = SHORT_SIDE / picture.width.min(picture.height) as f32;
    let side = |v: usize| ((v as f32 * scale / STEP as f32).round() as usize).clamp(1, 110) * STEP;
    let (width, height) = (side(picture.width), side(picture.height));
    let input = picture.planes(ALL, (width, height), USUAL)?;
    let input = Tensor::float(&[1, 3, height as i64, width as i64], input);
    let inputs = vec![("pixel_values", input)];
    let answer = runtime.run(Skill::Depth, "depth.onnx", inputs, &["predicted_depth"])?.remove(0);
    let mut near = answer.values;
    ensure!(near.len() == width * height, "an answer of another size");
    // It only tells what is nearer than what. A few odd places must not decide
    // what the whole range is.
    let mut sorted = near.clone();
    sorted.sort_unstable_by(f32::total_cmp);
    let part = |share: f32| sorted[((sorted.len() - 1) as f32 * share) as usize];
    let (least, most) = (part(0.005), part(0.995));
    let range = (most - least).max(1e-6);
    near.iter_mut().for_each(|v| *v = 1.0 - ((*v - least) / range).clamp(0.0, 1.0));
    Ok((near, (width, height)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_people_count_as_people() {
        let mut kinds = vec![-5.0; 3 * KINDS];
        kinds[PERSON] = 2.0;
        // Something else, however sure, is not a person.
        kinds[KINDS + 7] = 6.0;
        kinds[2 * KINDS + PERSON] = 1.0;
        let boxes = [0.5, 0.5, 0.2, 0.4, 0.1, 0.1, 0.1, 0.1, 0.95, 0.9, 0.2, 0.4];
        let found = persons(&kinds, &boxes);
        assert_eq!(found.len(), 2);
        assert!((found[0][0] - 0.4).abs() < 1e-6 && (found[0][3] - 0.7).abs() < 1e-6);
        assert_eq!(found[1][2..], [1.0, 1.0]);
        // The same person twice, and somebody next to them.
        let mut kinds = vec![-5.0; 3 * KINDS];
        for i in 0..3 {
            kinds[i * KINDS + PERSON] = 1.0 + i as f32;
        }
        let boxes = [0.5, 0.5, 0.2, 0.4, 0.51, 0.5, 0.2, 0.4, 0.65, 0.5, 0.2, 0.4];
        let found = persons(&kinds, &boxes);
        assert_eq!(found.len(), 2);
        assert!((found[0][0] - 0.55).abs() < 1e-6 && (found[1][0] - 0.41).abs() < 1e-6);
    }

    #[test]
    fn the_near_thing_in_the_middle_is_in_focus() {
        // Somebody at 0.3, in front of something far away and behind a near fence
        // at the bottom.
        let (width, height) = (80, 60);
        let depth: Vec<f32> = (0..width * height)
            .map(|i| match (i % width, i / width) {
                (_, 50..) => 0.0,
                (30..50, 15..) => 0.3,
                _ => 0.95,
            })
            .collect();
        assert_eq!(likely_focus(&depth, (width, height)), 0.3);
        // On a road, the car counts and not the road.
        let car = |x: usize, y: usize| (20..60).contains(&x) && (20..35).contains(&y);
        let depth: Vec<f32> = (0..width * height)
            .map(|i| match (i % width, i / width) {
                (x, y) if car(x, y) => 0.6,
                (_, y) => 1.0 - y as f32 / height as f32,
            })
            .collect();
        assert_eq!(likely_focus(&depth, (width, height)), 0.6);
    }

    #[test]
    fn people_are_cut_out_with_some_room() {
        let size = (1000, 800);
        for area in [[0.4, 0.1, 0.5, 0.9], [0.0, 0.0, 0.1, 0.1], [0.9, 0.95, 1.0, 1.0]] {
            let more = roomy(area, size);
            let [left, top, right, bottom] = pixel_area(more, size);
            assert!(more[0] <= area[0] && more[1] <= area[1], "{more:?}");
            assert!(more[2] >= area[2] && more[3] >= area[3], "{more:?}");
            assert!(right <= 1000 && bottom <= 800 && left < right && top < bottom);
            // Whole pixels, so that it fits exactly where it came from.
            assert!((more[0] * 1000.0 - left as f32).abs() < 1e-2);
        }
    }

    #[test]
    fn parts_of_a_body_are_told_apart() {
        // Background, hair, body skin, face skin, clothes, others.
        let values = [
            [9.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            [0.0, 9.0, 0.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 9.0, 0.0, 0.0],
        ]
        .concat();
        let test = |parts: &[Body]| body(&values, parts).iter().map(|v| v.round()).sum::<f32>();
        assert_eq!(test(&[]), 2.0);
        assert_eq!(test(&[Body::Hair]), 1.0);
        assert_eq!(test(&[Body::Face, Body::Hair]), 2.0);
        assert_eq!(test(&[Body::Clothes]), 0.0);
        assert!(body(&values, &[Body::Face])[2] > 0.99);
    }
}
