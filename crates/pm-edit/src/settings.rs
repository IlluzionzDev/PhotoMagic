use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{Crop, CurvePoint, MOST_MASKS, MOST_SPOTS, Mask, STRAIGHT, Spot};

/// Which version of the image maths an edit was made with. Raise it whenever
/// the same settings would produce a different picture.
///
/// - 1: Phase 1. No sharpening, noise reduction or lens corrections.
/// - 2: Those exist, and are partly on by default.
/// - 3: The sensor's mosaic is filled in another way and its stuck pixels are
///   mended. Light counts up to where the sensor is full, which is often above
///   the white level a file names, and blown highlights keep the colours that
///   were measured. Colours too vivid for the screen or the file are eased in
///   and keep their hue. Colour tables are read through four of their entries.
///   The starting point is that of 2.
pub const PROCESS_VERSION: u32 = 3;

/// The colour of the light a photo was taken in.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WhiteBalance {
    pub kelvin: f32,
    /// Green to magenta, from -150 to 150.
    pub tint: f32,
}

/// A starting look: one of ours, a camera profile or a LUT.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    /// Percent.
    #[serde(default = "full")]
    pub amount: f32,
}

fn full() -> f32 {
    100.0
}

/// One colour picked from the photo, and how to change everything like it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PointColour {
    /// Degrees around the OkLCh colour wheel.
    pub hue: f32,
    /// Chroma relative to lightness, which exposure does not change.
    pub vividness: f32,
    /// Oklab lightness.
    pub lightness: f32,
    pub hue_shift: f32,
    pub saturation_shift: f32,
    pub luminance_shift: f32,
    /// How far from the picked colour the change reaches, from 0 to 100.
    pub range: f32,
}

impl Default for PointColour {
    fn default() -> Self {
        Self {
            hue: 0.0,
            vividness: 0.0,
            lightness: 0.0,
            hue_shift: 0.0,
            saturation_shift: 0.0,
            luminance_shift: 0.0,
            range: 50.0,
        }
    }
}

/// How many colours can be picked at once.
pub const MOST_POINTS: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UprightMode {
    #[default]
    Off,
    /// Balanced: straightens without extreme stretching.
    Auto,
    Level,
    Vertical,
    Full,
    /// From lines the user drew.
    Guided,
}

/// Automatic straightening of leaning buildings and horizons.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Upright {
    pub mode: UprightMode,
    /// The camera's tilt, turn and roll in degrees. `None` until this photo has
    /// been measured, for example just after pasting from another one.
    pub angles: Option<[f32; 3]>,
    /// Lines that should be level or upright: x1, y1, x2, y2 as fractions.
    pub guides: Vec<[f32; 4]>,
}

/// The eight colours of the mixer.
pub const COLOURS: [&str; 8] =
    ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"];

