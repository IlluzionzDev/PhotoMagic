//! Writes photos that already have every colour at each pixel as linear DNG,
//! which other RAW apps open too. Merged photos are kept this way.
//!
//! Colours are 16-bit floating point numbers in compressed tiles, following
//! chapter 3 of the DNG specification 1.4.

use std::io::Write;

use anyhow::{Result, ensure};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use half::f16;
use half::slice::HalfFloatSliceExt;
use rayon::prelude::*;

use crate::PhotoInfo;
use crate::tiff::{Entry, directory};

/// Light in a camera's own colours, before white balance.
pub struct LightPhoto<'a> {
    pub width: u32,
    pub height: u32,
    /// The fourth number is not kept.
    pub pixels: &'a [[f16; 4]],
    pub wb: [f32; 3],
    pub xyz_to_cam: [[f32; 3]; 3],
    pub quarter_turns: u32,
    pub info: &'a PhotoInfo,
    /// What the file is for, such as "HDR merge".
    pub made_by: &'a str,
    /// A finished JPEG to show at once, and its size. Turned like the photo.
    pub preview: Option<(&'a [u8], (u32, u32))>,
}

const TILE: usize = 256;

/// Rewrites a row the way the format asks for: the high bytes of all numbers and
/// then the low ones, each as the difference to the same colour one pixel before.
fn predict(row: &[u16; TILE * 3], out: &mut Vec<u8>) {
    let mut bytes = [0u8; TILE * 6];
    let (high, low) = bytes.split_at_mut(TILE * 3);
    for ((high, low), v) in high.iter_mut().zip(low).zip(row) {
        (*high, *low) = ((v >> 8) as u8, *v as u8);
    }
    out.extend_from_slice(&bytes[..3]);
    // Each from what was there before any was changed, so many are done at once.
    out.extend(bytes[3..].iter().zip(&bytes).map(|(here, before)| here.wrapping_sub(*before)));
}

/// How compressed tiles are. The low halves of the numbers are noise that nothing
/// compresses, and the high halves are nearly all the same as the pixel before:
/// trying harder took four times as long for files a tenth smaller.
const EFFORT: u32 = 1;

/// The pixels of a photo the way they go into a file. Making them is nearly all
/// the work of writing one, and needs no preview, so it can be done while the
/// preview is still being made.
pub struct Packed {
    tiles: Vec<Vec<u8>>,
    /// How much brighter the numbers are meant, in stops.
    stops: f32,
    size: (u32, u32),
}

pub fn write_dng(photo: &LightPhoto<'_>, out: &mut impl Write) -> Result<()> {
    write_packed(photo, &pack(photo)?, out)
}

pub fn pack(photo: &LightPhoto<'_>) -> Result<Packed> {
    let (width, height) = (photo.width as usize, photo.height as usize);
    ensure!(photo.pixels.len() == width * height && width > 0, "the photo has the wrong size");
    // Files hold numbers up to 1, and say how much brighter they are meant. Numbers
    // that are not negative are in the same order as their bits.
    let bits = |v: f16| if v.to_bits() <= f16::INFINITY.to_bits() { v.to_bits() } else { 0 };
    let brightest = |p: &[f16; 4]| bits(p[0]).max(bits(p[1])).max(bits(p[2]));
    let peak = photo.pixels.par_iter().map(brightest).reduce(|| 0, u16::max);
    let peak = f16::from_bits(peak).to_f32().max(1.0);
    // Above 0.9 counts as blown out when read again, which only the camera's own
    // limit should.
    let stops = if peak > 1.0 { (peak / 0.89).log2() } else { 0.0 };
    let gain = (-stops).exp2();

    let (across, down) = (width.div_ceil(TILE), height.div_ceil(TILE));
    let tile = |i: usize| -> Result<Vec<u8>> {
        let (left, top) = (i % across * TILE, i / across * TILE);
        let mut plain = Vec::with_capacity(TILE * TILE * 6);
        let mut row = [0u16; TILE * 3];
        let (mut light, mut halves) = ([0f32; TILE * 4], [f16::ZERO; TILE * 4]);
        for y in 0..TILE {
            let line = &photo.pixels[(top + y).min(height - 1) * width..][..width];
            let inside = &line[left..(left + TILE).min(width)];
            // A row at a time, which is several times as quick as one by one.
            let (light, halves) = (&mut light[..inside.len() * 4], &mut halves[..inside.len() * 4]);
            inside.as_flattened().convert_to_f32_slice(light);
            for value in light.iter_mut() {
                *value = (*value * gain).clamp(0.0, 1.0);
            }
            halves.convert_from_f32_slice(light);
            // Past the edge, the last pixel is repeated.
            for (x, out) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                let from = &halves[x.min(inside.len() - 1) * 4..][..3];
                *out = [from[0], from[1], from[2]].map(f16::to_bits);
            }
            predict(&row, &mut plain);
        }
        let mut packed = ZlibEncoder::new(Vec::new(), Compression::new(EFFORT));
        packed.write_all(&plain)?;
        Ok(packed.finish()?)
    };
    let tiles = (0..across * down).into_par_iter().map(tile).collect::<Result<Vec<_>>>()?;
    Ok(Packed { tiles, stops, size: (photo.width, photo.height) })
}

