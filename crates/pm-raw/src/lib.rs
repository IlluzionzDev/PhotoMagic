//! RAW decoding behind a decoder-neutral interface.
//!
//! The rest of PhotoMagic only sees [`RawPhoto`], so another decoder can be
//! added without touching the engine.

mod cr3;
pub mod sample;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use rawler::decoders::{Decoder, RawDecodeParams};
use rawler::imgop::xyz::Illuminant;
use rawler::rawimage::{RawImage, RawPhotometricInterpretation};
use rawler::rawsource::RawSource;
use rayon::prelude::*;

/// Sensor data cropped to the usable area, plus what is needed to interpret it.
pub struct RawPhoto {
    pub width: u32,
    pub height: u32,
    /// One sample per photosite, row by row.
    pub samples: Vec<u16>,
    /// Colour at each position of the 2×2 Bayer tile: 0 red, 1 green, 2 blue.
    pub cfa: [u32; 4],
    /// Black level at each position of the 2×2 tile.
    pub black: [f32; 4],
    /// Saturation level at each position of the 2×2 tile.
    pub white: [f32; 4],
    /// As-shot white balance gains for red, green and blue, with green at 1.
    pub wb: [f32; 3],
    /// XYZ (D65) to camera RGB.
    pub xyz_to_cam: [[f32; 3]; 3],
    /// Clockwise quarter turns needed to show the photo upright.
    pub quarter_turns: u32,
    /// How many times wider the original was, for a smart preview. Otherwise 1.
    pub reduced: f32,
    pub info: PhotoInfo,
}

#[derive(Clone, Debug, Default)]
pub struct PhotoInfo {
    pub camera: String,
    pub lens: String,
    pub iso: Option<u32>,
    pub shutter: Option<String>,
    pub aperture: Option<f32>,
    pub focal_length: Option<f32>,
    pub capture: Capture,
}

/// How a photo was taken, exactly as the camera recorded it. Location, owner
/// and serial numbers are left out on purpose, so exports cannot leak them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Capture {
    pub make: String,
    pub model: String,
    /// `YYYY:MM:DD HH:MM:SS`, in the camera's local time.
    pub taken: Option<String>,
    /// Offset from UTC, such as `+13:00`.
    pub utc_offset: Option<String>,
    pub exposure_time: Option<(u32, u32)>,
    pub aperture: Option<(u32, u32)>,
    pub exposure_bias: Option<(i32, i32)>,
    pub focal_length: Option<(u32, u32)>,
    pub artist: Option<String>,
    pub copyright: Option<String>,
}

/// An 8-bit sRGB image, used for the previews embedded in RAW files.
pub struct Preview {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// An opened RAW file. Opening is cheap; decoding happens on request.
pub struct RawFile {
    source: RawSource,
    decoder: Box<dyn Decoder>,
}

impl RawFile {
    pub fn open(path: &Path) -> Result<Self> {
        let source =
            RawSource::new(path).with_context(|| format!("cannot read {}", path.display()))?;
        let decoder = guard(|| Ok(rawler::get_decoder(&source)?))
            .with_context(|| format!("{} is not a supported RAW file", path.display()))?;
        Ok(Self { source, decoder })
    }

    /// The camera's own rendering, for showing something immediately.
    pub fn preview(&self) -> Result<Option<Preview>> {
        let image = guard(|| {
            if let Some(jpeg) = cr3::medium_preview(self.source.buf()) {
                return Ok(Some(image::load_from_memory(jpeg)?));
            }
            Ok(self.decoder.preview_image(&self.source, &RawDecodeParams::default())?)
        })?;
        Ok(image.map(|image| {
            let rgba = image.into_rgba8();
            Preview { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() }
        }))
    }

    /// Clockwise quarter turns needed to show the preview upright.
    pub fn quarter_turns(&self) -> u32 {
        guard(|| Ok(self.decoder.raw_metadata(&self.source, &RawDecodeParams::default())?))
            .ok()
            .and_then(|meta| meta.exif.orientation)
            .map_or(0, |o| turns(rawler::Orientation::from_u16(o)))
    }

    /// Width and height once upright, without decoding the image.
    pub fn size(&self) -> Result<(u32, u32)> {
        let raw = guard(|| {
            Ok(self.decoder.raw_image(&self.source, &RawDecodeParams::default(), true)?)
        })?;
        let area =
            raw.crop_area.or(raw.active_area).map_or((raw.width, raw.height), |r| (r.d.w, r.d.h));
        let (width, height) = (area.0 as u32, area.1 as u32);
        Ok(if self.quarter_turns() % 2 == 1 { (height, width) } else { (width, height) })
    }

    pub fn info(&self) -> Result<PhotoInfo> {
        let meta =
            guard(|| Ok(self.decoder.raw_metadata(&self.source, &RawDecodeParams::default())?))?;
        let ratio = |n: u32, d: u32| (d != 0).then(|| n as f32 / d as f32);
        let exif = &meta.exif;
        Ok(PhotoInfo {
            camera: format!("{} {}", meta.make, meta.model).trim().to_owned(),
            lens: exif
                .lens_model
                .clone()
                .or_else(|| meta.lens.as_ref().map(|l| l.lens_model.clone()))
                .unwrap_or_default(),
            iso: exif.iso_speed_ratings.map(u32::from).filter(|v| *v > 0).or(exif.iso_speed),
            shutter: exif.exposure_time.as_ref().and_then(|t| ratio(t.n, t.d)).map(shutter_text),
            aperture: exif.fnumber.as_ref().and_then(|f| ratio(f.n, f.d)),
            focal_length: exif.focal_length.as_ref().and_then(|f| ratio(f.n, f.d)),
            capture: Capture {
                make: meta.make.clone(),
                model: meta.model.clone(),
                taken: exif.date_time_original.clone(),
                utc_offset: exif.offset_time_original.clone(),
                exposure_time: exif.exposure_time.as_ref().map(|r| (r.n, r.d)),
                aperture: exif.fnumber.as_ref().map(|r| (r.n, r.d)),
                exposure_bias: exif.exposure_bias.as_ref().map(|r| (r.n, r.d)),
                focal_length: exif.focal_length.as_ref().map(|r| (r.n, r.d)),
                artist: exif.artist.clone(),
                copyright: exif.copyright.clone(),
            },
        })
    }