/// Everything that can be changed about a photo, in the units the sliders show.
///
/// Files, presets and the clipboard all use the names of these fields, and only
/// hold the ones that matter to them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub profile: Option<Profile>,
    pub monochrome: bool,
    /// `None` uses the camera's own setting.
    pub white_balance: Option<WhiteBalance>,

    /// Stops.
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    /// How many stops brighter than white the highlights may shine on screens
    /// that can show it. 0 is an ordinary photo.
    pub hdr: f32,

    pub texture: f32,
    pub clarity: f32,
    pub dehaze: f32,
    pub vibrance: f32,
    pub saturation: f32,

    /// Points for all channels together. Empty means a straight line.
    pub curve: Vec<CurvePoint>,
    pub curve_red: Vec<CurvePoint>,
    pub curve_green: Vec<CurvePoint>,
    pub curve_blue: Vec<CurvePoint>,
    /// The region sliders, applied before the points.
    pub curve_highlights: f32,
    pub curve_lights: f32,
    pub curve_darks: f32,
    pub curve_shadows: f32,
    /// Where the regions meet, in percent.
    pub curve_splits: [f32; 3],

    /// Per colour, in the order of [`COLOURS`].
    pub mixer_hue: [f32; 8],
    pub mixer_saturation: [f32; 8],
    pub mixer_luminance: [f32; 8],
    pub grey_mix: [f32; 8],
    pub point_colours: Vec<PointColour>,

    /// Hue in degrees, saturation, luminance.
    pub grade_shadows: [f32; 3],
    pub grade_midtones: [f32; 3],
    pub grade_highlights: [f32; 3],
    pub grade_global: [f32; 3],
    pub grade_blending: f32,
    pub grade_balance: f32,

    pub sharpen_amount: f32,
    /// Pixels.
    pub sharpen_radius: f32,
    pub sharpen_detail: f32,
    pub sharpen_masking: f32,
    /// How much of the noise a trained model takes out of the RAW data. 0 is off.
    pub denoise: f32,
    pub noise_luminance: f32,
    pub noise_detail: f32,
    pub noise_contrast: f32,
    pub noise_colour: f32,
    pub noise_colour_detail: f32,
    pub noise_colour_smoothness: f32,

    pub lens_corrections: bool,
    /// Chosen by hand. `None` goes by the photo's metadata.
    pub lens: Option<String>,
    pub lens_distortion: f32,
    pub lens_vignetting: f32,
    pub remove_fringes: bool,
    pub defringe_purple: f32,
    pub defringe_purple_hues: [f32; 2],
    pub defringe_green: f32,
    pub defringe_green_hues: [f32; 2],
    pub distortion: f32,
    pub vignetting: f32,
    pub vignetting_midpoint: f32,

    pub upright: Upright,
    pub perspective_vertical: f32,
    pub perspective_horizontal: f32,
    pub perspective_rotate: f32,
    pub perspective_aspect: f32,
    pub perspective_scale: f32,
    pub perspective_x: f32,
    pub perspective_y: f32,

    pub blur_amount: f32,
    /// How far away things are sharp, from 1 for the nearest to 100 for the
    /// farthest. At 0 the photo itself decides.
    pub blur_focus: f32,
    /// How far in front and behind that.
    pub blur_range: f32,
    /// How much brighter lights become.
    pub blur_highlights: f32,

    pub vignette_amount: f32,
    pub vignette_midpoint: f32,
    pub vignette_roundness: f32,
    pub vignette_feather: f32,
    pub vignette_highlights: f32,
    pub grain_amount: f32,
    pub grain_size: f32,
    pub grain_roughness: f32,

    pub calibrate_shadows: f32,
    /// Hue and saturation of each primary.
    pub calibrate_red: [f32; 2],
    pub calibrate_green: [f32; 2],
    pub calibrate_blue: [f32; 2],

    /// Later ones go on top of earlier ones.
    pub masks: Vec<Mask>,
    /// Each may copy from what those before it have repaired.
    pub spots: Vec<Spot>,

    /// Clockwise quarter turns on top of the camera's own orientation.
    pub turns: u32,
    pub crop: Option<Crop>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            sharpen_amount: 40.0,
            noise_colour: 25.0,
            lens_corrections: true,
            remove_fringes: true,
            ..Self::untouched()
        }
    }
}

impl Settings {
    /// No sharpening, noise reduction or lens corrections either.
    pub fn untouched() -> Self {
        Self {
            profile: None,
            monochrome: false,
            white_balance: None,
            exposure: 0.0,
            contrast: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            whites: 0.0,
            blacks: 0.0,
            hdr: 0.0,
            texture: 0.0,
            clarity: 0.0,
            dehaze: 0.0,
            vibrance: 0.0,
            saturation: 0.0,
            curve: Vec::new(),
            curve_red: Vec::new(),
            curve_green: Vec::new(),
            curve_blue: Vec::new(),
            curve_highlights: 0.0,
            curve_lights: 0.0,
            curve_darks: 0.0,
            curve_shadows: 0.0,
            curve_splits: [25.0, 50.0, 75.0],
            mixer_hue: [0.0; 8],
            mixer_saturation: [0.0; 8],
            mixer_luminance: [0.0; 8],
            grey_mix: [0.0; 8],
            point_colours: Vec::new(),
            grade_shadows: [0.0; 3],
            grade_midtones: [0.0; 3],
            grade_highlights: [0.0; 3],
            grade_global: [0.0; 3],
            grade_blending: 50.0,
            grade_balance: 0.0,
            sharpen_amount: 0.0,
            sharpen_radius: 1.0,
            sharpen_detail: 25.0,
            sharpen_masking: 0.0,
            denoise: 0.0,
            noise_luminance: 0.0,
            noise_detail: 50.0,
            noise_contrast: 0.0,
            noise_colour: 0.0,
            noise_colour_detail: 50.0,
            noise_colour_smoothness: 50.0,
            lens_corrections: false,
            lens: None,
            lens_distortion: 100.0,
            lens_vignetting: 100.0,
            remove_fringes: false,
            defringe_purple: 0.0,
            defringe_purple_hues: [30.0, 70.0],
            defringe_green: 0.0,
            defringe_green_hues: [40.0, 60.0],
            distortion: 0.0,
            vignetting: 0.0,
            vignetting_midpoint: 50.0,
            upright: Upright::default(),
            perspective_vertical: 0.0,
            perspective_horizontal: 0.0,
            perspective_rotate: 0.0,
            perspective_aspect: 0.0,
            perspective_scale: 100.0,
            perspective_x: 0.0,
            perspective_y: 0.0,
            blur_amount: 0.0,
            blur_focus: 0.0,
            blur_range: 20.0,
            blur_highlights: 20.0,
            vignette_amount: 0.0,
            vignette_midpoint: 50.0,
            vignette_roundness: 0.0,
            vignette_feather: 50.0,
            vignette_highlights: 0.0,
            grain_amount: 0.0,
            grain_size: 25.0,
            grain_roughness: 50.0,
            calibrate_shadows: 0.0,
            calibrate_red: [0.0; 2],
            calibrate_green: [0.0; 2],
            calibrate_blue: [0.0; 2],
            masks: Vec::new(),
            spots: Vec::new(),
            turns: 0,
            crop: None,
        }
    }

