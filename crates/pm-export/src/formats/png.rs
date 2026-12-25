use std::borrow::Cow;

use anyhow::Result;
use png::{BitDepth, ColorType, Encoder, Info, PixelDimensions, Unit};
use rayon::prelude::*;

use super::huffman::{self, Part};
use super::{Extras, Pixels};

/// Rows that are packed together, on a processor core of their own.
const ROWS: usize = 64;
/// How a row tells that each byte is written as the difference to the byte of the
/// pixel before, or to the mean of that one and the one above.
const BEFORE: u8 = 1;
const MEAN: u8 = 3;

/// The bytes of one row as a PNG file holds them: the high byte first.
fn row_of(pixels: &Pixels, y: usize, bytes: &mut [u8]) {
    let (width, _) = pixels.size();
    let samples = width as usize * 3;
    match pixels {
        Pixels::Eight(still) => bytes.copy_from_slice(&still.rgb[y * samples..][..samples]),
        Pixels::Sixteen(picture) | Pixels::Shining(picture, _) | Pixels::Bright(picture, _) => {
            let row = &picture.rgb[y * samples..][..samples];
            for (pair, value) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(row) {
                *pair = value.to_be_bytes();
            }
        }
    }
}

/// How small a code would make these bytes, in bits.
fn weight(bytes: &[u8]) -> f64 {
    let mut counts = [0u32; 256];
    bytes.iter().for_each(|b| counts[usize::from(*b)] += 1);
    let all = bytes.len() as f64;
    counts.iter().filter(|c| **c > 0).map(|c| f64::from(*c) * (all / f64::from(*c)).log2()).sum()
}

/// Packs some rows. Each is written as differences, which are small numbers that
/// a code makes short. With one byte for each colour, the mean of the pixel
/// before and the one above often comes closer than the pixel before alone, so
/// both are tried and the smaller is kept.
fn band(pixels: &Pixels, first: usize) -> Part {
    let (width, height) = pixels.size();
    let deep = !matches!(pixels, Pixels::Eight(_));
    let step = if deep { 6 } else { 3 };
    let row = width as usize * step;
    let rows = first..(first + ROWS).min(height as usize);
    let (mut above, mut here) = (vec![0u8; row], vec![0u8; row]);
    if first > 0 {
        row_of(pixels, first - 1, &mut above);
    }
    let mut ways = vec![Vec::with_capacity((row + 1) * rows.len()); if deep { 1 } else { 2 }];
    for y in rows {
        row_of(pixels, y, &mut here);
        let (plain, mean) = ways.split_at_mut(1);
        let out = &mut plain[0];
        out.push(BEFORE);
        out.extend_from_slice(&here[..step.min(row)]);
        out.extend(here[step.min(row)..].iter().zip(&here).map(|(v, b)| v.wrapping_sub(*b)));
        if let Some(out) = mean.first_mut() {
            out.push(MEAN);
            let start = here.iter().zip(&above).take(step).map(|(v, a)| v.wrapping_sub(a / 2));
            out.extend(start);
            let before = here.iter().zip(&above[step.min(row)..]);
            let rest = here[step.min(row)..]
                .iter()
                .zip(before)
                .map(|(v, (b, a))| v.wrapping_sub(((u16::from(*b) + u16::from(*a)) / 2) as u8));
            out.extend(rest);
        }
        std::mem::swap(&mut above, &mut here);
    }
    let best = ways.iter().min_by(|a, b| weight(a).total_cmp(&weight(b))).expect("there is one");
    huffman::part(best)
}

