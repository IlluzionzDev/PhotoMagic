//! A small set of presets to start from.

use crate::Preset;

const COLOUR: &str = "PhotoMagic colour";
const GREY: &str = "PhotoMagic black and white";
const TOOLS: &str = "PhotoMagic tools";

/// Group, name and settings.
const PRESETS: [(&str, &str, &str); 26] = [
    (
        COLOUR,
        "Clean and bright",
        r#"{"exposure": 0.25, "contrast": 8, "highlights": -35,
        "shadows": 30, "whites": 12, "blacks": -6, "vibrance": 15}"#,
    ),
    (
        COLOUR,
        "Punchy",
        r#"{"contrast": 22, "highlights": -30, "shadows": 15, "whites": 15,
        "blacks": -15, "texture": 10, "clarity": 18, "vibrance": 28}"#,
    ),
    (
        COLOUR,
        "Soft portrait",
        r#"{"profile": {"name": "Portrait"}, "contrast": -8,
        "highlights": -20, "shadows": 18, "texture": -12, "clarity": -8, "vibrance": 8,
        "mixer_luminance": [null, 12, null, null, null, null, null, null],
        "mixer_saturation": [-6, -4, null, null, null, null, null, null]}"#,
    ),
    (
        COLOUR,
        "Big landscape",
        r#"{"profile": {"name": "Landscape"}, "highlights": -55,
        "shadows": 40, "whites": 10, "blacks": -12, "texture": 18, "clarity": 12, "dehaze": 10,
        "vibrance": 18}"#,
    ),
    (
        COLOUR,
        "Golden hour",
        r#"{"highlights": -25, "shadows": 20, "vibrance": 14,
        "grade_shadows": [225, 8, 0], "grade_midtones": [38, 10, 0],
        "grade_highlights": [42, 20, 2],
        "mixer_hue": [null, -4, -8, null, null, null, null, null]}"#,
    ),
    (
        COLOUR,
        "Overcast rescue",
        r#"{"exposure": 0.2, "contrast": 14, "highlights": -30,
        "whites": 22, "clarity": 14, "dehaze": 14, "vibrance": 22,
        "grade_highlights": [45, 8, 0]}"#,
    ),
    (
        COLOUR,
        "Beach day",
        r#"{"exposure": 0.1, "highlights": -45, "shadows": 30, "whites": 14,
        "dehaze": 6, "vibrance": 20, "mixer_hue": [null, null, null, null, -10, -6, null, null],
        "mixer_saturation": [null, null, null, null, 18, 8, null, null],
        "mixer_luminance": [null, 8, null, null, 6, -10, null, null]}"#,
    ),
    (
        COLOUR,
        "Deep forest",
        r#"{"exposure": -0.15, "contrast": 10, "highlights": -40,
        "shadows": 22, "clarity": 10, "vibrance": 6,
        "mixer_hue": [null, null, -18, 14, null, null, null, null],
        "mixer_saturation": [null, null, -22, -18, null, null, null, null],
        "mixer_luminance": [null, null, -10, -16, null, null, null, null]}"#,
    ),
    (
        COLOUR,
        "Blue hour",
        r#"{"highlights": -30, "shadows": 25, "blacks": -10, "vibrance": 16,
        "grade_shadows": [232, 22, 0], "grade_highlights": [44, 14, 0], "grade_balance": -15}"#,
    ),
    (
        COLOUR,
        "Warm film",
        r#"{"profile": {"name": "Warm print"}, "highlights": -20,
        "shadows": 12, "grain_amount": 22, "grain_size": 28, "vignette_amount": -8}"#,
    ),
    (
        COLOUR,
        "Quiet film",
        r#"{"profile": {"name": "Soft negative"}, "contrast": -5,
        "highlights": -25, "shadows": 18, "vibrance": -6, "grain_amount": 18}"#,
    ),
    (
        COLOUR,
        "Faded summer",
        r#"{"profile": {"name": "Faded"}, "exposure": 0.15,
        "highlights": -20, "grade_highlights": [48, 14, 0], "grain_amount": 16}"#,
    ),
    (
        COLOUR,
        "Cinema",
        r#"{"profile": {"name": "Teal and orange", "amount": 85},
        "contrast": 8, "highlights": -35, "shadows": 14, "vignette_amount": -14}"#,
    ),
    (
        COLOUR,
        "Night street",
        r#"{"highlights": -60, "shadows": 25, "blacks": -14, "clarity": 12,
        "dehaze": 8, "vibrance": 12, "noise_luminance": 28,
        "mixer_saturation": [null, -10, -16, null, 8, 8, null, null]}"#,
    ),
    (
        GREY,
        "Classic grey",
        r#"{"monochrome": true, "contrast": 16, "highlights": -20,
        "shadows": 10, "whites": 10, "blacks": -14}"#,
    ),
    (
        GREY,
        "High contrast",
        r#"{"monochrome": true, "contrast": 45, "whites": 22, "blacks": -35,
        "clarity": 25, "texture": 12}"#,
    ),
    (
        GREY,
        "Dramatic sky",
        r#"{"monochrome": true, "contrast": 20, "highlights": -45,
        "clarity": 20, "dehaze": 15, "grey_mix": [18, 15, 10, -5, -40, -60, -20, 0]}"#,
    ),
    (
        GREY,
        "Gentle portrait",
        r#"{"monochrome": true, "contrast": -4, "shadows": 15,
        "texture": -8, "clarity": -6, "grey_mix": [18, 24, 12, -8, -12, -14, 0, 0]}"#,
    ),
    (
        GREY,
        "Grainy newsprint",
        r#"{"monochrome": true, "contrast": 30, "blacks": -18,
        "clarity": 15, "grain_amount": 55, "grain_size": 38, "grain_roughness": 62}"#,
    ),
    (
        GREY,
        "Sepia",
        r#"{"profile": {"name": "Sepia"}, "contrast": 6, "highlights": -15,
        "vignette_amount": -16, "vignette_feather": 70}"#,
    ),
    (TOOLS, "Lift the shadows", r#"{"shadows": 55, "blacks": 8}"#),
    (
        TOOLS,
        "Rescue the sky",
        r#"{"highlights": -80, "whites": -15,
        "mixer_luminance": [null, null, null, null, -8, -16, null, null]}"#,
    ),
    (
        TOOLS,
        "Sharpen for landscapes",
        r#"{"sharpen_amount": 65, "sharpen_radius": 0.9,
        "sharpen_detail": 45, "sharpen_masking": 15}"#,
    ),
    (
        TOOLS,
        "Sharpen for faces",
        r#"{"sharpen_amount": 45, "sharpen_radius": 1.3,
        "sharpen_detail": 12, "sharpen_masking": 60}"#,
    ),
    (
        TOOLS,
        "Soft vignette",
        r#"{"vignette_amount": -22, "vignette_midpoint": 40,
        "vignette_feather": 80, "vignette_highlights": 20}"#,
    ),
    (TOOLS, "Straighten the camera", r#"{"upright": {"mode": "auto"}}"#),
];

