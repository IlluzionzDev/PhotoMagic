use serde::{Deserialize, Serialize};

use crate::{Crop, CurvePoint, STRAIGHT};

/// Which version of the image maths an edit was made with. Raise it whenever
/// the same settings would produce a different picture.
pub const PROCESS_VERSION: u32 = 1;

/// The colour of the light a photo was taken in.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WhiteBalance {
    pub kelvin: f32,
    /// Green to magenta, from -150 to 150.
    pub tint: f32,
}

/// Everything that can be changed about a photo, in the units the sliders show.
/// Only values that differ from the default are stored.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `None` uses the camera's own setting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub white_balance: Option<WhiteBalance>,
    /// Stops.
    #[serde(skip_serializing_if = "is_zero")]
    pub exposure: f32,
    #[serde(skip_serializing_if = "is_zero")]
    pub contrast: f32,
    #[serde(skip_serializing_if = "is_zero")]
    pub highlights: f32,
    #[serde(skip_serializing_if = "is_zero")]
    pub shadows: f32,
    #[serde(skip_serializing_if = "is_zero")]
    pub whites: f32,
    #[serde(skip_serializing_if = "is_zero")]
    pub blacks: f32,
    #[serde(skip_serializing_if = "is_zero")]
    pub clarity: f32,
    #[serde(skip_serializing_if = "is_zero")]
    pub vibrance: f32,
    #[serde(skip_serializing_if = "is_zero")]
    pub saturation: f32,
    /// Empty means a straight line.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub curve: Vec<CurvePoint>,
    /// Clockwise quarter turns on top of the camera's own orientation.
    #[serde(skip_serializing_if = "is_unturned")]
    pub turns: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

fn is_unturned(v: &u32) -> bool {
    *v == 0
}

impl Settings {
    /// The curve's points, including the two ends of a straight line.
    pub fn curve_points(&self) -> Vec<CurvePoint> {
        if self.curve.len() < 2 { STRAIGHT.to_vec() } else { self.curve.clone() }
    }

    /// Stores a curve, recognising a straight line as no curve at all.
    pub fn set_curve(&mut self, points: Vec<CurvePoint>) {
        self.curve = if points == STRAIGHT { Vec::new() } else { points };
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
                slider.set(&mut self, if value.is_finite() { value } else { 0.0 }, None);
            }
        }
        self.turns %= 4;
        self.curve.retain(|p| p.x.is_finite() && p.y.is_finite());
        for p in &mut self.curve {
            (p.x, p.y) = (p.x.clamp(0.0, 1.0), p.y.clamp(0.0, 1.0));
        }
        self.crop = self.crop.and_then(Crop::sanitised);
        self
    }
}

/// The sliders, in the order they appear.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slider {
    Temperature,
    Tint,
    Exposure,
    Contrast,
    Highlights,
    Shadows,
    Whites,
    Blacks,
    Clarity,
    Vibrance,
    Saturation,
}

