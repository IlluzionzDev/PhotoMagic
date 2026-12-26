//! Brings Lightroom's masks across.
//!
//! What its numbers mean was worked out from presets people have published. A
//! mask that uses something unknown is left out whole and reported: with a part
//! missing it could cover the wrong half of the photo.

use std::collections::BTreeMap;

use pm_edit::{Combine, Dab, Local, LocalSlider, MOST_MASKS, Mask, Part, Shape, Stroke};

use crate::lua::Data;

/// The settings that hold masks, and the switch for each. The first is the only
/// one that newer versions write.
pub const LISTS: [(&str, &str); 4] = [
    ("MaskGroupBasedCorrections", "EnableMaskGroupBasedCorrections"),
    ("GradientBasedCorrections", "EnableGradientBasedCorrections"),
    ("CircularGradientBasedCorrections", "EnableCircularGradientBasedCorrections"),
    ("PaintBasedCorrections", "EnablePaintBasedCorrections"),
];

/// A slider, its names in newer and older presets, and what 1 stands for.
const SLIDERS: [(LocalSlider, &[&str], f32); 17] = [
    (LocalSlider::Temperature, &["LocalTemperature"], 100.0),
    (LocalSlider::Tint, &["LocalTint"], 100.0),
    (LocalSlider::Exposure, &["LocalExposure2012", "LocalExposure"], 4.0),
    (LocalSlider::Contrast, &["LocalContrast2012", "LocalContrast"], 100.0),
    (LocalSlider::Highlights, &["LocalHighlights2012"], 100.0),
    (LocalSlider::Shadows, &["LocalShadows2012"], 100.0),
    (LocalSlider::Whites, &["LocalWhites2012"], 100.0),
    (LocalSlider::Blacks, &["LocalBlacks2012"], 100.0),
    (LocalSlider::Texture, &["LocalTexture"], 100.0),
    (LocalSlider::Clarity, &["LocalClarity2012", "LocalClarity"], 100.0),
    (LocalSlider::Dehaze, &["LocalDehaze"], 100.0),
    (LocalSlider::Hue, &["LocalHue"], 180.0),
    (LocalSlider::Saturation, &["LocalSaturation"], 100.0),
    (LocalSlider::ColourHue, &["LocalToningHue"], 1.0),
    (LocalSlider::ColourStrength, &["LocalToningSaturation"], 100.0),
    (LocalSlider::Sharpness, &["LocalSharpness"], 100.0),
    (LocalSlider::Noise, &["LocalLuminanceNoise"], 100.0),
];

/// Adjustments that masks here do not have.
const UNKNOWN: [(&str, &str); 4] = [
    ("LocalMoire", "Moiré in masks"),
    ("LocalDefringe", "Defringe in masks"),
    ("LocalGrain", "Grain in masks"),
    ("LocalPointColors", "Point colour in masks"),
];

/// Half of the width and of the height, in halves of the diagonal. A preset
/// does not say what shape its photo had, so this goes by the usual 3:2.
const HALF: [f32; 2] = [0.832_05, 0.554_7];

fn number(data: &Data, name: &str) -> Option<f32> {
    let text = data.get(name)?.text()?.trim().trim_start_matches('+');
    text.parse().ok().filter(|v: &f32| v.is_finite())
}

fn flag(data: &Data, name: &str) -> Option<bool> {
    let text = data.get(name)?.text()?.trim();
    Some(text.eq_ignore_ascii_case("true") || text == "1")
}

fn items<'a>(data: &'a Data, name: &str) -> impl Iterator<Item = &'a Data> {
    let entries: &[_] = match data.get(name) {
        Some(Data::Table(entries)) => entries,
        _ => &[],
    };
    entries.iter().filter(|(name, _)| name.is_none()).map(|(_, item)| item)
}

/// Reads every mask in the lists. The second part names what was left out.
pub fn read(
    lists: &BTreeMap<String, Data>,
    is_off: impl Fn(&str) -> bool,
) -> (Vec<Mask>, Vec<String>) {
    let (mut masks, mut missing) = (Vec::new(), Vec::new());
    // Newer versions repeat nothing in the older lists.
    let newest = LISTS.iter().take(1).any(|(name, _)| lists.contains_key(*name));
    for (name, switch) in LISTS.iter().take(if newest { 1 } else { LISTS.len() }) {
        if is_off(switch) {
            continue;
        }
        for correction in lists.get(*name).into_iter().flat_map(corrections) {
            match mask(correction, &mut missing) {
                Ok(mut mask) => {
                    if mask.name.is_empty() {
                        mask.name = format!("Mask {}", masks.len() + 1);
                    }
                    masks.push(mask);
                }
                Err(why) => missing.push(why.into()),
            }
        }
    }
    if masks.len() > MOST_MASKS {
        masks.truncate(MOST_MASKS);
        missing.push(format!("Masks beyond the first {MOST_MASKS}"));
    }
    (masks, missing)
}

