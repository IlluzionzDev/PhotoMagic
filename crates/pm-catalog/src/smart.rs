//! Smart previews: small copies of RAW files that can be edited while the
//! originals are on a drive that is not connected.
//!
//! A copy is a smaller RAW, so it goes through the same steps as the original.
//! Each of the four colour planes is reduced on its own and stored as a grey
//! JPEG. A square root curve spreads the steps the way sensor noise does.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use half::f16;
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder};
use pm_raw::{Capture, Finished, Mosaic, PhotoInfo, Pixels, RawPhoto};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::ids::ContentId;
use crate::write_whole;

const MAGIC: &[u8; 8] = b"PMSMART1";
/// Long side of the copy. Half of this, once the colours are combined, is
/// enough to fill most screens.
const LONG_SIDE: u32 = 3840;
const QUALITY: u8 = 88;

/// Levels are stored from a little below black, as noise goes both ways, to a
/// little above white.
const BELOW: f32 = 0.01;
const RANGE: f32 = 1.05;
/// The levels the copy is unpacked to.
const BLACK: f32 = 1000.0;
const SCALE: f32 = 60_000.0;

#[derive(Serialize, Deserialize)]
struct Header {
    width: u32,
    height: u32,
    cfa: [u32; 4],
    wb: [f32; 3],
    xyz_to_cam: [[f32; 3]; 3],
    quarter_turns: u32,
    reduced: f32,
    camera: String,
    lens: String,
    iso: Option<u32>,
    shutter: Option<String>,
    aperture: Option<f32>,
    focal_length: Option<f32>,
    make: String,
    model: String,
    /// The length of each plane's JPEG.
    planes: [usize; 4],
    /// Set for photos that are not a mosaic, which take a single JPEG in colour.
    #[serde(default)]
    colour: Option<Colour>,
    /// How many times what the file calls white each kind of pixel holds when
    /// it is full. The planes are stored as parts of that.
    #[serde(default = "as_white")]
    full: [f32; 4],
}

