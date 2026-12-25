//! Finds things in a photo: how much of each place they cover, from 0 to 1.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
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

/// The models that this needs.
pub fn skills(find: &Find) -> &'static [Skill] {
    match find {
        Find::Subject => &[Skill::People, Skill::Objects],
        Find::Sky => &[Skill::Sky],
        Find::People(_) => &[Skill::People],
        Find::Object { .. } => &[Skill::Objects],
        Find::Depth => &[Skill::Depth],
    }
}

/// How much is covered at each place, in rows, and the size.
type Found = (Vec<f32>, (usize, usize));

/// What the model for objects made of a photo, and when.
struct Study {
    of: Content,
    known: Arc<Vec<Answer>>,
    made: Instant,
}

/// The last photo that the model for objects has studied. That takes a second or
/// two, and after it each click is quick.
#[derive(Default)]
pub(crate) struct Studied(Mutex<Option<Study>>);

impl Studied {
    pub fn knows(&self, content: &Content) -> bool {
        let last = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        last.as_ref().is_some_and(|study| study.of == *content)
    }

    /// Lets go of it, unless it was made so recently that somebody is likely
    /// still about to click.
    pub fn forget(&self, but_since: Duration) {
        let mut last = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if last.as_ref().is_some_and(|study| study.made.elapsed() >= but_since) {
            *last = None;
        }
    }
}

/// What the model for objects makes of a photo, which the last one is kept of.
pub(crate) fn study(
    runtime: &Runtime,
    studied: &Studied,
    content: &Content,
    picture: &Picture,
) -> Result<Arc<Vec<Answer>>> {
    // Whoever asks about the same photo meanwhile waits for this answer.
    let mut last = studied.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(study) = last.as_ref().filter(|study| study.of == *content) {
        return Ok(study.known.clone());
    }
    let side = OBJECT_SIDE as usize;
    let input = picture.planes(ALL, (side, side), USUAL)?;
    let input = Tensor::float(&[1, 3, side as i64, side as i64], input);
    let inputs = vec![("pixel_values", input)];
    let known = runtime.run(Skill::Objects, "vision_encoder.onnx", inputs, &OBJECT_LAYERS)?;
    let known = Arc::new(known);
    *last = Some(Study { of: *content, known: known.clone(), made: Instant::now() });
    Ok(known)
}

/// The side of the picture that the model for objects looks at.
const OBJECT_SIDE: f32 = 1024.0;
const OBJECT_LAYERS: [&str; 3] = ["image_embeddings.0", "image_embeddings.1", "image_embeddings.2"];

