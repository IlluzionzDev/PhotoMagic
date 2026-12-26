//! Masks: adjustments that only reach part of the photo.
//!
//! Places are fractions of the photo as it was taken, before the lens, the
//! perspective, the crop and any extra turns are dealt with, so a mask stays on
//! whatever it was drawn on. Lengths are in halves of the photo's diagonal.

use serde::{Deserialize, Serialize};

use crate::Settings;
use crate::path::Path;

/// How many masks one photo can have.
pub const MOST_MASKS: usize = 32;
/// How many shapes one mask can be made of.
pub const MOST_PARTS: usize = 32;
/// How many colours one colour range can hold.
pub const MOST_SAMPLES: usize = 5;

/// How many clicks can tell what an object is.
pub const MOST_PICKS: usize = 32;

/// What a part does to the mask made by the parts before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Combine {
    #[default]
    Add,
    Subtract,
    /// Keeps only what both cover.
    Intersect,
}

/// One stroke of a brush.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stroke {
    /// The radius.
    pub size: f32,
    /// How much of the radius fades out, in percent.
    pub feather: f32,
    /// How much one stroke adds, in percent.
    pub flow: f32,
    /// The most that strokes on top of each other can add up to, in percent.
    pub density: f32,
    pub erase: bool,
    pub path: Path,
}

impl Default for Stroke {
    fn default() -> Self {
        Self {
            size: 0.08,
            feather: 60.0,
            flow: 100.0,
            density: 100.0,
            erase: false,
            path: Path::default(),
        }
    }
}

/// Part of a person.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Body {
    Face,
    Skin,
    Hair,
    Clothes,
    /// Glasses, hats, bags and the like.
    Extras,
}

impl Body {
    pub const ALL: [Self; 5] = [Self::Face, Self::Skin, Self::Hair, Self::Clothes, Self::Extras];

    pub fn label(self) -> &'static str {
        match self {
            Self::Face => "Face",
            Self::Skin => "Body skin",
            Self::Hair => "Hair",
            Self::Clothes => "Clothes",
            Self::Extras => "Accessories",
        }
    }
}

/// A click that tells what belongs to an object, or what does not.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pick {
    pub at: [f32; 2],
    #[serde(default = "yes")]
    pub inside: bool,
}

fn yes() -> bool {
    true
}

/// Something that a trained model has to find in the photo. Only this is kept with
/// the edit, so it is found again in every photo that the edit is used on.
#[derive(Clone, Debug, PartialEq)]
pub enum Find {
    Subject,
    Sky,
    /// These parts of all people. None stands for all of them.
    People(Vec<Body>),
    /// Whatever is at these places, and within the area if there is one.
    Object {
        area: Option<[f32; 4]>,
        picks: Vec<Pick>,
    },
    /// How far away everything is.
    Depth,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Shape {
    Brush {
        strokes: Vec<Stroke>,
    },
    /// Full up to `from`, and nothing beyond `to`.
    Linear {
        from: [f32; 2],
        to: [f32; 2],
    },
    /// An ellipse, turned clockwise by `angle` degrees.
    Radial {
        centre: [f32; 2],
        radius: [f32; 2],
        angle: f32,
        feather: f32,
    },
    /// Everything between two brightnesses from 0 to 100, fading out beyond.
    Luminance {
        range: [f32; 2],
        falloff: [f32; 2],
    },
    /// Everything that looks like the colours picked: Oklab lightness, and both
    /// colour axes relative to it.
    Colour {
        samples: Vec<[f32; 3]>,
        range: f32,
    },
    Subject,
    Sky,
    /// These parts of all people. None stands for all of them.
    People {
        #[serde(default)]
        parts: Vec<Body>,
    },
    /// Left, top, right and bottom of an area around it, clicks on it, or both.
    Object {
        #[serde(default)]
        area: Option<[f32; 4]>,
        #[serde(default)]
        picks: Vec<Pick>,
    },
    /// Everything between two distances, from 0 for the nearest thing in the photo
    /// to 100 for the farthest, fading out beyond.
    Depth {
        range: [f32; 2],
        falloff: [f32; 2],
    },
}

impl Shape {
    /// What has to be found in the photo before this can be drawn.
    pub fn find(&self) -> Option<Find> {
        Some(match self {
            Self::Subject => Find::Subject,
            Self::Sky => Find::Sky,
            Self::People { parts } => Find::People(parts.clone()),
            Self::Object { area, picks } => Find::Object { area: *area, picks: picks.clone() },
            Self::Depth { .. } => Find::Depth,
            _ => return None,
        })
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Brush { .. } => "Brush",
            Self::Linear { .. } => "Linear gradient",
            Self::Radial { .. } => "Radial gradient",
            Self::Luminance { .. } => "Light range",
            Self::Colour { .. } => "Colour range",
            Self::Subject => "Subject",
            Self::Sky => "Sky",
            Self::People { .. } => "People",
            Self::Object { .. } => "Object",
            Self::Depth { .. } => "Depth range",
        }
    }

