//! Pictures that are already finished: JPEG, PNG and TIFF.

use std::io::{BufReader, Cursor};
use std::sync::OnceLock;

use anyhow::{Context, Result, bail, ensure};
use exif::{Exif, In, Tag, Value};
use half::f16;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use moxcms::{ColorProfile, Layout, TransformOptions};
use rayon::prelude::*;

use crate::{Capture, Finished, PhotoInfo, Pixels, Place, Preview, RawPhoto, shutter_text, strips};

/// XYZ (D65) to linear Display P3, which finished pictures are kept in.
pub(crate) const XYZ_TO_P3: [[f32; 3]; 3] = [
    [2.493_497, -0.931_383_6, -0.402_710_8],
    [-0.829_489, 1.762_664, 0.023_624_69],
    [0.035_845_83, -0.076_172_39, 0.956_884_5],
];

/// The side a preview is scaled down to, if it is larger.
const PREVIEW: u32 = 2048;

/// The longest side the graphics card can hold.
pub const LONGEST: u32 = 16_384;

pub(crate) struct Picture {
    bytes: Vec<u8>,
    format: ImageFormat,
    exif: OnceLock<Option<Exif>>,
}

/// Colours a picture can be kept in as it is.
#[derive(Clone, Copy, PartialEq)]
enum Known {
    Srgb,
    DisplayP3,
}

impl Picture {
    /// `None` if this is not a picture of a kind that can be read.
    pub fn sniff(bytes: &[u8]) -> Option<ImageFormat> {
        let format = image::guess_format(bytes).ok()?;
        let known = [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::Tiff];
        known.contains(&format).then_some(format)
    }

    pub fn new(mut bytes: Vec<u8>, format: ImageFormat) -> Result<Self> {
        if format == ImageFormat::Png {
            drop_wrong_names(&mut bytes);
        }
        let picture = Self { bytes, format, exif: OnceLock::new() };
        // Finds out now if it cannot be read.
        picture.decoder()?;
        Ok(picture)
    }