fn corrections(list: &Data) -> impl Iterator<Item = &Data> {
    let entries: &[_] = if let Data::Table(entries) = list { entries } else { &[] };
    entries.iter().filter(|(name, _)| name.is_none()).map(|(_, item)| item)
}

fn mask(correction: &Data, missing: &mut Vec<String>) -> Result<Mask, &'static str> {
    let mut parts: Vec<Part> = Vec::new();
    // Strokes that are not grouped belong to one brush.
    let mut loose = Vec::new();
    for item in items(correction, "CorrectionMasks") {
        if flag(item, "MaskActive") == Some(false) {
            continue;
        }
        let kind = item.get("What").and_then(Data::text).unwrap_or_default();
        let shape = match kind.trim_start_matches("Mask/") {
            "Paint" => {
                strokes(item, &mut loose);
                continue;
            }
            "Aggregate" => {
                let mut strokes_here = Vec::new();
                for stroke in items(item, "Masks") {
                    if stroke.get("What").and_then(Data::text) != Some("Mask/Paint") {
                        return Err("Masks of an unknown kind");
                    }
                    strokes(stroke, &mut strokes_here);
                }
                Shape::Brush { strokes: strokes_here }
            }
            "Gradient" => gradient(item).ok_or("Masks")?,
            "CircularGradient" => ellipse(item).ok_or("Masks")?,
            "RangeMask" => {
                let range = item.get("CorrectionRangeMask").ok_or("Masks")?;
                luminance(range)?.ok_or("Masks")?
            }
            "Image" => return Err("AI masks"),
            _ => return Err("Masks of an unknown kind"),
        };
        // Before masks could be inverted, ellipses worked on what is outside
        // unless they were flipped.
        let mut inverted = flag(item, "MaskInverted").unwrap_or_else(|| {
            matches!(shape, Shape::Radial { .. }) && flag(item, "Flipped") != Some(true)
        });
        if let Some(range) = item.get("CorrectionRangeMask") {
            inverted ^= flag(range, "Invert") == Some(true);
        }
        let is_taken_away = number(item, "MaskValue") == Some(0.0);
        let how = match (number(item, "MaskBlendMode") == Some(1.0), is_taken_away) {
            (false, _) => Combine::Add,
            // What Lightroom stores for "intersect".
            (true, true) if inverted => {
                inverted = false;
                Combine::Intersect
            }
            (true, true) => Combine::Subtract,
            (true, false) => Combine::Intersect,
        };
        parts.push(Part { how, inverted, shape });
    }
    if !loose.is_empty() {
        parts.insert(0, Shape::Brush { strokes: loose }.into());
    }
    if parts.is_empty() {
        return Err("Masks");
    }
    // Before 2021, a range belonged to the whole mask and narrowed it down.
    if let Some(range) = correction.get("CorrectionRangeMask")
        && let Some(shape) = luminance(range)?
    {
        let inverted = flag(range, "Invert") == Some(true);
        parts.push(Part { how: Combine::Intersect, inverted, shape });
    }

    let mut adjust = Local::default();
    for (slider, names, scale) in SLIDERS {
        if let Some(value) = names.iter().find_map(|name| number(correction, name)) {
            slider.set(&mut adjust, value * scale);
        }
    }
    // A hue without any strength is only where the picker was left.
    if adjust.colour_strength == 0.0 {
        adjust.colour_hue = 0.0;
    }
    for (name, label) in UNKNOWN {
        let is_idle = match correction.get(name) {
            None => true,
            Some(Data::Text(text)) => text.trim().parse() == Ok(0.0f32) || text.trim().is_empty(),
            Some(Data::Table(entries)) => entries.is_empty(),
        };
        if !is_idle {
            missing.push(label.into());
        }
    }
    let name = correction.get("CorrectionName").and_then(Data::text).unwrap_or_default();
    Ok(Mask {
        id: 0,
        name: name.trim().to_owned(),
        on: flag(correction, "CorrectionActive") != Some(false),
        inverted: false,
        amount: number(correction, "CorrectionAmount").unwrap_or(1.0) * 100.0,
        parts,
        adjust,
    })
}