    /// What settings from an earlier version of the maths started from, so old
    /// edits keep looking the way they did.
    pub fn starting_point(process: u32) -> Self {
        if process < 2 { Self::untouched() } else { Self::default() }
    }

    /// Every setting by name, whether it has been changed or not.
    pub fn to_map(&self) -> Map<String, Value> {
        let Ok(Value::Object(mut map)) = serde_json::to_value(self) else { return Map::new() };
        map.values_mut().for_each(tidy);
        map
    }

    /// Only the settings that differ from `other`.
    pub fn changes_from(&self, other: &Self) -> Map<String, Value> {
        let mut map = self.to_map();
        let other = other.to_map();
        map.retain(|key, value| other.get(key) != Some(value));
        map
    }

    /// These settings with some replaced by name. Unknown names are ignored,
    /// and so is any value that makes no sense.
    pub fn with(&self, changes: &Map<String, Value>) -> Self {
        let mut map = self.to_map();
        let changes: Map<String, Value> = changes
            .iter()
            .filter_map(|(key, value)| Some((key.clone(), filled(value, map.get(key)?))))
            .collect();
        for (key, value) in &changes {
            map[key] = value.clone();
        }
        if let Ok(settings) = serde_json::from_value::<Self>(Value::Object(map)) {
            return settings.sanitised();
        }
        // Something has the wrong shape. Take what can be used, one at a time.
        let mut settings = self.clone();
        for (key, value) in &changes {
            let mut map = settings.to_map();
            if map.contains_key(key) {
                map.insert(key.clone(), value.clone());
                if let Ok(better) = serde_json::from_value(Value::Object(map)) {
                    settings = better;
                }
            }
        }
        settings.sanitised()
    }

    /// Turns the photo clockwise, taking the crop with it.
    pub fn turn(&mut self, quarter_turns: u32) {
        for _ in 0..quarter_turns % 4 {
            self.turns = (self.turns + 1) % 4;
            self.crop = self.crop.map(Crop::turned);
        }
    }

    /// Brings values from a file back into range, whatever the file says.
    pub fn sanitised(mut self) -> Self {
        for slider in Slider::ALL {
            if let Some(value) = slider.get(&self) {
                let value = if value.is_finite() { value } else { slider.default_value() };
                slider.set(&mut self, value, None);
            }
        }
        self.turns %= 4;
        for curve in
            [&mut self.curve, &mut self.curve_red, &mut self.curve_green, &mut self.curve_blue]
        {
            curve.retain(|p| p.x.is_finite() && p.y.is_finite());
            for p in curve.iter_mut() {
                (p.x, p.y) = (p.x.clamp(0.0, 1.0), p.y.clamp(0.0, 1.0));
            }
            if curve[..] == STRAIGHT {
                curve.clear();
            }
        }
        let [dark, middle, light] = self.curve_splits;
        let dark = dark.clamp(5.0, 85.0);
        let middle = middle.clamp(dark + 5.0, 90.0);
        self.curve_splits = [dark, middle, light.clamp(middle + 5.0, 95.0)];
        for hues in [&mut self.defringe_purple_hues, &mut self.defringe_green_hues] {
            hues[1] = hues[1].max(hues[0] + 10.0).min(100.0);
            hues[0] = hues[0].min(hues[1] - 10.0);
        }
        self.point_colours.truncate(MOST_POINTS);
        self.point_colours.retain(|p| {
            let all = [p.hue, p.vividness, p.lightness, p.hue_shift, p.saturation_shift];
            all.iter().chain(&[p.luminance_shift, p.range]).all(|v| v.is_finite())
        });
        for p in &mut self.point_colours {
            p.range = p.range.clamp(0.0, 100.0);
            for shift in [&mut p.hue_shift, &mut p.saturation_shift, &mut p.luminance_shift] {
                *shift = shift.clamp(-100.0, 100.0);
            }
        }
        if let Some(profile) = &mut self.profile {
            let amount = profile.amount;
            profile.amount = if amount.is_finite() { amount.clamp(0.0, 200.0) } else { 100.0 };
        }
        let steep = |a: &[f32; 3]| a.iter().all(|v| v.is_finite() && v.abs() <= 60.0);
        self.upright.angles = self.upright.angles.filter(steep);
        self.upright.guides.truncate(4);
        self.upright.guides.retain(|g| g.iter().all(|v| v.is_finite()));
        self.crop = self.crop.and_then(Crop::sanitised);
        self.masks.truncate(MOST_MASKS);
        self.masks = self.masks.into_iter().map(Mask::sanitised).collect();
        self.spots.truncate(MOST_SPOTS);
        self.spots = self.spots.into_iter().filter_map(Spot::sanitised).collect();
        self
    }