/// Writes a file whose pixels have been packed from the same photo.
pub fn write_packed(photo: &LightPhoto<'_>, packed: &Packed, out: &mut impl Write) -> Result<()> {
    let Packed { tiles, stops, size } = packed;
    ensure!(*size == (photo.width, photo.height), "the pixels are those of another photo");
    let mut head = b"II*\0\0\0\0\0".to_vec();
    let exif_at = head.len() as u32;
    directory(&mut head, &exif(photo.info));
    if head.len() % 2 == 1 {
        head.push(0);
    }
    let preview_at = head.len() as u32;
    if let Some((jpeg, size)) = photo.preview {
        // Written twice, the second time knowing where it ends.
        directory(&mut head, &preview(jpeg.len(), size, 0));
        let jpeg_at = head.len() as u32;
        head.truncate(preview_at as usize);
        directory(&mut head, &preview(jpeg.len(), size, jpeg_at));
        head.extend(jpeg);
        head.resize(head.len().next_multiple_of(2), 0);
    }
    let main_at = head.len();
    head[4..8].copy_from_slice(&(main_at as u32).to_le_bytes());
    let main = |first_tile: usize| {
        let mut at = first_tile;
        let offsets = tiles.iter().map(|t| {
            at += t.len();
            (at - t.len()) as u32
        });
        let mut entries = vec![
            (0x00fe, Entry::Long(vec![0])),
            (0x0100, Entry::Long(vec![photo.width])),
            (0x0101, Entry::Long(vec![photo.height])),
            (0x0102, Entry::Short(vec![16; 3])),
            (0x0103, Entry::Short(vec![8])),
            (0x0106, Entry::Short(vec![34892])),
            (0x010f, Entry::Text(photo.info.capture.make.clone())),
            (0x0110, Entry::Text(photo.info.capture.model.clone())),
            (0x0112, Entry::Short(vec![[1, 6, 3, 8][photo.quarter_turns as usize % 4]])),
            (0x0115, Entry::Short(vec![3])),
            (0x011c, Entry::Short(vec![1])),
            (0x0131, Entry::Text(format!("PhotoMagic {}", photo.made_by).trim().into())),
            (0x013d, Entry::Short(vec![3])),
            (0x0142, Entry::Long(vec![TILE as u32])),
            (0x0143, Entry::Long(vec![TILE as u32])),
            (0x0144, Entry::Long(offsets.collect())),
            (0x0145, Entry::Long(tiles.iter().map(|t| t.len() as u32).collect())),
        ];
        if photo.preview.is_some() {
            entries.push((0x014a, Entry::Long(vec![preview_at])));
        }
        entries.push((0x0153, Entry::Short(vec![3; 3])));
        let credit =
            [(0x013b, &photo.info.capture.artist), (0x8298, &photo.info.capture.copyright)];
        entries.extend(credit.into_iter().filter_map(|(t, v)| Some((t, Entry::Text(v.clone()?)))));
        let matrix = photo.xyz_to_cam.as_flattened().iter();
        let matrix = matrix.map(|v| ((v * 1e6).round() as i32, 1_000_000)).collect();
        let neutral = photo.wb.map(|g| ((1e6 / g.max(0.01)).round() as u32, 1_000_000));
        let camera = format!("{} {}", photo.info.capture.make, photo.info.capture.model);
        entries.extend([
            (0x8769, Entry::Long(vec![exif_at])),
            (0xc612, Entry::Bytes(vec![1, 4, 0, 0])),
            (0xc613, Entry::Bytes(vec![1, 4, 0, 0])),
            (0xc614, Entry::Text(camera.trim().into())),
            (0xc61d, Entry::Long(vec![1; 3])),
            (0xc621, Entry::SignedRatio(matrix)),
            (0xc628, Entry::Ratio(neutral.to_vec())),
            (0xc62a, Entry::SignedRatio(vec![((stops * 1e4).round() as i32, 10_000)])),
            // Daylight of 6500 K.
            (0xc65a, Entry::Short(vec![21])),
        ]);
        entries.sort_by_key(|e| e.0);
        entries
    };
    directory(&mut head, &main(0));
    let first_tile = head.len();
    head.truncate(main_at);
    directory(&mut head, &main(first_tile));
    let size = first_tile + tiles.iter().map(Vec::len).sum::<usize>();
    ensure!(u32::try_from(size).is_ok(), "the photo is too large for a DNG file");
    out.write_all(&head)?;
    for tile in tiles {
        out.write_all(tile)?;
    }
    Ok(())
}