    fn decoder(&self) -> Result<impl ImageDecoder + '_> {
        let mut reader = ImageReader::with_format(Cursor::new(&self.bytes[..]), self.format);
        let mut limits = Limits::default();
        limits.max_alloc = Some(3 << 30);
        reader.limits(limits);
        Ok(reader.into_decoder()?)
    }

    fn exif(&self) -> Option<&Exif> {
        let read = || {
            let mut bytes = BufReader::new(Cursor::new(&self.bytes[..]));
            exif::Reader::new()
                .continue_on_error(true)
                .read_from_container(&mut bytes)
                .or_else(|e| e.distill_partial_result(|_| {}))
                .ok()
        };
        self.exif.get_or_init(read).as_ref()
    }

    pub fn quarter_turns(&self) -> u32 {
        let tag = self.exif().and_then(|e| e.get_field(Tag::Orientation, In::PRIMARY));
        let value = tag.and_then(|f| f.value.get_uint(0)).unwrap_or(1);
        match Orientation::from_exif(value as u8) {
            Some(Orientation::Rotate90 | Orientation::Rotate90FlipH) => 1,
            Some(Orientation::Rotate180 | Orientation::FlipVertical) => 2,
            Some(Orientation::Rotate270 | Orientation::Rotate270FlipH) => 3,
            _ => 0,
        }
    }

    /// Before turning.
    pub fn stored_size(&self) -> Result<(u32, u32)> {
        Ok(self.decoder()?.dimensions())
    }

    pub fn info(&self) -> PhotoInfo {
        let Some(exif) = self.exif() else { return PhotoInfo::default() };
        let field = |tag| exif.get_field(tag, In::PRIMARY).map(|f| &f.value);
        let text = |tag| match field(tag) {
            Some(Value::Ascii(parts)) => {
                let text = String::from_utf8_lossy(parts.first()?);
                Some(text.trim_matches(['\0', ' ']).to_owned()).filter(|t| !t.is_empty())
            }
            _ => None,
        };
        let ratio = |tag| match field(tag) {
            Some(Value::Rational(v)) => {
                v.first().filter(|r| r.denom != 0).map(|r| (r.num, r.denom))
            }
            _ => None,
        };
        let signed = |tag| match field(tag) {
            Some(Value::SRational(v)) => {
                v.first().filter(|r| r.denom != 0).map(|r| (r.num, r.denom))
            }
            _ => None,
        };
        let number = |r: Option<(u32, u32)>| r.map(|(n, d)| n as f32 / d as f32);
        let (make, model) =
            (text(Tag::Make).unwrap_or_default(), text(Tag::Model).unwrap_or_default());
        let exposure_time = ratio(Tag::ExposureTime);
        // Most makers repeat their name in the model.
        let first = make.split(' ').next().unwrap_or_default();
        let named = !first.is_empty() && model.to_lowercase().starts_with(&first.to_lowercase());
        let camera = if named { model.clone() } else { format!("{make} {model}") };
        PhotoInfo {
            camera: camera.trim().to_owned(),
            lens: text(Tag::LensModel).unwrap_or_default(),
            iso: field(Tag::PhotographicSensitivity).and_then(|v| v.get_uint(0)).filter(|v| *v > 0),
            shutter: number(exposure_time).map(shutter_text),
            aperture: number(ratio(Tag::FNumber)),
            focal_length: number(ratio(Tag::FocalLength)),
            capture: Capture {
                make,
                model,
                taken: text(Tag::DateTimeOriginal),
                utc_offset: text(Tag::OffsetTimeOriginal),
                exposure_time,
                aperture: ratio(Tag::FNumber),
                exposure_bias: signed(Tag::ExposureBiasValue),
                focal_length: ratio(Tag::FocalLength),
                artist: text(Tag::Artist),
                copyright: text(Tag::Copyright),
            },
            place: place(exif),
        }
    }

    fn read(&self) -> Result<(DynamicImage, Option<ColorProfile>)> {
        let mut decoder = self.decoder()?;
        let profile = decoder.icc_profile().ok().flatten();
        // A damaged profile is the same as none.
        let profile = profile.and_then(|icc| ColorProfile::new_from_slice(&icc).ok());
        let quickly =
            if self.format == ImageFormat::Tiff { strips::read(&self.bytes) } else { None };
        let image = match quickly {
            Some(image) => image,
            None => DynamicImage::from_decoder(decoder)?,
        };
        Ok((image, profile))
    }

    /// In sRGB, and not turned. As large as it is, or no larger than usual.
    pub fn preview(&self, whole: bool) -> Result<Preview> {
        let (mut image, profile) = self.read()?;
        if !whole && image.width().max(image.height()) > PREVIEW {
            image = image.thumbnail(PREVIEW, PREVIEW);
        }
        let mut rgba = over_white(image).into_rgba8();
        if let Some(profile) = profile.filter(|p| known(p) != Some(Known::Srgb)) {
            let transform = profile.create_transform_8bit(
                Layout::Rgba,
                &ColorProfile::new_srgb(),
                Layout::Rgba,
                TransformOptions::default(),
            );
            if let Ok(transform) = transform {
                let from = rgba.clone();
                transform.transform(&from, &mut rgba)?;
            }
        }
        Ok(Preview { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() })
    }

    /// All of it in sRGB, with three numbers for each pixel.
    pub fn large(&self) -> Result<crate::Large> {
        let (image, profile) = self.read()?;
        let mut rgb = over_white(image).into_rgb8();
        if let Some(profile) = profile.filter(|p| known(p) != Some(Known::Srgb)) {
            let transform = profile.create_transform_8bit(
                Layout::Rgb,
                &ColorProfile::new_srgb(),
                Layout::Rgb,
                TransformOptions::default(),
            );
            if let Ok(transform) = transform {
                let from = rgb.clone();
                transform.transform(&from, &mut rgb)?;
            }
        }
        Ok(crate::Large { width: rgb.width(), height: rgb.height(), rgb: rgb.into_raw() })
    }

    pub fn decode(&self) -> Result<RawPhoto> {
        let (image, profile) = self.read()?;
        let (width, height) = (image.width(), image.height());
        ensure!(width.min(height) >= 16, "the picture is too small to edit");
        if width.max(height) > LONGEST {
            bail!("the picture is more than {LONGEST} pixels wide or high");
        }
        let float = matches!(image, DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_));
        let pixels = if float {
            Pixels::Light(light(&image.into_rgb32f(), profile.as_ref()))
        } else {
            Pixels::Finished(finished(over_white(image), profile.as_ref())?)
        };
        Ok(RawPhoto {
            width,
            height,
            pixels,
            wb: [1.0; 3],
            xyz_to_cam: XYZ_TO_P3,
            quarter_turns: self.quarter_turns(),
            reduced: 1.0,
            info: self.info(),
        })
    }
}