    /// Whether this photo's perspective still has to be measured.
    pub fn needs_measuring(&self) -> bool {
        self.upright.mode != UprightMode::Off && self.upright.angles.is_none()
    }
}

/// Fills the gaps in a list from what is there already. A preset can then change
/// the greens in the colour mixer and leave the other colours alone.
fn filled(value: &Value, before: &Value) -> Value {
    match (value, before) {
        (Value::Array(new), Value::Array(old))
            if new.len() == old.len() && new.contains(&Value::Null) =>
        {
            new.iter().zip(old).map(|(n, o)| if n.is_null() { o } else { n }.clone()).collect()
        }
        _ => value.clone(),
    }
}

/// Numbers pass through JSON as 64-bit. This gives them back the short decimal
/// form of the 32-bit value, so files stay pleasant to read.
fn tidy(value: &mut Value) {
    match value {
        Value::Number(n) if n.is_f64() => {
            let short = n.as_f64().map(|v| v as f32 + 0.0);
            if let Some(number) = short.and_then(|v| format!("{v}").parse::<f64>().ok()) {
                *value = if number.fract() == 0.0 && number.abs() < 1e9 {
                    Value::from(number as i64)
                } else {
                    Value::from(number)
                };
            }
        }
        Value::Array(items) => items.iter_mut().for_each(tidy),
        Value::Object(map) => map.values_mut().for_each(tidy),
        _ => {}
    }
}

macro_rules! sliders {
    ($($name:ident $label:literal $low:literal $high:literal [$($path:tt)+];)+) => {
        /// The sliders, in the order they appear.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Slider { Temperature, Tint, $($name),+ }

        impl Slider {
            pub const ALL: &'static [Self] = &[Self::Temperature, Self::Tint, $(Self::$name),+];

            pub fn label(self) -> &'static str {
                match self {
                    Self::Temperature => "Temperature",
                    Self::Tint => "Tint",
                    $(Self::$name => $label),+
                }
            }

            pub fn range(self) -> (f32, f32) {
                match self {
                    Self::Temperature => (2000.0, 25000.0),
                    Self::Tint => (-150.0, 150.0),
                    $(Self::$name => ($low, $high)),+
                }
            }

            fn field(self, s: &mut Settings) -> Option<&mut f32> {
                Some(match self {
                    Self::Temperature => &mut s.white_balance.as_mut()?.kelvin,
                    Self::Tint => &mut s.white_balance.as_mut()?.tint,
                    $(Self::$name => &mut s.$($path)+),+
                })
            }

            /// The stored value. `None` means white balance is as the camera set it.
            pub fn get(self, s: &Settings) -> Option<f32> {
                Some(match self {
                    Self::Temperature => s.white_balance?.kelvin,
                    Self::Tint => s.white_balance?.tint,
                    $(Self::$name => s.$($path)+),+
                })
            }
        }
    };
}

