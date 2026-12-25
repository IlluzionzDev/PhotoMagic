//! One file for each kind of file.

mod avif;
pub(crate) mod gain;
#[cfg(target_os = "macos")]
mod heic;
mod huffman;
mod jpeg;
mod jxl;
mod png;
mod tiff;

use anyhow::{Result, bail};
use pm_engine::Still;

use crate::exif::Details;
use crate::picture::{Gain, Picture, rounded};
use crate::{ColourSpace, ExportOptions, Format};

/// The finished picture, with as many bits as the file needs.
pub enum Pixels {
    Eight(Still),
    Sixteen(Picture),
    /// An ordinary picture, and how much brighter each part may shine.
    Shining(Picture, Gain),
    /// All of its light. The largest number is this many times as bright as white.
    Bright(Picture, f32),
}

impl Pixels {
    pub fn size(&self) -> (u32, u32) {
        match self {
            Self::Eight(p) => (p.width, p.height),
            Self::Sixteen(p) | Self::Shining(p, _) | Self::Bright(p, _) => (p.width, p.height),
        }
    }

    fn into_eight(self) -> Still {
        match self {
            Self::Eight(p) => p,
            Self::Sixteen(p) | Self::Shining(p, _) | Self::Bright(p, _) => rounded(&p),
        }
    }

    fn into_sixteen(self) -> Picture {
        match self {
            Self::Eight(p) => Picture {
                width: p.width,
                height: p.height,
                rgb: p.rgb.iter().map(|v| u16::from(*v) * 257).collect(),
            },
            Self::Sixteen(p) | Self::Shining(p, _) | Self::Bright(p, _) => p,
        }
    }
}

/// Everything about a file apart from its pixels.
#[derive(Clone)]
pub(crate) struct Extras {
    pub exif: Option<Vec<u8>>,
    pub xmp: Option<String>,
    pub profile: Vec<u8>,
    pub space: ColourSpace,
    pub resolution: u32,
}

/// Turns pixels, already in the right colours, into a file.
pub(crate) fn encode(
    pixels: Pixels,
    details: &Details<'_>,
    extras: &Extras,
    options: &ExportOptions,
) -> Result<Vec<u8>> {
    let deep = options.is_deep();
    match options.format {
        Format::Jpeg => {
            if let Pixels::Shining(picture, gain) = &pixels {
                let still = rounded(picture);
                return fitting(options, |quality| gain::encode(&still, gain, quality, extras));
            }
            let still = pixels.into_eight();
            fitting(options, |quality| jpeg::encode(&still, quality, extras))
        }
        Format::Png if deep => png::encode(&Pixels::Sixteen(pixels.into_sixteen()), extras),
        Format::Png => png::encode(&Pixels::Eight(pixels.into_eight()), extras),
        Format::Tiff if deep => {
            tiff::encode(&Pixels::Sixteen(pixels.into_sixteen()), details, extras)
        }
        Format::Tiff => tiff::encode(&Pixels::Eight(pixels.into_eight()), details, extras),
        Format::JpegXl if deep => jxl::encode(&Pixels::Sixteen(pixels.into_sixteen()), extras),
        Format::JpegXl => jxl::encode(&Pixels::Eight(pixels.into_eight()), extras),
        Format::Avif => {
            let spread = match &pixels {
                Pixels::Bright(_, peak) => avif::Spread::Light(*peak),
                _ => avif::Spread::Srgb,
            };
            let picture = pixels.into_sixteen();
            fitting(options, |quality| avif::encode(&picture, quality, extras, spread))
        }
        #[cfg(target_os = "macos")]
        Format::Heic => {
            // The system takes everything about the picture from another file.
            let still = tiff::plain(&Pixels::Eight(pixels.into_eight()), details, extras)?;
            fitting(options, |quality| heic::encode(&still, quality))
        }
        #[cfg(not(target_os = "macos"))]
        Format::Heic => bail!("HEIC files can only be written on a Mac"),
        Format::Dng | Format::Original => bail!("these are copied, not drawn"),
    }
}

