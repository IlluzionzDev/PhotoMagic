//! Work on a finished picture before it goes into a file.

use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Context, Result, ensure};
use fast_image_resize as resize;
use fast_image_resize::PixelType;
use fast_image_resize::images::Image;
use moxcms::{ColorProfile, DataColorSpace};
use pm_engine::{Output, Still};
use rayon::prelude::*;

use crate::formats::gain::OFFSET;
use crate::{ColourSpace, ExportOptions, Medium, Sharpen, Strength};

/// With 16 bits for each colour, encoded like sRGB until it is converted.
pub type Picture = Still<u16>;

const BRIGHTNESS: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// Averages light rather than encoded values, which would darken fine detail.
pub(crate) fn resized(
    picture: Picture,
    (width, height): (u32, u32),
    deep: bool,
) -> Result<Picture> {
    if (width, height) == (picture.width, picture.height) {
        return Ok(picture);
    }
    let method = resize::ResizeAlg::Convolution(resize::FilterType::Lanczos3);
    let options = resize::ResizeOptions::new().resize_alg(method);
    // Dark parts of light need more than 16 bits, unless 8 are left in the end.
    if deep {
        let mut light = Image::new(picture.width, picture.height, PixelType::F32x3);
        let decode = decoder();
        let out = light.buffer_mut().par_chunks_exact_mut(4).zip(&picture.rgb);
        out.for_each(|(out, v)| out.copy_from_slice(&decode[usize::from(*v)].to_ne_bytes()));
        drop(picture);
        let mut small = Image::new(width, height, PixelType::F32x3);
        resize::Resizer::new().resize(&light, &mut small, &options)?;
        drop(light);
        let number = |v: &[u8]| {
            let v = f32::from_ne_bytes(v.try_into().expect("four bytes")).clamp(0.0, 1.0);
            (encode(v) * 65535.0).round() as u16
        };
        let rgb = small.buffer().par_chunks_exact(4).map(number).collect();
        return Ok(Picture { width, height, rgb });
    }
    // Where it is, with no copy of anything this large.
    let Picture { width: wide, height: high, rgb: mut light } = picture;
    mapped(&mut light, wide, |part| srgb().forward_map_inplace(part))?;
    let from = Image::from_slice_u8(wide, high, bytemuck::cast_slice_mut(&mut light), THREE)?;
    let mut small = Image::new(width, height, THREE);
    resize::Resizer::new().resize(&from, &mut small, &options)?;
    drop(light);
    let mut rgb: Vec<u16> = bytemuck::pod_collect_to_vec(small.buffer());
    mapped(&mut rgb, width, |part| srgb().backward_map_inplace(part))?;
    Ok(Picture { width, height, rgb })
}

/// Three numbers of 16 bits for a pixel.
const THREE: PixelType = PixelType::U16x3;

/// Between numbers encoded like sRGB and light. Making the tables takes a
/// while, so they are made once.
fn srgb() -> &'static resize::PixelComponentMapper {
    static TABLES: OnceLock<resize::PixelComponentMapper> = OnceLock::new();
    TABLES.get_or_init(resize::create_srgb_mapper)
}