/// macOS writes PNG files whose short note on colours breaks the rules, which
/// makes the whole file unreadable for us. Such notes are taken out. The colour
/// profile says the same.
fn drop_wrong_names(png: &mut Vec<u8>) {
    let mut at = 8;
    while let Some(head) = png.get(at..at + 8) {
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let end = at.saturating_add(length).saturating_add(12);
        match &head[4..] {
            b"IDAT" => return,
            // RGB has the number 0 here, and no other is allowed.
            b"cICP" if png.get(at + 10).is_some_and(|matrix| *matrix != 0) && end <= png.len() => {
                png.drain(at..end);
            }
            _ => at = end,
        }
    }
}

fn place(exif: &Exif) -> Option<Place> {
    let field = |tag| exif.get_field(tag, In::PRIMARY).map(|f| &f.value);
    let numbers = |tag| match field(tag) {
        Some(Value::Rational(v)) => Some(v.iter().map(|r| r.to_f64()).collect::<Vec<_>>()),
        _ => None,
    };
    let three = |tag| <[f64; 3]>::try_from(numbers(tag)?).ok();
    let letter = |tag| match field(tag) {
        Some(Value::Ascii(v)) => v.first().and_then(|t| std::str::from_utf8(t).ok()).unwrap_or(""),
        _ => "",
    };
    let below = field(Tag::GPSAltitudeRef).and_then(|v| v.get_uint(0)) == Some(1);
    let height = numbers(Tag::GPSAltitude).and_then(|v| v.first().copied());
    Place::new(
        (three(Tag::GPSLatitude)?, letter(Tag::GPSLatitudeRef)),
        (three(Tag::GPSLongitude)?, letter(Tag::GPSLongitudeRef)),
        height.map(|h| if below { -h } else { h }),
    )
}

/// Photos have no see-through parts, so white paper is put behind them.
fn over_white(image: DynamicImage) -> DynamicImage {
    match image {
        DynamicImage::ImageRgba8(mut image) => {
            image.par_chunks_exact_mut(4).filter(|p| p[3] != 255).for_each(|p| {
                let cover = u32::from(p[3]);
                for v in &mut p[..3] {
                    *v = ((u32::from(*v) * cover + 255 * (255 - cover) + 127) / 255) as u8;
                }
                p[3] = 255;
            });
            DynamicImage::ImageRgba8(image)
        }
        DynamicImage::ImageLumaA8(image) => {
            over_white(DynamicImage::ImageLumaA8(image).to_rgba8().into())
        }
        DynamicImage::ImageLumaA16(image) => {
            over_white(DynamicImage::ImageLumaA16(image).to_rgba16().into())
        }
        DynamicImage::ImageRgba16(mut image) => {
            image.par_chunks_exact_mut(4).filter(|p| p[3] != u16::MAX).for_each(|p| {
                let cover = f32::from(p[3]) / 65535.0;
                for v in &mut p[..3] {
                    *v = (f32::from(*v) * cover + 65535.0 * (1.0 - cover)).round() as u16;
                }
                p[3] = u16::MAX;
            });
            DynamicImage::ImageRgba16(image)
        }
        other => other,
    }
}