    pub fn decode(&self) -> Result<RawPhoto> {
        let raw = guard(|| {
            Ok(self.decoder.raw_image(&self.source, &RawDecodeParams::default(), false)?)
        })?;
        // The decoder leaves `raw.orientation` unset, so take it from the metadata.
        convert(raw, self.info().unwrap_or_default(), self.quarter_turns())
    }
}

/// RAW files are untrusted input. A decoder panic becomes an ordinary error so
/// one damaged file cannot take the application down.
fn guard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(anyhow!("the decoder failed on this file; it may be damaged")))
}

/// Mirrored orientations do not come from cameras, so only turns are handled.
fn turns(orientation: rawler::Orientation) -> u32 {
    use rawler::Orientation as O;
    match orientation {
        O::Rotate90 | O::Transverse => 1,
        O::Rotate180 | O::VerticalFlip => 2,
        O::Rotate270 | O::Transpose => 3,
        _ => 0,
    }
}

fn shutter_text(seconds: f32) -> String {
    if seconds > 0.0 && seconds < 0.4 {
        format!("1/{:.0}s", 1.0 / seconds)
    } else {
        format!("{seconds:.1}s")
    }
}

fn convert(raw: RawImage, info: PhotoInfo, quarter_turns: u32) -> Result<RawPhoto> {
    let RawPhotometricInterpretation::Cfa(config) = &raw.photometric else {
        bail!("only Bayer sensors are supported so far");
    };
    if raw.cpp != 1 || config.cfa.width != 2 || config.cfa.height != 2 || !config.cfa.is_rgb() {
        bail!("only 2×2 RGB Bayer sensors are supported so far");
    }

    let (x, y, width, height) = match raw.crop_area.or(raw.active_area) {
        Some(r) => (r.p.x, r.p.y, r.d.w, r.d.h),
        None => (0, 0, raw.width, raw.height),
    };
    if width < 16 || height < 16 || x + width > raw.width || y + height > raw.height {
        bail!("the file reports an impossible image area");
    }

    let source = raw.pixels_u16();
    if source.len() < raw.width * raw.height {
        bail!("the file ends before the image is complete");
    }
    let mut samples = vec![0u16; width * height];
    samples.par_chunks_exact_mut(width).enumerate().for_each(|(row, out)| {
        let start = (y + row) * raw.width + x;
        out.copy_from_slice(&source[start..start + width]);
    });

    // Levels are stored per tile position on the full sensor. Cropping by an
    // odd amount moves the tile, so look them up through the crop offset.
    let black_full = raw.blacklevel.shift(x, y).as_bayer_array();
    let white_full = raw.whitelevel.as_bayer_array();
    let position = |i: usize| (i / 2, i % 2);
    let white = std::array::from_fn(|i| {
        let (row, col) = position(i);
        white_full[((y + row) % 2) * 2 + (x + col) % 2]
    });
    let cfa = std::array::from_fn(|i| {
        let (row, col) = position(i);
        config.cfa.color_at(y + row, x + col).min(2) as u32
    });

    let green = raw.wb_coeffs[1];
    let wb = if green.is_finite() && green > 0.0 && raw.wb_coeffs[0].is_finite() {
        [raw.wb_coeffs[0] / green, 1.0, raw.wb_coeffs[2] / green]
    } else {
        [2.0, 1.0, 1.5]
    };

    let matrix = raw
        .color_matrix
        .get(&Illuminant::D65)
        .or_else(|| raw.color_matrix.values().next())
        .filter(|m| m.len() >= 9)
        .context("no colour matrix is known for this camera")?;
    let xyz_to_cam = std::array::from_fn(|r| std::array::from_fn(|c| matrix[r * 3 + c]));

    Ok(RawPhoto {
        width: width as u32,
        height: height as u32,
        samples,
        cfa,
        black: black_full,
        white,
        wb,
        xyz_to_cam,
        quarter_turns,
        reduced: 1.0,
        info,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutter_speeds_read_naturally() {
        assert_eq!(shutter_text(1.0 / 250.0), "1/250s");
        assert_eq!(shutter_text(2.5), "2.5s");
    }

    #[test]
    fn orientation_becomes_clockwise_turns() {
        // The values cameras write: upright, upside down, and the two portraits.
        let turned = [1, 3, 6, 8].map(|v| turns(rawler::Orientation::from_u16(v)));
        assert_eq!(turned, [0, 2, 1, 3]);
    }

    #[test]
    fn a_damaged_file_is_an_error_not_a_crash() {
        let path = std::env::temp_dir().join(format!("pm-damaged-{}.cr3", std::process::id()));
        std::fs::write(&path, b"\0\0\0\x18ftypcrx \0\0\0\x01crx isom garbage").unwrap();
        let result = RawFile::open(&path).and_then(|f| f.decode());
        std::fs::remove_file(&path).unwrap();
        assert!(result.is_err());
    }
}
