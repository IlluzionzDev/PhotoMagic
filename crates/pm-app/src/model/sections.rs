//! What the panel on the right is made of.

use std::collections::BTreeSet;

use pm_edit::{Group, Settings, Slider};
use serde::{Deserialize, Serialize};

use super::rows::{Channel, Row, WHEELS};
use super::{Model, Tool};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Section {
    Profile,
    WhiteBalance,
    Light,
    Presence,
    Curve,
    Mixer,
    PointColour,
    Grading,
    Detail,
    Lens,
    Transform,
    Blur,
    Effects,
    Calibration,
}

use Section as S;
use Slider as L;

impl Section {
    pub const ALL: [Self; 14] = [
        S::Profile,
        S::WhiteBalance,
        S::Light,
        S::Presence,
        S::Curve,
        S::Mixer,
        S::PointColour,
        S::Grading,
        S::Detail,
        S::Lens,
        S::Transform,
        S::Blur,
        S::Effects,
        S::Calibration,
    ];

    /// Open until the user decides otherwise.
    pub fn usual() -> BTreeSet<Self> {
        [S::Profile, S::WhiteBalance, S::Light, S::Presence].into()
    }

    fn groups(self) -> &'static [Group] {
        match self {
            S::Profile => &[Group::Profile],
            S::WhiteBalance => &[Group::WhiteBalance],
            S::Light => &[Group::Light],
            S::Presence => &[Group::Presence],
            S::Curve => &[Group::Curve],
            S::Mixer => &[Group::Mixer],
            S::PointColour => &[Group::PointColour],
            S::Grading => &[Group::Grading],
            S::Detail => &[Group::Sharpening, Group::Noise, Group::Denoise],
            S::Lens => &[Group::Lens],
            S::Transform => &[Group::Transform],
            S::Blur => &[Group::Blur],
            S::Effects => &[Group::Vignette, Group::Grain],
            S::Calibration => &[Group::Calibration],
        }
    }

    /// Whether any setting in it is among some changed ones.
    pub fn touches(self, changed: &serde_json::Map<String, serde_json::Value>) -> bool {
        self.groups().iter().flat_map(|g| g.keys()).any(|key| changed.contains_key(*key))
    }
}

const HUES: [L; 8] = [
    L::HueRed,
    L::HueOrange,
    L::HueYellow,
    L::HueGreen,
    L::HueAqua,
    L::HueBlue,
    L::HuePurple,
    L::HueMagenta,
];

/// The same eight colours, a number of settings further on.
fn eight(first: L) -> Vec<L> {
    HUES.iter().filter_map(|h| L::at(h.index() - L::HueRed.index() + first.index())).collect()
}

/// What a section shows at the moment.
pub struct Contents {
    pub title: &'static str,
    pub tabs: &'static [&'static str],
    pub tab: usize,
    pub rows: Vec<Row>,
}

impl Model {
    fn tab(&self, section: Section) -> usize {
        match section {
            S::Curve => Channel::ALL.iter().position(|c| *c == self.channel).unwrap_or_default(),
            S::Grading => self.wheel,
            _ => self.tabs.get(&section).copied().unwrap_or_default(),
        }
    }

    pub fn set_tab(&mut self, section: usize, tab: usize) {
        let Some(section) = Section::ALL.get(section) else { return };
        self.finish_drag();
        match section {
            S::Curve => self.channel = Channel::ALL.get(tab).copied().unwrap_or_default(),
            S::Grading => self.wheel = tab.min(WHEELS.len() - 1),
            _ => {
                self.tabs.insert(*section, tab);
            }
        }
    }

    pub fn toggle_section(&mut self, section: usize) {
        if let Some(section) = Section::ALL.get(section)
            && !self.open_sections.remove(section)
        {
            self.open_sections.insert(*section);
        }
    }

    /// Puts everything in a section back to how the photo started.
    pub fn reset_section(&mut self, section: usize) {
        let Some(section) = Section::ALL.get(section) else { return };
        let title = self.contents(*section).title;
        let start = pm_edit::Patch::copy(&self.start(), section.groups());
        self.edit(title, "reset", |s| *s = start.apply(s, 1.0));
    }