    /// Whether it goes by what is in the photo rather than by place.
    pub fn is_range(&self) -> bool {
        matches!(self, Self::Luminance { .. } | Self::Colour { .. } | Self::Depth { .. })
    }

    /// The same shape with sensible values, or nothing if it has none.
    fn sanitised(mut self) -> Option<Self> {
        let place = |p: &mut [f32; 2]| {
            p.iter_mut().for_each(|v| *v = v.clamp(-4.0, 5.0));
            p.iter().all(|v| v.is_finite())
        };
        let percent = |v: &mut f32, usual: f32| {
            *v = if v.is_finite() { v.clamp(0.0, 100.0) } else { usual };
        };
        let good = match &mut self {
            Self::Brush { strokes } => {
                strokes.retain(|s| s.size.is_finite() && !s.path.is_empty());
                for s in strokes {
                    s.size = s.size.clamp(MOST_STROKE[0], MOST_STROKE[1]);
                    percent(&mut s.feather, 60.0);
                    percent(&mut s.flow, 100.0);
                    percent(&mut s.density, 100.0);
                }
                true
            }
            Self::Linear { from, to } => place(from) && place(to),
            Self::Radial { centre, radius, angle, feather } => {
                percent(feather, 50.0);
                radius.iter_mut().for_each(|r| *r = r.clamp(0.002, 8.0));
                *angle = angle.rem_euclid(360.0);
                place(centre) && radius.iter().all(|r| r.is_finite()) && angle.is_finite()
            }
            Self::Subject | Self::Sky => true,
            Self::People { parts } => {
                parts.sort_unstable();
                parts.dedup();
                // All of them is the same as none in particular.
                if parts.len() == Body::ALL.len() {
                    parts.clear();
                }
                true
            }
            Self::Object { area, picks } => {
                let inside = |v: f32| v.clamp(0.0, 1.0);
                picks.retain(|p| p.at.iter().all(|v| v.is_finite()));
                picks.truncate(MOST_PICKS);
                picks.iter_mut().for_each(|p| p.at = p.at.map(inside));
                *area = area.filter(|a| a.iter().all(|v| v.is_finite())).and_then(|a| {
                    let [left, top, right, bottom] = a.map(inside);
                    let area = [left.min(right), top.min(bottom), left.max(right), top.max(bottom)];
                    (area[2] - area[0] > 1e-3 && area[3] - area[1] > 1e-3).then_some(area)
                });
                area.is_some() || picks.iter().any(|p| p.inside)
            }
            Self::Luminance { range, falloff } | Self::Depth { range, falloff } => {
                percent(&mut range[0], 0.0);
                percent(&mut range[1], 100.0);
                range[1] = range[1].max(range[0]);
                falloff.iter_mut().for_each(|v| percent(v, 0.0));
                true
            }
            Self::Colour { samples, range } => {
                samples.retain(|s| s.iter().all(|v| v.is_finite()));
                samples.truncate(MOST_SAMPLES);
                percent(range, 50.0);
                true
            }
        };
        good.then_some(self)
    }
}