fn as_white() -> [f32; 4] {
    [1.0; 4]
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Colour {
    Finished {
        srgb: bool,
    },
    /// Light, as a root of its share of the brightest there is.
    Light {
        peak: f32,
    },
}

/// Keeps the dark parts from being lost to rounding.
const ROOT: f32 = 3.0;

/// The folder where they are kept.
#[derive(Clone, Debug)]
pub struct SmartPreviews(pub PathBuf);

impl SmartPreviews {
    pub fn path(&self, id: ContentId) -> PathBuf {
        let name = id.to_string();
        self.0.join(&name[..2]).join(format!("{name}.pmsmart"))
    }

    pub fn has(&self, id: ContentId) -> bool {
        self.path(id).is_file()
    }

    pub fn make(&self, id: ContentId, raw: &RawPhoto) -> Result<()> {
        let path = self.path(id);
        std::fs::create_dir_all(path.parent().unwrap_or(&self.0))?;
        write_whole(&path, &pack(raw)?)
    }

    pub fn load(&self, id: ContentId) -> Result<RawPhoto> {
        let bytes = std::fs::read(self.path(id)).context("there is no smart preview")?;
        unpack(&bytes).context("the smart preview is damaged")
    }

    pub fn remove(&self, id: ContentId) {
        let _ = std::fs::remove_file(self.path(id));
    }
}

/// What would be loaded from a smart preview of this photo.
pub fn smart_copy(raw: &RawPhoto) -> Result<RawPhoto> {
    unpack(&pack(raw)?)
}

/// Opens a photo, falling back to its smart preview if the file is not there.
/// Also says whether that was needed.
pub fn open_either(path: &Path, id: ContentId, smart: &SmartPreviews) -> Result<(RawPhoto, bool)> {
    let original = pm_raw::PhotoFile::open(path).and_then(|f| f.decode());
    match original {
        Ok(raw) => Ok((raw, false)),
        Err(_) if !path.exists() && smart.has(id) => Ok((smart.load(id)?, true)),
        Err(e) => Err(e),
    }
}

/// How much each source sample counts towards one of the target, for one
/// direction of one plane: the first sample, then the weights.
fn weights(from: usize, to: usize, offset: usize) -> Vec<(usize, Vec<f32>)> {
    // Positions are measured on the whole sensor, so that the colours of the
    // copy line up just like those of the original.
    let scale = from as f32 / to as f32;
    let last = from - 1;
    (0..to)
        .map(|i| {
            let at = (2.0 * i as f32 + offset as f32 + 0.5) * scale;
            let centre = (at - offset as f32 - 0.5) / 2.0;
            let reach = scale.max(1.0);
            let first = (centre - reach).ceil().max(0.0) as usize;
            let end = ((centre + reach).floor() as usize).min(last);
            let first = first.min(end);
            let weigh = |k: usize| (1.0 - (k as f32 - centre).abs() / reach).max(1e-4);
            let raw: Vec<f32> = (first..=end).map(weigh).collect();
            let sum: f32 = raw.iter().sum();
            (first, raw.into_iter().map(|w| w / sum).collect())
        })
        .collect()
}

/// The colours of a photo that is no mosaic, smaller and as a JPEG.
fn pack_colour(raw: &RawPhoto) -> Result<(Vec<u8>, (u32, u32), Colour)> {
    use fast_image_resize as resize;
    use resize::{PixelType, images::Image};
    let decode = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    let encode =
        |v: f32| if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    let flat = |light: Vec<[f32; 3]>| light.into_flattened();
    let (light, colour) = match &raw.pixels {
        Pixels::Mosaic(_) => bail!("a mosaic is kept in planes"),
        Pixels::Light(pixels) => {
            let read = |p: &[f16; 4]| [p[0], p[1], p[2]].map(|v| v.to_f32().max(0.0));
            let light: Vec<_> = pixels.par_iter().map(read).collect();
            let peak = light.par_iter().map(|p| p[0].max(p[1]).max(p[2])).reduce(|| 1.0, f32::max);
            (flat(light), Colour::Light { peak })
        }
        Pixels::Finished(Finished::Eight { pixels, srgb }) => {
            let table: [f32; 256] = std::array::from_fn(|i| decode(i as f32 / 255.0));
            let read = |p: &[u8; 4]| [p[0], p[1], p[2]].map(|v| table[usize::from(v)]);
            (flat(pixels.par_iter().map(read).collect()), Colour::Finished { srgb: *srgb })
        }
        Pixels::Finished(Finished::Sixteen { pixels, srgb }) => {
            let read = |p: &[f16; 4]| [p[0], p[1], p[2]].map(|v| decode(v.to_f32()));
            (flat(pixels.par_iter().map(read).collect()), Colour::Finished { srgb: *srgb })
        }
    };
    let scale = (raw.width.max(raw.height) as f32 / LONG_SIDE as f32).max(1.0);
    let side = |v: u32| ((v as f32 / scale).round() as u32).max(16);
    let (width, height) = (side(raw.width), side(raw.height));
    let bytes = light.into_iter().flat_map(f32::to_ne_bytes).collect();
    let source = Image::from_vec_u8(raw.width, raw.height, bytes, PixelType::F32x3)?;
    let mut small = Image::new(width, height, PixelType::F32x3);
    let method = resize::ResizeAlg::Convolution(resize::FilterType::Bilinear);
    let options = resize::ResizeOptions::new().resize_alg(method);
    resize::Resizer::new().resize(&source, &mut small, &options)?;
    let code = |v: &[u8; 4]| {
        let v = f32::from_ne_bytes(*v);
        let v = match colour {
            Colour::Finished { .. } => encode(v.clamp(0.0, 1.0)),
            Colour::Light { peak } => (v / peak).clamp(0.0, 1.0).powf(1.0 / ROOT),
        };
        (v * 255.0).round() as u8
    };
    let codes: Vec<u8> = small.buffer().as_chunks::<4>().0.par_iter().map(code).collect();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, QUALITY + 4).write_image(
        &codes,
        width,
        height,
        ExtendedColorType::Rgb8,
    )?;
    Ok((jpeg, (width, height), colour))
}

fn unpack_colour(jpeg: &[u8], size: (u32, u32), colour: Colour) -> Result<Pixels> {
    let image = image::load_from_memory(jpeg)?.into_rgba8();
    ensure!(image.dimensions() == size, "wrong size");
    let codes = image.as_raw().as_chunks::<4>().0;
    Ok(match colour {
        Colour::Finished { srgb } => {
            Pixels::Finished(Finished::Eight { pixels: codes.to_vec(), srgb })
        }
        Colour::Light { peak } => {
            let levels: [f16; 256] =
                std::array::from_fn(|i| f16::from_f32((i as f32 / 255.0).powf(ROOT) * peak));
            let light = |p: &[u8; 4]| {
                let [r, g, b, _] = p.map(|v| levels[usize::from(v)]);
                [r, g, b, f16::ZERO]
            };
            Pixels::Light(codes.par_iter().map(light).collect())
        }
    })
}

