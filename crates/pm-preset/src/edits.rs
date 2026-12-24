//! Reads whole edits of Adobe's apps, from sidecars and from Lightroom's
//! catalog.

use anyhow::Result;
use pm_edit::Settings;

use crate::import::{read_catalog, read_xmp};

/// How a photo lies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    /// Width and height once it is upright.
    pub size: (u32, u32),
    /// How often the camera was held a quarter turn from level, clockwise.
    pub camera_turns: u32,
    /// Which way up the photo was in Lightroom, in the numbers Exif uses, if
    /// the edit itself does not say.
    pub orientation: Option<u32>,
}

/// Quarter turns clockwise, and whether the photo is mirrored as well.
fn turns(orientation: u32) -> Option<(u32, bool)> {
    match orientation {
        1 => Some((0, false)),
        6 => Some((1, false)),
        3 => Some((2, false)),
        8 => Some((3, false)),
        2 | 4 | 5 | 7 => Some((0, true)),
        _ => None,
    }
}

/// Puts an edit on top of what a photo starts with. The second part names what
/// has no counterpart here.
pub fn read_edit(text: &str, start: &Settings, frame: Frame) -> Result<(Settings, Vec<String>)> {
    let is_xmp = text.trim_start_matches(['\u{feff}', ' ', '\r', '\n']).starts_with('<');
    let mut found = if is_xmp { read_xmp(text)? } else { read_catalog(text)? };
    let mut settings = found.preset.apply(start, 1.0, None);
    if let Some((name, _)) = &found.profile {
        found.missing.push(format!("The profile “{name}”"));
    }

    let (width, height) = frame.size;
    let camera = frame.camera_turns % 4;
    // Lightroom counts turns from how the sensor lay, not from upright.
    let sensor = if camera % 2 == 1 { (height, width) } else { (width, height) };
    let turned = found.orientation.or(frame.orientation).and_then(turns);
    if turned.is_some_and(|(_, is_mirrored)| is_mirrored) {
        found.missing.push("Mirrored photos".into());
        return Ok((settings, found.missing));
    }
    let all_turns = turned.map_or(camera, |(turns, _)| turns);
    settings.turns = (all_turns + 4 - camera) % 4;
    let has_size = width > 0 && height > 0;
    if let Some(mut crop) = found.cut.filter(|_| has_size).and_then(|cut| cut.crop(sensor)) {
        for _ in 0..all_turns {
            crop = crop.turned();
        }
        settings.crop = Some(crop);
    }
    Ok((settings, found.missing))
}

#[cfg(test)]
mod tests {
    use pm_edit::{Canvas, Crop};

    use super::*;

    const LEVEL: Frame = Frame { size: (6000, 4000), camera_turns: 0, orientation: None };

    fn read(inside: &str, frame: Frame) -> (Settings, Vec<String>) {
        read_edit(&format!("s = {{ {inside} }}\n"), &Settings::default(), frame).unwrap()
    }

    /// What Lightroom notes for a RAW file that nobody has touched.
    const UNTOUCHED: &str = r#"AutoGrayscaleMix = true, AutoLateralCA = 0, AutoWhiteVersion = 134348800,
        Blacks2012 = 0, Brightness = 50, CameraProfile = "Adobe Standard",
        CameraProfileDigest = "5A1", Clarity2012 = 0, ColorNoiseReduction = 25,
        ColorNoiseReductionDetail = 50, ColorNoiseReductionSmoothness = 50, Contrast = 25,
        Contrast2012 = 0, ConvertToGrayscale = false, CropAngle = 0, CropBottom = 1,
        CropLeft = 0, CropRight = 1, CropTop = 0, DefringeGreenAmount = 0,
        DefringeGreenHueHi = 60, DefringeGreenHueLo = 40, DefringePurpleAmount = 0,
        DefringePurpleHueHi = 70, DefringePurpleHueLo = 30, Dehaze = 0, Exposure = 0,
        Exposure2012 = 0, GrainAmount = 0, GrayMixerAqua = 0, Highlights2012 = 0,
        LensManualDistortionAmount = 0, LensProfileEnable = 0, LensProfileSetup = "LensDefaults",
        Look = { Amount = 1, Name = "Adobe Color", Parameters = { Clarity2012 = 9 } },
        LuminanceNoiseReductionContrast = 0, LuminanceNoiseReductionDetail = 50,
        LuminanceSmoothing = 0, ParametricDarks = 0, ParametricHighlightSplit = 75,
        ParametricMidtoneSplit = 50, ParametricShadowSplit = 25, PerspectiveScale = 100,
        PerspectiveUpright = 0, ProcessVersion = "15.4", Saturation = 0, ShadowTint = 0,
        Shadows = 5, Shadows2012 = 0, SharpenDetail = 25, SharpenEdgeMasking = 0,
        SharpenRadius = 1, Sharpness = 40, SplitToningBalance = 0,
        ToneCurve = { 0, 0, 255, 255 }, ToneCurveName = "Linear", ToneCurveName2012 = "Linear",
        ToneCurvePV2012 = { 0, 0, 255, 255 }, ToneCurvePV2012Blue = { 0, 0, 255, 255 },
        Version = "15.4", Vibrance = 0, VignetteAmount = 0, WhiteBalance = "As Shot",
        Whites2012 = 0"#;