pub(crate) fn find(
    runtime: &Runtime,
    studied: &Studied,
    content: &Content,
    picture: &Picture,
    what: &Find,
) -> Result<Map> {
    let (found, size) = match what {
        Find::Subject => subject(runtime, studied, content, picture)?,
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

/// Something the model for people has recognised. It knows other things too.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Thing {
    kind: usize,
    sure: f32,
    area: Area,
}

/// What a photo is about: the things that stand out most, each cut out on its own.
fn subject(
    runtime: &Runtime,
    studied: &Studied,
    content: &Content,
    picture: &Picture,
) -> Result<Found> {
    let mut all: Option<Found> = None;
    let mut bodies: Option<Vec<f32>> = None;
    for Thing { kind, area, .. } in standing_out(&things(runtime, picture)?) {
        let pieces = pieces(runtime, studied, content, picture, Some(area), &[])?;
        // The whole of it, and not only the shirt.
        let whole = |(score, (found, size)): &(f32, Found)| {
            score * shared(&area, &around(found, *size)) * clear(found).sqrt()
        };
        let best = pieces.into_iter().max_by(|a, b| whole(a).total_cmp(&whole(b)));
        let (_, (found, size)) = best.context("the model has failed")?;
        match &mut all {
            Some((all, _)) => all.iter_mut().zip(found).for_each(|(a, v)| *a = a.max(v)),
            None => all = Some((found, size)),
        }
        if kind == PERSON {
            let bodies = bodies.get_or_insert_with(|| vec![0.0; picture.width * picture.height]);
            add_person(runtime, picture, area, &[], bodies)?;
        }
    }
    let Some((mut all, size)) = all else {
        return something(runtime, studied, content, picture);
    };
    // What cuts things out goes by their colours, and may stop where the shirt does.
    if let Some(bodies) = bodies {
        let bodies = scaled_plane(&bodies, (picture.width, picture.height), size)?;
        all.iter_mut().zip(bodies).for_each(|(a, v)| *a = a.max(v));
    }
    Ok((all, size))
}

/// Everything that was recognised, the surest first.
fn things(runtime: &Runtime, picture: &Picture) -> Result<Vec<Thing>> {
    let mut found = Vec::new();
    for part in parts(picture.width as f32 / picture.height as f32) {
        let answers = recognised(runtime, picture, part)?;
        let kinds = answers[0].values.as_chunks::<KINDS>().0;
        let boxes = answers[1].values.as_chunks::<4>().0;
        found.extend(kinds.iter().zip(boxes).filter_map(|(kinds, [x, y, w, h])| {
            let kind = (0..KINDS).max_by(|a, b| kinds[*a].total_cmp(&kinds[*b]))?;
            let sure = 1.0 / (1.0 + (-kinds[kind]).exp());
            let area = [x - w / 2.0, y - h / 2.0, x + w / 2.0, y + h / 2.0];
            let is_sure = sure > if LIVELY.contains(&kind) { SURE } else { RECOGNISED };
            let area = whole_in(part, area).filter(|_| is_sure)?;
            Some(Thing { kind, sure, area })
        }));
    }
    found.sort_by(|a, b| b.sure.total_cmp(&a.sure));
    Ok(without_repeats(found))
}

/// Often the same thing is found several times, or a part of it. The largest of these
/// stays, unless it is a lot less sure.
fn without_repeats(found: Vec<Thing>) -> Vec<Thing> {
    let size = |t: &Thing| (t.area[2] - t.area[0]) * (t.area[3] - t.area[1]);
    let mut known: Vec<Thing> = Vec::new();
    for thing in found {
        let is_same = |k: &Thing| k.kind == thing.kind && covered(&k.area, &thing.area) > 0.7;
        if !known.iter().any(is_same) {
            known.push(thing);
        } else if known.iter().filter(|k| is_same(k)).all(|k| {
            let is_other = shared(&k.area, &thing.area) < SAME;
            is_other && size(&thing) > size(k) && thing.sure > k.sure * 0.6
        }) {
            known.retain(|k| !is_same(k));
            known.push(thing);
        }
    }
    known
}

/// The model sees a square. A photo that is stretched to one is not easy to recognise,
/// so it also gets a square from each end, just as it is.
fn parts(shape: f32) -> Vec<Area> {
    let (w, h) = ((1.0 / shape).min(1.0), shape.min(1.0));
    let mut parts = vec![ALL];
    if w.min(h) < 0.95 {
        parts.extend([[0.0, 0.0, w, h], [1.0 - w, 1.0 - h, 1.0, 1.0]]);
    }
    parts
}

/// Where something in a part is in the whole photo, unless the part cuts it off.
fn whole_in(part: Area, area: Area) -> Option<Area> {
    let size = [part[2] - part[0], part[3] - part[1]];
    let cut = |i: usize| match i {
        0 | 1 => area[i] < 0.01 && part[i] > 0.0,
        _ => area[i] > 0.99 && part[i] < 1.0,
    };
    if (0..4).any(cut) {
        return None;
    }
    Some(std::array::from_fn(|i| (part[i % 2] + area[i] * size[i % 2]).clamp(0.0, 1.0)))
}

/// How much of the smaller of two areas is in the other.
fn covered(a: &Area, b: &Area) -> f32 {
    let size = |a: &Area| (a[2] - a[0]).max(0.0) * (a[3] - a[1]).max(0.0);
    let both = size(&[a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]);
    both / size(a).min(size(b)).max(1e-9)
}

/// How sure the model has to be of a thing that a photo may be about.
const RECOGNISED: f32 = 0.35;
/// People, things that drive or fly, and animals. Photos are often about them, so less
/// is enough for these.
const LIVELY: std::ops::Range<usize> = 0..24;
/// Things that others sit on or stand by: benches, chairs, sofas, beds and tables.
const FURNITURE: [usize; 5] = [13, 56, 57, 59, 60];
/// Most things that a photo is about.
const MOST_THINGS: usize = 8;

/// Large things in the middle are what a photo is about, along with others that
/// stand out nearly as much.
fn standing_out(things: &[Thing]) -> Vec<Thing> {
    let weight = |t: &Thing| {
        let [left, top, right, bottom] = t.area;
        let size = ((right - left) * (bottom - top)).sqrt();
        let (x, y) = ((left + right) / 2.0 - 0.5, (top + bottom) / 2.0 - 0.5);
        let central = (-(x * x + y * y) / (2.0 * 0.28 * 0.28)).exp();
        let kind = match t.kind {
            PERSON => 2.0,
            kind if FURNITURE.contains(&kind) => 0.4,
            _ => 1.0,
        };
        t.sure.sqrt() * size * central * kind
    };
    let most = things.iter().map(weight).fold(0.0, f32::max);
    // Something tiny near the edge is not it.
    let least = (most * 0.4).max(0.015);
    let mut chosen: Vec<Thing> = Vec::new();
    for thing in things.iter().filter(|t| weight(t) > least) {
        let is_new = chosen.iter().all(|c| shared(&c.area, &thing.area) < SAME);
        if chosen.len() < MOST_THINGS && is_new {
            chosen.push(*thing);
        }
    }
    chosen
}

/// Whatever is in one piece around the middle, if nothing was recognised.
fn something(
    runtime: &Runtime,
    studied: &Studied,
    content: &Content,
    picture: &Picture,
) -> Result<Found> {
    let mut best: Option<(f32, Found)> = None;
    for y in [0.35, 0.5, 0.65] {
        for x in [0.3, 0.4, 0.5, 0.6, 0.7] {
            let pick = Pick { at: [x, y], inside: true };
            for (score, (found, size)) in pieces(runtime, studied, content, picture, None, &[pick])?
            {
                let mut value = score * piece(&found, size) * clear(&found);
                if best.as_ref().is_none_or(|(most, _)| value > *most) {
                    value *= (contrast(picture, &found, size)? / 0.3).min(1.0);
                }
                if best.as_ref().is_none_or(|(most, _)| value > *most) {
                    best = Some((value, (found, size)));
                }
            }
        }
    }
    let found = best.filter(|(value, _)| *value > 0.25).map(|(_, found)| found);
    Ok(found.unwrap_or_else(|| (vec![0.0; 4], (2, 2))))
}

/// How much of what is covered is so without doubt.
fn clear(found: &[f32]) -> f32 {
    let count = |least: f32| found.iter().filter(|v| **v > least).count() as f32;
    count(0.8) / count(0.2).max(1.0)
}

/// How different the colours of a piece are from those right around it.
fn contrast(picture: &Picture, found: &[f32], size: (usize, usize)) -> Result<f32> {
    let pixels = picture.pixels(ALL, size)?;
    let [left, top, right, bottom] = around(found, size);
    let (w, h) = ((right - left) * 0.25 + 0.02, (bottom - top) * 0.25 + 0.02);
    let near = [left - w, top - h, right + w, bottom + h];
    let (mut inside, mut outside) = ([0.0f32; 4], [0.0f32; 4]);
    for (i, (v, p)) in found.iter().zip(&pixels).enumerate() {
        let x = (i % size.0) as f32 / size.0 as f32;
        let y = (i / size.0) as f32 / size.1 as f32;
        if x < near[0] || y < near[1] || x > near[2] || y > near[3] {
            continue;
        }
        let sum = if *v > 0.5 { &mut inside } else { &mut outside };
        (0..3).for_each(|c| sum[c] += p[c]);
        sum[3] += 1.0;
    }
    let mean = |s: [f32; 4], c: usize| s[c] / s[3].max(1.0);
    let off = (0..3).map(|c| (mean(inside, c) - mean(outside, c)).powi(2)).sum::<f32>();
    Ok(off.sqrt())
}

/// The area around what is covered.
fn around(found: &[f32], (width, height): (usize, usize)) -> Area {
    let mut area = [1.0f32, 1.0, 0.0, 0.0];
    for (i, _) in found.iter().enumerate().filter(|(_, v)| **v > 0.5) {
        let (x, y) = ((i % width) as f32 / width as f32, (i / width) as f32 / height as f32);
        let (right, bottom) = (x + 1.0 / width as f32, y + 1.0 / height as f32);
        area = [area[0].min(x), area[1].min(y), area[2].max(right), area[3].max(bottom)];
    }
    area
}

/// How much a piece looks like a thing rather than like a part of what is behind:
/// neither tiny nor most of the photo, near the middle, and not cut off by the edges.
fn piece(found: &[f32], (width, height): (usize, usize)) -> f32 {
    let (mut size, mut edge, mut x, mut y) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for (i, _) in found.iter().enumerate().filter(|(_, v)| **v > 0.5) {
        let (column, row) = (i % width, i / width);
        size += 1.0;
        x += column as f32;
        y += row as f32;
        if column == 0 || row == 0 || column == width - 1 || row == height - 1 {
            edge += 1.0;
        }
    }
    if size == 0.0 {
        return 0.0;
    }
    let share = size / (width * height) as f32;
    let (x, y) = (x / size / width as f32 - 0.5, y / size / height as f32 - 0.5);
    let central = (-(x * x + y * y) / (2.0 * 0.22 * 0.22)).exp();
    let cut_off = edge / (2 * (width + height)) as f32;
    let [left, top, right, bottom] = around(found, (width, height));
    let edges = [left <= 0.0, top <= 0.0, right >= 1.0, bottom >= 1.0];
    // What reaches the edge is mostly behind everything.
    let edges = match edges.iter().filter(|e| **e).count() {
        0 => 1.0,
        1 => 0.3,
        _ => return 0.0,
    };
    let fits = (share / 0.01).min(1.0) * ((0.6 - share) / 0.2).clamp(0.0, 1.0);
    share.powf(0.25) * fits * central * edges * (1.0 - cut_off * 4.0).max(0.0)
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
    let answers = recognised(runtime, picture, ALL)?;
    let mut found = vec![0.0f32; picture.width * picture.height];
    for area in persons(&answers[0].values, &answers[1].values) {
        add_person(runtime, picture, area, parts, &mut found)?;
    }
    Ok((found, (picture.width, picture.height)))
}

/// Adds somebody, or these parts of them, to what is covered of a picture.
fn add_person(
    runtime: &Runtime,
    picture: &Picture,
    area: Area,
    parts: &[Body],
    found: &mut [f32],
) -> Result<()> {
    const CLOSE: usize = 256;
    let (width, height) = (picture.width, picture.height);
    let area = roomy(area, (width, height));
    let pixels = picture.pixels(area, (CLOSE, CLOSE))?;
    let input =
        Tensor::float(&[1, CLOSE as i64, CLOSE as i64, 3], pixels.into_iter().flatten().collect());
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
    Ok(())
}

/// What the model says about 300 places: which of its kinds each is, and where.
fn recognised(runtime: &Runtime, picture: &Picture, part: Area) -> Result<Vec<Answer>> {
    const SIDE: usize = 640;
    let input = picture.planes(part, (SIDE, SIDE), [[0.0; 3], [1.0; 3]])?;
    let input = Tensor::float(&[1, 3, SIDE as i64, SIDE as i64], input);
    let inputs = vec![("pixel_values", input)];
    runtime.run(Skill::People, "people.onnx", inputs, &["logits", "pred_boxes"])
}

/// Where there are people, from that.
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
    let all = pieces(runtime, studied, content, picture, area, picks)?;
    let best = all.into_iter().max_by(|a, b| a.0.total_cmp(&b.0));
    best.map(|(_, found)| found).context("the model has failed")
}

