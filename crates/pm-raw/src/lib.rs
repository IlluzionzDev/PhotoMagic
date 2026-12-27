//! RAW decoding behind a decoder-neutral interface.
//!
//! The rest of PhotoMagic only sees [`RawPhoto`], so another decoder can be
//! added without touching the engine.

mod cr3;
mod dng;
pub mod full;
#[cfg(feature = "libraw")]
mod libraw;
mod picture;
pub mod sample;
mod strips;
pub mod stuck;
mod tiff;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail, ensure};
use half::f16;
use image::{DynamicImage, ImageFormat};
use rawler::RawlerError;
use rawler::decoders::{Decoder, RawDecodeParams, WellKnownIFD};
use rawler::dng::convert::{ConvertParams, convert_raw_source};
use rawler::imgop::xyz::Illuminant;
use rawler::rawimage::{BlackLevel, RawImage, RawPhotometricInterpretation as Photometric};
use rawler::rawsource::RawSource;
use rayon::prelude::*;

pub use dng::{LightPhoto, Packed, pack, write_dng, write_packed};
pub use picture::LONGEST;
use picture::Picture;
pub use tiff::{Entry, directory};

/// A photo cropped to the usable area, plus what is needed to interpret it.
pub struct RawPhoto {
    pub width: u32,
    pub height: u32,
    pub pixels: Pixels,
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

/// What a photo holds, row by row.
#[derive(Clone)]
pub enum Pixels {
    /// One colour at each place, as most sensors record it.
    Mosaic(Mosaic),
    /// Every colour at each place, in the camera's own colours and before white
    /// balance. 1 is where the sensor was full, but merged photos go beyond it.
    /// The last number tells how far a colour has run into that limit.
    Light(Vec<[f16; 4]>),
    /// Someone has already made a picture of it.
    Finished(Finished),
}

#[derive(Clone)]
pub struct Mosaic {
    pub samples: Vec<u16>,
    /// Colour at each position of the 2×2 Bayer tile: 0 red, 1 green, 2 blue.
    pub cfa: [u32; 4],
    /// Black level at each position of the 2×2 tile.
    pub black: [f32; 4],
    /// What the file says the sensor can hold at each position of the 2×2
    /// tile: the number that white is.
    pub white: [f32; 4],
    /// Where the pixels at each position stop counting, which the photo itself
    /// shows: see [`full`]. Often more than `white`, now and then less.
    pub full: [f32; 4],
}

/// Encoded like sRGB, with its colours or those of Display P3.
#[derive(Clone)]
pub enum Finished {
    Eight { pixels: Vec<[u8; 4]>, srgb: bool },
    Sixteen { pixels: Vec<[f16; 4]>, srgb: bool },
}

impl RawPhoto {
    pub fn mosaic(&self) -> Option<&Mosaic> {
        match &self.pixels {
            Pixels::Mosaic(mosaic) => Some(mosaic),
            _ => None,
        }
    }

