//! Reads Lightroom's `.xmp` and `.lrtemplate` presets.
//!
//! The names of Lightroom's settings are plain to see in the files themselves.
//! Whatever has no counterpart here is reported by name rather than dropped in
//! silence.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use pm_edit::{COLOURS, Crop, Patch};
use pm_profile::Lut;
use serde_json::{Map, Value, json};

use crate::Preset;
use crate::lua::{self, Data};
use crate::masks;

/// A preset from another app, and what could not be brought along.
#[derive(Clone, Debug, PartialEq)]
pub struct Imported {
    pub preset: Preset,
    /// Where it was filed, if that is known.
    pub group: Option<String>,
    /// Names of settings that have no counterpart, for people to read.
    pub missing: Vec<String>,
    /// A profile it asks for that is not one of ours, and the table for it if
    /// the file has one inside.
    pub profile: Option<(String, Option<Lut>)>,
    /// How the photo it came from was cut. Presets leave that alone.
    pub(crate) cut: Option<Cut>,
    /// Which way up that photo was, in the numbers Exif uses.
    pub(crate) orientation: Option<u32>,
}

/// Presets are a few KB. Those with large tables can reach a few hundred.
const LARGEST_FILE: u64 = 16 << 20;

pub fn read_file(path: &Path) -> Result<Imported> {
    let size = std::fs::metadata(path)?.len();
    ensure!(size <= LARGEST_FILE, "the file is too large to be a preset");
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    let extension = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let mut found = match extension.as_str() {
        "xmp" => read_xmp(&text)?,
        "lrtemplate" => read_template(&text)?,
        "json" => {
            let preset = serde_json::from_str(&text).context("this is not a preset")?;
            let (missing, profile) = (Vec::new(), None);
            Imported { preset, group: None, missing, profile, cut: None, orientation: None }
        }
        _ => bail!("only .xmp, .lrtemplate and .json presets can be imported"),
    };
    if found.cut.is_some_and(|cut| !cut.is_whole()) {
        found.missing.push("Crop".into());
    }
    let is_empty = found.preset.settings.is_empty() && found.preset.by_iso.is_empty();
    if is_empty && found.profile.is_none() {
        let mut why = "there is nothing in it that PhotoMagic can use".to_owned();
        if !found.missing.is_empty() {
            why += &format!(" (not supported: {})", found.missing.join(", "));
        }
        bail!(why);
    }
    if found.preset.name.trim().is_empty() {
        found.preset.name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    }
    if found.group.is_none() {
        let folder = path.parent().and_then(Path::file_name);
        found.group = folder.map(|f| f.to_string_lossy().into_owned());
    }
    Ok(found)
}

/// One of Lightroom's settings, before it is understood.
#[derive(Clone, Debug, PartialEq)]
enum Raw {
    Text(String),
    List(Vec<String>),
    Present,
}

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const CRS: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";
const TIFF: &str = "http://ns.adobe.com/tiff/1.0/";

pub fn read_xmp(text: &str) -> Result<Imported> {
    // Some apps put invisible characters before the first tag.
    let text = &text[text.find('<').unwrap_or(0)..];
    let document = roxmltree::Document::parse(text.trim_end_matches(['\0', ' ', '\n', '\r']))
        .context("this is not a valid XMP file")?;
    let mut raw = BTreeMap::new();
    // Settings can be split over several descriptions of the same photo. Those
    // further in belong to masks and looks.
    let outer = document
        .descendants()
        .filter(|n| n.has_tag_name((RDF, "Description")))
        .filter(|n| n.parent_element().is_some_and(|p| p.has_tag_name((RDF, "RDF"))));
    let (mut look, mut orientation) = (None, None);
    let mut lists = BTreeMap::new();
    for description in outer {
        let inside = || description.children().find(|n| n.has_tag_name((TIFF, "Orientation")));
        let held = description.attribute((TIFF, "Orientation"));
        let held = held.or_else(|| inside()?.text()).and_then(|v| v.trim().parse().ok());
        orientation = orientation.or(held);
        for attribute in description.attributes().filter(|a| a.namespace() == Some(CRS)) {
            raw.insert(attribute.name().to_owned(), Raw::Text(attribute.value().to_owned()));
        }
        for node in description.children().filter(|n| n.tag_name().namespace() == Some(CRS)) {
            let name = node.tag_name().name();
            if holds_masks(name) {
                lists.insert(name.to_owned(), tree(node, 0));
                continue;
            }
            let items: Vec<String> = node
                .descendants()
                .filter(|n| {
                    n.has_tag_name((RDF, "li")) && !n.has_children()
                        || n.has_tag_name((RDF, "li"))
                            && n.first_child().is_some_and(|c| c.is_text())
                })
                .map(|n| n.text().unwrap_or_default().trim().to_owned())
                .collect();
            if name == "Look" {
                look = look_name(node);
                continue;
            }
            let value = if node.children().any(|n| n.is_element()) {
                if items.is_empty() { Raw::Present } else { Raw::List(items) }
            } else {
                Raw::Text(node.text().unwrap_or_default().trim().to_owned())
            };
            raw.insert(name.to_owned(), value);
        }
    }
    ensure!(!raw.is_empty() || !lists.is_empty(), "there are no develop settings in it");
    let words = |name: &str| match raw.get(name) {
        Some(Raw::Text(text)) => Some(text.clone()),
        Some(Raw::List(items)) => items.first().cloned(),
        _ => None,
    };
    let name = words("Name").map(|n| plain(&n)).unwrap_or_default();
    let group = words("Group").map(|g| plain(&g)).filter(|g| !g.is_empty());
    let (table, cut) = (table(&mut raw), Cut::take(&mut raw));
    let (settings, mut missing, mut profile) = convert(raw, look, &lists);
    match table {
        Some(Ok(lut)) => {
            let title = if name.is_empty() { "Imported" } else { &name };
            profile = Some((title.to_owned(), Some(lut)));
        }
        Some(Err(e)) => missing.push(format!("Built-in look table ({e:#})")),
        None => {}
    }
    Ok(Imported { preset: Preset::new(name, settings), group, missing, profile, cut, orientation })
}