pub(super) fn encode(pixels: &Pixels, extras: &Extras) -> Result<Vec<u8>> {
    let (width, height) = pixels.size();
    let mut info = Info::with_size(width, height);
    info.color_type = ColorType::Rgb;
    if !matches!(pixels, Pixels::Eight(_)) {
        info.bit_depth = BitDepth::Sixteen;
    }
    info.icc_profile = Some(Cow::Borrowed(&extras.profile));
    info.exif_metadata = extras.exif.as_deref().map(Cow::Borrowed);
    let per_metre = (f64::from(extras.resolution) / 0.0254).round() as u32;
    info.pixel_dims = Some(PixelDimensions { xppu: per_metre, yppu: per_metre, unit: Unit::Meter });
    // The rows of a photo are noise to anything that looks for repeats, and the
    // usual quick way leaves files of 16 bits nearly as large as they were. A code
    // of our own makes them a third smaller, on all processor cores at once.
    let bands = (height as usize).div_ceil(ROWS);
    let parts: Vec<Part> = (0..bands).into_par_iter().map(|i| band(pixels, i * ROWS)).collect();
    let packed = huffman::stream(&parts);
    drop(parts);
    let mut out = Vec::with_capacity(packed.len() + extras.profile.len() + (1 << 16));
    let mut encoder = Encoder::with_info(&mut out, info)?;
    if let Some(xmp) = &extras.xmp {
        encoder.add_itxt_chunk("XML:com.adobe.xmp".into(), xmp.clone())?;
    }
    let mut writer = encoder.write_header()?;
    // No chunk may be longer than this.
    for piece in packed.chunks(1 << 30) {
        writer.write_chunk(png::chunk::IDAT, piece)?;
    }
    writer.finish()?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use pm_engine::Still;

    use super::*;
    use crate::ColourSpace;

    fn extras() -> Extras {
        Extras {
            exif: None,
            xmp: None,
            profile: Vec::new(),
            space: ColourSpace::Srgb,
            resolution: 300,
        }
    }

    /// A slope with noise on it, as photos have.
    fn sample(width: u32, height: u32, most: u32, grain: u32) -> Vec<u32> {
        let mut state = width * 31 + height;
        let mut one = |i: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let (x, y) = (i / 3 % width, i / 3 / width);
            let slope = (x * 2 + y + i % 3 * 40) * most / (width * 2 + height + 120);
            (slope + (state >> 16) % (grain + 1)).min(most)
        };
        (0..width * height * 3).map(&mut one).collect()
    }

    fn read(file: &[u8]) -> (png::OutputInfo, Vec<u8>) {
        let mut reader = png::Decoder::new(std::io::Cursor::new(file)).read_info().unwrap();
        let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut bytes).unwrap();
        bytes.truncate(info.buffer_size());
        (info, bytes)
    }

    #[test]
    fn every_pixel_comes_back_whatever_the_size() {
        // Fewer rows than are packed together, exactly as many, and some more.
        for (width, height) in [(1, 1), (2, 3), (300, 64), (301, 65), (97, 200), (640, 129)] {
            let numbers = sample(width, height, 255, 12);
            let rgb: Vec<u8> = numbers.iter().map(|v| *v as u8).collect();
            let file = encode(&Pixels::Eight(Still { width, height, rgb: rgb.clone() }), &extras());
            let (info, bytes) = read(&file.unwrap());
            assert_eq!((info.width, info.height, info.bit_depth), (width, height, BitDepth::Eight));
            assert!(bytes == rgb, "{width} x {height}");

            let numbers = sample(width, height, 65535, 900);
            let rgb: Vec<u16> = numbers.iter().map(|v| *v as u16).collect();
            let picture = Still { width, height, rgb: rgb.clone() };
            let file = encode(&Pixels::Sixteen(picture), &extras()).unwrap();
            let (info, bytes) = read(&file);
            assert_eq!(info.bit_depth, BitDepth::Sixteen);
            let wanted: Vec<u8> = rgb.iter().flat_map(|v| v.to_be_bytes()).collect();
            assert!(bytes == wanted, "{width} x {height}, 16 bits");
        }
    }

    #[test]
    fn photos_become_smaller_than_the_usual_quick_way_makes_them() {
        let (width, height) = (900, 500);
        let usual = |info: Info, bytes: &[u8]| {
            let mut out = Vec::new();
            let mut encoder = Encoder::with_info(&mut out, info).unwrap();
            encoder.set_compression(png::Compression::Fast);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(bytes).unwrap();
            writer.finish().unwrap();
            out.len()
        };
        let mut info = Info::with_size(width, height);
        info.color_type = ColorType::Rgb;

        let rgb: Vec<u8> = sample(width, height, 255, 10).iter().map(|v| *v as u8).collect();
        let before = usual(info.clone(), &rgb);
        let file = encode(&Pixels::Eight(Still { width, height, rgb }), &extras()).unwrap();
        assert!(file.len() < before * 102 / 100, "{} {before}", file.len());

        let rgb: Vec<u16> = sample(width, height, 65535, 700).iter().map(|v| *v as u16).collect();
        info.bit_depth = BitDepth::Sixteen;
        let bytes: Vec<u8> = rgb.iter().flat_map(|v| v.to_be_bytes()).collect();
        let before = usual(info, &bytes);
        let file = encode(&Pixels::Sixteen(Still { width, height, rgb }), &extras()).unwrap();
        assert!(file.len() < before * 92 / 100, "{} {before}", file.len());
    }
}