/// Changes all numbers of a picture, a few rows on each processor core.
fn mapped(
    numbers: &mut [u16],
    width: u32,
    change: impl Fn(&mut Image<'_>) -> Result<(), resize::MappingError> + Sync,
) -> Result<()> {
    const ROWS: usize = 32;
    let row = width as usize * 3;
    numbers.par_chunks_mut(row * ROWS).try_for_each(|part| {
        let rows = (part.len() / row) as u32;
        let mut part = Image::from_slice_u8(width, rows, bytemuck::cast_slice_mut(part), THREE)?;
        Ok(change(&mut part)?)
    })
}

pub(crate) fn decode(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

pub(crate) fn encode(v: f32) -> f32 {
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// How much brighter than an ordinary picture each part may shine.
pub struct Gain {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// What 255 means, in stops. 0 is no change.
    pub(crate) most: f32,
    pub(crate) map: Vec<u8>,
}

/// Compares two drawings of a photo, of which the second goes up to `peak` times
/// white. `None` if there is nothing to gain. The map is no larger than they are.
pub(crate) fn gain(
    plain: &Picture,
    bright: &Picture,
    peak: f32,
    (width, height): (u32, u32),
) -> Option<Gain> {
    let light = decoder();
    let brightness = |p: &[u16], i: usize| -> f32 {
        (0..3).map(|c| light[usize::from(p[i * 3 + c])] * BRIGHTNESS[c]).sum()
    };
    // The pixels that one of the map stands for.
    let span = |i: u32, of: u32, all: u32| {
        let edge = |i: u32| (u64::from(i) * u64::from(all) / u64::from(of)) as usize;
        edge(i)..edge(i + 1).max(edge(i) + 1)
    };
    let row = |y: u32| -> Vec<f32> {
        let rows = span(y, height, plain.height);
        let one = |x: u32| {
            let columns = span(x, width, plain.width);
            let count = (rows.len() * columns.len()) as f32;
            let of = |y: usize| y * plain.width as usize;
            let all = rows.clone().flat_map(|y| columns.clone().map(move |x| of(y) + x));
            let (a, b) = all.fold((0.0, 0.0), |(a, b), i| {
                (a + brightness(&plain.rgb, i), b + brightness(&bright.rgb, i) * peak)
            });
            let stops = ((b / count + OFFSET) / (a / count + OFFSET)).log2();
            stops.max(0.0)
        };
        (0..width).map(one).collect()
    };
    let stops: Vec<f32> = (0..height).into_par_iter().flat_map_iter(row).collect();
    let most = stops.iter().copied().fold(0.0, f32::max);
    if most < 0.05 {
        return None;
    }
    let map = stops.iter().map(|v| (v / most * 255.0).round() as u8).collect();
    Some(Gain { width, height, most, map })
}

/// The light that each number encoded like sRGB stands for.
fn decoder() -> &'static [f32] {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    TABLE.get_or_init(|| (0..=u16::MAX).map(|v| decode(f32::from(v) / 65535.0)).collect())
}

/// The radius in pixels, and how strongly edges are lifted.
fn sharpening(sharpen: Sharpen, resolution: u32) -> (f32, f32) {
    let step = |low, standard, high| match sharpen.strength {
        Strength::Low => low,
        Strength::Standard => standard,
        Strength::High => high,
    };
    // On paper it is the size of an edge in millimetres that matters.
    let on_paper = (resolution as f32 / 300.0).clamp(0.5, 2.5);
    match sharpen.medium {
        Medium::Screen => (0.6, step(0.3, 0.6, 1.0)),
        Medium::Matte => (1.1 * on_paper, step(0.5, 0.9, 1.5)),
        Medium::Glossy => (0.85 * on_paper, step(0.4, 0.7, 1.1)),
    }
}

/// Makes up for the softness that comes from resizing and from paper. Only
/// brightness is sharpened, so edges get no colour.
pub(crate) fn sharpened(picture: &mut Picture, sharpen: Sharpen, resolution: u32) {
    let (radius, amount) = sharpening(sharpen, resolution);
    let (width, height) = (picture.width as usize, picture.height as usize);
    let reach = (radius * 3.0).ceil() as usize;
    let bell = |i: usize| (-0.5 * (i as f32 / radius).powi(2)).exp();
    let sum: f32 = bell(0) + 2.0 * (1..=reach).map(bell).sum::<f32>();
    let weights: Vec<f32> = (0..=reach).map(|i| bell(i) / sum).collect();

    let bright = |p: &[u16]| (0..3).map(|c| f32::from(p[c]) * BRIGHTNESS[c]).sum::<f32>() / 65535.0;
    let plain: Vec<f32> = picture.rgb.par_chunks_exact(3).map(bright).collect();
    let mut across = vec![0.0f32; plain.len()];
    across.par_chunks_exact_mut(width).zip(plain.par_chunks_exact(width)).for_each(
        |(out, line)| {
            for (x, out) in out.iter_mut().enumerate() {
                *out = weights[0] * line[x];
                for (i, w) in weights.iter().enumerate().skip(1) {
                    *out += w * (line[x.saturating_sub(i)] + line[(x + i).min(width - 1)]);
                }
            }
        },
    );
    let rows = picture.rgb.par_chunks_exact_mut(width * 3).enumerate();
    rows.for_each_init(Vec::new, |blurred: &mut Vec<f32>, (y, line)| {
        let row = |y: usize| &across[y * width..][..width];
        blurred.clear();
        blurred.extend(row(y).iter().map(|v| v * weights[0]));
        for (i, w) in weights.iter().enumerate().skip(1) {
            let (above, below) = (row(y.saturating_sub(i)), row((y + i).min(height - 1)));
            for ((out, a), b) in blurred.iter_mut().zip(above).zip(below) {
                *out += w * (a + b);
            }
        }
        for ((p, soft), own) in
            line.as_chunks_mut::<3>().0.iter_mut().zip(&*blurred).zip(&plain[y * width..])
        {
            let detail = own - soft;
            // Strong edges are held back, which prevents halos.
            let change = amount * detail / (1.0 + 4.0 * detail.abs()) * 65535.0;
            *p = p.map(|v| (f32::from(v) + change).round().clamp(0.0, 65535.0) as u16);
        }
    });
}

/// The ICC profile of a colour space.
pub(crate) fn profile_of(space: &ColourSpace) -> Result<ColorProfile> {
    Ok(match space {
        ColourSpace::Srgb => ColorProfile::new_srgb(),
        ColourSpace::DisplayP3 => ColorProfile::new_display_p3(),
        ColourSpace::AdobeRgb => ColorProfile::new_adobe_rgb(),
        ColourSpace::ProPhoto => ColorProfile::new_pro_photo_rgb(),
        ColourSpace::Rec2020 => ColorProfile::new_bt2020(),
        ColourSpace::Profile(path) => return read_profile(path),
    })
}

fn any_profile(path: &Path) -> Result<ColorProfile> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let bytes = std::fs::read(path).with_context(|| format!("the profile {name} is not there"))?;
    let profile = ColorProfile::new_from_slice(&bytes).ok();
    profile.with_context(|| format!("{name} is not a colour profile"))
}

fn read_profile(path: &Path) -> Result<ColorProfile> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let profile = any_profile(path)?;
    ensure!(
        profile.color_space == DataColorSpace::Rgb,
        "{name} is not for RGB pictures, which is what exports are"
    );
    Ok(profile)
}