fn holds_masks(name: &str) -> bool {
    masks::LISTS.iter().any(|(list, _)| *list == name)
}

/// Anything written inside a tag, in the same form as in the older presets.
fn tree(node: roxmltree::Node, depth: usize) -> Data {
    let mut entries = Vec::new();
    collect(node, depth, &mut entries);
    if entries.is_empty() {
        return Data::Text(node.text().unwrap_or_default().trim().to_owned());
    }
    Data::Table(entries)
}

/// Deeper than any real file, and shallow enough not to run out of stack.
const DEEPEST: usize = 24;

fn collect(node: roxmltree::Node, depth: usize, entries: &mut Vec<(Option<String>, Data)>) {
    for attribute in node.attributes().filter(|a| a.namespace() == Some(CRS)) {
        let value = Data::Text(attribute.value().to_owned());
        entries.push((Some(attribute.name().to_owned()), value));
    }
    for child in node.children().filter(|c| c.is_element() && depth < DEEPEST) {
        let tag = child.tag_name();
        match (tag.namespace(), tag.name()) {
            (Some(CRS), name) => entries.push((Some(name.to_owned()), tree(child, depth + 1))),
            (Some(RDF), "li") => entries.push((None, tree(child, depth + 1))),
            // These only say how the rest is arranged.
            (Some(RDF), _) => collect(child, depth + 1, entries),
            _ => {}
        }
    }
}

/// Takes out the colour table, which is stored under the name another setting
/// gives.
fn table(raw: &mut BTreeMap<String, Raw>) -> Option<Result<Lut>> {
    let mut tables: Vec<(String, Raw)> =
        raw.extract_if(.., |name, _| name.starts_with("Table_")).collect();
    let Raw::Text(id) = raw.get("RGBTable")? else { return None };
    let wanted = format!("Table_{id}");
    let at = tables.iter().position(|(name, _)| *name == wanted)?;
    let Raw::Text(text) = tables.swap_remove(at).1 else { return None };
    let lut = Lut::from_preset(&text);
    if lut.is_ok() {
        raw.remove("RGBTable");
    }
    Some(lut)
}

fn look_name(node: roxmltree::Node) -> Option<String> {
    let inner = node.children().find(|n| n.has_tag_name((RDF, "Description"))).unwrap_or(node);
    let written = inner
        .children()
        .find(|n| n.has_tag_name((CRS, "Name")))
        .and_then(|n| n.descendants().find_map(|n| n.text().filter(|t| !t.trim().is_empty())));
    inner.attribute((CRS, "Name")).or(written).map(|n| n.trim().to_owned())
}

pub fn read_template(text: &str) -> Result<Imported> {
    let data = lua::read(text.trim_start_matches('\u{feff}'))?;
    let settings = data.get("value").and_then(|v| v.get("settings"));
    let Some(settings) = settings else { bail!("there are no develop settings in it") };
    let name = data.get("title").or_else(|| data.get("internalName")).and_then(Data::text);
    let mut found = read_table(settings)?;
    found.preset.name = plain(name.unwrap_or_default());
    Ok(found)
}

/// The settings of one photo, the way Lightroom's catalog keeps them.
pub fn read_catalog(text: &str) -> Result<Imported> {
    read_table(&lua::read(text.trim_start_matches('\u{feff}'))?)
}

fn read_table(settings: &Data) -> Result<Imported> {
    let Data::Table(entries) = settings else { bail!("there are no develop settings in it") };
    let mut raw = BTreeMap::new();
    let mut lists = BTreeMap::new();
    let mut look = None;
    for (name, value) in entries {
        let Some(name) = name else { continue };
        if name == "Look" {
            look = value.get("Name").and_then(Data::text).map(|n| n.trim().to_owned());
            continue;
        }
        if holds_masks(name) {
            lists.insert(name.clone(), value.clone());
            continue;
        }
        let value = match value {
            Data::Text(text) => Raw::Text(text.clone()),
            Data::Table(items) => {
                let numbers: Vec<String> =
                    items.iter().filter_map(|(_, v)| Some(v.text()?.to_owned())).collect();
                // Curves are flat lists here: x, y, x, y.
                let pairs = numbers.as_chunks::<2>().0;
                let whole = numbers.len() == items.len() && !numbers.is_empty();
                let is_flat = numbers.iter().all(|n| n.trim().parse::<f64>().is_ok());
                if whole && !(is_flat && numbers.len().is_multiple_of(2)) {
                    Raw::List(numbers)
                } else if whole {
                    Raw::List(pairs.iter().map(|[x, y]| format!("{x}, {y}")).collect())
                } else if items.is_empty() {
                    continue;
                } else {
                    Raw::Present
                }
            }
        };
        raw.insert(name.clone(), value);
    }
    let cut = Cut::take(&mut raw);
    let (settings, missing, profile) = convert(raw, look, &lists);
    let preset = Preset::new("", settings);
    Ok(Imported { preset, group: None, missing, profile, cut, orientation: None })
}

/// A crop as Adobe's apps write it down: two corners of the frame, as fractions
/// of the photo the way the sensor saw it, and by how much the frame is turned
/// clockwise.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Cut {
    top_left: [f32; 2],
    bottom_right: [f32; 2],
    angle: f32,
}

impl Cut {
    fn take(raw: &mut BTreeMap<String, Raw>) -> Option<Self> {
        let names = ["CropLeft", "CropTop", "CropRight", "CropBottom", "CropAngle"];
        let values = names.map(|name| raw.remove(name).as_ref().and_then(number));
        // Catalogs leave this out, and mean what they say.
        let is_off = raw.get("HasCrop").is_some_and(|v| !flag(v));
        if is_off || values.iter().all(Option::is_none) {
            return None;
        }
        let value = |i: usize, usual: f64| values[i].unwrap_or(usual) as f32;
        Some(Self {
            top_left: [value(0, 0.0), value(1, 0.0)],
            bottom_right: [value(2, 1.0), value(3, 1.0)],
            angle: value(4, 0.0),
        })
    }