fn pack(raw: &RawPhoto) -> Result<Vec<u8>> {
    let Some(mosaic) = raw.mosaic() else {
        let (jpeg, (width, height), colour) = pack_colour(raw)?;
        let header = Header {
            width,
            height,
            reduced: raw.reduced * raw.width as f32 / width as f32,
            planes: [jpeg.len(), 0, 0, 0],
            colour: Some(colour),
            ..Header::of(raw)
        };
        return assemble(&header, &[jpeg]);
    };
    let long = raw.width.max(raw.height);
    let scale = (long as f32 / LONG_SIDE as f32).max(1.0);
    let half = |side: u32| ((side as f32 / scale / 2.0).round() as usize).max(8);
    let (width, height) = (half(raw.width), half(raw.height));
    let (from_width, from_height) = (raw.width as usize / 2, raw.height as usize / 2);
    let stride = raw.width as usize;
    let plane = |position: usize| -> Result<Vec<u8>> {
        let (row, column) = (position / 2, position % 2);
        let (across, down) =
            (weights(from_width, width, column), weights(from_height, height, row));
        let (black, full) = (mosaic.black[position], mosaic.full[position]);
        let level = 1.0 / (full - black).max(1.0);
        let mut narrow = vec![0f32; width * from_height];
        narrow.par_chunks_exact_mut(width).enumerate().for_each(|(y, out)| {
            let line = &mosaic.samples[(y * 2 + row) * stride..][..stride];
            for (out, (first, weights)) in out.iter_mut().zip(&across) {
                let sample = |k: usize| f32::from(line[(first + k) * 2 + column]);
                let sum: f32 = weights.iter().enumerate().map(|(k, w)| sample(k) * w).sum();
                *out = (sum - black) * level;
            }
        });
        let mut codes = vec![0u8; width * height];
        codes.par_chunks_exact_mut(width).enumerate().for_each(|(y, out)| {
            let (first, weights) = &down[y];
            for (x, out) in out.iter_mut().enumerate() {
                let sum: f32 = weights
                    .iter()
                    .enumerate()
                    .map(|(k, w)| narrow[(first + k) * width + x] * w)
                    .sum();
                *out = (((sum + BELOW) / RANGE).clamp(0.0, 1.0).sqrt() * 255.0).round() as u8;
            }
        });
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, QUALITY).write_image(
            &codes,
            width as u32,
            height as u32,
            ExtendedColorType::L8,
        )?;
        Ok(jpeg)
    };
    let planes = (0..4).into_par_iter().map(plane).collect::<Result<Vec<_>>>()?;
    let header = Header {
        width: width as u32 * 2,
        height: height as u32 * 2,
        cfa: mosaic.cfa,
        full: std::array::from_fn(|i| {
            (mosaic.full[i] - mosaic.black[i]) / (mosaic.white[i] - mosaic.black[i]).max(1.0)
        }),
        reduced: raw.reduced * raw.width as f32 / (width * 2) as f32,
        planes: std::array::from_fn(|i| planes[i].len()),
        ..Header::of(raw)
    };
    assemble(&header, &planes)
}

impl Header {
    /// What does not depend on the size of the copy.
    fn of(raw: &RawPhoto) -> Self {
        let info = raw.info.clone();
        Self {
            width: raw.width,
            height: raw.height,
            cfa: [0; 4],
            wb: raw.wb,
            xyz_to_cam: raw.xyz_to_cam,
            quarter_turns: raw.quarter_turns,
            reduced: raw.reduced,
            camera: info.camera,
            lens: info.lens,
            iso: info.iso,
            shutter: info.shutter,
            aperture: info.aperture,
            focal_length: info.focal_length,
            make: info.capture.make,
            model: info.capture.model,
            planes: [0; 4],
            colour: None,
            full: as_white(),
        }
    }
}