/// Noise reduction that follows the ISO.
const CLEAN: &str = r#"{"name": "Clean up noise (by ISO)", "settings": {}, "by_iso": [
    {"iso": 200, "settings": {"noise_luminance": 0, "noise_colour": 25}},
    {"iso": 1600, "settings": {"noise_luminance": 22, "noise_colour": 30}},
    {"iso": 6400, "settings": {"noise_luminance": 40, "noise_colour": 40}},
    {"iso": 25600, "settings": {"noise_luminance": 60, "noise_colour": 55}}]}"#;

pub fn all() -> Vec<(&'static str, Preset)> {
    let read = |text| serde_json::from_str(text).expect("a built-in preset is valid");
    let mut all: Vec<_> = PRESETS
        .iter()
        .map(|(group, name, settings)| (*group, Preset::new(*name, read(settings))))
        .collect();
    all.push((TOOLS, serde_json::from_str(CLEAN).expect("a built-in preset is valid")));
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_edit::Settings;

    #[test]
    fn every_setting_in_a_built_in_preset_takes_effect() {
        let start = Settings::default();
        for (_, preset) in all() {
            let settings = preset.apply(&start, 1.0, Some(3200));
            let changed = settings.changes_from(&start);
            let steps = preset.by_iso.iter().flat_map(|s| s.settings.0.keys());
            for key in preset.settings.0.keys().chain(steps) {
                assert!(changed.contains_key(key), "{}: {key} does nothing", preset.name);
            }
            // Some way there and further than designed also work.
            for amount in [0.0, 0.5, 2.0] {
                let scaled = preset.apply(&start, amount, None);
                assert_eq!(scaled, scaled.clone().sanitised(), "{} at {amount}", preset.name);
            }
        }
    }
}