    fn is_whole(&self) -> bool {
        *self == Self { top_left: [0.0; 2], bottom_right: [1.0; 2], angle: 0.0 }
    }

    /// The same frame in our terms, still on the photo as the sensor saw it.
    pub(crate) fn crop(&self, size: (u32, u32)) -> Option<Crop> {
        let ([left, top], [right, bottom]) = (self.top_left, self.bottom_right);
        let (width, height) = (size.0 as f32, size.1 as f32);
        // From corner to corner in pixels, with the frame's turn taken back.
        let (across, down) = ((right - left) * width, (bottom - top) * height);
        let (sin, cos) = self.angle.to_radians().sin_cos();
        let crop = Crop {
            x: (left + right) / 2.0,
            y: (top + bottom) / 2.0,
            width: (across * cos + down * sin) / width,
            height: (down * cos - across * sin) / height,
            // Turning the frame one way turns the picture in it the other way.
            angle: 0.0 - self.angle,
        };
        let is_sound = crop.width > 0.0 && crop.height > 0.0;
        (is_sound && !self.is_whole()).then(|| crop.inside(size))
    }
}

/// Adobe's own presets have names like `$$$/Presets/Punch=Punch`.
fn plain(name: &str) -> String {
    let name =
        if name.starts_with("$$$") { name.split_once('=').map_or(name, |n| n.1) } else { name };
    name.trim().to_owned()
}

/// Settings that mean the same thing in both, and differ only in name.
const SAME: [(&str, &str); 54] = [
    ("Exposure2012", "exposure"),
    ("Contrast2012", "contrast"),
    ("Highlights2012", "highlights"),
    ("Shadows2012", "shadows"),
    ("Whites2012", "whites"),
    ("Blacks2012", "blacks"),
    ("Texture", "texture"),
    ("Clarity2012", "clarity"),
    ("Dehaze", "dehaze"),
    ("Vibrance", "vibrance"),
    ("Saturation", "saturation"),
    ("ParametricHighlights", "curve_highlights"),
    ("ParametricLights", "curve_lights"),
    ("ParametricDarks", "curve_darks"),
    ("ParametricShadows", "curve_shadows"),
    ("ColorGradeBlending", "grade_blending"),
    ("ColorGradeBalance", "grade_balance"),
    ("Sharpness", "sharpen_amount"),
    ("SharpenRadius", "sharpen_radius"),
    ("SharpenDetail", "sharpen_detail"),
    ("SharpenEdgeMasking", "sharpen_masking"),
    ("LuminanceSmoothing", "noise_luminance"),
    ("LuminanceNoiseReductionDetail", "noise_detail"),
    ("LuminanceNoiseReductionContrast", "noise_contrast"),
    ("ColorNoiseReduction", "noise_colour"),
    ("ColorNoiseReductionDetail", "noise_colour_detail"),
    ("ColorNoiseReductionSmoothness", "noise_colour_smoothness"),
    ("LensProfileDistortionScale", "lens_distortion"),
    ("LensProfileVignettingScale", "lens_vignetting"),
    ("DefringePurpleAmount", "defringe_purple"),
    ("DefringeGreenAmount", "defringe_green"),
    ("LensManualDistortionAmount", "distortion"),
    ("VignetteAmount", "vignetting"),
    ("VignetteMidpoint", "vignetting_midpoint"),
    ("PerspectiveVertical", "perspective_vertical"),
    ("PerspectiveHorizontal", "perspective_horizontal"),
    ("PerspectiveRotate", "perspective_rotate"),
    ("PerspectiveAspect", "perspective_aspect"),
    ("PerspectiveScale", "perspective_scale"),
    ("PerspectiveX", "perspective_x"),
    ("PerspectiveY", "perspective_y"),
    ("PostCropVignetteAmount", "vignette_amount"),
    ("PostCropVignetteMidpoint", "vignette_midpoint"),
    ("PostCropVignetteRoundness", "vignette_roundness"),
    ("PostCropVignetteFeather", "vignette_feather"),
    ("PostCropVignetteHighlightContrast", "vignette_highlights"),
    ("GrainAmount", "grain_amount"),
    ("GrainSize", "grain_size"),
    ("GrainFrequency", "grain_roughness"),
    ("GrainRoughness", "grain_roughness"),
    ("ShadowTint", "calibrate_shadows"),
    // Older names for the same sliders.
    ("SplitToningBalance", "grade_balance"),
    ("ConvertToGrayscale", "monochrome"),
    ("LensProfileEnable", "lens_corrections"),
];

/// Settings that share a list here: the name there, the list, its length and
/// the place in it.
fn listed() -> Vec<(String, &'static str, usize, usize)> {
    let mut all = Vec::new();
    // In the order of COLOURS, which differ from Lightroom's names by nothing.
    for (i, colour) in COLOURS.iter().enumerate() {
        for (prefix, key) in [
            ("HueAdjustment", "mixer_hue"),
            ("SaturationAdjustment", "mixer_saturation"),
            ("LuminanceAdjustment", "mixer_luminance"),
            ("GrayMixer", "grey_mix"),
        ] {
            all.push((format!("{prefix}{colour}"), key, 8, i));
        }
    }
    for (there, key) in [
        ("Shadow", "grade_shadows"),
        ("Midtone", "grade_midtones"),
        ("Highlight", "grade_highlights"),
        ("Global", "grade_global"),
    ] {
        for (i, part) in ["Hue", "Sat", "Lum"].into_iter().enumerate() {
            all.push((format!("ColorGrade{there}{part}"), key, 3, i));
        }
        for (i, part) in ["Hue", "Saturation"].into_iter().enumerate() {
            all.push((format!("SplitToning{there}{part}"), key, 3, i));
        }
    }
    for (there, key) in
        [("Red", "calibrate_red"), ("Green", "calibrate_green"), ("Blue", "calibrate_blue")]
    {
        all.push((format!("{there}Hue"), key, 2, 0));
        all.push((format!("{there}Saturation"), key, 2, 1));
    }
    for (i, there) in ["Shadow", "Midtone", "Highlight"].into_iter().enumerate() {
        all.push((format!("Parametric{there}Split"), "curve_splits", 3, i));
    }
    for (i, end) in ["Lo", "Hi"].into_iter().enumerate() {
        all.push((format!("DefringePurpleHue{end}"), "defringe_purple_hues", 2, i));
        all.push((format!("DefringeGreenHue{end}"), "defringe_green_hues", 2, i));
    }
    all
}