    pub fn is_finished(&self) -> bool {
        matches!(self.pixels, Pixels::Finished(_))
    }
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
    /// Exports only pass this on when asked to.
    pub place: Option<Place>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// In degrees, towards the north.
    pub latitude: f64,
    /// In degrees, towards the east.
    pub longitude: f64,
    /// In metres above the sea.
    pub altitude: Option<f64>,
}

impl Place {
    /// From degrees, minutes and seconds, and the letters for south and west.
    fn new(
        (latitude, north): ([f64; 3], &str),
        (longitude, east): ([f64; 3], &str),
        altitude: Option<f64>,
    ) -> Option<Self> {
        let degrees = |[d, m, s]: [f64; 3], back: bool| {
            (d + m / 60.0 + s / 3600.0) * if back { -1.0 } else { 1.0 }
        };
        let latitude = degrees(latitude, north.starts_with(['S', 's']));
        let longitude = degrees(longitude, east.starts_with(['W', 'w']));
        // Phones without a signal write zeros.
        let known = latitude.abs() <= 90.0 && longitude.abs() <= 180.0;
        (known && (latitude, longitude) != (0.0, 0.0)).then_some(Self {
            latitude,
            longitude,
            altitude: altitude.filter(|a| a.is_finite()),
        })
    }
}

/// How a photo was taken, exactly as the camera recorded it. Owner and serial
/// numbers are left out on purpose, so exports cannot leak them.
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

impl From<DynamicImage> for Preview {
    fn from(image: DynamicImage) -> Self {
        let rgba = image.into_rgba8();
        Self { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() }
    }
}

/// The largest picture inside a file, in sRGB. It keeps the three numbers for
/// each pixel that it was stored with: a fourth for 24 million of them takes a
/// while to add, and whoever looks at it makes it smaller first.
pub struct Large {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl From<DynamicImage> for Large {
    fn from(image: DynamicImage) -> Self {
        let rgb = image.into_rgb8();
        Self { width: rgb.width(), height: rgb.height(), rgb: rgb.into_raw() }
    }
}

impl From<Preview> for Large {
    fn from(Preview { width, height, rgba }: Preview) -> Self {
        use rayon::prelude::*;
        let mut rgb = vec![0; rgba.len() / 4 * 3];
        let pixels = rgb.par_chunks_exact_mut(3).zip(rgba.par_chunks_exact(4));
        pixels.for_each(|(to, from)| to.copy_from_slice(&from[..3]));
        Self { width, height, rgb }
    }
}

/// An opened photo. Opening is cheap; decoding happens on request.
pub struct PhotoFile(Inside);

enum Inside {
    Raw(Box<RawFile>),
    Picture(Picture),
    /// Only the second decoder knows it.
    #[cfg(feature = "libraw")]
    Other(RawSource, Box<libraw::Outline>),
}

struct RawFile {
    source: RawSource,
    decoder: Box<dyn Decoder>,
}

impl PhotoFile {
    pub fn open(path: &Path) -> Result<Self> {
        if std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == 0) {
            bail!("the file is empty");
        }
        let source =
            RawSource::new(path).with_context(|| format!("cannot read {}", path.display()))?;
        let format = Picture::sniff(source.buf());
        // Many RAW files are TIFF files too, so those are tried as RAW first.
        if let Some(format) = format.filter(|f| *f != ImageFormat::Tiff || is_tiff(path)) {
            let picture = guard(|| Picture::new(source.buf().to_vec(), format));
            return Ok(Self(Inside::Picture(picture.context(NOT_A_PHOTO)?)));
        }
        let decoder = reading(|| Ok(rawler::get_decoder(&source)?));
        #[cfg(feature = "libraw")]
        if decoder.is_err()
            && let Ok(outline) = libraw::outline(source.buf())
        {
            return Ok(Self(Inside::Other(source, Box::new(outline))));
        }
        Ok(Self(Inside::Raw(Box::new(RawFile { source, decoder: decoder? }))))
    }

    /// Whether someone has already made a picture of it.
    pub fn is_finished(&self) -> bool {
        matches!(self.0, Inside::Picture(_))
    }

    /// The camera's own rendering, for showing something immediately.
    pub fn preview(&self) -> Result<Option<Preview>> {
        match &self.0 {
            Inside::Raw(file) => file.preview(),
            Inside::Picture(picture) => guard(|| picture.preview(false)).map(Some),
            #[cfg(feature = "libraw")]
            Inside::Other(source, _) => libraw::preview(source.buf()),
        }
    }

    /// The largest picture inside, which shows how sharp the photo is. It takes
    /// several times longer than the preview.
    pub fn largest_preview(&self) -> Result<Option<Large>> {
        match &self.0 {
            Inside::Raw(file) => file.largest_preview(),
            Inside::Picture(picture) => guard(|| picture.large()).map(Some),
            #[cfg(feature = "libraw")]
            Inside::Other(source, _) => Ok(libraw::preview(source.buf())?.map(Large::from)),
        }
    }

    /// Clockwise quarter turns needed to show the preview upright.
    pub fn quarter_turns(&self) -> u32 {
        match &self.0 {
            Inside::Raw(file) => file.quarter_turns(),
            Inside::Picture(picture) => picture.quarter_turns(),
            #[cfg(feature = "libraw")]
            Inside::Other(_, outline) => outline.quarter_turns,
        }
    }