    #[test]
    fn photos_nobody_edited_in_lightroom_are_not_edited_here() {
        let (settings, missing) = read(UNTOUCHED, LEVEL);
        assert_eq!(settings.changes_from(&Settings::default()), Default::default());
        assert_eq!(missing, Vec::<String>::new());
    }

    #[test]
    fn a_catalog_edit_comes_across() {
        let text = UNTOUCHED
            .replace("Exposure2012 = 0", "Exposure2012 = 0.65")
            .replace("\"As Shot\"", "\"Custom\", Temperature = 5200, Tint = 8")
            .replace("ToneCurvePV2012 = { 0, 0,", "ToneCurvePV2012 = { 0, 51,")
            .replace("Adobe Color", "Adobe Landscape")
            .replace("Vibrance = 0", "Vibrance = 22, RetouchInfo = { \"centerX = 0.5\" }");
        let (settings, missing) = read(&text, LEVEL);
        assert_eq!((settings.exposure, settings.vibrance), (0.65, 22.0));
        assert_eq!(settings.white_balance.map(|w| (w.kelvin, w.tint)), Some((5200.0, 8.0)));
        assert_eq!((settings.curve.len(), settings.curve[0].y), (2, 0.2));
        assert_eq!(settings.profile.map(|p| p.name).as_deref(), Some("Landscape"));
        assert_eq!(missing, ["Retouching"]);
    }

    #[test]
    fn light_from_before_2012_is_told_apart_by_its_version() {
        let old = UNTOUCHED
            .replace("\"15.4\", Sat", "\"5.7\", Sat")
            .replace("Exposure = 0", "Exposure = 1")
            .replace("Contrast = 25", "Contrast = 45");
        let (settings, missing) = read(&old, LEVEL);
        assert_eq!((settings.exposure, settings.contrast), (1.0, 20.0));
        assert_eq!(missing.len(), 1);
    }