/// Recognises the two usual colour spaces by what they do rather than by name,
/// as every camera and app words its profile differently.
fn known(profile: &ColorProfile) -> Option<Known> {
    const TRIED: [[u16; 3]; 6] = [
        [60000, 8000, 8000],
        [8000, 60000, 8000],
        [8000, 8000, 60000],
        [6000, 6000, 6000],
        [30000, 30000, 30000],
        [50000, 40000, 20000],
    ];
    let same = |other: &ColorProfile| {
        let transform = profile.create_transform_16bit(
            Layout::Rgb,
            other,
            Layout::Rgb,
            TransformOptions::default(),
        );
        let from = TRIED.concat();
        let mut to = vec![0u16; from.len()];
        transform.is_ok_and(|t| t.transform(&from, &mut to).is_ok())
            && from.iter().zip(&to).all(|(a, b)| a.abs_diff(*b) < 400)
    };
    if same(&ColorProfile::new_srgb()) {
        Some(Known::Srgb)
    } else {
        same(&ColorProfile::new_display_p3()).then_some(Known::DisplayP3)
    }
}

fn finished(image: DynamicImage, profile: Option<&ColorProfile>) -> Result<Finished> {
    let known = profile.map_or(Some(Known::Srgb), known);
    let deep = matches!(
        image,
        DynamicImage::ImageLuma16(_)
            | DynamicImage::ImageLumaA16(_)
            | DynamicImage::ImageRgb16(_)
            | DynamicImage::ImageRgba16(_)
    );
    if let (false, Some(known)) = (deep, known) {
        // Most have no see-through parts to begin with, and are widened by all
        // processor cores at once.
        let pixels = match image {
            DynamicImage::ImageRgb8(image) => {
                image.par_chunks_exact(3).map(|p| [p[0], p[1], p[2], 255]).collect()
            }
            image => image.into_rgba8().into_raw().as_chunks::<4>().0.to_vec(),
        };
        return Ok(Finished::Eight { pixels, srgb: known == Known::Srgb });
    }
    let float = |v: u16| f16::from_f32(f32::from(v) / 65535.0);
    if let (DynamicImage::ImageRgb16(image), true) = (&image, known.is_some() || profile.is_none())
    {
        let pixels = image.par_chunks_exact(3).map(|p| [p[0], p[1], p[2], u16::MAX].map(float));
        return Ok(Finished::Sixteen {
            pixels: pixels.collect(),
            srgb: known == Some(Known::Srgb),
        });
    }
    let mut image = image.into_rgba16();
    if let (Some(profile), None) = (profile, known) {
        let to = ColorProfile::new_display_p3();
        let options = TransformOptions::default();
        let transform = profile.create_transform_16bit(Layout::Rgba, &to, Layout::Rgba, options);
        // Profiles for printing inks do not fit pictures that are RGB by now.
        if let Ok(transform) = transform {
            let row = image.width() as usize * 4;
            image
                .par_chunks_exact_mut(row)
                .try_for_each_init(Vec::new, |from, row| {
                    from.clear();
                    from.extend_from_slice(row);
                    transform.transform(from, row)
                })
                .context("the colour profile could not be applied")?;
        }
    }
    let pixels = image.par_chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]].map(float)).collect();
    // What was in neither space has just been converted to P3.
    Ok(Finished::Sixteen { pixels, srgb: known == Some(Known::Srgb) })
}

/// Pictures with floating point numbers hold light rather than a finished look.
fn light(image: &image::Rgb32FImage, profile: Option<&ColorProfile>) -> Vec<[f16; 4]> {
    let from = profile.filter(|p| p.is_matrix_shaper()).map(ColorProfile::colorant_matrix);
    let from = from.unwrap_or_else(|| ColorProfile::new_srgb().colorant_matrix());
    let to = ColorProfile::new_display_p3().colorant_matrix().inverse();
    let m = to.mat_mul(from).v;
    let convert = |p: &[f32]| {
        let v = m.map(|r| r[0] as f32 * p[0] + r[1] as f32 * p[1] + r[2] as f32 * p[2]);
        [v[0], v[1], v[2], 0.0].map(f16::from_f32)
    };
    image.par_chunks_exact(3).map(convert).collect()
}