    /// Width and height once upright, without decoding the image.
    pub fn size(&self) -> Result<(u32, u32)> {
        let (width, height) = match &self.0 {
            Inside::Raw(file) => file.stored_size()?,
            Inside::Picture(picture) => guard(|| picture.stored_size())?,
            #[cfg(feature = "libraw")]
            Inside::Other(_, outline) => outline.size,
        };
        Ok(if self.quarter_turns() % 2 == 1 { (height, width) } else { (width, height) })
    }

    pub fn info(&self) -> Result<PhotoInfo> {
        match &self.0 {
            Inside::Raw(file) => file.info(),
            Inside::Picture(picture) => guard(|| Ok(picture.info())),
            #[cfg(feature = "libraw")]
            Inside::Other(_, outline) => Ok(outline.info.clone()),
        }
    }

    /// The photo, with the stuck pixels of its sensor mended: see [`stuck`].
    pub fn decode(&self) -> Result<RawPhoto> {
        self.decode_by(true).map(mended)
    }

    /// The same, with every sample decoded by rawler. Slower: for checking the
    /// quick decoder against.
    pub fn decode_carefully(&self) -> Result<RawPhoto> {
        self.decode_by(false).map(mended)
    }

    /// The pixels that [`Self::decode`] mends, and what it puts there.
    pub fn stuck_pixels(&self) -> Result<Vec<stuck::Stuck>> {
        let photo = self.decode_by(true)?;
        let found =
            photo.mosaic().map(|mosaic| stuck::find(mosaic, photo.width as usize, photo.wb));
        Ok(found.unwrap_or_default())
    }

    /// Whether the samples of this file are decoded the quick way.
    pub fn is_decoded_quickly(&self) -> bool {
        match &self.0 {
            Inside::Raw(file) => file.quick(&RawDecodeParams::default()).is_some(),
            _ => false,
        }
    }

    fn decode_by(&self, quickly: bool) -> Result<RawPhoto> {
        match &self.0 {
            Inside::Raw(file) => {
                let photo = file.decode(quickly);
                // The camera may be known, but not this way of packing photos.
                #[cfg(feature = "libraw")]
                let photo = photo.or_else(|e| libraw::decode(file.source.buf()).map_err(|_| e));
                photo
            }
            Inside::Picture(picture) => guard(|| picture.decode()),
            #[cfg(feature = "libraw")]
            Inside::Other(source, _) => libraw::decode(source.buf()),
        }
    }
}

fn mended(mut photo: RawPhoto) -> RawPhoto {
    let (width, wb) = (photo.width as usize, photo.wb);
    if let Pixels::Mosaic(mosaic) = &mut photo.pixels {
        stuck::mend(mosaic, width, wb);
    }
    photo
}

fn is_tiff(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    ["tif", "tiff"].iter().any(|e| e.eq_ignore_ascii_case(extension))
}

impl RawFile {
    /// The camera's own rendering, for showing something immediately.
    fn preview(&self) -> Result<Option<Preview>> {
        let image = reading(|| {
            if let Some(jpeg) = cr3::medium_preview(self.source.buf()) {
                return Ok(Some(image::load_from_memory(jpeg)?));
            }
            Ok(self.decoder.preview_image(&self.source, &RawDecodeParams::default())?)
        })?;
        Ok(image.map(Preview::from))
    }

    fn largest_preview(&self) -> Result<Option<Large>> {
        let params = RawDecodeParams::default();
        let size = |i: &DynamicImage| i.width().max(i.height());
        // Which of them is the large one differs between makers.
        let preview = reading(|| Ok(self.decoder.preview_image(&self.source, &params)?));
        let is_large = |i: &DynamicImage| size(i) >= 4000;
        if !matches!(&preview, Ok(Some(image)) if is_large(image)) {
            let full =
                reading(|| Ok(self.decoder.full_image(&self.source, &params)?)).ok().flatten();
            let known = preview.as_ref().ok().and_then(|p| p.as_ref()).map_or(0, size);
            if let Some(full) = full.filter(|f| size(f) > known) {
                return Ok(Some(full.into()));
            }
        }
        Ok(preview?.map(Large::from))
    }