/// Encodes at the wanted quality or, if there is a limit on the size of the file,
/// at the highest quality that keeps to it.
fn fitting(options: &ExportOptions, encode: impl Fn(u8) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    let quality = options.quality.clamp(1, 100);
    let mut best = encode(quality)?;
    let Some(limit) = options.most_kilobytes.map(|k| k as usize * 1000) else { return Ok(best) };
    if best.len() <= limit {
        return Ok(best);
    }
    best.clear();
    let (mut low, mut high) = (5u8, quality);
    while low < high {
        let middle = low + (high - low) / 2;
        let file = encode(middle)?;
        if file.len() <= limit {
            best = file;
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    if best.is_empty() {
        bail!("a photo of this size does not fit in {} KB; choose a smaller size", limit / 1000);
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use pm_raw::{Capture, Finished, PhotoFile, PhotoInfo, Place, RawPhoto};

    use super::*;
    use crate::{About, Metadata, Sharpen, Size, picture, write};

    const WIDTH: u32 = 320;
    const HEIGHT: u32 = 200;

    /// Smooth colours, which every format should keep.
    fn colours() -> Picture {
        let level = |v: f32| (16_000.0 + v * 36_000.0) as u16;
        let pixel = |i: u32| {
            let (x, y) = ((i % WIDTH) as f32 / 319.0, (i / WIDTH) as f32 / 199.0);
            [level(x), level(0.3 + 0.4 * y), level(1.0 - 0.7 * x * y)]
        };
        let rgb = (0..WIDTH * HEIGHT).flat_map(pixel).collect();
        Picture { width: WIDTH, height: HEIGHT, rgb }
    }

    fn info() -> PhotoInfo {
        PhotoInfo {
            camera: "Sample One".into(),
            lens: "Sample 35mm".into(),
            iso: Some(400),
            capture: Capture {
                make: "Sample".into(),
                model: "One".into(),
                taken: Some("2026:12:24 10:25:01".into()),
                exposure_time: Some((1, 250)),
                aperture: Some((28, 10)),
                focal_length: Some((35, 1)),
                ..Default::default()
            },
            place: Some(Place { latitude: -41.2865, longitude: 174.7762, altitude: Some(12.0) }),
            ..Default::default()
        }
    }

    fn about() -> About {
        About {
            title: "A <title>".into(),
            creator: "Someone".into(),
            copyright: "\u{a9} Someone".into(),
            rating: 4,
            keywords: vec![
                vec!["Places".into(), "Wellington".into()],
                vec!["People".into(), "Secret Name".into()],
            ],
            ..Default::default()
        }
    }

    fn file(options: &ExportOptions) -> Vec<u8> {
        write::encode(Pixels::Sixteen(colours()), &info(), &about(), options).unwrap()
    }

    fn read(bytes: &[u8], extension: &str, name: &str) -> RawPhoto {
        let path = temporary(&format!("{name}.{extension}"));
        std::fs::write(&path, bytes).unwrap();
        let photo = PhotoFile::open(&path).and_then(|f| f.decode());
        std::fs::remove_file(&path).unwrap();
        photo.unwrap()
    }

    fn temporary(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("pm-export-{}-{name}", std::process::id()))
    }

    /// The largest and the average difference to the picture, in steps of 8 bits.
    fn difference(photo: &RawPhoto) -> (f32, f32) {
        let pm_raw::Pixels::Finished(finished) = &photo.pixels else {
            panic!("a finished picture")
        };
        let values: Vec<f32> = match finished {
            Finished::Eight { pixels, .. } => {
                pixels.iter().flat_map(|p| [p[0], p[1], p[2]]).map(f32::from).collect()
            }
            Finished::Sixteen { pixels, .. } => {
                pixels.iter().flat_map(|p| [p[0], p[1], p[2]]).map(|v| v.to_f32() * 255.0).collect()
            }
        };
        compare(&values)
    }

    fn compare(values: &[f32]) -> (f32, f32) {
        let wanted = colours().rgb;
        assert_eq!(values.len(), wanted.len());
        let off = values.iter().zip(&wanted).map(|(a, b)| (a - f32::from(*b) / 257.0).abs());
        let (most, sum) = off.fold((0.0f32, 0.0), |(m, s), v| (m.max(v), s + v));
        (most, sum / values.len() as f32)
    }

    fn is_srgb(photo: &RawPhoto) -> bool {
        matches!(
            photo.pixels,
            pm_raw::Pixels::Finished(
                Finished::Eight { srgb: true, .. } | Finished::Sixteen { srgb: true, .. }
            )
        )
    }

    const SPACES: [ColourSpace; 5] = [
        ColourSpace::Srgb,
        ColourSpace::DisplayP3,
        ColourSpace::AdobeRgb,
        ColourSpace::ProPhoto,
        ColourSpace::Rec2020,
    ];

    #[test]
    fn jpeg_png_and_tiff_come_back_with_the_same_colours() {
        for (format, extension) in
            [(Format::Jpeg, "jpg"), (Format::Png, "png"), (Format::Tiff, "tif")]
        {
            for (space, deep) in SPACES.iter().flat_map(|s| [(s, false), (s, true)]) {
                let options = ExportOptions {
                    format,
                    deep,
                    quality: 98,
                    space: space.clone(),
                    ..Default::default()
                };
                let name = format!("{format:?} {space:?} {deep}");
                let photo = read(&file(&options), extension, &name.replace(' ', "-"));
                let (most, average) = difference(&photo);
                // ProPhoto spreads 8 bits over far more colours.
                let wide = *space == ColourSpace::ProPhoto && !options.is_deep();
                let allowed = if options.is_deep() { (0.6, 0.15) } else { (5.0, 0.9) };
                let factor = if wide { 2.0 } else { 1.0 };
                assert!(
                    most <= allowed.0 * factor && average <= allowed.1 * factor,
                    "{name}: {most} {average}"
                );
                assert_eq!(is_srgb(&photo), *space == ColourSpace::Srgb, "{name}");
                assert_eq!(photo.info.iso, Some(400), "{name}");
                assert_eq!(photo.info.capture.exposure_time, Some((1, 250)), "{name}");
            }
        }
    }

    #[test]
    fn jpeg_xl_comes_back_exactly() {
        for (space, deep) in [(ColourSpace::Srgb, true), (ColourSpace::DisplayP3, false)] {
            let options =
                ExportOptions { format: Format::JpegXl, deep, space, ..Default::default() };
            let bytes = file(&options);
            let image = jxl_oxide::JxlImage::builder().read(&*bytes).unwrap();
            assert_eq!((image.width(), image.height()), (WIDTH, HEIGHT));
            let frame = image.render_frame(0).unwrap().image_all_channels();
            let values: Vec<f32> = frame.buf().iter().map(|v| v * 255.0).collect();
            let (most, _) = compare(&values);
            // 8 bits have been rounded with noise.
            assert!(most <= if deep { 0.01 } else { 1.01 }, "{most}");
            assert!(bytes.windows(4).any(|w| w == b"Exif"));
        }
    }

    /// Twice as much light on the right half.
    fn shining() -> Pixels {
        let half = |c: &u16| {
            (picture::encode(picture::decode(f32::from(*c) / 65535.0) / 2.0) * 65535.0) as u16
        };
        let plain = colours();
        let mut bright = colours();
        for (i, c) in bright.rgb.iter_mut().enumerate() {
            if i as u32 / 3 % WIDTH < WIDTH / 2 {
                *c = half(c);
            }
        }
        let gain = picture::gain(&plain, &bright, 2.0, (WIDTH / 2, HEIGHT / 2)).unwrap();
        assert!((gain.most - 1.0).abs() < 0.05, "{}", gain.most);
        assert!(picture::gain(&plain, &plain, 1.0, (WIDTH / 2, HEIGHT / 2)).is_none());
        Pixels::Shining(plain, gain)
    }

    #[test]
    fn a_shining_jpeg_is_an_ordinary_one_with_a_map_behind_it() {
        for details in [Metadata::All, Metadata::Nothing] {
            let options = ExportOptions { quality: 98, hdr: true, details, ..Default::default() };
            let pixels = shining();
            let Pixels::Shining(_, Gain { most: most_gain, .. }) = pixels else { panic!() };
            let file = write::encode(pixels, &info(), &about(), &options).unwrap();
            let (most, average) = difference(&read(&file, "jpg", &format!("shining-{details:?}")));
            assert!(most <= 5.0 && average <= 0.9, "{most} {average}");

            let find = |text: &[u8]| file.windows(text.len()).position(|w| w == text).unwrap();
            let number = |at: usize| u32::from_be_bytes(file[at..at + 4].try_into().unwrap());
            assert_eq!(&file[20..24], b"AMPF");
            // The index: 50 bytes, then 16 for each picture.
            let index = find(b"MPF\0") + 4;
            let [first, length, place] =
                [index + 54, index + 70, index + 74].map(|at| number(at) as usize);
            let map = &file[index + place..];
            assert_eq!((first, map.len()), (file.len() - length, length));
            assert!(file[..first].ends_with(&[0xFF, 0xD9]) && map.starts_with(&[0xFF, 0xD8]));
            find(format!("Item:Length=\"{length}\"").as_bytes());
            find(format!("hdrgm:GainMapMax=\"{most_gain:.6}\"").as_bytes());
            let map = image::load_from_memory(map).unwrap().into_luma8();
            assert_eq!(map.dimensions(), (WIDTH / 2, HEIGHT / 2));
            assert!(map.get_pixel(20, 50).0[0] < 6 && map.get_pixel(140, 50).0[0] > 249);
        }
    }

    /// macOS reads both, which also shows that others can.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_reads_avif_and_heic() {
        for (format, extension) in [(Format::Avif, "avif"), (Format::Heic, "heic")] {
            for space in [ColourSpace::Srgb, ColourSpace::DisplayP3] {
                let options = ExportOptions { format, space, quality: 95, ..Default::default() };
                let name = format!("{format:?}-{:?}", options.space);
                let (from, to) =
                    (temporary(&format!("{name}.{extension}")), temporary(&format!("{name}.png")));
                std::fs::write(&from, file(&options)).unwrap();
                let ran = std::process::Command::new("sips")
                    .args(["-s", "format", "png"])
                    .args([from.as_os_str(), "--out".as_ref(), to.as_os_str()])
                    .output()
                    .unwrap();
                let photo = PhotoFile::open(&to).and_then(|f| f.decode());
                let _ = (std::fs::remove_file(&from), std::fs::remove_file(&to));
                let photo = photo.unwrap_or_else(|e| panic!("{name}: {e:#} {ran:?}"));
                let (most, average) = difference(&photo);
                assert!(most < 9.0 && average < 1.2, "{name}: {most} {average}");
                assert_eq!(is_srgb(&photo), options.space == ColourSpace::Srgb, "{name}");
            }
        }
    }

    #[test]
    fn private_details_stay_out() {
        let holds =
            |bytes: &[u8], text: &str| bytes.windows(text.len()).any(|w| w == text.as_bytes());
        for format in [Format::Jpeg, Format::Tiff, Format::JpegXl, Format::Avif] {
            let make = |details, without_place, without_people| {
                file(&ExportOptions {
                    format,
                    details,
                    without_place,
                    without_people,
                    ..Default::default()
                })
            };
            let all = make(Metadata::All, false, false);
            assert!(holds(&all, "Sample 35mm") && holds(&all, "Someone"), "{format:?}");
            if format != Format::Avif {
                assert!(holds(&all, "Secret Name") && holds(&all, "Wellington"), "{format:?}");
                assert!(holds(&all, "A &lt;title&gt;"), "{format:?}");
            }
            let some = make(Metadata::All, true, true);
            assert!(holds(&some, "Sample 35mm") && !holds(&some, "Secret Name"), "{format:?}");
            let rights = make(Metadata::CopyrightOnly, false, false);
            assert!(holds(&rights, "Someone") && !holds(&rights, "Sample"), "{format:?}");
            assert!(!holds(&rights, "PhotoMagic") && !holds(&rights, "Wellington"));
            let none = make(Metadata::Nothing, false, false);
            assert!(!holds(&none, "Someone") && !holds(&none, "Sample"), "{format:?}");
        }
        let place = |without_place| {
            let options = ExportOptions { without_place, ..Default::default() };
            read(&file(&options), "jpg", &format!("place-{without_place}")).info.place
        };
        assert_eq!(place(true), None);
        let there = place(false).unwrap();
        assert!((there.latitude + 41.2865).abs() < 1e-5, "{there:?}");
        assert!((there.longitude - 174.7762).abs() < 1e-5, "{there:?}");
        assert_eq!(there.altitude, Some(12.0));
    }

    #[test]
    fn size_and_sharpening_are_applied() {
        let options = ExportOptions {
            size: Size::LongEdge(160),
            sharpen: Some(Sharpen::default()),
            most_kilobytes: Some(6),
            ..Default::default()
        };
        let bytes = file(&options);
        assert!(bytes.len() <= 6000, "{}", bytes.len());
        let photo = read(&bytes, "jpg", "small");
        assert_eq!((photo.width, photo.height), (160, 100));
        let options = ExportOptions { most_kilobytes: Some(1), ..options };
        let pixels = Pixels::Sixteen(colours());
        let error = write::encode(pixels, &info(), &about(), &options).unwrap_err();
        assert!(error.to_string().contains("1 KB"), "{error}");
    }

    #[test]
    fn the_best_quality_that_fits_is_found() {
        let options = |limit| ExportOptions {
            quality: 90,
            most_kilobytes: Some(limit),
            ..Default::default()
        };
        // A pretend encoder: each step of quality takes 10 KB.
        let encode = |q: u8| Ok(vec![q; usize::from(q) * 10_000]);
        assert_eq!(fitting(&options(2000), encode).unwrap()[0], 90);
        assert_eq!(fitting(&options(455), encode).unwrap()[0], 45);
        assert_eq!(fitting(&options(50), encode).unwrap()[0], 5);
        assert!(fitting(&options(20), encode).is_err());
    }
}