    /// Where the corners of the finished picture lie on the photo, in pixels.
    fn corners(settings: &Settings, size: (u32, u32)) -> [[f32; 2]; 4] {
        let canvas = Canvas::cropped(size, settings.crop);
        let (w, h) = (canvas.width, canvas.height);
        [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]].map(|p| canvas.to_photo(p))
    }

    fn near(a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).abs() < 2.0 && (a[1] - b[1]).abs() < 2.0
    }

    #[test]
    fn a_plain_crop_keeps_its_edges() {
        let cut = "CropLeft = 0.1, CropTop = 0.2, CropRight = 0.7, CropBottom = 0.9";
        let (settings, missing) = read(cut, LEVEL);
        assert!(missing.is_empty());
        let [a, _, c, _] = corners(&settings, (6000, 4000));
        assert!(near(a, [600.0, 800.0]) && near(c, [4200.0, 3600.0]), "{a:?} {c:?}");
    }

    #[test]
    fn a_tilted_crop_has_its_corners_where_lightroom_had_them() {
        // A frame of 3000 by 2000 in the middle, turned 10° clockwise.
        let (sin, cos) = 10f32.to_radians().sin_cos();
        let corner = |x: f32, y: f32| [3000.0 + x * cos - y * sin, 2000.0 + x * sin + y * cos];
        let (a, c) = (corner(-1500.0, -1000.0), corner(1500.0, 1000.0));
        let cut = format!(
            "CropLeft = {}, CropTop = {}, CropRight = {}, CropBottom = {}, CropAngle = 10",
            a[0] / 6000.0,
            a[1] / 4000.0,
            c[0] / 6000.0,
            c[1] / 4000.0
        );
        let (settings, _) = read(&cut, LEVEL);
        let crop = settings.crop.unwrap();
        assert!((crop.width - 0.5).abs() < 1e-3 && (crop.height - 0.5).abs() < 1e-3, "{crop:?}");
        let found = corners(&settings, (6000, 4000));
        let wanted = [a, corner(1500.0, -1000.0), c, corner(-1500.0, 1000.0)];
        assert!(found.iter().zip(wanted).all(|(f, w)| near(*f, w)), "{found:?} {wanted:?}");

        // The same photo stood on its side: the camera noted a quarter turn, and
        // the corners go round with it.
        let side = Frame { size: (4000, 6000), camera_turns: 1, orientation: Some(6) };
        let (settings, _) = read(&cut, side);
        assert_eq!(settings.turns, 0);
        let found = corners(&settings, (4000, 6000));
        // What was at x, y is now at height - y, x. The first corner is second.
        let turned = |[x, y]: [f32; 2]| [4000.0 - y, x];
        assert!(near(found[1], turned(a)) && near(found[3], turned(c)), "{found:?}");
    }

    #[test]
    fn turning_a_photo_in_lightroom_turns_it_here() {
        let cut = "CropLeft = 0.5, CropTop = 0, CropRight = 1, CropBottom = 0.5";
        let turned = Frame { orientation: Some(8), ..LEVEL };
        let (settings, _) = read(cut, turned);
        assert_eq!(settings.turns, 3);
        // The top right quarter ends up at the top left.
        let crop = settings.crop.unwrap();
        assert!((crop.x - 0.25).abs() < 1e-6 && (crop.y - 0.25).abs() < 1e-6, "{crop:?}");
        // Straight out of the camera, there is nothing to do.
        let side = Frame { size: (4000, 6000), camera_turns: 3, orientation: Some(8) };
        assert_eq!(read("Vibrance = 0", side).0, Settings::default());
        let (_, missing) = read("Vibrance = 0", Frame { orientation: Some(2), ..LEVEL });
        assert_eq!(missing, ["Mirrored photos"]);
    }

    #[test]
    fn crops_that_stick_out_are_drawn_in() {
        let (settings, _) = read("CropAngle = 5", LEVEL);
        assert!(settings.crop.unwrap().fits((6000, 4000)));
        // Damaged values are no crop at all.
        assert_eq!(read("CropLeft = 0.9, CropRight = 0.1", LEVEL).0.crop, None);
        assert_eq!(Crop::FULL.inside((60, 40)), Crop::FULL);
    }

    #[test]
    fn sidecars_say_themselves_how_the_photo_was_cut() {
        let text = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF
            xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about=""
            xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
            xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" tiff:Orientation="6"
            crs:Exposure2012="+0.50" crs:HasCrop="True" crs:CropLeft="0" crs:CropTop="0"
            crs:CropRight="0.5" crs:CropBottom="1" crs:CropAngle="0"/></rdf:RDF></x:xmpmeta>"#;
        let (settings, missing) = read_edit(text, &Settings::default(), LEVEL).unwrap();
        assert!(missing.is_empty());
        assert_eq!((settings.exposure, settings.turns), (0.5, 1));
        let crop = settings.crop.unwrap();
        assert_eq!((crop.x, crop.y, crop.width, crop.height), (0.5, 0.25, 1.0, 0.5));
        let off = text.replace("HasCrop=\"True\"", "HasCrop=\"False\"");
        assert_eq!(read_edit(&off, &Settings::default(), LEVEL).unwrap().0.crop, None);
    }
}