    /// Clockwise quarter turns needed to show the preview upright.
    fn quarter_turns(&self) -> u32 {
        reading(|| Ok(self.decoder.raw_metadata(&self.source, &RawDecodeParams::default())?))
            .ok()
            .and_then(|meta| meta.exif.orientation)
            .map_or(0, |o| turns(rawler::Orientation::from_u16(o)))
    }

    /// Before turning, without decoding the image.
    fn stored_size(&self) -> Result<(u32, u32)> {
        let raw = reading(|| {
            Ok(self.decoder.raw_image(&self.source, &RawDecodeParams::default(), true)?)
        })?;
        let area =
            raw.crop_area.or(raw.active_area).map_or((raw.width, raw.height), |r| (r.d.w, r.d.h));
        Ok((area.0 as u32, area.1 as u32))
    }

    fn info(&self) -> Result<PhotoInfo> {
        let meta = reading(|| {
            Ok(self.decoder.raw_metadata(&self.source, &RawDecodeParams::default())?)
        })?;
        let ratio = |n: u32, d: u32| (d != 0).then_some(n as f32 / d as f32);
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
            place: exif.gps.as_ref().and_then(place),
        })
    }

    /// Merged photos hold more than one exposure, and say how much brighter than
    /// their numbers they are meant to look, in stops.
    fn brighter(&self) -> f32 {
        const BASELINE_EXPOSURE: u16 = 50730;
        let stops = reading(|| {
            let main = self.decoder.ifd(WellKnownIFD::Root)?;
            Ok(main.and_then(|m| m.get_entry(BASELINE_EXPOSURE).map(|e| e.force_f32(0))))
        });
        stops.ok().flatten().filter(|s| s.is_finite()).unwrap_or_default().clamp(-4.0, 16.0)
    }

    fn decode(&self, quickly: bool) -> Result<RawPhoto> {
        let params = RawDecodeParams::default();
        let quick = if quickly { self.quick(&params) } else { None };
        let (raw, samples) = match quick {
            Some((raw, samples)) => (raw, Some(samples)),
            None => {
                let raw = reading(|| Ok(self.decoder.raw_image(&self.source, &params, false)?));
                (raw?, None)
            }
        };
        // The decoder leaves `raw.orientation` unset, so take it from the metadata.
        let (info, turns) = (self.info().unwrap_or_default(), self.quarter_turns());
        guard(|| convert(raw, samples, self.brighter(), info, turns))
    }

    /// For Canon's files: what rawler knows about the photo without its samples,
    /// and the samples of its usable area, decoded here several times as quickly.
    /// `None` for all other files, and for those that only rawler reads.
    fn quick(&self, params: &RawDecodeParams) -> Option<(RawImage, Vec<u16>)> {
        let file = self.source.buf();
        if !cr3::is_canon(file) {
            return None;
        }
        let raw = reading(|| Ok(self.decoder.raw_image(&self.source, params, true)?)).ok()?;
        // Without samples rawler cannot measure how dark black is, when the file
        // does not say.
        let told = raw.blacklevel != BlackLevel::default();
        if !told || raw.cpp != 1 || !matches!(raw.photometric, Photometric::Cfa(_)) {
            return None;
        }
        let Area { x, y, width, height } = Area::of(&raw).ok()?;
        let sensor = (raw.width, raw.height);
        let samples = guard(|| Ok(cr3::samples(file, sensor, [x, y, width, height])));
        Some((raw, samples.ok()??))
    }
}

/// RAW files are untrusted input. A decoder panic becomes an ordinary error so
/// one damaged file cannot take the application down.
pub fn guard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(anyhow!("the decoder failed on this file; it may be damaged")))
}

/// The same for the decoder of RAW files, with its errors in plain words.
fn reading<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    guard(f).map_err(|e| match e.downcast_ref::<RawlerError>() {
        Some(RawlerError::Unsupported { make, .. }) if make.is_empty() => anyhow!(NOT_A_PHOTO),
        Some(RawlerError::Unsupported { what, make, model, .. }) => {
            anyhow!("photos like this from a {make} {model} are not supported yet ({what})")
        }
        Some(RawlerError::DecoderFailed(why)) if why.contains("EOF") => {
            anyhow!("the file ends before the image is complete")
        }
        Some(RawlerError::DecoderFailed(why)) => {
            anyhow!("the file seems to be damaged ({why})")
        }
        None => e,
    })
}

