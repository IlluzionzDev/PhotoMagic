use anyhow::{Result, ensure};
use pm_raw::{Entry, directory};
use rayon::prelude::*;

use super::{Extras, Pixels, huffman};
use crate::exif::{self, Details};

/// Rows compressed together, on a processor core of their own.
const ROWS: usize = 64;

/// Compressed without loss, in a way that every app reads.
pub(super) fn encode(pixels: &Pixels, details: &Details<'_>, extras: &Extras) -> Result<Vec<u8>> {
    write(pixels, details, extras, true)
}

/// For handing over to macOS, in memory.
#[cfg(target_os = "macos")]
pub(super) fn plain(pixels: &Pixels, details: &Details<'_>, extras: &Extras) -> Result<Vec<u8>> {
    write(pixels, details, extras, false)
}

/// Each colour as the difference to the same colour one pixel before, which
/// compresses far better.
fn differences(row: &[u16], out: &mut Vec<u8>) {
    let start = out.len();
    out.resize(start + row.len() * 2, 0);
    let (bytes, _) = out[start..].as_chunks_mut::<2>();
    // The first pixel has none before it.
    let before = [0; 3].iter().chain(row);
    for ((bytes, v), before) in bytes.iter_mut().zip(row).zip(before) {
        *bytes = v.wrapping_sub(*before).to_le_bytes();
    }
}

fn write(pixels: &Pixels, details: &Details<'_>, extras: &Extras, pack: bool) -> Result<Vec<u8>> {
    let (width, height) = pixels.size();
    let row = width as usize * 3;
    let strip = |i: usize| -> Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(row * ROWS * 2);
        match pixels {
            Pixels::Eight(still) => {
                for line in still.rgb.chunks_exact(row).skip(i * ROWS).take(ROWS) {
                    if pack {
                        let before = [0; 3].iter().chain(line);
                        bytes.extend(line.iter().zip(before).map(|(v, b)| v.wrapping_sub(*b)));
                    } else {
                        bytes.extend(line);
                    }
                }
            }
            Pixels::Sixteen(picture) | Pixels::Shining(picture, _) | Pixels::Bright(picture, _) => {
                for line in picture.rgb.chunks_exact(row).skip(i * ROWS).take(ROWS) {
                    if pack {
                        differences(line, &mut bytes);
                    } else {
                        bytes.extend(line.iter().flat_map(|v| v.to_le_bytes()));
                    }
                }
            }
        }
        // Differences are noise to anything that looks for repeats. A code alone
        // makes them as small, or smaller, in a quarter of the time.
        Ok(if pack { huffman::zlib(&bytes) } else { bytes })
    };
    let count = (height as usize).div_ceil(ROWS);
    let strips = (0..count).into_par_iter().map(strip).collect::<Result<Vec<_>>>()?;

    let bits = if matches!(pixels, Pixels::Eight(_)) { 8 } else { 16 };
    let (camera, place) = (exif::camera(details), exif::place(details));
    let mut starts = [0u32; 2];
    let mut first_strip = 0;
    let mut head = Vec::new();
    // Written twice, the second time knowing where everything is.
    for _ in 0..2 {
        let mut at = first_strip;
        let offsets = strips.iter().map(|s| {
            at += s.len();
            (at - s.len()) as u32
        });
        let mut tags = exif::general(details);
        tags.extend([
            (0x0100, Entry::Long(vec![width])),
            (0x0101, Entry::Long(vec![height])),
            (0x0102, Entry::Short(vec![bits; 3])),
            (0x0103, Entry::Short(vec![if pack { 8 } else { 1 }])),
            (0x0106, Entry::Short(vec![2])),
            (0x0111, Entry::Long(offsets.collect())),
            (0x0115, Entry::Short(vec![3])),
            (0x0116, Entry::Long(vec![ROWS as u32])),
            (0x0117, Entry::Long(strips.iter().map(|s| s.len() as u32).collect())),
            (0x011C, Entry::Short(vec![1])),
            (0x013D, Entry::Short(vec![if pack { 2 } else { 1 }])),
            (0x8773, Entry::Raw(extras.profile.clone())),
        ]);
        if let Some(xmp) = &extras.xmp {
            tags.push((0x02BC, Entry::Bytes(xmp.as_bytes().to_vec())));
        }
        for ((tag, list), start) in [(0x8769, &camera), (0x8825, &place)].iter().zip(starts) {
            if !list.is_empty() {
                tags.push((*tag, Entry::Long(vec![start])));
            }
        }
        tags.sort_by_key(|t| t.0);
        head = b"II\x2A\0\x08\0\0\0".to_vec();
        directory(&mut head, &tags);
        for (list, start) in [&camera, &place].into_iter().zip(&mut starts) {
            if !list.is_empty() {
                head.resize(head.len().next_multiple_of(2), 0);
                *start = head.len() as u32;
                directory(&mut head, list);
            }
        }
        head.resize(head.len().next_multiple_of(2), 0);
        first_strip = head.len();
    }
    let size = head.len() + strips.iter().map(Vec::len).sum::<usize>();
    ensure!(u32::try_from(size).is_ok(), "the picture is too large for a TIFF file");
    head.reserve(size - head.len());
    strips.iter().for_each(|s| head.extend(s));
    Ok(head)
}
