use pm_edit::{Patch, Settings};
use serde::{Deserialize, Serialize};

/// Settings for one sensitivity. Between two of these, values are blended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IsoStep {
    pub iso: u32,
    pub settings: Patch,
}

/// A named partial edit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    pub settings: Patch,
    /// Laid over `settings`, lowest ISO first. Usually empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_iso: Vec<IsoStep>,
}

impl Preset {
    pub fn new(name: impl Into<String>, settings: Patch) -> Self {
        Self { name: name.into(), settings, by_iso: Vec::new() }
    }

    /// The preset applied to a photo. `amount` is 1 for as designed, and can go
    /// up to 2. `iso` only matters to presets that adapt to it. Masks join those
    /// that the photo has.
    pub fn apply(&self, base: &Settings, amount: f32, iso: Option<u32>) -> Settings {
        self.laid_over(base, amount, iso).keeping_lists_of(base)
    }

    fn laid_over(&self, base: &Settings, amount: f32, iso: Option<u32>) -> Settings {
        if self.by_iso.is_empty() {
            return self.settings.apply(base, amount);
        }
        let full = self.settings.apply(base, 1.0);
        let iso = iso.unwrap_or(self.by_iso[0].iso).max(1);
        let next = self.by_iso.partition_point(|step| step.iso < iso);
        let adapted = match (next.checked_sub(1).map(|i| &self.by_iso[i]), self.by_iso.get(next)) {
            (Some(low), Some(high)) => {
                // Sensitivity doubles from stop to stop, so blend by stops.
                let stops = |iso: u32| (iso.max(1) as f32).log2();
                let along = (stops(iso) - stops(low.iso)) / (stops(high.iso) - stops(low.iso));
                high.settings.apply(&low.settings.apply(&full, 1.0), along)
            }
            (Some(only), None) | (None, Some(only)) => only.settings.apply(&full, 1.0),
            (None, None) => full,
        };
        if amount == 1.0 {
            return adapted;
        }
        Patch(adapted.changes_from(base)).apply(base, amount)
    }

    /// One preset from several photos of different sensitivity: what they have
    /// in common, and what depends on the ISO.
    pub fn adaptive(name: &str, mut photos: Vec<(u32, Patch)>) -> Option<Self> {
        photos.sort_by_key(|p| p.0);
        photos.dedup_by_key(|p| p.0);
        let (_, first) = photos.first()?.clone();
        let varies = |key: &str| photos.iter().any(|(_, p)| p.0.get(key) != first.0.get(key));
        let mut settings = first.clone();
        settings.0.retain(|key, _| !varies(key));
        let steps = photos.iter().map(|(iso, patch)| {
            let mut patch = patch.clone();
            patch.0.retain(|key, _| varies(key));
            IsoStep { iso: *iso, settings: patch }
        });
        let by_iso: Vec<_> = steps.collect();
        let by_iso = if by_iso.iter().all(|s| s.settings.is_empty()) { vec![] } else { by_iso };
        Some(Self { name: name.into(), settings, by_iso })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_edit::Group;

    #[test]
    fn values_follow_the_iso() {
        let photo = |iso, noise| {
            let settings =
                Settings { noise_luminance: noise, contrast: 10.0, ..Default::default() };
            (iso, Patch::copy(&settings, &[Group::Noise, Group::Light]))
        };
        let preset =
            Preset::adaptive("Clean", vec![photo(1600, 40.0), photo(100, 0.0), photo(6400, 60.0)])
                .unwrap();
        assert!(preset.settings.0.contains_key("contrast") && preset.by_iso.len() == 3);
        let at = |iso| preset.apply(&Settings::default(), 1.0, Some(iso)).noise_luminance;
        assert_eq!((at(50), at(100), at(400), at(1600)), (0.0, 0.0, 20.0, 40.0));
        assert_eq!((at(3200), at(25600)), (50.0, 60.0));
        let half = preset.apply(&Settings::default(), 0.5, Some(1600));
        assert_eq!((half.noise_luminance, half.contrast), (20.0, 5.0));

        // Alike photos make an ordinary preset.
        let plain = Preset::adaptive("Plain", vec![photo(100, 5.0), photo(800, 5.0)]).unwrap();
        assert!(plain.by_iso.is_empty() && plain.settings.0.contains_key("noise_luminance"));
    }
}