fn preview(length: usize, (width, height): (u32, u32), at: u32) -> Vec<(u16, Entry)> {
    vec![
        (0x00fe, Entry::Long(vec![1])),
        (0x0100, Entry::Long(vec![width])),
        (0x0101, Entry::Long(vec![height])),
        (0x0102, Entry::Short(vec![8; 3])),
        (0x0103, Entry::Short(vec![7])),
        (0x0106, Entry::Short(vec![6])),
        (0x0111, Entry::Long(vec![at])),
        (0x0115, Entry::Short(vec![3])),
        (0x0116, Entry::Long(vec![height])),
        (0x0117, Entry::Long(vec![length as u32])),
        (0x011c, Entry::Short(vec![1])),
        // The preview is in sRGB.
        (0xc71a, Entry::Long(vec![2])),
    ]
}

fn exif(info: &PhotoInfo) -> Vec<(u16, Entry)> {
    let capture = &info.capture;
    let ratio = |tag, v: Option<(u32, u32)>| Some((tag, Entry::Ratio(vec![v?])));
    let text = |tag, v: Option<&String>| Some((tag, Entry::Text(v?.clone())));
    let entries = [
        ratio(0x829a, capture.exposure_time),
        ratio(0x829d, capture.aperture),
        info.iso.map(|v| (0x8827, Entry::Short(vec![v.min(65535) as u16]))),
        Some((0x9000, Entry::Raw(b"0231".to_vec()))),
        text(0x9003, capture.taken.as_ref()),
        text(0x9011, capture.utc_offset.as_ref()),
        capture.exposure_bias.map(|v| (0x9204, Entry::SignedRatio(vec![v]))),
        ratio(0x920a, capture.focal_length),
        text(0xa434, Some(&info.lens).filter(|l| !l.is_empty())),
    ];
    entries.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Capture, PhotoFile, Pixels};

    #[test]
    fn a_merged_photo_reads_back_as_it_was() {
        let (width, height) = (300u32, 270u32);
        // Up to four times what the camera could hold.
        let light = |x: u32, y: u32| [x as f32 / 75.0, y as f32 / 300.0, 0.001, 0.0];
        let pixels: Vec<_> = (0..height)
            .flat_map(|y| (0..width).map(move |x| light(x, y).map(f16::from_f32)))
            .collect();
        let capture = Capture {
            make: "Sample".into(),
            model: "One".into(),
            taken: Some("2026:12:24 10:25:01".into()),
            ..Default::default()
        };
        let info = PhotoInfo { iso: Some(200), capture, ..Default::default() };
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(&[90; 30 * 27 * 3], 30, 27, image::ExtendedColorType::Rgb8)
            .unwrap();
        let photo = LightPhoto {
            width,
            height,
            pixels: &pixels,
            wb: [2.0, 1.0, 1.5],
            xyz_to_cam: [[0.8, -0.2, -0.05], [-0.4, 1.2, 0.2], [-0.08, 0.24, 0.7]],
            quarter_turns: 3,
            info: &info,
            made_by: "test",
            preview: Some((&jpeg, (30, 27))),
        };
        let path = std::env::temp_dir().join(format!("pm-light-{}.dng", std::process::id()));
        let mut bytes = Vec::new();
        write_dng(&photo, &mut bytes).unwrap();
        std::fs::write(&path, bytes).unwrap();
        let file = PhotoFile::open(&path).unwrap();
        let read = file.decode();
        std::fs::remove_file(&path).unwrap();
        let read = read.unwrap();
        assert_eq!(file.size().unwrap(), (height, width));
        let shown = file.preview().unwrap().unwrap();
        assert_eq!((shown.width, shown.height), (30, 27));
        assert_eq!((read.width, read.height, read.quarter_turns), (width, height, 3));
        assert_eq!((read.info.iso, &read.info.capture.taken), (Some(200), &info.capture.taken));
        assert!((read.wb[0] - 2.0).abs() < 1e-3 && (read.wb[2] - 1.5).abs() < 1e-3);
        assert!((read.xyz_to_cam[1][1] - 1.2).abs() < 1e-4);
        let Pixels::Light(again) = &read.pixels else { panic!("not light") };
        for (have, want) in again.iter().zip(&pixels) {
            for c in 0..3 {
                let (have, want) = (have[c].to_f32(), want[c].to_f32());
                assert!((have - want).abs() <= want * 0.003 + 1e-5, "{have} not {want}");
            }
            assert_eq!(have[3], f16::ZERO, "nothing here is blown out");
        }
    }
}
