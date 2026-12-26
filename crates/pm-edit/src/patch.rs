//! Partial edits. Presets, copy and paste, and sync are all the same thing: a
//! few settings by name, laid over whatever a photo already has.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::curve::{curve_table, look_up};
use crate::identity::Identity;
use crate::{CurvePoint, Mask, Settings, Spot};

/// Settings that belong together when copying or making a preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Profile,
    WhiteBalance,
    Light,
    Presence,
    Curve,
    Mixer,
    PointColour,
    Grading,
    Sharpening,
    Noise,
    /// What a trained model does. It takes long and suits only some photos, so it is
    /// apart from the rest.
    Denoise,
    Lens,
    Transform,
    Blur,
    Vignette,
    Grain,
    Calibration,
    Masks,
    Spots,
    Crop,
}

impl Group {
    pub const ALL: [Self; 20] = [
        Self::Profile,
        Self::WhiteBalance,
        Self::Light,
        Self::Presence,
        Self::Curve,
        Self::Mixer,
        Self::PointColour,
        Self::Grading,
        Self::Sharpening,
        Self::Noise,
        Self::Denoise,
        Self::Lens,
        Self::Transform,
        Self::Blur,
        Self::Vignette,
        Self::Grain,
        Self::Calibration,
        Self::Masks,
        Self::Spots,
        Self::Crop,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Profile => "Profile and black and white",
            Self::WhiteBalance => "White balance",
            Self::Light => "Light",
            Self::Presence => "Presence and saturation",
            Self::Curve => "Curve",
            Self::Mixer => "Colour mixer",
            Self::PointColour => "Point colour",
            Self::Grading => "Colour grading",
            Self::Sharpening => "Sharpening",
            Self::Noise => "Noise reduction",
            Self::Denoise => "AI denoise",
            Self::Lens => "Lens corrections",
            Self::Transform => "Transform",
            Self::Blur => "Lens blur",
            Self::Vignette => "Vignette",
            Self::Grain => "Grain",
            Self::Calibration => "Calibration",
            Self::Masks => "Masks",
            Self::Spots => "Healing and red-eye",
            Self::Crop => "Crop and rotation",
        }
    }

    /// The settings in this group, by name.
    pub fn keys(self) -> &'static [&'static str] {
        match self {
            Self::Profile => &["profile", "monochrome"],
            Self::WhiteBalance => &["white_balance"],
            Self::Light => {
                &["exposure", "contrast", "highlights", "shadows", "whites", "blacks", "hdr"]
            }
            Self::Presence => &["texture", "clarity", "dehaze", "vibrance", "saturation"],
            Self::Curve => &[
                "curve",
                "curve_red",
                "curve_green",
                "curve_blue",
                "curve_highlights",
                "curve_lights",
                "curve_darks",
                "curve_shadows",
                "curve_splits",
            ],
            Self::Mixer => &["mixer_hue", "mixer_saturation", "mixer_luminance", "grey_mix"],
            Self::PointColour => &["point_colours"],
            Self::Grading => &[
                "grade_shadows",
                "grade_midtones",
                "grade_highlights",
                "grade_global",
                "grade_blending",
                "grade_balance",
            ],
            Self::Sharpening => {
                &["sharpen_amount", "sharpen_radius", "sharpen_detail", "sharpen_masking"]
            }
            Self::Denoise => &["denoise"],
            Self::Noise => &[
                "noise_luminance",
                "noise_detail",
                "noise_contrast",
                "noise_colour",
                "noise_colour_detail",
                "noise_colour_smoothness",
            ],
            Self::Lens => &[
                "lens_corrections",
                "lens",
                "lens_distortion",
                "lens_vignetting",
                "remove_fringes",
                "defringe_purple",
                "defringe_purple_hues",
                "defringe_green",
                "defringe_green_hues",
                "distortion",
                "vignetting",
                "vignetting_midpoint",
            ],
            Self::Transform => &[
                "upright",
                "perspective_vertical",
                "perspective_horizontal",
                "perspective_rotate",
                "perspective_aspect",
                "perspective_scale",
                "perspective_x",
                "perspective_y",
            ],
            Self::Blur => &["blur_amount", "blur_focus", "blur_range", "blur_highlights"],
            Self::Vignette => &[
                "vignette_amount",
                "vignette_midpoint",
                "vignette_roundness",
                "vignette_feather",
                "vignette_highlights",
            ],
            Self::Grain => &["grain_amount", "grain_size", "grain_roughness"],
            Self::Calibration => {
                &["calibrate_shadows", "calibrate_red", "calibrate_green", "calibrate_blue"]
            }
            Self::Masks => &["masks"],
            Self::Spots => &["spots"],
            Self::Crop => &["turns", "crop"],
        }
    }

    /// Whether it usually makes sense to carry this over to another photo.
    pub fn suits_other_photos(self) -> bool {
        !matches!(self, Self::Denoise | Self::Crop | Self::Transform | Self::Masks | Self::Spots)
    }

    fn of(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|group| group.keys().contains(&key))
    }
}