/// The smallest and largest radius of a brush.
pub const MOST_STROKE: [f32; 2] = [0.0005, 1.0];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    #[serde(default)]
    pub how: Combine,
    #[serde(default)]
    pub inverted: bool,
    pub shape: Shape,
}

impl From<Shape> for Part {
    fn from(shape: Shape) -> Self {
        Self { how: Combine::Add, inverted: false, shape }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mask {
    /// The same for copies of it on other photos, however either is changed
    /// afterwards. 0 if it was never given one.
    #[serde(skip_serializing_if = "crate::identity::is_none")]
    pub id: u64,
    pub name: String,
    pub on: bool,
    /// Covers everything that it otherwise would not.
    pub inverted: bool,
    /// How strongly the adjustments apply, in percent.
    pub amount: f32,
    pub parts: Vec<Part>,
    pub adjust: Local,
}

impl Default for Mask {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            on: true,
            inverted: false,
            amount: 100.0,
            parts: Vec::new(),
            adjust: Local::default(),
        }
    }
}

impl Mask {
    /// Whether it makes any difference to the picture.
    pub fn matters(&self) -> bool {
        self.on && self.amount > 0.0 && !self.parts.is_empty() && self.adjust != Local::default()
    }

    pub(crate) fn sanitised(mut self) -> Self {
        self.amount = if self.amount.is_finite() { self.amount.clamp(0.0, 200.0) } else { 100.0 };
        self.parts.truncate(MOST_PARTS);
        self.parts = std::mem::take(&mut self.parts)
            .into_iter()
            .filter_map(|p| Some(Part { shape: p.shape.sanitised()?, ..p }))
            .collect();
        for slider in LocalSlider::ALL {
            let value = slider.get(&self.adjust);
            slider.set(&mut self.adjust, if value.is_finite() { value } else { 0.0 });
        }
        self
    }
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

macro_rules! local {
    ($($name:ident $field:ident $label:literal $low:literal $high:literal;)+) => {
        /// The adjustments of one mask, on top of those of the whole photo.
        #[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
        #[serde(default)]
        pub struct Local {
            $(#[serde(skip_serializing_if = "is_zero")] pub $field: f32,)+
        }

        /// The sliders of a mask, in the order they appear.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum LocalSlider { $($name),+ }

        impl LocalSlider {
            pub const ALL: &'static [Self] = &[$(Self::$name),+];

            pub fn label(self) -> &'static str {
                match self { $(Self::$name => $label),+ }
            }

            pub fn range(self) -> (f32, f32) {
                match self { $(Self::$name => ($low, $high)),+ }
            }

            pub fn get(self, local: &Local) -> f32 {
                match self { $(Self::$name => local.$field),+ }
            }

            fn field(self, local: &mut Local) -> &mut f32 {
                match self { $(Self::$name => &mut local.$field),+ }
            }
        }
    };
}

local! {
    Temperature temperature "Temperature" -100.0 100.0;
    Tint tint "Tint" -100.0 100.0;
    Exposure exposure "Exposure" -4.0 4.0;
    Contrast contrast "Contrast" -100.0 100.0;
    Highlights highlights "Highlights" -100.0 100.0;
    Shadows shadows "Shadows" -100.0 100.0;
    Whites whites "Whites" -100.0 100.0;
    Blacks blacks "Blacks" -100.0 100.0;
    Texture texture "Texture" -100.0 100.0;
    Clarity clarity "Clarity" -100.0 100.0;
    Dehaze dehaze "Dehaze" -100.0 100.0;
    Hue hue "Hue" -180.0 180.0;
    Saturation saturation "Saturation" -100.0 100.0;
    ColourHue colour_hue "Colour hue" 0.0 360.0;
    ColourStrength colour_strength "Colour strength" 0.0 100.0;
    Sharpness sharpness "Sharpness" -100.0 100.0;
    Noise noise "Noise" -100.0 100.0;
}

impl LocalSlider {
    /// Its place in [`LocalSlider::ALL`].
    pub const fn index(self) -> usize {
        self as usize
    }