const NOT_A_PHOTO: &str = "the file is damaged, or is not a photo";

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

fn place(gps: &rawler::exif::ExifGPS) -> Option<Place> {
    let number = |r: &rawler::formats::tiff::Rational| f64::from(r.n) / f64::from(r.d.max(1));
    let three = |v: &[rawler::formats::tiff::Rational; 3]| [&v[0], &v[1], &v[2]].map(number);
    let below = if gps.gps_altitude_ref == Some(1) { -1.0 } else { 1.0 };
    Place::new(
        (three(gps.gps_latitude.as_ref()?), gps.gps_latitude_ref.as_deref().unwrap_or("N")),
        (three(gps.gps_longitude.as_ref()?), gps.gps_longitude_ref.as_deref().unwrap_or("E")),
        gps.gps_altitude.as_ref().map(|a| number(a) * below),
    )
}

/// Turns a RAW file into Adobe's open format, without loss and with a preview
/// inside.
pub fn to_dng(path: &Path) -> Result<Vec<u8>> {
    let source = RawSource::new(path).with_context(|| format!("cannot read {}", path.display()))?;
    ensure!(
        Picture::sniff(source.buf()).is_none_or(|f| f == ImageFormat::Tiff && !is_tiff(path)),
        "only RAW files can become DNG files, and this is a finished picture"
    );
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut out = std::io::Cursor::new(Vec::new());
    guard(|| {
        let params =
            ConvertParams { embedded: false, software: "PhotoMagic".into(), ..Default::default() };
        Ok(convert_raw_source(&source, &mut out, name.as_ref(), &params)?)
    })
    .context("this RAW file could not be turned into a DNG file")?;
    Ok(out.into_inner())
}

fn shutter_text(seconds: f32) -> String {
    if seconds > 0.0 && seconds < 0.4 {
        format!("1/{:.0}s", 1.0 / seconds)
    } else {
        format!("{seconds:.1}s")
    }
}

/// `samples` are those of the usable area, if they were not decoded by rawler.
fn convert(
    raw: RawImage,
    samples: Option<Vec<u16>>,
    brighter: f32,
    info: PhotoInfo,
    quarter_turns: u32,
) -> Result<RawPhoto> {
    let area = Area::of(&raw)?;
    let Area { width, height, .. } = area;
    let pixels = match &raw.photometric {
        Photometric::Cfa(config) => {
            let cfa = &config.cfa;
            if raw.cpp != 1 || cfa.width != 2 || cfa.height != 2 || !cfa.is_rgb() {
                bail!("only 2×2 RGB Bayer sensors are supported so far");
            }
            Pixels::Mosaic(mosaic(&raw, samples, cfa, area)?)
        }
        Photometric::LinearRaw if raw.cpp == 3 => light(&raw, brighter, area)?,
        _ => bail!("only photos in colour are supported so far"),
    };

    let green = raw.wb_coeffs[1];
    let wb = if green.is_finite() && green > 0.0 && raw.wb_coeffs[0].is_finite() {
        [raw.wb_coeffs[0] / green, 1.0, raw.wb_coeffs[2] / green]
    } else if raw.cpp == 3 {
        [1.0; 3]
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
        pixels,
        wb,
        xyz_to_cam,
        quarter_turns,
        reduced: 1.0,
        info,
    })
}

