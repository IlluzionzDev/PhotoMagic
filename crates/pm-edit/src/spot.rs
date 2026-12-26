//! Healing, cloning and red eyes. Places and lengths are as in [`crate::Mask`].

use serde::{Deserialize, Serialize};

use crate::path::Path;

/// How many spots one photo can have.
pub const MOST_SPOTS: usize = 500;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpotKind {
    /// Takes texture from the source, and light and colour from around the spot.
    #[default]
    Heal,
    /// An exact copy of the source.
    Clone,
    /// Turns a red pupil dark grey.
    RedEye,
    /// Fills the place as if nothing had been there. A trained model has to work
    /// that out for each photo.
    Remove,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spot {
    /// As in [`crate::Mask`].
    #[serde(skip_serializing_if = "crate::identity::is_none")]
    pub id: u64,
    pub kind: SpotKind,
    /// A single place for a round spot, or a line.
    pub path: Path,
    /// The radius.
    pub size: f32,
    /// How much of the radius fades out, in percent.
    pub feather: f32,
    /// Percent.
    pub opacity: f32,
    /// From the spot to its source.
    pub offset: [f32; 2],
    /// How dark a red eye becomes, in percent.
    pub darken: f32,
}

impl Default for Spot {
    fn default() -> Self {
        Self {
            id: 0,
            kind: SpotKind::Heal,
            path: Path::default(),
            size: 0.012,
            feather: 30.0,
            opacity: 100.0,
            offset: [0.05, 0.0],
            darken: 50.0,
        }
    }
}

/// The smallest and largest radius of a spot.
pub const SPOT_SIZES: [f32; 2] = [0.0007, 0.25];

impl Spot {
    pub fn has_source(&self) -> bool {
        matches!(self.kind, SpotKind::Heal | SpotKind::Clone)
    }

    pub(crate) fn sanitised(mut self) -> Option<Self> {
        let numbers = [self.size, self.feather, self.opacity, self.darken];
        let good = numbers.iter().chain(&self.offset).all(|v| v.is_finite());
        if !good || self.path.is_empty() {
            return None;
        }
        self.size = self.size.clamp(SPOT_SIZES[0], SPOT_SIZES[1]);
        for percent in [&mut self.feather, &mut self.opacity, &mut self.darken] {
            *percent = percent.clamp(0.0, 100.0);
        }
        self.offset = self.offset.map(|v| v.clamp(-1.0, 1.0));
        Some(self)
    }
}