/// Facts about the file itself, and switches that are only ever on.
const NOT_SETTINGS: &[&str] = &[
    "Amount",
    "Name",
    "ShortName",
    "SortName",
    "Group",
    "Description",
    "UUID",
    "Cluster",
    "PresetType",
    "Version",
    "ProcessVersion",
    "CompatibleVersion",
    "Copyright",
    "ContactInfo",
    "HasSettings",
    "HasCrop",
    "AlreadyApplied",
    "CameraModelRestriction",
    "ShowInPresets",
    "ShowInQuickActions",
    "Stubbed",
    "ToneCurveName",
    "ToneCurveName2012",
    "AutoWhiteVersion",
    "AutoGrayscaleMix",
    "AutoBrightness",
    "CropConstrainAspectRatio",
    "LensProfileSetup",
    "OverrideLookVignette",
    "PostCropVignetteStyle",
    "UprightVersion",
    "UprightCenterMode",
    "UprightCenterNormX",
    "UprightCenterNormY",
    "UprightFocalMode",
    "UprightFocalLength35mm",
    "UprightPreview",
    "UprightTransformCount",
    "UprightDependentDigest",
    "UprightGuidedDependentDigest",
    "UprightFourSegmentsCount",
    "LensProfileDigest",
    "LensProfileFilename",
    "LensProfileName",
    "LensProfileIsEmbedded",
    "GrainSeed",
    "RawFileName",
    "CropConstrainToWarp",
    "CropConstrainToUnitSquare",
    "orientation",
    "Treatment",
    "WhiteBalance",
    "Temperature",
    "Tint",
    "CameraProfileDigest",
    "CurveRefineSaturation",
    "ColorVariance",
    "SDRBlend",
    "SDRBrightness",
    "SDRClarity",
    "SDRContrast",
    "SDRHighlights",
    "SDRShadows",
    "SDRWhites",
];

fn number(raw: &Raw) -> Option<f64> {
    let Raw::Text(text) = raw else { return None };
    text.trim().trim_start_matches('+').parse().ok().filter(|v: &f64| v.is_finite())
}

fn flag(raw: &Raw) -> bool {
    matches!(raw, Raw::Text(t) if t.eq_ignore_ascii_case("true") || t.trim() == "1")
}

/// Zero, off and empty values change nothing, so losing them does not matter.
fn is_idle(raw: &Raw) -> bool {
    match raw {
        Raw::Text(text) => {
            let text = text.trim();
            text.is_empty()
                || text.eq_ignore_ascii_case("false")
                || text.parse::<f64>().is_ok_and(|v| v == 0.0)
        }
        // Unused places in newer lists are filled with -1.
        Raw::List(items) => items.iter().all(|item| {
            item.split(',').all(|v| v.trim().is_empty() || v.trim().parse() == Ok(-1.0f64))
        }),
        Raw::Present => false,
    }
}

/// Switches that turn whole panels off in older presets, and what they cover.
const PANELS: [(&str, &[&str]); 7] = [
    ("EnableColorAdjustments", &["HueAdjustment", "SaturationAdjustment", "LuminanceAdjustment"]),
    ("EnableGrayscaleMix", &["GrayMixer"]),
    ("EnableSplitToning", &["SplitToning", "ColorGrade"]),
    ("EnableDetail", &["Sharp", "Luminance", "ColorNoise"]),
    (
        "EnableLensCorrections",
        &["LensProfile", "LensManual", "Vignette", "Defringe", "AutoLateral"],
    ),
    ("EnableEffects", &["PostCropVignette", "Grain", "Dehaze"]),
    ("EnableCalibration", &["Red", "Green", "Blue", "ShadowTint"]),
];

/// Our settings, what is missing, and any profile that is not ours.
type Converted = (Patch, Vec<String>, Option<(String, Option<Lut>)>);