/// The usable part of a sensor.
#[derive(Clone, Copy)]
struct Area {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

impl Area {
    fn of(raw: &RawImage) -> Result<Self> {
        let (x, y, width, height) = match raw.crop_area.or(raw.active_area) {
            Some(r) => (r.p.x, r.p.y, r.d.w, r.d.h),
            None => (0, 0, raw.width, raw.height),
        };
        if width < 16 || height < 16 || x + width > raw.width || y + height > raw.height {
            bail!("the file reports an impossible image area");
        }
        Ok(Self { x, y, width, height })
    }
}

fn mosaic(
    raw: &RawImage,
    ready: Option<Vec<u16>>,
    colours: &rawler::CFA,
    area: Area,
) -> Result<Mosaic> {
    let Area { x, y, width, height } = area;
    let samples = match ready {
        Some(samples) => samples,
        None => {
            let source = raw.pixels_u16();
            if source.len() < raw.width * raw.height {
                bail!("the file ends before the image is complete");
            }
            let mut samples = vec![0u16; width * height];
            samples.par_chunks_exact_mut(width).enumerate().for_each(|(row, out)| {
                let start = (y + row) * raw.width + x;
                out.copy_from_slice(&source[start..start + width]);
            });
            samples
        }
    };

    // Levels are stored per tile position on the full sensor. Cropping by an
    // odd amount moves the tile, so look them up through the crop offset.
    let black = raw.blacklevel.shift(x, y).as_bayer_array();
    let white_full = raw.whitelevel.as_bayer_array();
    let position = |i: usize| (i / 2, i % 2);
    let white = std::array::from_fn(|i| {
        let (row, col) = position(i);
        white_full[((y + row) % 2) * 2 + (x + col) % 2]
    });
    let cfa = std::array::from_fn(|i| {
        let (row, col) = position(i);
        colours.color_at(y + row, x + col).min(2) as u32
    });
    let full = full::measure(&samples, width, black, white);
    Ok(Mosaic { samples, cfa, black, white, full })
}

/// Reads a photo that already has every colour everywhere, such as a merged one.
fn light(raw: &RawImage, brighter: f32, area: Area) -> Result<Pixels> {
    let source = raw.data.as_f32();
    if source.len() < raw.width * raw.height * 3 {
        bail!("the file ends before the image is complete");
    }
    if area.width.max(area.height) > LONGEST as usize {
        bail!("the photo is more than {LONGEST} pixels wide or high");
    }
    let level = |levels: &[f32], c: usize, usual: f32| {
        levels.get(c).or(levels.first()).copied().unwrap_or(usual)
    };
    let blacks: Vec<f32> = raw.blacklevel.levels.iter().map(|r| r.as_f32()).collect();
    let whites: Vec<f32> = raw.whitelevel.0.iter().map(|w| *w as f32).collect();
    let black: [f32; 3] = std::array::from_fn(|c| level(&blacks, c, 0.0));
    let scale: [f32; 3] =
        std::array::from_fn(|c| 1.0 / (level(&whites, c, 65535.0) - black[c]).max(1e-3));
    let gain = brighter.exp2();
    let mut pixels = vec![[f16::ZERO; 4]; area.width * area.height];
    pixels.par_chunks_exact_mut(area.width).enumerate().for_each(|(row, out)| {
        let start = ((area.y + row) * raw.width + area.x) * 3;
        let line = source[start..start + area.width * 3].as_chunks::<3>().0;
        for (out, from) in out.iter_mut().zip(line) {
            let v: [f32; 3] = std::array::from_fn(|c| (from[c] - black[c]) * scale[c]);
            let full = ((v[0].max(v[1]).max(v[2]) - 0.9) / 0.09).clamp(0.0, 1.0);
            let full = full * full * (3.0 - 2.0 * full);
            *out = [v[0] * gain, v[1] * gain, v[2] * gain, full].map(f16::from_f32);
        }
    });
    Ok(Pixels::Light(pixels))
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
    fn damaged_files_are_told_in_plain_words() {
        let says = |name: &str, bytes: &[u8]| {
            let path = std::env::temp_dir().join(format!("pm-{}-{name}", std::process::id()));
            std::fs::write(&path, bytes).unwrap();
            let photo = PhotoFile::open(&path).and_then(|f| f.decode());
            std::fs::remove_file(&path).unwrap();
            photo.err().map(|e| format!("{e:#}"))
        };
        let whole = sample::Sample::default().dng();
        assert_eq!(says("whole.dng", &whole), None);
        assert_eq!(says("empty.dng", b"").unwrap(), "the file is empty");
        assert_eq!(says("text.CR3", b"Dear diary").unwrap(), NOT_A_PHOTO);
        let half = says("half.dng", &whole[..whole.len() / 2]).unwrap();
        assert!(half.starts_with("the file "), "{half}");
        let other =
            sample::Sample { camera: ("Nobody".into(), "One".into()), ..Default::default() };
        // Whatever becomes of it, it does not crash.
        says("other.dng", &other.dng());
    }

    #[test]
    fn png_files_as_macos_writes_them_can_be_read() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(64, 48, image::Rgb([200, 100, 50]))
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let mut png = png.into_inner();
        // After the header. The third value should be 0. Its checksum is right.
        let note = [0, 0, 0, 4, b'c', b'I', b'C', b'P', 1, 13, 1, 0];
        let mut sum = flate2::Crc::new();
        sum.update(&note[4..]);
        let sum = sum.sum().to_be_bytes();
        png.splice(33..33, note.into_iter().chain(sum));
        let photo = opened("macos.png", &png).decode().unwrap();
        assert_eq!((photo.width, photo.height), (64, 48));
    }