fn gradient(item: &Data) -> Option<Shape> {
    let at = |x: &str, y: &str| Some([number(item, x)?, number(item, y)?]);
    Some(Shape::Linear { from: at("FullX", "FullY")?, to: at("ZeroX", "ZeroY")? })
}

fn ellipse(item: &Data) -> Option<Shape> {
    let get = |name: &str| number(item, name);
    let (left, right) = (get("Left")?, get("Right")?);
    let (top, bottom) = (get("Top")?, get("Bottom")?);
    Some(Shape::Radial {
        centre: [(left + right) / 2.0, (top + bottom) / 2.0],
        radius: [(right - left).abs() * HALF[0], (bottom - top).abs() * HALF[1]],
        angle: get("Angle").unwrap_or(0.0),
        feather: get("Feather").unwrap_or(50.0),
    })
}

/// Nothing if the range is switched off.
fn luminance(range: &Data) -> Result<Option<Shape>, &'static str> {
    match number(range, "Type") {
        None | Some(0.0) => return Ok(None),
        // The numbers that stand for the colours are not explained anywhere.
        Some(1.0) => return Err("Colour range masks"),
        Some(2.0) => {}
        _ => return Err("Depth range masks"),
    }
    let written = range.get("LumRange").and_then(Data::text).unwrap_or_default();
    let ends: Vec<f32> = written.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    // Where it starts, is full, is no longer full, and ends.
    let [start, low, high, end] = match ends[..] {
        [start, low, high, end] => [start, low, high, end],
        _ => {
            let low = number(range, "LumMin").unwrap_or(0.0);
            let high = number(range, "LumMax").unwrap_or(1.0);
            // How far the older feather reaches is a guess.
            let fade = number(range, "LumFeather").unwrap_or(0.5) / 2.0;
            [(low - fade).max(0.0), low, high, (high + fade).min(1.0)]
        }
    };
    Ok(Some(Shape::Luminance {
        range: [low * 100.0, high * 100.0],
        falloff: [(low - start) * 100.0, (end - high) * 100.0],
    }))
}

/// Adds the strokes of one line. The size can change along the way.
fn strokes(item: &Data, all: &mut Vec<Stroke>) {
    let get = |name: &str| number(item, name);
    let value = get("MaskValue").unwrap_or(1.0);
    // Sizes are fractions of the long side.
    let size = |radius: f32| radius * 2.0 * HALF[0];
    let feather = |hardness: f32| (1.0 - hardness) * 100.0;
    let mut now = Stroke {
        size: size(get("Radius").unwrap_or(0.05)),
        feather: feather(get("CenterWeight").unwrap_or(0.0)),
        flow: get("Flow").unwrap_or(1.0) * 100.0,
        density: if value > 0.0 { value * 100.0 } else { 100.0 },
        erase: value == 0.0,
        ..Default::default()
    };
    let mut line: Vec<Dab> = Vec::new();
    let mut finish = |stroke: &Stroke, line: &mut Vec<Dab>| {
        if !line.is_empty() {
            all.push(Stroke { path: line.drain(..).collect(), ..stroke.clone() });
        }
    };
    for dab in items(item, "Dabs").filter_map(Data::text) {
        let mut words = dab.split_whitespace();
        let what = words.next().unwrap_or_default();
        let numbers: Vec<f32> = words.filter_map(|w| w.parse().ok()).collect();
        match (what, &numbers[..]) {
            ("d", &[x, y]) => line.push(Dab::new([x, y], 1.0)),
            ("M", &[x, y]) => {
                finish(&now, &mut line);
                line.push(Dab::new([x, y], 1.0));
            }
            // Pens change the size all the time. Small steps cannot be seen.
            ("r", &[radius]) if (size(radius) / now.size - 1.0).abs() > 0.1 => {
                let last = line.last().copied();
                finish(&now, &mut line);
                line.extend(last);
                now.size = size(radius);
            }
            ("h", &[hardness]) => {
                finish(&now, &mut line);
                now.feather = feather(hardness);
            }
            _ => {}
        }
    }
    finish(&now, &mut line);
}