sliders! {
    Exposure "Exposure" -5.0 5.0 [exposure];
    Contrast "Contrast" -100.0 100.0 [contrast];
    Highlights "Highlights" -100.0 100.0 [highlights];
    Shadows "Shadows" -100.0 100.0 [shadows];
    Whites "Whites" -100.0 100.0 [whites];
    Blacks "Blacks" -100.0 100.0 [blacks];
    Hdr "HDR" 0.0 4.0 [hdr];
    Texture "Texture" -100.0 100.0 [texture];
    Clarity "Clarity" -100.0 100.0 [clarity];
    Dehaze "Dehaze" -100.0 100.0 [dehaze];
    Vibrance "Vibrance" -100.0 100.0 [vibrance];
    Saturation "Saturation" -100.0 100.0 [saturation];

    CurveHighlights "Highlights" -100.0 100.0 [curve_highlights];
    CurveLights "Lights" -100.0 100.0 [curve_lights];
    CurveDarks "Darks" -100.0 100.0 [curve_darks];
    CurveShadows "Shadows" -100.0 100.0 [curve_shadows];

    HueRed "Red" -100.0 100.0 [mixer_hue[0]];
    HueOrange "Orange" -100.0 100.0 [mixer_hue[1]];
    HueYellow "Yellow" -100.0 100.0 [mixer_hue[2]];
    HueGreen "Green" -100.0 100.0 [mixer_hue[3]];
    HueAqua "Aqua" -100.0 100.0 [mixer_hue[4]];
    HueBlue "Blue" -100.0 100.0 [mixer_hue[5]];
    HuePurple "Purple" -100.0 100.0 [mixer_hue[6]];
    HueMagenta "Magenta" -100.0 100.0 [mixer_hue[7]];
    SaturationRed "Red" -100.0 100.0 [mixer_saturation[0]];
    SaturationOrange "Orange" -100.0 100.0 [mixer_saturation[1]];
    SaturationYellow "Yellow" -100.0 100.0 [mixer_saturation[2]];
    SaturationGreen "Green" -100.0 100.0 [mixer_saturation[3]];
    SaturationAqua "Aqua" -100.0 100.0 [mixer_saturation[4]];
    SaturationBlue "Blue" -100.0 100.0 [mixer_saturation[5]];
    SaturationPurple "Purple" -100.0 100.0 [mixer_saturation[6]];
    SaturationMagenta "Magenta" -100.0 100.0 [mixer_saturation[7]];
    LuminanceRed "Red" -100.0 100.0 [mixer_luminance[0]];
    LuminanceOrange "Orange" -100.0 100.0 [mixer_luminance[1]];
    LuminanceYellow "Yellow" -100.0 100.0 [mixer_luminance[2]];
    LuminanceGreen "Green" -100.0 100.0 [mixer_luminance[3]];
    LuminanceAqua "Aqua" -100.0 100.0 [mixer_luminance[4]];
    LuminanceBlue "Blue" -100.0 100.0 [mixer_luminance[5]];
    LuminancePurple "Purple" -100.0 100.0 [mixer_luminance[6]];
    LuminanceMagenta "Magenta" -100.0 100.0 [mixer_luminance[7]];
    GreyRed "Red" -100.0 100.0 [grey_mix[0]];
    GreyOrange "Orange" -100.0 100.0 [grey_mix[1]];
    GreyYellow "Yellow" -100.0 100.0 [grey_mix[2]];
    GreyGreen "Green" -100.0 100.0 [grey_mix[3]];
    GreyAqua "Aqua" -100.0 100.0 [grey_mix[4]];
    GreyBlue "Blue" -100.0 100.0 [grey_mix[5]];
    GreyPurple "Purple" -100.0 100.0 [grey_mix[6]];
    GreyMagenta "Magenta" -100.0 100.0 [grey_mix[7]];

    ShadowsHue "Hue" 0.0 360.0 [grade_shadows[0]];
    ShadowsSaturation "Saturation" 0.0 100.0 [grade_shadows[1]];
    ShadowsLuminance "Luminance" -100.0 100.0 [grade_shadows[2]];
    MidtonesHue "Hue" 0.0 360.0 [grade_midtones[0]];
    MidtonesSaturation "Saturation" 0.0 100.0 [grade_midtones[1]];
    MidtonesLuminance "Luminance" -100.0 100.0 [grade_midtones[2]];
    HighlightsHue "Hue" 0.0 360.0 [grade_highlights[0]];
    HighlightsSaturation "Saturation" 0.0 100.0 [grade_highlights[1]];
    HighlightsLuminance "Luminance" -100.0 100.0 [grade_highlights[2]];
    GlobalHue "Hue" 0.0 360.0 [grade_global[0]];
    GlobalSaturation "Saturation" 0.0 100.0 [grade_global[1]];
    GlobalLuminance "Luminance" -100.0 100.0 [grade_global[2]];
    GradeBlending "Blending" 0.0 100.0 [grade_blending];
    GradeBalance "Balance" -100.0 100.0 [grade_balance];

    SharpenAmount "Amount" 0.0 150.0 [sharpen_amount];
    SharpenRadius "Radius" 0.5 3.0 [sharpen_radius];
    SharpenDetail "Detail" 0.0 100.0 [sharpen_detail];
    SharpenMasking "Masking" 0.0 100.0 [sharpen_masking];
    Denoise "Denoise" 0.0 100.0 [denoise];
    NoiseLuminance "Luminance" 0.0 100.0 [noise_luminance];
    NoiseDetail "Detail" 0.0 100.0 [noise_detail];
    NoiseContrast "Contrast" 0.0 100.0 [noise_contrast];
    NoiseColour "Colour" 0.0 100.0 [noise_colour];
    NoiseColourDetail "Detail" 0.0 100.0 [noise_colour_detail];
    NoiseColourSmoothness "Smoothness" 0.0 100.0 [noise_colour_smoothness];

    LensDistortion "Distortion" 0.0 200.0 [lens_distortion];
    LensVignetting "Vignetting" 0.0 200.0 [lens_vignetting];
    DefringePurple "Purple amount" 0.0 20.0 [defringe_purple];
    DefringePurpleLow "Purple hue from" 0.0 90.0 [defringe_purple_hues[0]];
    DefringePurpleHigh "Purple hue to" 10.0 100.0 [defringe_purple_hues[1]];
    DefringeGreen "Green amount" 0.0 20.0 [defringe_green];
    DefringeGreenLow "Green hue from" 0.0 90.0 [defringe_green_hues[0]];
    DefringeGreenHigh "Green hue to" 10.0 100.0 [defringe_green_hues[1]];
    Distortion "Distortion" -100.0 100.0 [distortion];
    Vignetting "Vignetting" -100.0 100.0 [vignetting];
    VignettingMidpoint "Midpoint" 0.0 100.0 [vignetting_midpoint];

    PerspectiveVertical "Vertical" -100.0 100.0 [perspective_vertical];
    PerspectiveHorizontal "Horizontal" -100.0 100.0 [perspective_horizontal];
    PerspectiveRotate "Rotate" -10.0 10.0 [perspective_rotate];
    PerspectiveAspect "Aspect" -100.0 100.0 [perspective_aspect];
    PerspectiveScale "Scale" 50.0 150.0 [perspective_scale];
    PerspectiveX "X offset" -100.0 100.0 [perspective_x];
    PerspectiveY "Y offset" -100.0 100.0 [perspective_y];

    BlurAmount "Amount" 0.0 100.0 [blur_amount];
    BlurFocus "Focus" 0.0 100.0 [blur_focus];
    BlurRange "Range" 0.0 100.0 [blur_range];
    BlurHighlights "Highlights" 0.0 100.0 [blur_highlights];

    VignetteAmount "Amount" -100.0 100.0 [vignette_amount];
    VignetteMidpoint "Midpoint" 0.0 100.0 [vignette_midpoint];
    VignetteRoundness "Roundness" -100.0 100.0 [vignette_roundness];
    VignetteFeather "Feather" 0.0 100.0 [vignette_feather];
    VignetteHighlights "Highlights" 0.0 100.0 [vignette_highlights];
    GrainAmount "Amount" 0.0 100.0 [grain_amount];
    GrainSize "Size" 0.0 100.0 [grain_size];
    GrainRoughness "Roughness" 0.0 100.0 [grain_roughness];

    CalibrateShadows "Shadows tint" -100.0 100.0 [calibrate_shadows];
    CalibrateRedHue "Red hue" -100.0 100.0 [calibrate_red[0]];
    CalibrateRedSaturation "Red saturation" -100.0 100.0 [calibrate_red[1]];
    CalibrateGreenHue "Green hue" -100.0 100.0 [calibrate_green[0]];
    CalibrateGreenSaturation "Green saturation" -100.0 100.0 [calibrate_green[1]];
    CalibrateBlueHue "Blue hue" -100.0 100.0 [calibrate_blue[0]];
    CalibrateBlueSaturation "Blue saturation" -100.0 100.0 [calibrate_blue[1]];
}