/// Some settings and their values. Those that are missing are left alone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Patch(pub Map<String, Value>);

impl Patch {
    /// Everything in the chosen groups, including what is still at its default.
    pub fn copy(settings: &Settings, groups: &[Group]) -> Self {
        let mut map = settings.to_map();
        map.retain(|key, _| Group::of(key).is_some_and(|g| groups.contains(&g)));
        if let Some(upright) = map.get_mut("upright") {
            // The angles belong to the photo they were measured on.
            upright["angles"] = Value::Null;
        }
        Self(map)
    }

    /// What changed between two edits, for repeating it on other photos. Only the
    /// colours, wheels and so on that moved are included.
    pub fn difference(before: &Settings, after: &Settings) -> Self {
        let old = before.to_map();
        let mut map = after.changes_from(before);
        // Where a crop belongs differs from photo to photo.
        map.retain(|key, _| Group::of(key) != Some(Group::Crop));
        for (key, value) in &mut map {
            let is_curve = key.starts_with("curve") && key != "curve_splits";
            if is_curve || matches!(key.as_str(), "point_colours" | "masks" | "spots") {
                continue;
            }
            if let (Value::Array(new), Some(Value::Array(old))) = (&mut *value, old.get(key)) {
                for (new, old) in new.iter_mut().zip(old) {
                    if new == old {
                        *new = Value::Null;
                    }
                }
            }
            if key == "upright" {
                value["angles"] = Value::Null;
            }
        }
        Self(map)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The groups this touches.
    pub fn groups(&self) -> Vec<Group> {
        Group::ALL
            .into_iter()
            .filter(|group| group.keys().iter().any(|key| self.0.contains_key(*key)))
            .collect()
    }

    /// Lays these settings over `base`. An amount below 1 goes part of the way
    /// there, and above 1 goes further.
    pub fn apply(&self, base: &Settings, amount: f32) -> Settings {
        if amount == 1.0 {
            return base.with(&self.0);
        }
        if amount <= 0.0 {
            return base.clone();
        }
        let from = base.to_map();
        let mut changes = self.0.clone();
        for (key, value) in &mut changes {
            let Some(from) = from.get(key) else { continue };
            match key.as_str() {
                "curve" | "curve_red" | "curve_green" | "curve_blue" => {
                    scale_curve(from, value, amount);
                }
                // A hue is a direction. Only the strength should change.
                "grade_shadows" | "grade_midtones" | "grade_highlights" | "grade_global" => {
                    let hue = value.get(0).cloned();
                    scale(from, value, amount);
                    if let (Some(hue), Some(slot)) = (hue, value.get_mut(0)) {
                        *slot = hue;
                    }
                }
                "point_colours" => {
                    for point in value.as_array_mut().into_iter().flatten() {
                        for shift in ["hue_shift", "saturation_shift", "luminance_shift"] {
                            if let Some(v) = point.get_mut(shift) {
                                *v = Value::from(v.as_f64().unwrap_or(0.0) * f64::from(amount));
                            }
                        }
                    }
                }
                "profile" => {
                    if let Some(v) = value.get_mut("amount") {
                        *v = Value::from(v.as_f64().unwrap_or(100.0) * f64::from(amount));
                    }
                }
                // The adjustments stay as they are. Each mask has an amount.
                "masks" => {
                    for mask in value.as_array_mut().into_iter().flatten() {
                        if let Some(v) = mask.get_mut("amount") {
                            *v = Value::from(v.as_f64().unwrap_or(100.0) * f64::from(amount));
                        }
                    }
                }
                "white_balance" if from.is_null() => {}
                "upright" | "crop" | "turns" | "spots" => {}
                _ => scale(from, value, amount),
            }
        }
        base.with(&changes)
    }

    /// Carries these settings over to another photo. Its own masks and spots
    /// stay: the same ones are replaced, and the others added. `before` is what
    /// the photo they come from had until now, if this repeats a change to it.
    /// Whatever went away there goes away here as well.
    pub fn carry(&self, base: &Settings, before: Option<&Settings>) -> Settings {
        let mut new = self.apply(base, 1.0);
        let plain = Settings::default();
        let before = before.unwrap_or(&plain);
        if self.0.contains_key("masks") {
            new.masks = carry_list(&base.masks, &before.masks, &new.masks, &SAME_MASK);
        }
        if self.0.contains_key("spots") {
            new.spots = carry_list(&base.spots, &before.spots, &new.spots, &SAME_SPOT);
        }
        new.sanitised()
    }
}

impl Settings {
    /// After something was applied to a photo that was like `own`: its masks and
    /// spots stay, apart from those that are the same as new ones.
    pub fn keeping_lists_of(mut self, own: &Self) -> Self {
        self.masks = carry_list(&own.masks, &[], &self.masks, &SAME_MASK);
        self.spots = carry_list(&own.spots, &[], &self.spots, &SAME_SPOT);
        self.sanitised()
    }
}

/// Whether two are the same one with other settings.
type Alike<T> = fn(&T, &T) -> bool;

/// From the surest sign to the least.
const SAME_MASK: [Alike<Mask>; 3] = [
    |a, b| a.identity() == b.identity() && a.name == b.name,
    |a, b| a.identity() == b.identity(),
    |a, b| a.parts == b.parts,
];
const SAME_SPOT: [Alike<Spot>; 2] =
    [|a, b| a.identity() == b.identity(), |a, b| a.kind == b.kind && a.path == b.path];

/// What becomes of `theirs` when elsewhere `before` has turned into `after`.
fn carry_list<T: Clone + PartialEq>(
    theirs: &[T],
    before: &[T],
    after: &[T],
    alike: &[Alike<T>],
) -> Vec<T> {
    let find = |list: &[Option<T>], wanted: &T| {
        let mut ways = alike.iter();
        ways.find_map(|is_same| {
            list.iter().position(|t| t.as_ref().is_some_and(|t| is_same(t, wanted)))
        })
    };
    let mut theirs: Vec<Option<T>> = theirs.iter().cloned().map(Some).collect();
    let mut old: Vec<Option<T>> = before.iter().cloned().map(Some).collect();
    let mut placed = vec![None; theirs.len()];
    let mut added = Vec::new();
    // Those that kept their shape first, so that only the ones that moved are left.
    let mut moved = Vec::new();
    for new in after {
        let was = find(&old, new).and_then(|at| old[at].take());
        if was.as_ref() == Some(new) {
            continue;
        }
        match find(&theirs, new) {
            Some(at) => {
                theirs[at] = None;
                placed[at] = Some(new.clone());
            }
            None if was.is_none() => moved.push(new.clone()),
            None => added.push(new.clone()),
        }
    }
    // What is left of the old ones has got another shape, or is gone.
    let mut moved = moved.into_iter();
    for old in old.iter().flatten() {
        let new = moved.next();
        match find(&theirs, old) {
            Some(at) => {
                theirs[at] = None;
                placed[at] = new;
            }
            None => added.extend(new),
        }
    }
    added.extend(moved);
    theirs.into_iter().zip(placed).filter_map(|(old, new)| old.or(new)).chain(added).collect()
}

/// Moves every number in `to` along the line from its counterpart in `from`.
fn scale(from: &Value, to: &mut Value, amount: f32) {
    match (from, to) {
        (Value::Number(a), Value::Number(b)) => {
            let (Some(from), Some(to)) = (a.as_f64(), b.as_f64()) else { return };
            if let Some(n) = serde_json::Number::from_f64(from + (to - from) * f64::from(amount)) {
                *b = n;
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            a.iter().zip(b).for_each(|(from, to)| scale(from, to, amount));
        }
        (Value::Object(a), Value::Object(b)) => {
            for (key, to) in b {
                if let Some(from) = a.get(key) {
                    scale(from, to, amount);
                }
            }
        }
        _ => {}
    }
}

fn scale_curve(from: &Value, to: &mut Value, amount: f32) {
    let read = |v: &Value| serde_json::from_value::<Vec<CurvePoint>>(v.clone()).unwrap_or_default();
    let before = curve_table(&read(from));
    let after = read(to);
    // A straight line has no points of its own, so use those it replaces.
    let table = curve_table(&after);
    let at: Vec<f32> =
        if after.is_empty() { read(from) } else { after }.iter().map(|p| p.x).collect();
    let points: Vec<CurvePoint> = at
        .into_iter()
        .map(|x| {
            let start = look_up(&before, x);
            let y = start + (look_up(&table, x) - start) * amount;
            CurvePoint { x, y: y.clamp(0.0, 1.0) }
        })
        .collect();
    if let Ok(value) = serde_json::to_value(points) {
        *to = value;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Crop, Local, Mask, Shape, WhiteBalance};

    #[test]
    fn every_setting_is_in_exactly_one_group() {
        let mut grouped: Vec<&str> =
            Group::ALL.into_iter().flat_map(|g| g.keys()).copied().collect();
        grouped.sort_unstable();
        let map = Settings::default().to_map();
        let mut all: Vec<&str> = map.keys().map(String::as_str).collect();
        all.sort_unstable();
        assert_eq!(grouped, all);
    }

    #[test]
    fn pasting_changes_only_what_was_copied() {
        let source = Settings {
            exposure: 1.0,
            clarity: 30.0,
            crop: Some(Crop { width: 0.5, ..Crop::FULL }),
            ..Default::default()
        };
        let target =
            Settings { exposure: -1.0, contrast: 9.0, vibrance: 5.0, ..Default::default() };
        let pasted = Patch::copy(&source, &[Group::Light]).apply(&target, 1.0);
        // Contrast was zero on the source, and that is copied too.
        assert_eq!(pasted, Settings { exposure: 1.0, vibrance: 5.0, ..Default::default() });
        let everything = Patch::copy(&source, &Group::ALL);
        assert_eq!(everything.apply(&target, 1.0), source);
        assert_eq!(everything.groups(), Group::ALL);
    }

    #[test]
    fn the_amount_scales_from_nothing_to_double() {
        let preset = Settings {
            exposure: 0.5,
            shadows: 80.0,
            grade_shadows: [200.0, 20.0, 0.0],
            curve: vec![[0.0, 0.1].into(), [0.5, 0.6].into(), [1.0, 1.0].into()],
            ..Default::default()
        };
        let patch = Patch::copy(&preset, &[Group::Light, Group::Grading, Group::Curve]);
        let base = Settings { exposure: 1.0, saturation: 7.0, ..Default::default() };
        assert_eq!(patch.apply(&base, 0.0), base);
        let half = patch.apply(&base, 0.5);
        assert_eq!((half.exposure, half.shadows, half.saturation), (0.75, 40.0, 7.0));
        assert_eq!(half.grade_shadows, [200.0, 10.0, 0.0]);
        assert!((half.curve[0].y - 0.05).abs() < 1e-3, "{:?}", half.curve);
        let double = patch.apply(&base, 2.0);
        assert_eq!((double.exposure, double.shadows), (0.0, 100.0), "limits still hold");
        assert!((double.curve[1].y - 0.7).abs() < 1e-3);
    }

    #[test]
    fn an_explicit_as_shot_white_balance_is_kept_apart_from_no_opinion() {
        let warm = Some(WhiteBalance { kelvin: 7000.0, tint: 0.0 });
        let target = Settings { white_balance: warm, ..Default::default() };
        let as_shot = Patch::copy(&Settings::default(), &[Group::WhiteBalance]);
        assert_eq!(as_shot.apply(&target, 1.0).white_balance, None);
        assert_eq!(Patch::default().apply(&target, 1.0).white_balance, warm);
    }

    #[test]
    fn a_gap_in_a_list_leaves_that_entry_alone() {
        let mut base = Settings::default();
        base.mixer_hue[0] = 30.0;
        base.mixer_hue[3] = 10.0;
        let text = r#"{"mixer_hue": [null, null, null, 50, null, null, null, null]}"#;
        let patch: Patch = serde_json::from_str(text).unwrap();
        let full = patch.apply(&base, 1.0);
        assert_eq!((full.mixer_hue[0], full.mixer_hue[3]), (30.0, 50.0));
        assert_eq!(patch.apply(&base, 0.5).mixer_hue[3], 30.0);
    }

    #[test]
    fn masks_are_copied_whole_and_scale_by_their_amount() {
        let gradient = Shape::Linear { from: [0.5, 0.0], to: [0.5, 0.5] };
        let mask = Mask {
            parts: vec![gradient.into()],
            adjust: Local { exposure: -1.0, ..Local::default() },
            ..Mask::default()
        };
        let mut before = Settings { masks: vec![mask.clone(), mask], ..Default::default() };
        before.masks[1].name = "Second".into();
        let mut after = before.clone();
        after.masks[1].adjust.contrast = 20.0;
        let patch = Patch::difference(&before, &after);
        assert_eq!(patch.apply(&Settings::default(), 1.0).masks, after.masks);
        let half = patch.apply(&Settings::default(), 0.5);
        assert_eq!((half.masks[0].amount, half.masks[0].adjust.exposure), (50.0, -1.0));
    }

    fn mask(name: &str, across: f32, exposure: f32) -> Mask {
        let shape = Shape::Linear { from: [across, 0.0], to: [across, 0.5] };
        let adjust = Local { exposure, ..Local::default() };
        Mask { name: name.into(), parts: vec![shape.into()], adjust, ..Mask::default() }
    }

    #[test]
    fn pasting_masks_keeps_those_that_the_photo_has() {
        let of = |masks: Vec<Mask>| Settings { masks, ..Settings::default() };
        let source = of(vec![mask("Linear", 0.1, 1.0), mask("Linear 2", 0.2, 1.0)]);
        let own = of(vec![mask("Linear", 0.9, -1.0), mask("Other", 0.2, -1.0)]);
        let patch = Patch::copy(&source, &[Group::Masks]);
        let once = patch.carry(&own, None);
        // The same name says nothing, but the same shape is the same mask.
        assert_eq!(
            once.masks,
            [mask("Linear", 0.9, -1.0), mask("Linear 2", 0.2, 1.0), mask("Linear", 0.1, 1.0)]
        );
        assert_eq!(patch.carry(&once, None), once, "a second time changes nothing");
    }

    #[test]
    fn a_mask_that_was_changed_after_it_was_copied_is_still_the_same_one() {
        let of = |masks: Vec<Mask>| Settings { masks, ..Settings::default() };
        let own = mask("Own", 0.9, -1.0);
        for id in [0, 7] {
            // One without a number is known by its shape, until that changes.
            let first = Mask { id, ..mask("Linear", 0.1, 1.0) };
            let copy = |s: &Settings| Patch::copy(s, &[Group::Masks]);
            let mut source = of(vec![first.clone()]);
            let there = copy(&source).carry(&of(vec![own.clone()]), None);
            for across in [0.2, 0.3] {
                let before = source.clone();
                source.masks[0].parts = mask("", across, 0.0).parts;
                source.keep_identities(&before);
            }
            source.masks[0].name = "Sky".into();
            let again = copy(&source).carry(&there, None);
            assert_eq!(again.masks, [own.clone(), source.masks[0].clone()]);
        }
        // The same for spots.
        let at = |x: f32| Spot { path: crate::Path::point([x, 0.5]), ..Spot::default() };
        let of = |spots: Vec<Spot>| Settings { spots, ..Settings::default() };
        let mut source = of(vec![at(0.1)]);
        let copy = |s: &Settings| Patch::copy(s, &[Group::Spots]);
        let there = copy(&source).carry(&of(vec![at(0.8)]), None);
        let before = source.clone();
        source.spots[0].path = at(0.2).path;
        source.keep_identities(&before);
        let again = copy(&source).carry(&there, None);
        assert_eq!(again.spots, [at(0.8), source.spots[0].clone()]);
    }

    #[test]
    fn repeating_a_change_to_a_mask_leaves_the_others_alone() {
        let of = |masks: Vec<Mask>| Settings { masks, ..Settings::default() };
        let (a, b, own) = (mask("A", 0.1, 1.0), mask("B", 0.2, 1.0), mask("Own", 0.9, -1.0));
        let before = of(vec![a.clone(), b.clone()]);
        let there = of(vec![own.clone(), b.clone(), a.clone()]);
        let repeat = |after: Vec<Mask>| {
            let after = of(after);
            Patch::difference(&before, &after).carry(&there, Some(&before)).masks
        };
        let (moved, brighter) = (mask("B", 0.3, 1.0), mask("B", 0.2, 2.0));
        assert_eq!(repeat(vec![a.clone(), moved.clone()]), [own.clone(), moved, a.clone()]);
        assert_eq!(repeat(vec![a.clone(), brighter.clone()]), [own.clone(), brighter, a.clone()]);
        assert_eq!(repeat(vec![a.clone()]), [own.clone(), a.clone()]);
        let new = mask("New", 0.5, 0.5);
        let more = repeat(vec![a.clone(), b.clone(), new.clone()]);
        assert_eq!(more, [own.clone(), b.clone(), a.clone(), new]);
        // Where a mask is missing, a change to it brings it along.
        let bare = Patch::difference(&before, &of(vec![a, mask("B", 0.2, 2.0)]));
        assert_eq!(
            bare.carry(&of(vec![own.clone()]), Some(&before)).masks,
            [own, mask("B", 0.2, 2.0)]
        );
    }

    #[test]
    fn a_difference_repeats_only_what_moved() {
        let before = Settings { exposure: 1.0, contrast: 5.0, ..Default::default() };
        let mut after = Settings { exposure: 2.0, turns: 1, ..before.clone() };
        after.mixer_hue[2] = 30.0;
        let patch = Patch::difference(&before, &after);
        let mut other = Settings { contrast: -20.0, ..Default::default() };
        other.mixer_hue[5] = -7.0;
        let result = patch.apply(&other, 1.0);
        assert_eq!((result.exposure, result.contrast, result.turns), (2.0, -20.0, 0));
        assert_eq!((result.mixer_hue[2], result.mixer_hue[5]), (30.0, -7.0));
    }
}