fn assemble(header: &Header, planes: &[Vec<u8>]) -> Result<Vec<u8>> {
    let header = serde_json::to_vec(header)?;
    let mut out = MAGIC.to_vec();
    out.extend((header.len() as u32).to_le_bytes());
    out.extend(header);
    planes.iter().for_each(|p| out.extend(p));
    Ok(out)
}

fn unpack(bytes: &[u8]) -> Result<RawPhoto> {
    ensure!(bytes.starts_with(MAGIC), "it is something else");
    let length = bytes.get(8..12).context("it is too short")?;
    let length = u32::from_le_bytes(length.try_into()?) as usize;
    let header: Header = serde_json::from_slice(bytes.get(12..12 + length).context("too short")?)?;
    let (width, height) = (header.width as usize / 2, header.height as usize / 2);
    ensure!((8..20_000).contains(&width) && (8..20_000).contains(&height), "impossible size");
    let mut at = 12 + length;
    let mut jpegs = Vec::new();
    for size in header.planes {
        jpegs.push(at.checked_add(size).and_then(|end| bytes.get(at..end)).context("too short")?);
        at += size;
    }
    if let Some(colour) = header.colour {
        let pixels = unpack_colour(jpegs[0], (header.width, header.height), colour)?;
        return Ok(header.photo(pixels));
    }
    let level = |code: u8| {
        let value = (f32::from(code) / 255.0).powi(2) * RANGE - BELOW;
        // Blown out stays blown out, whatever the JPEG made of it.
        let value = if value > 0.975 { 1.0 } else { value };
        (BLACK + value * SCALE).round() as u16
    };
    let levels: [u16; 256] = std::array::from_fn(|code| level(code as u8));
    let planes = jpegs
        .par_iter()
        .map(|jpeg| {
            let image = image::load_from_memory(jpeg)?.into_luma8();
            ensure!((image.width(), image.height()) == (width as u32, height as u32), "wrong size");
            Ok(image.into_raw())
        })
        .collect::<Result<Vec<_>>>()?;
    let mut samples = vec![0u16; width * height * 4];
    samples.par_chunks_exact_mut(width * 2).enumerate().for_each(|(y, line)| {
        for (x, out) in line.iter_mut().enumerate() {
            let code = planes[y % 2 * 2 + x % 2][y / 2 * width + x / 2];
            *out = levels[usize::from(code)];
        }
    });
    let white = header.full.map(|full| BLACK + SCALE / full.clamp(0.25, 8.0));
    let (black, full) = ([BLACK; 4], [BLACK + SCALE; 4]);
    let pixels = Pixels::Mosaic(Mosaic { samples, cfa: header.cfa, black, white, full });
    Ok(header.photo(pixels))
}