    /// `monochrome` also covers photos that are grey because of their profile.
    pub fn contents(&self, section: Section) -> Contents {
        let settings = self.settings();
        let tab = self.tab(section);
        let plain = |title, rows: &[L]| Contents {
            title,
            tabs: &[],
            tab: 0,
            rows: rows.iter().copied().map(Row::Slider).collect(),
        };
        let tabbed = |title, tabs: &'static [&'static str], rows: &[&[L]]| {
            let tab = tab.min(tabs.len() - 1);
            Contents { tabs, tab, ..plain(title, rows.get(tab).copied().unwrap_or_default()) }
        };
        match section {
            S::Profile => Contents {
                rows: settings.profile.iter().map(|_| Row::ProfileAmount).collect(),
                ..plain("Profile", &[])
            },
            S::WhiteBalance => plain("White balance", &[L::Temperature, L::Tint]),
            S::Light => plain(
                "Light",
                &[
                    L::Exposure,
                    L::Contrast,
                    L::Highlights,
                    L::Shadows,
                    L::Whites,
                    L::Blacks,
                    L::Hdr,
                ],
            ),
            S::Presence => {
                plain("Presence", &[L::Texture, L::Clarity, L::Dehaze, L::Vibrance, L::Saturation])
            }
            S::Curve => {
                let regions = [L::CurveHighlights, L::CurveLights, L::CurveDarks, L::CurveShadows];
                tabbed(
                    "Curve",
                    &["All", "Red", "Green", "Blue", "Regions"],
                    &[&[], &[], &[], &[], &regions],
                )
            }
            S::Mixer if self.is_grey => plain("Black and white mix", &eight(L::GreyRed)),
            S::Mixer => tabbed(
                "Colour mixer",
                &["Hue", "Saturation", "Luminance"],
                &[&HUES, &eight(L::SaturationRed), &eight(L::LuminanceRed)],
            ),
            S::PointColour => {
                let rows =
                    [Row::PointHue, Row::PointSaturation, Row::PointLuminance, Row::PointRange];
                let any = self.point < settings.point_colours.len();
                Contents {
                    rows: if any { rows.to_vec() } else { Vec::new() },
                    ..plain("Point colour", &[])
                }
            }
            S::Grading => {
                let mut contents = tabbed(
                    "Colour grading",
                    &["Shadows", "Midtones", "Highlights", "All"],
                    &[&WHEELS[0], &WHEELS[1], &WHEELS[2], &WHEELS[3]],
                );
                contents.rows.extend([L::GradeBlending, L::GradeBalance].map(Row::Slider));
                contents
            }
            S::Detail => {
                let mut contents = tabbed(
                    "Detail",
                    &["Sharpening", "Noise"],
                    &[
                        &[L::SharpenAmount, L::SharpenRadius, L::SharpenDetail, L::SharpenMasking],
                        &[
                            L::Denoise,
                            L::NoiseLuminance,
                            L::NoiseDetail,
                            L::NoiseContrast,
                            L::NoiseColour,
                            L::NoiseColourDetail,
                            L::NoiseColourSmoothness,
                        ],
                    ],
                );
                if !self.is_raw {
                    contents.rows.retain(|r| *r != Row::Slider(L::Denoise));
                }
                contents
            }
            S::Lens => tabbed(
                "Lens",
                &["Profile", "Fringes", "Manual"],
                &[
                    &[L::LensDistortion, L::LensVignetting],
                    &[
                        L::DefringePurple,
                        L::DefringePurpleLow,
                        L::DefringePurpleHigh,
                        L::DefringeGreen,
                        L::DefringeGreenLow,
                        L::DefringeGreenHigh,
                    ],
                    &[L::Distortion, L::Vignetting, L::VignettingMidpoint],
                ],
            ),
            S::Transform => plain(
                "Transform",
                &[
                    L::PerspectiveVertical,
                    L::PerspectiveHorizontal,
                    L::PerspectiveRotate,
                    L::PerspectiveAspect,
                    L::PerspectiveScale,
                    L::PerspectiveX,
                    L::PerspectiveY,
                ],
            ),
            S::Blur => {
                let rows = [L::BlurAmount, L::BlurFocus, L::BlurRange, L::BlurHighlights];
                plain("Lens blur", &rows)
            }
            S::Effects => tabbed(
                "Effects",
                &["Vignette", "Grain"],
                &[
                    &[
                        L::VignetteAmount,
                        L::VignetteMidpoint,
                        L::VignetteRoundness,
                        L::VignetteFeather,
                        L::VignetteHighlights,
                    ],
                    &[L::GrainAmount, L::GrainSize, L::GrainRoughness],
                ],
            ),
            S::Calibration => plain(
                "Calibration",
                &[
                    L::CalibrateShadows,
                    L::CalibrateRedHue,
                    L::CalibrateRedSaturation,
                    L::CalibrateGreenHue,
                    L::CalibrateGreenSaturation,
                    L::CalibrateBlueHue,
                    L::CalibrateBlueSaturation,
                ],
            ),
        }
    }

    /// Every slider in an open section, from top to bottom.
    pub fn rows_on_show(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        match self.tool {
            Tool::Crop(_) => rows.push(Row::Angle),
            // These take the place of the sections.
            Tool::Mask(_) => return self.mask_rows().concat(),
            Tool::Heal(_) => return self.heal_rows(),
            _ => {}
        }
        let open = Section::ALL.into_iter().filter(|s| self.open_sections.contains(s));
        rows.extend(open.flat_map(|s| self.contents(s).rows));
        rows
    }

    /// Opens whatever section and tab a row is in.
    pub(super) fn show_row(&mut self, row: Row) {
        if self.is_retouching() {
            self.finish_drag();
            self.tool = Tool::None;
            self.dirty = true;
        }
        for (i, section) in Section::ALL.into_iter().enumerate() {
            let before = self.tab(section);
            for tab in 0..self.contents(section).tabs.len().max(1) {
                self.set_tab(i, tab);
                if self.contents(section).rows.contains(&row) {
                    self.open_sections.insert(section);
                    return;
                }
            }
            self.set_tab(i, before);
        }
    }

    /// Settings that differ from how the photo started, by name.
    pub fn changed_settings(&self, now: &Settings) -> serde_json::Map<String, serde_json::Value> {
        now.changes_from(&self.start())
    }
}