    fn decimals(self) -> usize {
        if self == Self::Exposure { 2 } else { 0 }
    }

    /// How far one press of an arrow key goes.
    pub fn step(self) -> f32 {
        if self == Self::Exposure { 0.1 } else { 1.0 }
    }

    /// Stores a value, kept in range and rounded to what the slider shows.
    pub fn set(self, local: &mut Local, value: f32) {
        let (low, high) = self.range();
        let scale = 10f32.powi(self.decimals() as i32);
        *self.field(local) = ((value * scale).round() / scale).clamp(low, high) + 0.0;
    }

    pub fn text(self, value: f32) -> String {
        let places = self.decimals();
        match (value == 0.0, self.range().0 < 0.0) {
            (true, _) => "0".into(),
            (_, true) => format!("{value:+.places$}"),
            _ => format!("{value:.places$}"),
        }
    }
}

impl Settings {
    /// Everything that has to be found in the photo for its masks, each thing once.
    pub fn finds(&self) -> Vec<Find> {
        let mut finds: Vec<Find> = Vec::new();
        for find in self.masks.iter().flat_map(|m| &m.parts).filter_map(|p| p.shape.find()) {
            if !finds.contains(&find) {
                finds.push(find);
            }
        }
        if self.blur_amount > 0.0 && !finds.contains(&Find::Depth) {
            finds.push(Find::Depth);
        }
        finds
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_has_to_be_found_is_kept_as_a_description() {
        let shapes = [
            Shape::Subject,
            Shape::Sky,
            Shape::People { parts: vec![Body::Face, Body::Hair] },
            Shape::Object {
                area: Some([0.1, 0.2, 0.5, 0.6]),
                picks: vec![Pick { at: [0.3, 0.4], inside: false }],
            },
            Shape::Depth { range: [0.0, 40.0], falloff: [0.0, 20.0] },
        ];
        for shape in shapes {
            let text = serde_json::to_string(&shape).unwrap();
            assert_eq!(serde_json::from_str::<Shape>(&text).unwrap(), shape, "{text}");
            assert_eq!(shape.clone().sanitised(), Some(shape));
        }
        let short: Shape = serde_json::from_str(r#"{"kind": "people"}"#).unwrap();
        assert_eq!(short, Shape::People { parts: Vec::new() });
    }

    #[test]
    fn odd_descriptions_are_put_right() {
        let everyone = Shape::People { parts: [Body::ALL, Body::ALL].concat() };
        assert_eq!(everyone.sanitised(), Some(Shape::People { parts: Vec::new() }));
        let object = |area, picks| Shape::Object { area, picks }.sanitised();
        // Nothing says what the object is.
        let outside = Pick { at: [0.5, 0.5], inside: false };
        assert_eq!(object(None, vec![outside]), None);
        assert_eq!(object(Some([0.3, 0.3, 0.3, 0.8]), Vec::new()), None);
        let Some(Shape::Object { area, .. }) = object(Some([0.9, 2.0, 0.1, 0.5]), Vec::new())
        else {
            panic!()
        };
        assert_eq!(area, Some([0.1, 0.5, 0.9, 1.0]));
    }

    #[test]
    fn the_same_thing_is_only_looked_for_once() {
        let near = Shape::Depth { range: [0.0, 40.0], falloff: [0.0; 2] };
        let far = Shape::Depth { range: [60.0, 100.0], falloff: [0.0; 2] };
        let mask = |shapes: Vec<Shape>| Mask {
            parts: shapes.into_iter().map(Part::from).collect(),
            ..Mask::default()
        };
        let line = Shape::Linear { from: [0.0; 2], to: [1.0; 2] };
        let masks = vec![mask(vec![near, line, Shape::Sky]), mask(vec![far, Shape::Subject])];
        let settings = Settings { masks, ..Settings::default() };
        assert_eq!(settings.finds(), [Find::Depth, Find::Sky, Find::Subject]);
    }
}