impl Header {
    fn photo(self, pixels: Pixels) -> RawPhoto {
        RawPhoto {
            width: self.width,
            height: self.height,
            pixels,
            wb: self.wb,
            xyz_to_cam: self.xyz_to_cam,
            quarter_turns: self.quarter_turns,
            reduced: self.reduced,
            info: PhotoInfo {
                camera: self.camera,
                lens: self.lens,
                iso: self.iso,
                shutter: self.shutter,
                aperture: self.aperture,
                focal_length: self.focal_length,
                capture: Capture { make: self.make, model: self.model, ..Default::default() },
                place: None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    /// A slope from dark to light with a different level in each colour.
    fn photo(width: u32, height: u32) -> RawPhoto {
        let samples = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| {
                let colour = [1.0, 0.8, 0.8, 0.5][(y % 2 * 2 + x % 2) as usize];
                512 + (x as f32 / width as f32 * colour * 15_000.0) as u16
            })
            .collect();
        RawPhoto {
            width,
            height,
            pixels: Pixels::Mosaic(Mosaic {
                samples,
                cfa: [0, 1, 1, 2],
                black: [512.0; 4],
                white: [15_512.0; 4],
                full: [15_512.0; 4],
            }),
            wb: [2.0, 1.0, 1.5],
            xyz_to_cam: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            quarter_turns: 1,
            reduced: 1.0,
            info: PhotoInfo { iso: Some(400), ..Default::default() },
        }
    }

    #[test]
    fn a_smaller_copy_keeps_light_beyond_white() {
        // The sensor holds a third more than the file calls white.
        let mut raw = photo(1600, 1200);
        let Pixels::Mosaic(mosaic) = &mut raw.pixels else { unreachable!("it is a mosaic") };
        mosaic.white = [11_762.0; 4];
        let copy = smart_copy(&raw).unwrap();
        let small = copy.mosaic().unwrap();
        let (width, part) = (copy.width as usize, |m: &Mosaic, i: usize| {
            (m.full[i] - m.black[i]) / (m.white[i] - m.black[i])
        });
        for position in 0..4 {
            assert!((part(small, position) - 15_000.0 / 11_250.0).abs() < 1e-3);
            for x in [100usize, 800, 1400, 1500] {
                let (x, y) = (x + position % 2, 600 + position / 2);
                let read = |m: &Mosaic, at: usize, i: usize| {
                    (f32::from(m.samples[at]) - m.black[i]) / (m.white[i] - m.black[i])
                };
                let have = read(small, y * width + x, position);
                let colour = [1.0, 0.8, 0.8, 0.5][position];
                let want = (x as f32 + 0.5) / 1600.0 * colour * 15_000.0 / 11_250.0;
                assert!((have - want).abs() < 0.016, "{position} at {x}: {have} not {want}");
            }
        }
    }

    #[test]
    fn a_smaller_copy_has_the_same_light_and_colour() {
        let scratch = Scratch::new("smart");
        let store = SmartPreviews(scratch.0.clone());
        let id = ContentId([3; 16]);
        assert!(!store.has(id) && store.load(id).is_err());
        store.make(id, &photo(6000, 4000)).unwrap();
        let copy = store.load(id).unwrap();
        assert_eq!((copy.width, copy.height, copy.quarter_turns), (3840, 2560, 1));
        assert!((copy.reduced - 1.5625).abs() < 1e-4);
        let mosaic = copy.mosaic().unwrap();
        assert_eq!((copy.info.iso, mosaic.cfa), (Some(400), [0, 1, 1, 2]));
        for position in 0..4 {
            for x in [100usize, 1000, 2500, 3800] {
                let x = x + position % 2;
                let y = 1000 + position / 2;
                let have = (f32::from(mosaic.samples[y * 3840 + x]) - BLACK) / SCALE;
                let colour = [1.0, 0.8, 0.8, 0.5][position];
                let want = (x as f32 + 0.5) / 3840.0 * colour;
                assert!((have - want).abs() < 0.012, "{position} at {x}: {have} not {want}");
            }
        }
        store.remove(id);
        assert!(!store.has(id));
    }

    #[test]
    fn photos_that_are_no_mosaic_are_kept_too() {
        let (width, height) = (5000u32, 40u32);
        let slope = |peak: f32| move |i: u32| (i % width) as f32 / width as f32 * peak;
        let light = |i: u32| [slope(6.0)(i), slope(3.0)(i), 0.01, 0.0].map(f16::from_f32);
        let raw = RawPhoto {
            width,
            height,
            pixels: Pixels::Light((0..width * height).map(light).collect()),
            ..photo(16, 16)
        };
        let copy = unpack(&pack(&raw).unwrap()).unwrap();
        assert_eq!((copy.width, copy.height), (3840, 31));
        let Pixels::Light(pixels) = &copy.pixels else { panic!("not light") };
        for x in [300, 1900, 3600] {
            let have = pixels[3840 * 10 + x][0].to_f32();
            let want = x as f32 / 3840.0 * 6.0;
            assert!((have / want - 1.0).abs() < 0.05, "{have} not {want}");
        }
        let pixels = vec![[200, 100, 50, 255]; (width * height) as usize];
        let finished = Finished::Eight { pixels, srgb: false };
        let raw = RawPhoto { pixels: Pixels::Finished(finished), ..raw };
        let copy = unpack(&pack(&raw).unwrap()).unwrap();
        let Pixels::Finished(Finished::Eight { pixels, srgb: false }) = &copy.pixels else {
            panic!("not finished")
        };
        assert!(pixels[5000].iter().zip([200u8, 100, 50, 255]).all(|(a, b)| a.abs_diff(b) <= 2));
    }

    #[test]
    fn small_photos_keep_their_size_and_damage_is_an_error() {
        let packed = pack(&photo(400, 300)).unwrap();
        assert_eq!(unpack(&packed).unwrap().width, 400);
        for end in [0, 8, 40, 700, packed.len() - 10] {
            let _ = unpack(&packed[..end]).map(|_| panic!("{end} bytes were enough"));
        }
    }
}