/// Turns Lightroom's settings into ours, and names those that have no match.
fn convert(
    mut raw: BTreeMap<String, Raw>,
    look: Option<String>,
    lists: &BTreeMap<String, Data>,
) -> Converted {
    let is_off = |switch: &str| raw.get(switch).is_some_and(|v| !flag(v));
    let (masks, mut missing) = masks::read(lists, is_off);
    for (switch, prefixes) in PANELS {
        let off = raw.get(switch).is_some_and(|v| !flag(v));
        raw.retain(|name, _| {
            // "LuminanceAdjustment" belongs to the mixer, not to noise.
            let mixer = name.starts_with("LuminanceAdjustment") && switch == "EnableDetail";
            !(off && !mixer && prefixes.iter().any(|p| name.starts_with(p)))
        });
    }
    raw.retain(|name, _| !name.starts_with("Enable") && !name.starts_with("Supports"));
    raw.retain(|name, _| !name.starts_with("Requires"));

    // These are off in Lightroom until someone turns them on, and most presets
    // note that down without meaning anything by it. Here they start on, so
    // taking "off" at its word would bring dark corners and fringes back.
    raw.retain(|name, v| flag(v) || !["LensProfileEnable", "AutoLateralCA"].contains(&&**name));

    let mut map = Map::new();
    if !masks.is_empty() {
        map.insert("masks".into(), json!(masks));
    }
    white_balance(&raw, &mut map, &mut missing);
    older_light(&mut raw, &mut map, &mut missing);
    curves(&mut raw, &mut map);

    // Presets from before colour grading had one fixed blend.
    let split = ["SplitToningShadowSaturation", "SplitToningHighlightSaturation"];
    let old_style = !raw.keys().any(|k| k.starts_with("ColorGrade"));
    if old_style && split.iter().any(|k| raw.get(*k).is_some_and(|v| !is_idle(v))) {
        map.insert("grade_blending".into(), json!(100));
    }

    for (there, key, length, at) in listed() {
        let Some(value) = raw.remove(&there).as_ref().and_then(number) else { continue };
        let list = map.entry(key).or_insert_with(|| Value::Array(vec![Value::Null; length]));
        list[at] = json!(value);
    }
    for (there, key) in SAME {
        let Some(value) = raw.remove(there) else { continue };
        let value = match key {
            "monochrome" | "lens_corrections" => json!(flag(&value)),
            _ => match number(&value) {
                Some(number) => json!(number),
                None => continue,
            },
        };
        map.insert(key.into(), value);
    }
    if let Some(value) = raw.remove("AutoLateralCA") {
        map.insert("remove_fringes".into(), json!(flag(&value)));
    }
    if let Some(value) = raw.remove("PerspectiveUpright").as_ref().and_then(number) {
        let mode = match value as i64 {
            1 => "auto",
            2 => "full",
            3 => "level",
            4 => "vertical",
            _ => "off",
        };
        map.insert("upright".into(), json!({ "mode": mode }));
    }
    if let Some(Raw::Text(treatment)) = raw.get("Treatment") {
        let grey = treatment.eq_ignore_ascii_case("monochrome")
            || treatment.eq_ignore_ascii_case("black & white");
        map.insert("monochrome".into(), json!(grey));
    }
    let profile = profile(&mut raw, look, &mut map);

    for (name, value) in raw {
        let is_noted = name.starts_with("UprightTransform") || name.ends_with("Digest");
        if is_noted || NOT_SETTINGS.contains(&name.as_str()) || is_idle(&value) {
            continue;
        }
        let label = match name.as_str() {
            "PointColors" => "Point colour".into(),
            "RGBTable" | "RGBTableAmount" | "LookTable" => "Built-in look table".into(),
            "AutoTone" | "AutoExposure" | "AutoContrast" | "AutoShadows" => "Auto tone".into(),
            "HDREditMode" | "HDRMaxValue" => "HDR".into(),
            "AILensBlur" | "LensBlur" => "Lens blur".into(),
            _ if name.contains("Correction") || name.starts_with("Mask") => "Masks".into(),
            _ if name.starts_with("Retouch") || name.starts_with("RedEye") => "Retouching".into(),
            _ if name.starts_with("Incremental") => "Relative white balance".into(),
            _ if name.starts_with("Upright") => "Drawn upright lines".into(),
            _ => spaced(&name),
        };
        missing.push(label);
    }
    missing.sort();
    missing.dedup();
    (Patch(map), missing, profile.map(|name| (name, None)))
}

/// "SomeSetting2012" as "Some setting 2012".
fn spaced(name: &str) -> String {
    let mut out = String::new();
    let mut before = ' ';
    for c in name.chars() {
        let starts = c.is_uppercase() && before.is_lowercase();
        if starts || (c.is_ascii_digit() && before.is_alphabetic()) {
            out.push(' ');
        }
        out.extend(if starts { c.to_lowercase().next() } else { Some(c) });
        before = c;
    }
    out
}

fn white_balance(
    raw: &BTreeMap<String, Raw>,
    map: &mut Map<String, Value>,
    missing: &mut Vec<String>,
) {
    let mode = match raw.get("WhiteBalance") {
        Some(Raw::Text(mode)) => mode.trim(),
        _ if raw.contains_key("Temperature") => "Custom",
        _ => return,
    };
    let get = |name: &str| raw.get(name).and_then(number);
    // The temperatures Lightroom's own menu stands for.
    let light = match mode {
        "As Shot" => {
            map.insert("white_balance".into(), Value::Null);
            return;
        }
        "Custom" => match get("Temperature") {
            Some(kelvin) if kelvin >= 1000.0 => (kelvin, get("Tint").unwrap_or(0.0)),
            _ => return missing.push("White balance".into()),
        },
        "Daylight" => (5500.0, 10.0),
        "Cloudy" => (6500.0, 10.0),
        "Shade" => (7500.0, 10.0),
        "Tungsten" => (2850.0, 0.0),
        "Fluorescent" => (3800.0, 21.0),
        "Flash" => (5500.0, 0.0),
        "" => return,
        other => return missing.push(format!("{other} white balance")),
    };
    map.insert("white_balance".into(), json!({ "kelvin": light.0, "tint": light.1 }));
}