impl Slider {
    /// Its place in [`Slider::ALL`].
    pub const fn index(self) -> usize {
        self as usize
    }

    pub fn at(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    /// The value it has before anyone touches it. White balance depends on the
    /// photo, so for that this is only a stand-in.
    pub fn default_value(self) -> f32 {
        use std::sync::LazyLock;
        static DEFAULTS: LazyLock<Settings> = LazyLock::new(Settings::default);
        self.get(&DEFAULTS).unwrap_or(if self == Self::Temperature { 5500.0 } else { 0.0 })
    }

    /// Decimal places shown and stored.
    fn decimals(self) -> i32 {
        match self {
            Self::Exposure => 2,
            Self::SharpenRadius | Self::PerspectiveRotate | Self::Hdr => 1,
            _ => 0,
        }
    }

    /// How far one press of an arrow key goes.
    pub fn step(self) -> f32 {
        match self {
            Self::Temperature => 50.0,
            Self::Exposure | Self::SharpenRadius | Self::PerspectiveRotate | Self::Hdr => 0.1,
            _ => 1.0,
        }
    }

    /// Stores a value, kept in range and rounded to what the slider shows. The
    /// first change to white balance starts from the camera's own setting.
    pub fn set(self, settings: &mut Settings, value: f32, as_shot: Option<WhiteBalance>) {
        if matches!(self, Self::Temperature | Self::Tint) && settings.white_balance.is_none() {
            settings.white_balance = as_shot;
        }
        let (low, high) = self.range();
        // Dividing by whole numbers keeps decimal steps exact.
        let rounded = if self == Self::Temperature {
            (value / 10.0).round() * 10.0
        } else {
            let scale = 10f32.powi(self.decimals());
            (value * scale).round() / scale
        };
        if let Some(field) = self.field(settings) {
            *field = rounded.clamp(low, high) + 0.0;
        }
    }

    /// Double-clicking a slider: back to its default, or to the camera's white
    /// balance.
    pub fn reset(self, settings: &mut Settings, as_shot: Option<WhiteBalance>) {
        match self {
            Self::Temperature | Self::Tint => {
                if let (Some(mut wb), Some(shot)) = (settings.white_balance, as_shot) {
                    if self == Self::Temperature {
                        wb.kelvin = shot.kelvin;
                    } else {
                        wb.tint = shot.tint;
                    }
                    settings.white_balance = (wb != shot).then_some(wb);
                }
            }
            _ => self.set(settings, self.default_value(), None),
        }
    }

    /// Where a value sits along the slider, from 0 to 1. Temperature is spaced
    /// evenly in mireds, so equal distances look like equal changes.
    pub fn position(self, value: f32) -> f32 {
        let (low, high) = self.range();
        let at = match self {
            Self::Temperature => (1.0 / low - 1.0 / value) / (1.0 / low - 1.0 / high),
            _ => (value - low) / (high - low),
        };
        at.clamp(0.0, 1.0)
    }

    pub fn value_at(self, position: f32) -> f32 {
        let (low, high) = self.range();
        let at = position.clamp(0.0, 1.0);
        match self {
            Self::Temperature => 1.0 / (1.0 / low - at * (1.0 / low - 1.0 / high)),
            _ => low + at * (high - low),
        }
    }

    pub fn text(self, value: f32) -> String {
        let places = self.decimals() as usize;
        let signed = self.range().0 < 0.0;
        if value == 0.0 && self == Self::BlurFocus {
            "Auto".into()
        } else if value == 0.0 {
            "0".into()
        } else if signed {
            format!("{value:+.places$}")
        } else {
            format!("{value:.places$}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_settings_store_nothing() {
        let default = Settings::default();
        assert!(default.changes_from(&Settings::default()).is_empty());
        assert_eq!(default.clone().sanitised(), default);
        let untouched = Settings::untouched();
        assert_eq!(untouched.clone().sanitised(), untouched);
    }

    #[test]
    fn settings_survive_a_round_trip_and_read_well() {
        let settings = Settings {
            white_balance: Some(WhiteBalance { kelvin: 5200.0, tint: 4.0 }),
            exposure: 0.35,
            shadows: 40.0,
            curve: vec![[0.0, 0.0].into(), [0.25, 0.3].into(), [1.0, 1.0].into()],
            mixer_hue: [0.0, 0.0, 12.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            turns: 1,
            crop: Some(Crop { angle: 1.5, ..Crop::FULL }),
            ..Default::default()
        };
        let map = settings.changes_from(&Settings::default());
        assert_eq!(Settings::default().with(&map), settings);
        assert_eq!(map["exposure"].to_string(), "0.35");
        assert_eq!(map["mixer_hue"].to_string(), "[0,0,12,0,0,0,0,0]");
        assert_eq!(map.len(), 7, "{map:?}");
    }

    #[test]
    fn values_from_files_are_kept_in_range() {
        let text = r#"{"exposure": 900, "contrast": -1e30, "turns": 9, "curve": [[-4, 7], [1, 1]],
            "crop": {"x": 0.5, "y": 0.5, "width": -3, "height": 1, "angle": 0},
            "curve_splits": [90, 10, 0], "unknown": true}"#;
        let s = Settings::default().with(&serde_json::from_str(text).unwrap());
        assert_eq!((s.exposure, s.contrast, s.turns), (5.0, -100.0, 1));
        assert_eq!(s.curve[0], CurvePoint { x: 0.0, y: 1.0 });
        assert_eq!(s.crop, None);
        assert_eq!(s.curve_splits, [85.0, 90.0, 95.0]);
    }

    #[test]
    fn one_nonsense_value_does_not_spoil_the_rest() {
        let text = r#"{"exposure": "bright", "contrast": 12, "crop": 7, "shadows": 30}"#;
        let s = Settings::default().with(&serde_json::from_str(text).unwrap());
        assert_eq!((s.exposure, s.contrast, s.shadows, s.crop), (0.0, 12.0, 30.0, None));
    }

    #[test]
    fn positions_and_values_agree() {
        for slider in Slider::ALL {
            let (low, high) = slider.range();
            assert_eq!((slider.position(low), slider.position(high)), (0.0, 1.0));
            assert!((low..=high).contains(&slider.default_value()), "{slider:?}");
            for at in [0.1, 0.5, 0.9] {
                assert!((slider.position(slider.value_at(at)) - at).abs() < 1e-4, "{slider:?}");
            }
        }
    }

    #[test]
    fn every_slider_has_its_own_setting() {
        let shot = Some(WhiteBalance { kelvin: 5000.0, tint: 1.0 });
        for slider in Slider::ALL {
            let mut s = Settings { white_balance: shot, ..Default::default() };
            let before = s.clone();
            slider.set(&mut s, slider.range().1, shot);
            assert_ne!(s, before, "{slider:?}");
            let others = Slider::ALL.iter().filter(|o| *o != slider);
            for other in others {
                assert_eq!(other.get(&s), other.get(&before), "{slider:?} moved {other:?}");
            }
            assert_eq!(Slider::at(slider.index()), Some(*slider));
            slider.reset(&mut s, shot);
            // White balance equal to the camera's is stored as nothing.
            assert_eq!(
                slider.get(&s).unwrap_or(slider.get(&before).unwrap()),
                slider.get(&before).unwrap()
            );
        }
    }

    #[test]
    fn white_balance_starts_from_and_returns_to_the_camera() {
        let shot = Some(WhiteBalance { kelvin: 5237.0, tint: 6.4 });
        let mut s = Settings::default();
        Slider::Temperature.set(&mut s, 6000.0, shot);
        assert_eq!(s.white_balance, Some(WhiteBalance { kelvin: 6000.0, tint: 6.4 }));
        Slider::Tint.set(&mut s, 20.0, shot);
        Slider::Temperature.reset(&mut s, shot);
        assert_eq!(s.white_balance, Some(WhiteBalance { kelvin: 5237.0, tint: 20.0 }));
        Slider::Tint.reset(&mut s, shot);
        assert_eq!(s.white_balance, None);
    }

    #[test]
    fn text_shows_signs_but_never_minus_zero() {
        assert_eq!(Slider::Exposure.text(0.5), "+0.50");
        assert_eq!(Slider::Contrast.text(-12.0), "-12");
        assert_eq!(Slider::SharpenAmount.text(40.0), "40");
        assert_eq!(Slider::SharpenRadius.text(1.0), "1.0");
        let mut s = Settings::default();
        Slider::Contrast.set(&mut s, -0.2, None);
        assert_eq!(Slider::Contrast.text(s.contrast), "0");
    }

    #[test]
    fn masks_and_spots_survive_a_file_and_lose_nonsense() {
        use crate::{Combine, Local, Part, Path, Shape};
        let mut s = Settings::default();
        let colour = Shape::Colour { samples: vec![[0.5, 0.1, -0.2]], range: 40.0 };
        s.masks.push(Mask {
            name: "Sky".into(),
            parts: vec![
                Shape::Linear { from: [0.5, 0.1], to: [0.5, 0.45] }.into(),
                Part { how: Combine::Intersect, inverted: true, shape: colour },
            ],
            adjust: Local { exposure: -0.75, ..Local::default() },
            ..Mask::default()
        });
        s.spots.push(Spot { path: Path::point([0.3, 0.4]), ..Spot::default() });
        let map = s.changes_from(&Settings::default());
        assert_eq!(Settings::default().with(&map), s);
        assert_eq!(map["masks"][0]["adjust"].to_string(), r#"{"exposure":-0.75}"#);

        let text = r#"{"exposure": 1, "masks": [
            {"amount": 900, "adjust": {"exposure": 40, "sparkle": 3}, "parts": [
                {"shape": {"kind": "luminance", "range": [80, 20], "falloff": [-5, 500]}},
                {"shape": {"kind": "linear", "from": [0, 0], "to": [1e30, 0.5]}}]}],
            "spots": [{"size": 7}, {"path": "gggg"}]}"#;
        let s = Settings::default().with(&serde_json::from_str(text).unwrap());
        let mask = &s.masks[0];
        assert_eq!((s.exposure, mask.amount, mask.adjust.exposure), (1.0, 200.0, 4.0));
        let range = Shape::Luminance { range: [80.0, 80.0], falloff: [0.0, 100.0] };
        assert_eq!(mask.parts[0].shape, range);
        assert_eq!(mask.parts[1].shape, Shape::Linear { from: [0.0, 0.0], to: [5.0, 0.5] });
        assert!(s.spots.is_empty(), "one has no place and the other makes no sense");
    }

    #[test]
    fn four_turns_change_nothing() {
        let crop = Crop { x: 0.3, y: 0.6, width: 0.4, height: 0.5, angle: 2.0 };
        let mut s = Settings { crop: Some(crop), ..Default::default() };
        s.turn(4);
        let back = s.crop.unwrap();
        assert_eq!(s.turns, 0);
        assert!((back.x - crop.x).abs() < 1e-6 && (back.y - crop.y).abs() < 1e-6);
    }
}
