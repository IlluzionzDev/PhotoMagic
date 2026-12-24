use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use fast_image_resize as resize;
use fast_image_resize::PixelType;
use fast_image_resize::images::Image;
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder};
use moxcms::ColorProfile;
use pm_edit::Settings;
use pm_engine::{DisplaySpace, Still, StillRenderer};
use pm_raw::{PhotoFile, PhotoInfo, RawPhoto};
use serde::{Deserialize, Serialize};

use crate::exif;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColourSpace {
    /// Looks right everywhere.
    #[default]
    Srgb,
    /// Keeps more vivid colours, for screens and apps that support it.
    DisplayP3,
}

impl From<ColourSpace> for DisplaySpace {
    fn from(space: ColourSpace) -> Self {
        match space {
            ColourSpace::Srgb => Self::Srgb,
            ColourSpace::DisplayP3 => Self::DisplayP3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportOptions {
    /// `None` until the user has chosen one.
    pub folder: Option<PathBuf>,
    /// From 1 to 100.
    pub quality: u8,
    /// Longest side in pixels, or full size. Photos are never enlarged.
    pub long_edge: Option<u32>,
    pub space: ColourSpace,
    /// Include camera, lens and exposure details.
    pub metadata: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            folder: None,
            quality: 90,
            long_edge: None,
            space: ColourSpace::Srgb,
            metadata: true,
        }
    }
}

/// Exports one photo and returns the new file's path. Existing files are never
/// replaced.
pub fn export(
    renderer: &StillRenderer,
    source: &Path,
    settings: &Settings,
    options: &ExportOptions,
) -> Result<PathBuf> {
    export_raw(renderer, PhotoFile::open(source)?.decode()?, source, settings, options)
}

/// The same for a photo that has been read already. The new file is named after
/// `source`.
pub fn export_raw(
    renderer: &StillRenderer,
    raw: RawPhoto,
    source: &Path,
    settings: &Settings,
    options: &ExportOptions,
) -> Result<PathBuf> {
    let folder = options.folder.as_deref().context("no export folder has been chosen")?;
    let mut photo = renderer.develop.load(&raw);
    renderer.develop.add_detail(&mut photo, None);
    let still = renderer.render(&photo, settings, options.space.into())?;
    drop(photo);
    let info = raw.info.clone();
    drop(raw);
    let jpeg = encode(still, &info, options)?;
    std::fs::create_dir_all(folder)
        .with_context(|| format!("cannot create {}", folder.display()))?;
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    // Written under another name first, so a partial file never looks finished.
    let temporary = folder.join(format!(".{stem}.{}.part", std::process::id()));
    let finish = || -> std::io::Result<PathBuf> {
        std::fs::write(&temporary, &jpeg)?;
        let path = free_name(folder, &stem);
        std::fs::rename(&temporary, &path)?;
        Ok(path)
    };
    finish().map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        anyhow::Error::from(e).context(format!("cannot write to {}", folder.display()))
    })
}