/// The bytes that go into a file. A profile of the user's goes in as it is.
pub(crate) fn profile_bytes(space: &ColourSpace) -> Result<Vec<u8>> {
    match space {
        ColourSpace::Profile(path) => {
            read_profile(path)?;
            Ok(std::fs::read(path)?)
        }
        space => {
            let built = profile_of(space)?.encode().ok();
            let mut bytes = built.context("cannot build the colour profile")?;
            // Many readers of PNG files ignore a profile of any other length.
            bytes.resize(bytes.len().next_multiple_of(4), 0);
            let length = bytes.len() as u32;
            bytes[..4].copy_from_slice(&length.to_be_bytes());
            Ok(bytes)
        }
    }
}

/// From the colours it was drawn in to those of the file. Formats that only name
/// their colours all spread brightness like sRGB.
pub(crate) fn convert(picture: &mut Picture, options: &ExportOptions) -> Result<()> {
    let space = options.colours();
    if matches!(space, ColourSpace::Srgb | ColourSpace::DisplayP3) {
        return Ok(());
    }
    let mut to = profile_of(&space)?;
    if options.format.names_colours() {
        let curve = ColorProfile::new_srgb();
        (to.red_trc, to.green_trc, to.blue_trc) = (curve.red_trc, curve.green_trc, curve.blue_trc);
        to.cicp = None;
    }
    let output = Output::new(to, options.perceptual)?;
    let convert = output.converter()?;
    let row = picture.width as usize * 3;
    let rows = picture.rgb.par_chunks_exact_mut(row);
    rows.try_for_each_init(Vec::new, |before, row| convert(row, before))
}

/// The colours that an export ends up with, for showing them beforehand.
pub fn output_of(space: &ColourSpace, perceptual: bool) -> Result<Output> {
    let profile = match space {
        // Printers often have profiles that files cannot use.
        ColourSpace::Profile(path) => any_profile(path)?,
        named => profile_of(named)?,
    };
    Output::new(profile, perceptual)
}

/// PCG hash (Jarzynski and Olano, 2020).
fn hash(mut v: [u32; 3]) -> [u32; 3] {
    v = v.map(|x| x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223));
    for _ in 0..2 {
        v[0] = v[0].wrapping_add(v[1].wrapping_mul(v[2]));
        v[1] = v[1].wrapping_add(v[2].wrapping_mul(v[0]));
        v[2] = v[2].wrapping_add(v[0].wrapping_mul(v[1]));
        v = v.map(|x| x ^ (x >> 16));
    }
    v
}

/// Rounds to 8 bits, with the same noise against bands in smooth skies as
/// `finish.wgsl`.
pub(crate) fn rounded(picture: &Picture) -> Still {
    let row = picture.width as usize * 3;
    let mut rgb = vec![0u8; picture.rgb.len()];
    let rows = rgb.par_chunks_exact_mut(row).zip(picture.rgb.par_chunks_exact(row)).enumerate();
    rows.for_each(|(y, (out, from))| {
        let pixels = out.as_chunks_mut::<3>().0.iter_mut().zip(from.as_chunks::<3>().0);
        for (x, (out, from)) in pixels.enumerate() {
            let noise = hash([x as u32, y as u32, 7]);
            for c in 0..3 {
                let value = f32::from(from[c]) / 257.0;
                // Pure black and white stay pure.
                let pure = value <= 0.0 || value >= 254.4;
                // Half a step either way, so areas keep the light they had.
                let n = if pure { 0.0 } else { (noise[c] >> 8) as f32 / 16_777_216.0 - 0.5 };
                out[c] = (value + n).round().clamp(0.0, 255.0) as u8;
            }
        }
    });
    Still { width: picture.width, height: picture.height, rgb }
}

