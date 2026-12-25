//! TIFF files the way most apps write them, read by all processor cores at once.
//!
//! A TIFF holds its rows in strips, each compressed for itself, and the general
//! reader takes them one after another. Here every core takes strips of its own,
//! which opens a large file several times as quickly. Whatever is not plain RGB
//! in strips is left to the general reader, and so is every file in which
//! anything is not as expected.

use image::{DynamicImage, ImageBuffer};
use rayon::prelude::*;

/// What one tag of the directory says.
struct Field {
    kind: u16,
    count: usize,
    /// Where the numbers are in the file.
    at: usize,
}

struct File<'a> {
    bytes: &'a [u8],
    big_endian: bool,
    fields: Vec<(u16, Field)>,
}

impl<'a> File<'a> {
    fn open(bytes: &'a [u8]) -> Option<Self> {
        let big_endian = match bytes.get(..4)? {
            b"II*\0" => false,
            b"MM\0*" => true,
            _ => return None,
        };
        let mut file = Self { bytes, big_endian, fields: Vec::new() };
        let directory = file.long(4)? as usize;
        let count = usize::from(file.short(directory)?);
        for i in 0..count {
            let entry = directory + 2 + i * 12;
            let (tag, kind) = (file.short(entry)?, file.short(entry + 2)?);
            let count = file.long(entry + 4)? as usize;
            let size = match kind {
                1 => 1,
                3 => 2,
                4 => 4,
                // Nothing that is needed here is of any other kind.
                _ => continue,
            };
            // Up to four bytes are in the entry itself, and more are elsewhere.
            let at = match count.checked_mul(size)? {
                0..=4 => entry + 8,
                _ => file.long(entry + 8)? as usize,
            };
            file.fields.push((tag, Field { kind, count, at }));
        }
        Some(file)
    }

    fn short(&self, at: usize) -> Option<u16> {
        let bytes = self.bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.big_endian { u16::from_be_bytes(bytes) } else { u16::from_le_bytes(bytes) })
    }

    fn long(&self, at: usize) -> Option<u32> {
        let bytes = self.bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.big_endian { u32::from_be_bytes(bytes) } else { u32::from_le_bytes(bytes) })
    }

    fn has(&self, tag: u16) -> bool {
        self.fields.iter().any(|(t, _)| *t == tag)
    }

    /// All numbers of a tag, or `None` if the file does not have it.
    fn numbers(&self, tag: u16) -> Option<Vec<u32>> {
        let (_, field) = self.fields.iter().find(|(t, _)| *t == tag)?;
        let number = |i: usize| match field.kind {
            1 => self.bytes.get(field.at.checked_add(i)?).map(|v| u32::from(*v)),
            3 => self.short(field.at.checked_add(i * 2)?).map(u32::from),
            _ => self.long(field.at.checked_add(i * 4)?),
        };
        (0..field.count).map(number).collect()
    }

    /// A tag that has one number, which is `usual` in files that leave it out.
    fn number(&self, tag: u16, usual: u32) -> Option<u32> {
        match self.numbers(tag) {
            Some(numbers) => (numbers.len() == 1).then(|| numbers[0]),
            None => Some(usual),
        }
    }
}

/// How the bytes of a strip are packed.
#[derive(Clone, Copy)]
enum Packed {
    Not,
    Deflate,
}

/// Fills `out` with what a strip holds. `None` if it holds less.
fn unpack(strip: &[u8], packed: Packed, out: &mut [u8]) -> Option<()> {
    match packed {
        Packed::Not => out.copy_from_slice(strip.get(..out.len())?),
        Packed::Deflate => {
            let mut unpacker = fdeflate::Decompressor::new();
            let (mut read, mut written) = (0, 0);
            while written < out.len() {
                let (took, gave) = unpacker.read(&strip[read..], out, written, true).ok()?;
                (read, written) = (read + took, written + gave);
                if took == 0 && gave == 0 {
                    return None;
                }
            }
        }
    }
    Some(())
}

/// Each number was written as the difference to the same colour one pixel before.
fn add_up<T: Copy + std::ops::Add<Output = T>>(row: &mut [T], add: fn(T, T) -> T) {
    for i in 3..row.len() {
        row[i] = add(row[i], row[i - 3]);
    }
}