/// Presets from before 2012 used other sliders for light. There is no exact
/// match, so this gets close and says so.
fn older_light(
    raw: &mut BTreeMap<String, Raw>,
    map: &mut Map<String, Value>,
    missing: &mut Vec<String>,
) {
    const OLD: [&str; 7] = [
        "Exposure",
        "Contrast",
        "HighlightRecovery",
        "FillLight",
        "Shadows",
        "Brightness",
        "Clarity",
    ];
    // Catalogs list the newer sliders for older edits too, where they do nothing.
    let version = raw.get("ProcessVersion").and_then(number);
    if version.is_some_and(|v| v < 6.0) {
        raw.retain(|k, _| !k.ends_with("2012") || k.starts_with("ToneCurve"));
    }
    let is_new = raw.keys().any(|k| k.ends_with("2012") && !k.starts_with("ToneCurve"));
    let values = OLD.map(|name| raw.remove(name).as_ref().and_then(number));
    if is_new || values.iter().all(Option::is_none) {
        return;
    }
    let [exposure, contrast, recovery, fill, blacks, brightness, clarity] = values;
    let mut set = |key: &str, value: Option<f64>| {
        if let Some(value) = value {
            map.insert(key.into(), json!(value.round().clamp(-100.0, 100.0) + 0.0));
        }
    };
    // These are the values that stood for "unchanged" back then.
    set("contrast", contrast.map(|v| v - 25.0));
    set("highlights", recovery.map(|v| v * -0.6));
    set("shadows", fill.map(|v| v * 0.7));
    set("blacks", blacks.map(|v| (5.0 - v) * 1.2));
    set("clarity", clarity.map(|v| v * 0.6));
    if exposure.is_some() || brightness.is_some() {
        let stops = exposure.unwrap_or(0.0) + (brightness.unwrap_or(50.0) - 50.0) / 100.0;
        map.insert("exposure".into(), json!((stops * 100.0).round() / 100.0));
    }
    missing.push("Exact light settings from before 2012 (converted roughly)".into());
}

fn curves(raw: &mut BTreeMap<String, Raw>, map: &mut Map<String, Value>) {
    for (part, key) in
        [("", "curve"), ("Red", "curve_red"), ("Green", "curve_green"), ("Blue", "curve_blue")]
    {
        let newer = raw.remove(&format!("ToneCurvePV2012{part}"));
        let older = raw.remove(&format!("ToneCurve{part}"));
        let Some(Raw::List(items)) = newer.or(older) else { continue };
        let point = |item: &String| -> Option<[f64; 2]> {
            let (x, y) = item.split_once(',')?;
            let value = |v: &str| v.trim().parse::<f64>().ok().map(|v| v / 255.0);
            Some([value(x)?, value(y)?])
        };
        let points: Option<Vec<_>> = items.iter().map(point).collect();
        if let Some(points) = points {
            map.insert(key.into(), json!(points));
        }
    }
    if let Some(Raw::Text(name)) = raw.get("ToneCurveName2012")
        && name == "Linear"
    {
        map.entry("curve").or_insert_with(|| json!([]));
    }
}

