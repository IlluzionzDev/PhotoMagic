//! Everything there is to choose about an export.

use std::path::PathBuf;

use pm_engine::DisplaySpace;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    #[default]
    Jpeg,
    Png,
    Tiff,
    Avif,
    JpegXl,
    Heic,
    /// The RAW data in Adobe's open format, with the edit next to it.
    Dng,
    /// A copy of the file, with the edit next to it.
    Original,
}

impl Format {
    /// Those that this computer can write.
    pub fn available() -> impl Iterator<Item = Self> {
        use Format::*;
        [Jpeg, Tiff, Png, Avif, JpegXl, Heic, Dng, Original]
            .into_iter()
            .filter(|f| *f != Heic || cfg!(target_os = "macos"))
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
            Self::Tiff => "TIFF",
            Self::Avif => "AVIF",
            Self::JpegXl => "JPEG XL (lossless)",
            Self::Heic => "HEIC",
            Self::Dng => "DNG",
            Self::Original => "Original file",
        }
    }

    /// `None` keeps what the file had.
    pub fn extension(self) -> Option<&'static str> {
        Some(match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Tiff => "tif",
            Self::Avif => "avif",
            Self::JpegXl => "jxl",
            Self::Heic => "heic",
            Self::Dng => "dng",
            Self::Original => return None,
        })
    }

    /// Whether the edited photo is drawn, rather than its data being copied.
    pub fn is_drawn(self) -> bool {
        !matches!(self, Self::Dng | Self::Original)
    }

    pub fn has_quality(self) -> bool {
        matches!(self, Self::Jpeg | Self::Avif | Self::Heic)
    }

    /// Whether there is a choice between 8 and 16 bits.
    pub fn has_depth(self) -> bool {
        matches!(self, Self::Png | Self::Tiff | Self::JpegXl)
    }

    /// Whether it can hold brighter highlights for screens that show them.
    pub fn has_hdr(self) -> bool {
        matches!(self, Self::Jpeg | Self::Avif)
    }

    /// Formats that name their colours rather than carrying a full profile.
    pub(crate) fn names_colours(self) -> bool {
        matches!(self, Self::Avif | Self::JpegXl)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColourSpace {
    /// Looks right everywhere.
    #[default]
    Srgb,
    /// Keeps more vivid colours, for screens and apps that support it.
    DisplayP3,
    AdobeRgb,
    ProPhoto,
    Rec2020,
    /// An ICC profile, such as one for a printer and paper.
    Profile(PathBuf),
}

impl ColourSpace {
    pub const NAMED: [(Self, &str); 5] = [
        (Self::Srgb, "sRGB"),
        (Self::DisplayP3, "Display P3"),
        (Self::AdobeRgb, "Adobe RGB"),
        (Self::ProPhoto, "ProPhoto RGB"),
        (Self::Rec2020, "Rec. 2020"),
    ];

    /// What the engine draws it in. The rest are converted from Display P3.
    pub(crate) fn drawn_in(&self) -> DisplaySpace {
        if *self == Self::Srgb { DisplaySpace::Srgb } else { DisplaySpace::DisplayP3 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Size {
    #[default]
    Full,
    LongEdge(u32),
    ShortEdge(u32),
    /// The longer and shorter side of a frame that it has to fit in.
    Within(u32, u32),
    Megapixels(f32),
    Percent(f32),
}

/// The most a photo can be enlarged, on each side.
const LARGEST: f64 = 4.0;

impl Size {
    /// The size of the new file for a photo of this size.
    pub fn of(self, (width, height): (u32, u32), enlarge: bool) -> (u32, u32) {
        let (w, h) = (f64::from(width), f64::from(height));
        let scale = match self {
            Self::Full => 1.0,
            Self::LongEdge(edge) => f64::from(edge) / w.max(h),
            Self::ShortEdge(edge) => f64::from(edge) / w.min(h),
            Self::Within(a, b) => {
                let (long, short) = (f64::from(a.max(b)), f64::from(a.min(b)));
                (long / w.max(h)).min(short / w.min(h))
            }
            Self::Megapixels(size) => (f64::from(size) * 1e6 / (w * h)).sqrt(),
            Self::Percent(percent) => f64::from(percent) / 100.0,
        };
        let scale = scale.min(if enlarge { LARGEST } else { 1.0 });
        if !scale.is_finite() || scale <= 0.0 || scale == 1.0 {
            return (width, height);
        }
        let side = |v: f64| ((v * scale).round() as u32).max(1);
        (side(w), side(h))
    }
}

/// What the picture will be looked at on. Paper soaks up ink and blurs a little.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Medium {
    #[default]
    Screen,
    Matte,
    Glossy,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Strength {
    Low,
    #[default]
    Standard,
    High,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sharpen {
    pub medium: Medium,
    pub strength: Strength,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Metadata {
    #[default]
    All,
    CopyrightOnly,
    Nothing,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MarkKind {
    Text(String),
    /// A picture, best with a see-through background.
    Image(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Watermark {
    pub kind: MarkKind,
    /// From left to right, then top to bottom: 0 is the top left, 8 the bottom right.
    pub position: u8,
    /// Its width as a share of the photo's short side, in percent.
    pub size: f32,
    /// In percent.
    pub opacity: f32,
    /// Distance from the edges, in percent of the short side.
    pub inset: f32,
    /// Dark text instead of light.
    pub dark: bool,
}

impl Default for Watermark {
    fn default() -> Self {
        Self {
            kind: MarkKind::Text(String::new()),
            position: 8,
            size: 30.0,
            opacity: 70.0,
            inset: 3.0,
            dark: false,
        }
    }
}

/// What to do about a file that is there already.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Existing {
    Ask,
    #[default]
    Rename,
    Overwrite,
    Skip,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Afterwards {
    #[default]
    Nothing,
    Show,
    OpenIn(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportOptions {
    /// `None` until the user has chosen one.
    pub folder: Option<PathBuf>,
    /// A folder inside it, if not empty.
    pub subfolder: String,
    pub format: Format,
    /// 16 bits for each colour instead of 8, where the format has the choice.
    pub deep: bool,
    /// From 1 to 100.
    pub quality: u8,
    /// Lowers the quality as far as needed.
    pub most_kilobytes: Option<u32>,
    pub size: Size,
    pub enlarge: bool,
    /// Pixels per inch. It only matters for printing.
    pub resolution: u32,
    pub space: ColourSpace,
    /// Moves all colours a little to make room, where the profile knows how.
    /// Otherwise only those that do not fit are changed.
    pub perceptual: bool,
    /// Brighter highlights on screens that can show them.
    pub hdr: bool,
    pub sharpen: Option<Sharpen>,
    pub details: Metadata,
    pub without_place: bool,
    pub without_people: bool,
    /// A pattern such as `{date}-{number}`.
    pub naming: String,
    /// Where numbering starts.
    pub first: usize,
    pub watermark: Option<Watermark>,
    pub existing: Existing,
    pub afterwards: Afterwards,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            folder: None,
            subfolder: String::new(),
            format: Format::Jpeg,
            deep: true,
            quality: 90,
            most_kilobytes: None,
            size: Size::Full,
            enlarge: false,
            resolution: 300,
            space: ColourSpace::Srgb,
            perceptual: false,
            hdr: false,
            sharpen: None,
            details: Metadata::All,
            without_place: true,
            without_people: false,
            naming: "{name}".into(),
            first: 1,
            watermark: None,
            existing: Existing::Rename,
            afterwards: Afterwards::Nothing,
        }
    }
}

impl ExportOptions {
    /// Where files go, once a folder has been chosen.
    pub fn target(&self) -> Option<PathBuf> {
        let folder = self.folder.clone()?;
        // Never out of the chosen folder.
        let inside = self.subfolder.split(['/', '\\']).map(str::trim);
        Some(
            folder
                .join(inside.filter(|p| !p.is_empty() && !p.starts_with('.')).collect::<PathBuf>()),
        )
    }

    /// The colours the file ends up with.
    pub(crate) fn colours(&self) -> ColourSpace {
        match &self.space {
            // These formats have no name for the others. Nothing is lost, as
            // photos are drawn in Display P3.
            ColourSpace::AdobeRgb | ColourSpace::ProPhoto | ColourSpace::Profile(_)
                if self.format.names_colours() =>
            {
                ColourSpace::DisplayP3
            }
            space => space.clone(),
        }
    }

    pub(crate) fn is_deep(&self) -> bool {
        self.format.has_depth() && self.deep
    }
}

/// Export settings under a name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExportPreset {
    pub name: String,
    pub options: ExportOptions,
}

/// What there is to choose from before anyone has saved any.
pub fn first_presets() -> Vec<ExportPreset> {
    let preset = |name: &str, options| ExportPreset { name: name.into(), options };
    let screen = Some(Sharpen::default());
    vec![
        preset("Full-size JPEG", ExportOptions { quality: 92, ..Default::default() }),
        preset(
            "Web, 2048 pixels",
            ExportOptions {
                size: Size::LongEdge(2048),
                quality: 85,
                sharpen: screen,
                resolution: 72,
                ..Default::default()
            },
        ),
        preset(
            "Email, under 2 MB",
            ExportOptions {
                size: Size::LongEdge(1600),
                quality: 85,
                most_kilobytes: Some(2000),
                sharpen: screen,
                resolution: 72,
                ..Default::default()
            },
        ),
        preset(
            "Print, sharpened for paper",
            ExportOptions {
                quality: 96,
                sharpen: Some(Sharpen { medium: Medium::Matte, ..Sharpen::default() }),
                resolution: 300,
                ..Default::default()
            },
        ),
        preset(
            "TIFF for editing",
            ExportOptions {
                format: Format::Tiff,
                space: ColourSpace::DisplayP3,
                ..Default::default()
            },
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_keep_the_shape_and_do_not_enlarge() {
        let photo = (6000, 4000);
        for (size, expected) in [
            (Size::Full, (6000, 4000)),
            (Size::LongEdge(3000), (3000, 2000)),
            (Size::ShortEdge(1000), (1500, 1000)),
            (Size::Within(1920, 1080), (1620, 1080)),
            (Size::Megapixels(6.0), (3000, 2000)),
            (Size::Percent(25.0), (1500, 1000)),
            (Size::LongEdge(9000), (6000, 4000)),
            (Size::LongEdge(0), (6000, 4000)),
        ] {
            assert_eq!(size.of(photo, false), expected, "{size:?}");
        }
        assert_eq!(Size::LongEdge(9000).of(photo, true), (9000, 6000));
        // A portrait fits in the same frame, turned.
        assert_eq!(Size::Within(1920, 1080).of((4000, 6000), false), (1080, 1620));
    }

    #[test]
    fn a_subfolder_cannot_lead_out_of_the_folder() {
        let folder = Some(PathBuf::from("/a"));
        let target = |subfolder: &str| {
            let options = ExportOptions {
                folder: folder.clone(),
                subfolder: subfolder.into(),
                ..Default::default()
            };
            options.target().unwrap()
        };
        assert_eq!(target("web"), PathBuf::from("/a/web"));
        assert_eq!(target("../../etc/ b"), PathBuf::from("/a/etc/b"));
        assert_eq!(target(""), PathBuf::from("/a"));
    }

    #[test]
    fn options_from_before_still_open() {
        // As the first versions saved them.
        let text =
            r#"{"folder":"/x","quality":80,"long_edge":2048,"space":"DisplayP3","metadata":true}"#;
        let options: ExportOptions = serde_json::from_str(text).unwrap();
        assert_eq!((options.quality, &options.space), (80, &ColourSpace::DisplayP3));
        let again = serde_json::to_string(&options).unwrap();
        assert_eq!(serde_json::from_str::<ExportOptions>(&again).unwrap(), options);
    }
}