impl Slider {
    pub const ALL: [Self; 11] = [
        Self::Temperature,
        Self::Tint,
        Self::Exposure,
        Self::Contrast,
        Self::Highlights,
        Self::Shadows,
        Self::Whites,
        Self::Blacks,
        Self::Clarity,
        Self::Vibrance,
        Self::Saturation,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Temperature => "Temperature",
            Self::Tint => "Tint",
            Self::Exposure => "Exposure",
            Self::Contrast => "Contrast",
            Self::Highlights => "Highlights",
            Self::Shadows => "Shadows",
            Self::Whites => "Whites",
            Self::Blacks => "Blacks",
            Self::Clarity => "Clarity",
            Self::Vibrance => "Vibrance",
            Self::Saturation => "Saturation",
        }
    }

    pub fn range(self) -> (f32, f32) {
        match self {
            Self::Temperature => (2000.0, 25000.0),
            Self::Tint => (-150.0, 150.0),
            Self::Exposure => (-5.0, 5.0),
            _ => (-100.0, 100.0),
        }
    }

    fn field(self, s: &mut Settings) -> Option<&mut f32> {
        Some(match self {
            Self::Temperature => &mut s.white_balance.as_mut()?.kelvin,
            Self::Tint => &mut s.white_balance.as_mut()?.tint,
            Self::Exposure => &mut s.exposure,
            Self::Contrast => &mut s.contrast,
            Self::Highlights => &mut s.highlights,
            Self::Shadows => &mut s.shadows,
            Self::Whites => &mut s.whites,
            Self::Blacks => &mut s.blacks,
            Self::Clarity => &mut s.clarity,
            Self::Vibrance => &mut s.vibrance,
            Self::Saturation => &mut s.saturation,
        })
    }

    /// The stored value. `None` means white balance is as the camera set it.
    pub fn get(self, settings: &Settings) -> Option<f32> {
        Some(match self {
            Self::Temperature => settings.white_balance?.kelvin,
            Self::Tint => settings.white_balance?.tint,
            Self::Exposure => settings.exposure,
            Self::Contrast => settings.contrast,
            Self::Highlights => settings.highlights,
            Self::Shadows => settings.shadows,
            Self::Whites => settings.whites,
            Self::Blacks => settings.blacks,
            Self::Clarity => settings.clarity,
            Self::Vibrance => settings.vibrance,
            Self::Saturation => settings.saturation,
        })
    }

    /// Stores a value, kept in range and rounded to what the slider shows. The
    /// first change to white balance starts from the camera's own setting.
    pub fn set(self, settings: &mut Settings, value: f32, as_shot: Option<WhiteBalance>) {
        if matches!(self, Self::Temperature | Self::Tint) && settings.white_balance.is_none() {
            settings.white_balance = as_shot;
        }
        let (low, high) = self.range();
        let step = match self {
            Self::Temperature => 10.0,
            Self::Exposure => 0.01,
            _ => 1.0,
        };
        // Dividing by the inverse keeps 0.01 steps exact in decimal.
        let rounded = if step < 1.0 {
            (value * 100.0).round() / 100.0
        } else {
            (value / step).round() * step
        };
        if let Some(field) = self.field(settings) {
            *field = rounded.clamp(low, high) + 0.0;
        }
    }

    /// Double-clicking a slider: back to zero, or to the camera's white balance.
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
            _ => self.set(settings, 0.0, None),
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
        match self {
            Self::Temperature => format!("{value:.0}"),
            Self::Exposure if value != 0.0 => format!("{value:+.2}"),
            _ if value != 0.0 => format!("{value:+.0}"),
            _ => "0".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_settings_store_nothing() {
        assert_eq!(serde_json::to_string(&Settings::default()).unwrap(), "{}");
    }

    #[test]
    fn settings_survive_a_round_trip() {
        let settings = Settings {
            white_balance: Some(WhiteBalance { kelvin: 5200.0, tint: 4.0 }),
            exposure: 0.35,
            shadows: 40.0,
            curve: vec![[0.0, 0.0].into(), [0.25, 0.3].into(), [1.0, 1.0].into()],
            turns: 1,
            crop: Some(Crop { angle: 1.5, ..Crop::FULL }),
            ..Default::default()
        };
        let text = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), settings);
        assert_eq!(settings.clone().sanitised(), settings);
    }

    #[test]
    fn values_from_files_are_kept_in_range() {
        let text = r#"{"exposure": 900, "contrast": -1e30, "turns": 9, "curve": [[-4, 7], [1, 1]],
            "crop": {"x": 0.5, "y": 0.5, "width": -3, "height": 1, "angle": 0}}"#;
        let s = serde_json::from_str::<Settings>(text).unwrap().sanitised();
        assert_eq!((s.exposure, s.contrast, s.turns), (5.0, -100.0, 1));
        assert_eq!(s.curve[0], CurvePoint { x: 0.0, y: 1.0 });
        assert_eq!(s.crop, None);
    }

    #[test]
    fn positions_and_values_agree() {
        for slider in Slider::ALL {
            let (low, high) = slider.range();
            assert_eq!((slider.position(low), slider.position(high)), (0.0, 1.0));
            for at in [0.1, 0.5, 0.9] {
                assert!((slider.position(slider.value_at(at)) - at).abs() < 1e-4, "{slider:?}");
            }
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
        let mut s = Settings::default();
        Slider::Contrast.set(&mut s, -0.2, None);
        assert_eq!(Slider::Contrast.text(s.contrast), "0");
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