/// Adobe's profiles cannot be copied, but most have a counterpart. Returns the
/// name of one that does not.
fn profile(
    raw: &mut BTreeMap<String, Raw>,
    look: Option<String>,
    map: &mut Map<String, Value>,
) -> Option<String> {
    let camera = match raw.remove("CameraProfile") {
        Some(Raw::Text(name)) => Some(name),
        _ => None,
    };
    let name = look.or(camera).filter(|n| !n.trim().is_empty())?;
    let ours = match name.as_str() {
        "Adobe Standard" | "Adobe Color" | "Default Profile" | "Embedded" | "Camera Standard"
        | "ACR 2.4" | "ACR 3.1" | "ACR 3.6" | "ACR 4.4" => Value::Null,
        "Adobe Monochrome" | "Adobe Standard B&W" | "Camera Monochrome" => {
            map.insert("monochrome".into(), json!(true));
            Value::Null
        }
        "Adobe Vivid" | "Camera Vivid" => json!({ "name": "Vivid" }),
        "Adobe Portrait" | "Camera Portrait" => json!({ "name": "Portrait" }),
        "Adobe Landscape" | "Camera Landscape" => json!({ "name": "Landscape" }),
        "Adobe Neutral" | "Camera Neutral" | "Camera Flat" | "Camera Faithful" => {
            json!({ "name": "Flat" })
        }
        _ => return Some(name),
    };
    map.insert("profile".into(), ours);
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_edit::{Combine, Part, Settings, Shape};

    fn xmp(attributes: &str, inside: &str) -> String {
        format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="{RDF}">
            <rdf:Description rdf:about="" xmlns:crs="{CRS}" {attributes}>{inside}
            </rdf:Description></rdf:RDF></x:xmpmeta>"#
        )
    }

    fn applied(found: &Imported) -> Settings {
        found.preset.settings.apply(&Settings::default(), 1.0)
    }

    #[test]
    fn a_current_preset_comes_across_whole() {
        let text = xmp(
            r#"crs:PresetType="Normal" crs:SupportsAmount="True" crs:ProcessVersion="15.4"
            crs:Exposure2012="+0.35" crs:Contrast2012="-12" crs:Texture="+8"
            crs:WhiteBalance="Custom" crs:Temperature="5800" crs:Tint="+7"
            crs:HueAdjustmentGreen="+14" crs:SaturationAdjustmentBlue="-20"
            crs:ColorGradeMidtoneHue="35" crs:ColorGradeMidtoneSat="8"
            crs:SplitToningShadowHue="210" crs:SplitToningShadowSaturation="10"
            crs:GrainAmount="31" crs:GrainFrequency="40" crs:LensProfileEnable="1"
            crs:Treatment="Color" crs:BlueHue="-6" crs:SharpenRadius="+1.3""#,
            r#"<crs:Name><rdf:Alt><rdf:li xml:lang="x-default">Pine &amp; fog</rdf:li></rdf:Alt></crs:Name>
            <crs:Group><rdf:Alt><rdf:li xml:lang="x-default">Forest</rdf:li></rdf:Alt></crs:Group>
            <crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 51</rdf:li><rdf:li>255, 255</rdf:li></rdf:Seq>
            </crs:ToneCurvePV2012>
            <crs:Look><rdf:Description crs:Name="Adobe Vivid" crs:Amount="1" crs:Contrast2012="99"/>
            </crs:Look>"#,
        );
        let found = read_xmp(&text).unwrap();
        assert_eq!(found.preset.name, "Pine & fog");
        assert_eq!((found.group.as_deref(), found.missing.len()), (Some("Forest"), 0));
        let s = applied(&found);
        assert_eq!((s.exposure, s.contrast, s.texture), (0.35, -12.0, 8.0));
        assert_eq!(s.white_balance.map(|w| (w.kelvin, w.tint)), Some((5800.0, 7.0)));
        assert_eq!((s.mixer_hue[3], s.mixer_saturation[5]), (14.0, -20.0));
        assert_eq!((s.grade_midtones, s.grade_shadows), ([35.0, 8.0, 0.0], [210.0, 10.0, 0.0]));
        assert_eq!((s.grain_roughness, s.calibrate_blue[0]), (40.0, -6.0));
        assert_eq!((s.sharpen_radius, s.curve[0].y), (1.3, 0.2));
        assert_eq!(s.profile.map(|p| p.name).as_deref(), Some("Vivid"));

        // Colours it says nothing about are left alone.
        let mut busy = Settings::default();
        busy.mixer_hue[0] = 25.0;
        assert_eq!(found.preset.settings.apply(&busy, 1.0).mixer_hue[0], 25.0);
    }

    #[test]
    fn lens_corrections_are_never_turned_off() {
        let off = r#"crs:Exposure2012="0.1" crs:LensProfileEnable="0" crs:AutoLateralCA="0""#;
        let s = applied(&read_xmp(&xmp(off, "")).unwrap());
        assert!(s.lens_corrections && s.remove_fringes);
        let on = off.replace("Enable=\"0\"", "Enable=\"1\"");
        let patch = read_xmp(&xmp(&on, "")).unwrap().preset.settings;
        assert!(patch.apply(&Settings::untouched(), 1.0).lens_corrections);
    }

    #[test]
    fn what_is_missing_is_named() {
        let text = xmp(
            r#"crs:Exposure2012="0.1" crs:RGBTable="614B" crs:AutoTone="True" crs:Moire="12"
            crs:NewThing="5" crs:OtherThing="0""#,
            r#"<crs:MaskGroupBasedCorrections><rdf:Seq><rdf:li><rdf:Description crs:What="x"/>
            </rdf:li></rdf:Seq></crs:MaskGroupBasedCorrections>
            <crs:PointColors><rdf:Seq><rdf:li>-1.000000, -1.000000</rdf:li></rdf:Seq></crs:PointColors>
            <crs:Look><rdf:Description crs:Name="Mystery"/></crs:Look>"#,
        );
        let found = read_xmp(&text).unwrap();
        let expected = ["Auto tone", "Built-in look table", "Masks", "Moire", "New thing"];
        assert_eq!(found.missing, expected);
        assert_eq!(found.profile, Some(("Mystery".to_owned(), None)));
    }

    fn masked(corrections: &str) -> Imported {
        let list = "MaskGroupBasedCorrections";
        read_xmp(&xmp("", &format!("<crs:{list}><rdf:Seq>{corrections}</rdf:Seq></crs:{list}>")))
            .unwrap()
    }

    fn correction(attributes: &str, masks: &str) -> String {
        format!(
            r#"<rdf:li><rdf:Description crs:What="Correction" {attributes}><crs:CorrectionMasks>
            <rdf:Seq>{masks}</rdf:Seq></crs:CorrectionMasks></rdf:Description></rdf:li>"#
        )
    }

    #[test]
    fn masks_come_across_with_their_adjustments() {
        let gradient = r#"<rdf:li crs:What="Mask/Gradient" crs:MaskActive="true"
            crs:MaskBlendMode="0" crs:MaskInverted="false" crs:MaskValue="1" crs:ZeroX="0.5"
            crs:ZeroY="0.4" crs:FullX="0.5" crs:FullY="0.1"/>"#;
        // Intersected with everything but the darkest parts.
        let range = r#"<rdf:li><rdf:Description crs:What="Mask/RangeMask" crs:MaskBlendMode="1"
            crs:MaskInverted="true" crs:MaskValue="0"><crs:CorrectionRangeMask crs:Version="3"
            crs:Type="2" crs:Invert="false" crs:LumRange="0.1 0.3 0.9 1.0"/></rdf:Description>
            </rdf:li>"#;
        let ellipse = r#"<rdf:li crs:What="Mask/CircularGradient" crs:MaskBlendMode="0"
            crs:MaskInverted="true" crs:MaskValue="1" crs:Top="0.25" crs:Left="0.2"
            crs:Bottom="0.75" crs:Right="0.6" crs:Angle="0" crs:Feather="26"
            crs:Flipped="false"/>"#;
        let brush = r#"<rdf:li><rdf:Description crs:What="Mask/Aggregate" crs:MaskBlendMode="1"
            crs:MaskInverted="false" crs:MaskValue="0"><crs:Masks><rdf:Seq><rdf:li>
            <rdf:Description crs:What="Mask/Paint" crs:MaskValue="1" crs:Radius="0.05"
            crs:Flow="0.5" crs:CenterWeight="0.25"><crs:Dabs><rdf:Seq><rdf:li>d 0.2 0.3</rdf:li>
            <rdf:li>d 0.21 0.3</rdf:li><rdf:li>r 0.02</rdf:li><rdf:li>d 0.22 0.3</rdf:li></rdf:Seq>
            </crs:Dabs></rdf:Description></rdf:li></rdf:Seq></crs:Masks></rdf:Description>
            </rdf:li>"#;
        let sky = r#"crs:CorrectionName="Sky" crs:CorrectionAmount="0.8"
            crs:LocalExposure2012="-0.25" crs:LocalSaturation="0.3" crs:LocalToningHue="240"
            crs:LocalGrain="0.2""#;
        let found = masked(
            &(correction(sky, &format!("{gradient}{range}"))
                + &correction("", &format!("{ellipse}{brush}"))),
        );
        assert_eq!(found.missing, ["Grain in masks"]);
        let masks = applied(&found).masks;
        assert_eq!((masks.len(), masks[0].name.as_str(), &*masks[1].name), (2, "Sky", "Mask 2"));
        assert_eq!(masks[0].amount, 80.0);
        let adjust = &masks[0].adjust;
        assert_eq!((adjust.exposure, adjust.saturation, adjust.colour_hue), (-1.0, 30.0, 0.0));
        let line = Shape::Linear { from: [0.5, 0.1], to: [0.5, 0.4] };
        assert_eq!(masks[0].parts[0], Part::from(line));
        let part = &masks[0].parts[1];
        assert_eq!((part.how, part.inverted), (Combine::Intersect, false));
        let Shape::Luminance { range, falloff } = part.shape else { panic!("{part:?}") };
        assert_eq!(range.map(f32::round), [30.0, 90.0]);
        assert_eq!(falloff.map(f32::round), [20.0, 10.0]);

        let [outside, brush] = &masks[1].parts[..] else { panic!("{masks:?}") };
        let Shape::Radial { centre, radius, feather, .. } = outside.shape else { panic!() };
        assert!(outside.inverted && feather == 26.0);
        assert!((centre[0] - 0.4).abs() < 1e-6 && (centre[1] - 0.5).abs() < 1e-6);
        // In pixels of a 3:2 photo it is 0.6 wide and 0.5 high.
        assert!((radius[0] / radius[1] - 1.2).abs() < 1e-3, "{radius:?}");
        assert_eq!(brush.how, Combine::Subtract);
        let Shape::Brush { strokes } = &brush.shape else { panic!() };
        let lengths: Vec<_> = strokes.iter().map(|s| s.path.dabs().len()).collect();
        // The second one starts where the first ended.
        assert_eq!((lengths, strokes[0].flow, strokes[0].feather), (vec![2, 2], 50.0, 75.0));
        assert!((strokes[0].size / strokes[1].size - 2.5).abs() < 1e-3);
    }

    #[test]
    fn masks_that_cannot_be_read_are_left_out_whole() {
        let good = r#"<rdf:li crs:What="Mask/Gradient" crs:ZeroX="0.5" crs:ZeroY="0.4"
            crs:FullX="0.5" crs:FullY="0.1"/>"#;
        let person = r#"<rdf:li crs:What="Mask/Image" crs:MaskBlendMode="1" crs:MaskValue="0"/>"#;
        let colour = r#"<rdf:li><rdf:Description crs:What="Mask/RangeMask">
            <crs:CorrectionRangeMask crs:Type="1"/></rdf:Description></rdf:li>"#;
        let found = masked(
            &(correction("", &format!("{good}{person}"))
                + &correction("", colour)
                + &correction(r#"crs:CorrectionName="Kept""#, good)),
        );
        assert_eq!(found.missing, ["AI masks", "Colour range masks"]);
        let masks = applied(&found).masks;
        assert_eq!((masks.len(), &*masks[0].name), (1, "Kept"));
    }

    #[test]
    fn masks_of_older_presets_are_read() {
        let text = r#"s = { title = "Dusk", value = { settings = {
            EnableGradientBasedCorrections = true, EnablePaintBasedCorrections = false,
            GradientBasedCorrections = { { CorrectionActive = true, CorrectionAmount = 1,
              CorrectionMasks = { { FullX = 0.5, FullY = 0.7, MaskValue = 1,
                What = "Mask/Gradient", ZeroX = 0.5, ZeroY = 0.8 } },
              CorrectionRangeMask = { LumFeather = 0.4, LumMax = 1, LumMin = 0.5, Type = 2 },
              LocalExposure2012 = -0.5, What = "Correction" } },
            CircularGradientBasedCorrections = { { CorrectionMasks = { { Top = 0.2, Left = 0.2,
              Bottom = 0.8, Right = 0.8, Feather = 50, Flipped = true,
              What = "Mask/CircularGradient" } }, LocalClarity = 0.5 } },
            PaintBasedCorrections = { { CorrectionMasks = { { What = "Mask/Paint" } } } },
            } } }"#;
        let found = read_template(text).unwrap();
        assert!(found.missing.is_empty(), "{:?}", found.missing);
        let masks = applied(&found).masks;
        assert_eq!((masks.len(), masks[0].parts.len()), (2, 2));
        assert_eq!((masks[0].adjust.exposure, masks[1].adjust.clarity), (-2.0, 50.0));
        assert_eq!(masks[0].parts[1].how, Combine::Intersect);
        // Flipped ones cover the inside, all others the outside.
        assert!(!masks[1].parts[0].inverted);
        let plain = read_template(&text.replace("Flipped = true", "Flipped = false")).unwrap();
        assert!(applied(&plain).masks[1].parts[0].inverted);
    }

    #[test]
    fn older_presets_are_converted() {
        let found = read_template(
            r#"s = { title = "$$$/Presets/Old=Old one", type = "Develop", value = { settings = {
            Exposure = 0.5, Brightness = 70, Contrast = 45, FillLight = 20, Shadows = 5,
            ConvertToGrayscale = true, EnableSplitToning = false, SplitToningShadowHue = 40,
            SplitToningShadowSaturation = 50, ToneCurve = { 0, 0, 128, 140, 255, 255 },
            GrayMixerRed = 20, }, uuid = "x" }, version = 0 }"#,
        )
        .unwrap();
        assert_eq!(found.preset.name, "Old one");
        assert!(found.missing.len() == 1 && found.missing[0].contains("2012"));
        let s = applied(&found);
        assert_eq!((s.exposure, s.contrast, s.shadows, s.blacks), (0.7, 20.0, 14.0, 0.0));
        assert!(s.monochrome && s.grade_shadows == [0.0; 3] && s.curve.len() == 3);
        assert_eq!(s.grey_mix[0], 20.0);
    }

    #[test]
    fn damaged_files_are_errors() {
        for text in ["", "hello", "<a/>", "<x:xmpmeta", &xmp("", "")] {
            assert!(read_xmp(text).is_err(), "{text}");
        }
        assert!(read_template("s = { value = 3 }").is_err());
    }
}