    /// Writes a picture, and opens it as a photo.
    fn opened(name: &str, bytes: &[u8]) -> PhotoFile {
        let path = std::env::temp_dir().join(format!("pm-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let file = PhotoFile::open(&path);
        std::fs::remove_file(&path).unwrap();
        file.unwrap()
    }

    #[test]
    fn finished_pictures_open_in_their_own_colours() {
        use image::{ExtendedColorType, ImageEncoder};
        use moxcms::ColorProfile;
        let red = [[200u8, 40, 30]; 32 * 20].concat();
        let png = |profile: Option<ColorProfile>| {
            let mut bytes = Vec::new();
            let mut encoder = image::codecs::png::PngEncoder::new(&mut bytes);
            if let Some(profile) = profile {
                encoder.set_icc_profile(profile.encode().unwrap()).unwrap();
            }
            encoder.write_image(&red, 32, 20, ExtendedColorType::Rgb8).unwrap();
            opened("colours.png", &bytes).decode().unwrap()
        };
        for (profile, expected) in [
            (None, true),
            (Some(ColorProfile::new_srgb()), true),
            (Some(ColorProfile::new_display_p3()), false),
        ] {
            let photo = png(profile);
            let Pixels::Finished(Finished::Eight { pixels, srgb }) = &photo.pixels else {
                panic!("it should be kept as it is")
            };
            assert_eq!((pixels[0], *srgb), ([200, 40, 30, 255], expected));
        }
        // Others are converted, and the same numbers mean a stronger red in Adobe RGB.
        let photo = png(Some(ColorProfile::new_adobe_rgb()));
        let Pixels::Finished(Finished::Sixteen { pixels, srgb: false }) = &photo.pixels else {
            panic!("it should have been converted")
        };
        assert!(pixels[0][0].to_f32() > 0.82, "{:?}", pixels[0]);
    }

    #[test]
    fn floating_point_pictures_hold_light() {
        let image = image::Rgb32FImage::from_pixel(20, 20, image::Rgb([3.0, 3.0, 3.0]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::from(image).write_to(&mut bytes, ImageFormat::Tiff).unwrap();
        let file = opened("light.tif", bytes.get_ref());
        let Pixels::Light(pixels) = file.decode().unwrap().pixels else { panic!("not light") };
        assert!(pixels[0][..3].iter().all(|v| (v.to_f32() - 3.0).abs() < 0.02), "{:?}", pixels[0]);
    }

    #[test]
    fn a_file_that_was_cut_short_says_so() {
        let bytes = sample::Sample::default().dng();
        let photo = opened("short.dng", &bytes[..bytes.len() / 2]).decode();
        let problem = photo.err().unwrap().to_string();
        assert_eq!(problem, "the file ends before the image is complete");
    }

    #[test]
    fn a_damaged_file_is_an_error_not_a_crash() {
        let path = std::env::temp_dir().join(format!("pm-damaged-{}.cr3", std::process::id()));
        std::fs::write(&path, b"\0\0\0\x18ftypcrx \0\0\0\x01crx isom garbage").unwrap();
        let result = PhotoFile::open(&path).and_then(|f| f.decode());
        std::fs::remove_file(&path).unwrap();
        assert!(result.is_err());
    }
}