/// The same with all that it offers: a part, a larger part and the whole, and how
/// good each is.
fn pieces(
    runtime: &Runtime,
    studied: &Studied,
    content: &Content,
    picture: &Picture,
    area: Option<Area>,
    picks: &[Pick],
) -> Result<Vec<(f32, Found)>> {
    const SIDE: f32 = OBJECT_SIDE;
    const LAYERS: [&str; 3] = OBJECT_LAYERS;
    let known = study(runtime, studied, content, picture)?;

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
    let (scores, masks) = (&answers[0].values, &answers[1]);
    let [.., rows, columns] = masks.shape[..] else { anyhow::bail!("an odd answer") };
    let share = |m: &[f32]| m.iter().map(|v| 1.0 / (1.0 + (-v).exp())).collect();
    let masks = masks.values.chunks_exact(rows * columns).map(share);
    Ok(scores.iter().zip(masks).map(|(score, m)| (*score, (m, (columns, rows)))).collect())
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
    fn what_was_studied_is_kept_for_a_while() {
        let studied = Studied::default();
        let (this, other) = ([1; 16], [2; 16]);
        assert!(!studied.knows(&this));
        let made = Instant::now() - Duration::from_secs(10);
        *studied.0.lock().unwrap() = Some(Study { of: this, known: Arc::default(), made });
        assert!(studied.knows(&this) && !studied.knows(&other));
        // Somebody may still be about to click.
        studied.forget(Duration::from_secs(45));
        assert!(studied.knows(&this));
        studied.forget(Duration::from_secs(5));
        assert!(!studied.knows(&this));
    }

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

    fn thing(kind: usize, sure: f32, area: Area) -> Thing {
        Thing { kind, sure, area }
    }

    #[test]
    fn the_same_thing_counts_once() {
        let car = thing(2, 0.58, [0.2, 0.4, 0.8, 0.7]);
        // Another one far behind it, or its number plate.
        let small = thing(2, 0.6, [0.4, 0.45, 0.45, 0.5]);
        let again = thing(2, 0.4, [0.21, 0.4, 0.8, 0.71]);
        let beside = thing(2, 0.4, [0.85, 0.4, 1.0, 0.6]);
        let driver = thing(PERSON, 0.3, [0.4, 0.42, 0.5, 0.55]);
        let found = without_repeats(vec![small, car, again, beside, driver]);
        assert_eq!(found, [car, beside, driver]);
        // Something large that is hardly there does not count.
        let doubt = thing(2, 0.21, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(without_repeats(vec![small, doubt]), [small]);
    }

    #[test]
    fn large_things_in_the_middle_stand_out() {
        let person = thing(PERSON, 0.4, [0.35, 0.2, 0.55, 0.9]);
        let friend = thing(PERSON, 0.3, [0.6, 0.25, 0.8, 0.9]);
        let car = thing(2, 0.7, [0.0, 0.3, 0.2, 0.4]);
        let bench = thing(FURNITURE[0], 0.7, [0.3, 0.6, 0.7, 0.9]);
        assert_eq!(standing_out(&[car, bench, person, friend]), [person, friend]);
        assert_eq!(standing_out(&[bench]), [bench]);
        // Far away and at the edge.
        assert!(standing_out(&[thing(PERSON, 0.3, [0.0, 0.5, 0.01, 0.53])]).is_empty());
    }

    #[test]
    fn long_photos_are_looked_at_in_parts() {
        assert_eq!(parts(1.0), [ALL]);
        let [_, left, right] = parts(1.5)[..] else { panic!("three parts") };
        let third = 2.0 / 3.0;
        assert!((left[2] - third).abs() < 1e-6 && left[3] == 1.0);
        assert!((right[0] - (1.0 - third)).abs() < 1e-6 && right[2] == 1.0);
        let [_, top, _] = parts(1.0 / 1.5)[..] else { panic!("three parts") };
        assert!(top[2] == 1.0 && (top[3] - third).abs() < 1e-6);

        let found = whole_in(right, [0.5, 0.2, 1.0, 1.0]).unwrap();
        assert!((found[0] - third).abs() < 1e-6 && found[1..] == [0.2, 1.0, 1.0]);
        // Cut in two by the part's own edge, and not by the photo's.
        assert_eq!(whole_in(right, [0.0, 0.2, 0.4, 1.0]), None);
        assert!(whole_in(left, [0.0, 0.2, 0.4, 1.0]).is_some());
    }

    #[test]
    fn a_guess_is_in_one_piece_and_away_from_the_edges() {
        let size = (60, 40);
        let covers = |area: [usize; 4]| -> Vec<f32> {
            let inside = |x: usize, y: usize| {
                (area[0]..area[2]).contains(&x) && (area[1]..area[3]).contains(&y)
            };
            (0..60 * 40).map(|i| f32::from(u8::from(inside(i % 60, i / 60)))).collect()
        };
        let post = covers([26, 10, 34, 30]);
        let sky = covers([0, 0, 60, 16]);
        let bush = covers([0, 10, 8, 30]);
        assert_eq!(around(&post, size), [26.0 / 60.0, 0.25, 34.0 / 60.0, 0.75]);
        assert!(piece(&post, size) > piece(&bush, size) * 3.0);
        assert_eq!((piece(&sky, size), piece(&covers([0; 4]), size)), (0.0, 0.0));
        assert!(clear(&post) == 1.0 && clear(&vec![0.5; 60 * 40]) == 0.0);
    }
}