#[cfg(test)]
mod tests {
    use moxcms::{Layout, TransformOptions};

    use super::*;

    fn checks(width: u32, height: u32) -> Picture {
        // Black and white pixels alternate, so the average light is one half.
        let level = |i: u32| if (i % width + i / width).is_multiple_of(2) { u16::MAX } else { 0 };
        Picture { width, height, rgb: (0..width * height).flat_map(|i| [level(i); 3]).collect() }
    }

    #[test]
    fn shrinking_preserves_brightness() {
        for deep in [false, true] {
            let small = resized(checks(400, 200), (40, 20), deep).unwrap();
            assert_eq!((small.width, small.height), (40, 20));
            // Half the light is 188 when encoded, not 128.
            let centre = rounded(&small).rgb[(10 * 40 + 20) * 3];
            assert!((186..=190).contains(&centre), "{centre}");
        }
    }

    #[test]
    fn sharpening_lifts_edges_and_leaves_flat_areas_alone() {
        let edge = |x: u32| if x < 32 { 20_000u16 } else { 40_000 };
        let rgb = (0..64 * 64).flat_map(|i| [edge(i % 64); 3]).collect();
        let mut last = 0;
        for strength in [Strength::Low, Strength::Standard, Strength::High] {
            let mut picture = Picture { width: 64, height: 64, rgb: Vec::clone(&rgb) };
            sharpened(&mut picture, Sharpen { medium: Medium::Matte, strength }, 300);
            let at = |x: usize| picture.rgb[(30 * 64 + x) * 3];
            assert_eq!((at(5), at(60)), (20_000, 40_000));
            assert!(at(31) < 20_000 && at(32) > 40_000 + last, "{} {}", at(31), at(32));
            last = at(32) - 40_000;
        }
    }

    #[test]
    fn other_colour_spaces_mean_the_same_colour() {
        // A red that both spaces can hold, as the numbers of each.
        let red = [48_000u16, 14_000, 12_000];
        let mut picture = Picture { width: 16, height: 4, rgb: red.repeat(64) };
        let options = ExportOptions { space: ColourSpace::AdobeRgb, ..Default::default() };
        convert(&mut picture, &options).unwrap();
        let there = [picture.rgb[0], picture.rgb[1], picture.rgb[2]];
        assert!(there != red);
        let back = ColorProfile::new_adobe_rgb()
            .create_transform_16bit(
                Layout::Rgb,
                &ColorProfile::new_display_p3(),
                Layout::Rgb,
                TransformOptions::default(),
            )
            .unwrap();
        let mut again = [0u16; 3];
        back.transform(&there, &mut again).unwrap();
        assert!(again.iter().zip(red).all(|(a, b)| a.abs_diff(b) < 200), "{again:?} {there:?}");
    }

    #[test]
    fn profiles_follow_the_rules() {
        for (space, _) in &ColourSpace::NAMED {
            let bytes = profile_bytes(space).unwrap();
            assert_eq!(bytes.len() % 4, 0);
            assert_eq!(bytes[..4], (bytes.len() as u32).to_be_bytes());
            assert!(ColorProfile::new_from_slice(&bytes).is_ok(), "{space:?}");
        }
        let gone = ColourSpace::Profile("/no/such.icc".into());
        assert!(profile_bytes(&gone).unwrap_err().to_string().contains("such.icc"));
    }

    #[test]
    fn rounding_keeps_the_average_and_pure_ends() {
        let level = (100.3 * 257.0) as u16;
        let still = |v: u16| rounded(&Picture { width: 100, height: 100, rgb: vec![v; 30_000] });
        let sum: u32 = still(level).rgb.iter().map(|v| u32::from(*v)).sum();
        assert!((sum as f32 / 30_000.0 - 100.3).abs() < 0.02);
        // Nothing is rounded further than to the step above or below.
        assert!(still(level).rgb.iter().all(|v| (100..=101).contains(v)));
        // And what is on a step stays there.
        assert!(still(100 * 257).rgb.iter().all(|v| *v == 100));
        assert!(still(0).rgb.iter().all(|v| *v == 0) && still(65535).rgb.iter().all(|v| *v == 255));
    }
}