/// The picture in a TIFF file, if it is one of the plain kind: RGB with 8 or 16
/// bits, in strips that are not compressed or compressed with Deflate.
pub(crate) fn read(bytes: &[u8]) -> Option<DynamicImage> {
    let file = File::open(bytes)?;
    let (width, height) = (file.number(256, 0)? as usize, file.number(257, 0)? as usize);
    let bits = file.numbers(258)?;
    let deep = match bits[..] {
        [8, 8, 8] => false,
        [16, 16, 16] => true,
        _ => return None,
    };
    let packed = match file.number(259, 1)? {
        1 => Packed::Not,
        8 | 32946 => Packed::Deflate,
        _ => return None,
    };
    let differences = match file.number(317, 1)? {
        1 => false,
        2 => true,
        _ => return None,
    };
    // RGB, three numbers a pixel one after another, from the top left, whole
    // numbers without a sign, and not in tiles.
    let plain = file.number(262, 0)? == 2
        && file.number(277, 1)? == 3
        && file.number(284, 1)? == 1
        && file.number(266, 1)? == 1
        && file.numbers(339).is_none_or(|kinds| kinds.iter().all(|kind| *kind == 1))
        && ![322, 323, 324, 325, 338].iter().any(|tag| file.has(*tag));
    if !plain || width == 0 || height == 0 {
        return None;
    }
    let rows = (file.number(278, u32::MAX)? as usize).clamp(1, height);
    let (starts, lengths) = (file.numbers(273)?, file.numbers(279)?);
    if starts.len() != height.div_ceil(rows) || lengths.len() != starts.len() {
        return None;
    }
    let strip = |i: usize| {
        let start = starts[i] as usize;
        bytes.get(start..start.checked_add(lengths[i] as usize)?)
    };
    let row = width.checked_mul(3)?;
    let numbers = row.checked_mul(height)?;
    let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    if deep {
        let mut data = vec![0u16; numbers];
        data.par_chunks_mut(row * rows).enumerate().try_for_each(|(i, out)| {
            unpack(strip(i)?, packed, bytemuck::cast_slice_mut(out))?;
            if file.big_endian != cfg!(target_endian = "big") {
                out.iter_mut().for_each(|v| *v = v.swap_bytes());
            }
            if differences {
                out.chunks_exact_mut(row).for_each(|row| add_up(row, u16::wrapping_add));
            }
            Some(())
        })?;
        Some(DynamicImage::ImageRgb16(ImageBuffer::from_raw(width, height, data)?))
    } else {
        let mut data = vec![0u8; numbers];
        data.par_chunks_mut(row * rows).enumerate().try_for_each(|(i, out)| {
            unpack(strip(i)?, packed, out)?;
            if differences {
                out.chunks_exact_mut(row).for_each(|row| add_up(row, u8::wrapping_add));
            }
            Some(())
        })?;
        Some(DynamicImage::ImageRgb8(ImageBuffer::from_raw(width, height, data)?))
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use image::ImageFormat;

    use super::*;
    use crate::tiff::{Entry, directory};

    /// A file with these numbers, in strips of so many rows.
    fn file(width: u32, height: u32, deep: bool, rows: u32, packed: bool, big: bool) -> Vec<u8> {
        let noise = |i: u32| (i.wrapping_mul(2_654_435_761) >> 13) as u16;
        let count = width * height * 3;
        // Smooth with a little noise, as photos are.
        let numbers: Vec<u16> = (0..count).map(|i| (i / 7) as u16 ^ (noise(i) & 31)).collect();
        let size = if deep { 2 } else { 1 };
        let mut strips = Vec::new();
        for strip in numbers.chunks((width * 3 * rows) as usize) {
            let mut bytes = Vec::new();
            for row in strip.chunks((width * 3) as usize) {
                for (i, v) in row.iter().enumerate() {
                    let before = if !packed || i < 3 { 0 } else { row[i - 3] };
                    let v = v.wrapping_sub(before);
                    match (deep, big) {
                        (false, _) => bytes.push(v as u8),
                        (true, false) => bytes.extend(v.to_le_bytes()),
                        (true, true) => bytes.extend(v.to_be_bytes()),
                    }
                }
            }
            if packed {
                let mut packer = ZlibEncoder::new(Vec::new(), Compression::fast());
                packer.write_all(&bytes).unwrap();
                bytes = packer.finish().unwrap();
            }
            strips.push(bytes);
        }
        let mut at = 8;
        let mut starts = Vec::new();
        for strip in &strips {
            starts.push(at);
            at += strip.len() as u32;
        }
        let mut out = vec![b'I', b'I', 42, 0];
        out.extend(at.to_le_bytes());
        out.extend(strips.concat());
        directory(
            &mut out,
            &[
                (256, Entry::Long(vec![width])),
                (257, Entry::Long(vec![height])),
                (258, Entry::Short(vec![8 * size; 3])),
                (259, Entry::Short(vec![if packed { 8 } else { 1 }])),
                (262, Entry::Short(vec![2])),
                (273, Entry::Long(starts)),
                (277, Entry::Short(vec![3])),
                (278, Entry::Long(vec![rows])),
                (279, Entry::Long(strips.iter().map(|s| s.len() as u32).collect())),
                (317, Entry::Short(vec![if packed { 2 } else { 1 }])),
            ],
        );
        if big {
            out = to_big_endian(&out, starts_at(&out));
        }
        out
    }

    fn starts_at(file: &[u8]) -> usize {
        u32::from_le_bytes(file[4..8].try_into().unwrap()) as usize
    }

    /// The same file with its directory the other way around. The numbers of the
    /// picture were already written that way.
    fn to_big_endian(file: &[u8], directory: usize) -> Vec<u8> {
        let mut out = file.to_vec();
        out[..4].copy_from_slice(b"MM\0*");
        out[4..8].reverse();
        let count = usize::from(u16::from_le_bytes([file[directory], file[directory + 1]]));
        out[directory..directory + 2].reverse();
        for entry in (0..count).map(|i| directory + 2 + i * 12) {
            let kind = u16::from_le_bytes([file[entry + 2], file[entry + 3]]);
            let count = u32::from_le_bytes(file[entry + 4..entry + 8].try_into().unwrap()) as usize;
            let size = if kind == 3 { 2 } else { 4 };
            out[entry..entry + 2].reverse();
            out[entry + 2..entry + 4].reverse();
            out[entry + 4..entry + 8].reverse();
            if count * size <= 4 {
                out[entry + 8..entry + 8 + count * size].chunks_mut(size).for_each(<[u8]>::reverse);
            } else {
                let at = u32::from_le_bytes(file[entry + 8..entry + 12].try_into().unwrap());
                out[entry + 8..entry + 12].reverse();
                let values = &mut out[at as usize..at as usize + count * size];
                values.chunks_mut(size).for_each(<[u8]>::reverse);
            }
        }
        out
    }

    fn generally(file: &[u8]) -> DynamicImage {
        image::load_from_memory_with_format(file, ImageFormat::Tiff).unwrap()
    }

    #[test]
    fn strips_give_the_picture_that_the_general_reader_gives() {
        // Heights that the strips divide and that they do not, and a single strip.
        for (height, rows) in [(64, 16), (70, 16), (33, 100), (5, 1)] {
            for deep in [false, true] {
                for packed in [false, true] {
                    for big in [false, true] {
                        let file = file(40, height, deep, rows, packed, big);
                        let what =
                            format!("{height} rows in strips of {rows}, {deep} {packed} {big}");
                        let quick = read(&file).unwrap_or_else(|| panic!("not read: {what}"));
                        let general = generally(&file);
                        assert_eq!(quick.color(), general.color(), "{what}");
                        assert!(quick.as_bytes() == general.as_bytes(), "{what}");
                    }
                }
            }
        }
    }

    #[test]
    fn anything_else_is_left_to_the_general_reader() {
        // Grey, with see-through parts, and with floating point numbers.
        let grey = DynamicImage::new_luma8(20, 20);
        let see_through = DynamicImage::new_rgba16(20, 20);
        let light = DynamicImage::new_rgb32f(20, 20);
        for image in [grey, see_through, light] {
            let mut bytes = Cursor::new(Vec::new());
            image.write_to(&mut bytes, ImageFormat::Tiff).unwrap();
            assert!(read(bytes.get_ref()).is_none(), "{:?}", image.color());
        }
        assert!(read(b"II*\0").is_none());
        assert!(read(b"not a picture at all").is_none());
    }

    #[test]
    fn a_file_that_was_cut_short_is_left_to_the_general_reader() {
        for packed in [false, true] {
            let whole = file(40, 64, true, 16, packed, false);
            // The directory is at the end, so the strips are cut out of the middle.
            let mut cut = whole.clone();
            let starts = starts_at(&whole);
            cut[starts - 2000..starts].fill(0);
            assert!(read(&whole).is_some());
            if packed {
                assert!(read(&cut).is_none());
            }
            assert!(read(&whole[..whole.len() - 40]).is_none());
        }
    }
}