/// `name.jpg`, or `name-2.jpg` and so on if that is taken.
pub fn free_name(folder: &Path, stem: &str) -> PathBuf {
    let first = folder.join(format!("{stem}.jpg"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| folder.join(format!("{stem}-{n}.jpg")))
        .find(|p| !p.exists())
        .expect("some number is always free")
}

pub fn encode(still: Still, info: &PhotoInfo, options: &ExportOptions) -> Result<Vec<u8>> {
    let still = match options.long_edge {
        Some(edge) if edge < still.width.max(still.height) => shrink(still, edge)?,
        _ => still,
    };
    let (width, height) = (still.width, still.height);
    ensure!(width.max(height) <= 65535, "JPEG files cannot be larger than 65,535 pixels");
    let is_srgb = options.space == ColourSpace::Srgb;
    let profile = if is_srgb { ColorProfile::new_srgb() } else { ColorProfile::new_display_p3() };
    let mut out = Vec::with_capacity(still.rgb.len() / 6);
    let mut encoder = JpegEncoder::new_with_quality(&mut out, options.quality.clamp(1, 100));
    let profile = profile.encode().ok().context("cannot build the colour profile")?;
    encoder.set_icc_profile(profile)?;
    if options.metadata {
        encoder.set_exif_metadata(exif::encode(info, (width, height), is_srgb))?;
    }
    encoder.write_image(&still.rgb, width, height, ExtendedColorType::Rgb8)?;
    Ok(out)
}

/// Averages light rather than encoded values, which would darken fine detail.
fn shrink(still: Still, edge: u32) -> Result<Still> {
    let scale = f64::from(edge) / f64::from(still.width.max(still.height));
    let side = |v: u32| ((f64::from(v) * scale).round() as u32).max(1);
    let (width, height) = (side(still.width), side(still.height));
    // Both export colour spaces use this same brightness encoding.
    let encoding = resize::create_srgb_mapper();
    let source = Image::from_vec_u8(still.width, still.height, still.rgb, PixelType::U8x3)?;
    let mut light = Image::new(still.width, still.height, PixelType::U16x3);
    encoding.forward_map(&source, &mut light)?;
    drop(source);
    let mut small = Image::new(width, height, PixelType::U16x3);
    let method = resize::ResizeAlg::Convolution(resize::FilterType::Lanczos3);
    resize::Resizer::new().resize(
        &light,
        &mut small,
        &resize::ResizeOptions::new().resize_alg(method),
    )?;
    let mut out = Image::new(width, height, PixelType::U8x3);
    encoding.backward_map(&small, &mut out)?;
    Ok(Still { width, height, rgb: out.into_vec() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageDecoder;

    fn checks(width: u32, height: u32) -> Still {
        // Black and white pixels alternate, so the average light is one half.
        let rgb = (0..width * height)
            .flat_map(|i| [if (i % width + i / width).is_multiple_of(2) { 255 } else { 0 }; 3])
            .collect();
        Still { width, height, rgb }
    }

    #[test]
    fn shrinking_preserves_brightness() {
        let small = shrink(checks(400, 200), 40).unwrap();
        assert_eq!((small.width, small.height), (40, 20));
        // Half the light is 188 when encoded, not 128.
        let centre = small.rgb[(10 * 40 + 20) * 3];
        assert!((186..=190).contains(&centre), "{centre}");
    }

    #[test]
    fn files_carry_their_colour_profile_and_metadata() {
        let info = PhotoInfo { lens: "Test lens".into(), ..Default::default() };
        for (space, metadata) in [(ColourSpace::Srgb, true), (ColourSpace::DisplayP3, false)] {
            let options =
                ExportOptions { space, metadata, long_edge: Some(9999), ..Default::default() };
            let jpeg = encode(checks(64, 48), &info, &options).unwrap();
            let mut read =
                image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(&jpeg)).unwrap();
            // Never enlarged.
            assert_eq!(read.dimensions(), (64, 48));
            let profile = read.icc_profile().unwrap().expect("a colour profile");
            let profile = ColorProfile::new_from_slice(&profile).unwrap();
            let expected = match space {
                ColourSpace::Srgb => ColorProfile::new_srgb(),
                ColourSpace::DisplayP3 => ColorProfile::new_display_p3(),
            };
            assert!((profile.red_colorant.x - expected.red_colorant.x).abs() < 1e-3);
            assert_eq!(read.exif_metadata().unwrap().is_some(), metadata);
        }
    }

    #[test]
    fn existing_files_are_never_replaced() {
        let folder = std::env::temp_dir().join(format!("pm-names-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for expected in ["a.jpg", "a-2.jpg", "a-3.jpg"] {
            let path = free_name(&folder, "a");
            assert_eq!(path, folder.join(expected));
            std::fs::write(path, b"").unwrap();
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn options_survive_a_round_trip() {
        let options = ExportOptions { long_edge: Some(2048), quality: 80, ..Default::default() };
        let text = serde_json::to_string(&options).unwrap();
        assert_eq!(serde_json::from_str::<ExportOptions>(&text).unwrap(), options);
    }
}
