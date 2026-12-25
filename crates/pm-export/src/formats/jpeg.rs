use anyhow::{Result, ensure};
use image::codecs::jpeg::{JpegEncoder, PixelDensity};
use image::{ExtendedColorType, ImageEncoder};
use pm_engine::Still;
use rayon::prelude::*;

use super::Extras;

/// What a block of XMP in a JPEG starts with.
pub(super) const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

/// The most that fits in one block, whose length has 16 bits.
const LONGEST_BLOCK: usize = 65_533;

pub(super) fn encode(still: &Still, quality: u8, extras: &Extras) -> Result<Vec<u8>> {
    let (width, height) = (still.width, still.height);
    ensure!(width.max(height) <= 65535, "JPEG files cannot be larger than 65,535 pixels");
    let out = match in_bands(still, quality, extras)? {
        Some(out) => out,
        None => whole(&still.rgb, (width, height), quality, Some(extras))?,
    };
    match &extras.xmp {
        Some(xmp) => with_blocks(out, &[(0xE1, [XMP, xmp.as_bytes()].concat())]),
        None => Ok(out),
    }
}

/// A picture as a JPEG of its own. Without `extras` it has only what is needed
/// to read it.
fn whole(rgb: &[u8], size: (u32, u32), quality: u8, extras: Option<&Extras>) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(rgb.len() / 6);
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    if let Some(extras) = extras {
        encoder.set_pixel_density(PixelDensity::dpi(extras.resolution as u16));
        encoder.set_icc_profile(extras.profile.clone())?;
        if let Some(exif) = &extras.exif {
            encoder.set_exif_metadata(exif.clone())?;
        }
    }
    encoder.write_image(rgb, size.0, size.1, ExtendedColorType::Rgb8)?;
    Ok(out)
}

/// About how many bands a picture is cut into, so that every processor has some.
const BANDS: usize = 16;

/// The side of the squares that a JPEG is made of, when its colours are as fine
/// as its brightness.
const SQUARE: usize = 8;

/// How many squares can be between two places where reading may start anew.
const MOST_SQUARES: usize = 65_535;

/// The same picture as [`whole`] gives, pixel for pixel, made by several
/// processors at once. `None` if this picture is not made that way.
///
/// Every band of the picture is compressed on its own, as a picture with the same
/// tables. A JPEG may say that its data starts anew every so many squares, with a
/// mark in between: that is what the bands are joined with. All programs read
/// such files, and some read them with several processors too.
fn in_bands(still: &Still, quality: u8, extras: &Extras) -> Result<Option<Vec<u8>>> {
    let (width, height) = (still.width as usize, still.height as usize);
    let across = width.div_ceil(SQUARE);
    let rows = height.div_ceil(BANDS).next_multiple_of(SQUARE).max(4 * SQUARE);
    let rows = rows.min(MOST_SQUARES / across * SQUARE);
    if rows == 0 || rows >= height {
        return Ok(None);
    }
    let bands: Vec<&[u8]> = still.rgb.chunks(rows * width * 3).collect();
    let band = |(i, rgb): (usize, &&[u8])| {
        let size = (still.width, (rgb.len() / (width * 3)) as u32);
        whole(rgb, size, quality, (i == 0).then_some(extras))
    };
    let bands: Vec<Vec<u8>> = bands.par_iter().enumerate().map(band).collect::<Result<_>>()?;
    Ok(joined(&bands, still.height, across * rows / SQUARE))
}

/// Where the parts of a JPEG are that joining needs.
struct Parts<'a> {
    /// Where the block with its size starts.
    frame: usize,
    /// Where the block starts that comes right before the data.
    scan: usize,
    /// The data, without the mark that ends the file.
    data: &'a [u8],
    /// The tables that the data is to be read with.
    tables: Vec<&'a [u8]>,
}

/// `None` for anything but a JPEG as [`whole`] makes them.
fn parts(jpeg: &[u8]) -> Option<Parts<'_>> {
    let (mut at, mut frame, mut tables) = (2, None, Vec::new());
    loop {
        let [0xFF, mark, high, low] = *jpeg.get(at..at + 4)? else { return None };
        let end = at + 2 + usize::from(u16::from_be_bytes([high, low]));
        let block = jpeg.get(at..end)?;
        match mark {
            // Eight bits, and three colours that are all as fine as each other.
            0xC0 => {
                let [8, _, _, _, _, 3, colours @ ..] = &block[4..] else { return None };
                let fine = colours.as_chunks::<3>().0.iter().all(|colour| colour[1] == 0x11);
                frame = fine.then_some(at);
            }
            0xC4 | 0xDB => tables.push(block),
            0xDA => {
                let data = jpeg.get(end..)?.strip_suffix(&[0xFF, 0xD9])?;
                return Some(Parts { frame: frame?, scan: at, data, tables });
            }
            // Other kinds of JPEG, or one that starts anew already.
            0xC1..=0xCF | 0xDD => return None,
            _ => {}
        }
        at = end;
    }
}

/// One JPEG of `height` rows from several that lie below each other. All but the
/// last have `squares` squares.
fn joined(bands: &[Vec<u8>], height: u32, squares: usize) -> Option<Vec<u8>> {
    let squares = u16::try_from(squares).ok()?;
    let first = parts(bands.first()?)?;
    let head = &bands[0][..first.scan];
    let mut out = Vec::with_capacity(bands.iter().map(Vec::len).sum::<usize>() + 64);
    out.extend_from_slice(head);
    // The height comes after the mark, the length of the block and the bits.
    out[first.frame + 5..first.frame + 7].copy_from_slice(&(height as u16).to_be_bytes());
    out.extend_from_slice(&[0xFF, 0xDD, 0, 4]);
    out.extend_from_slice(&squares.to_be_bytes());
    out.extend_from_slice(&bands[0][first.scan..bands[0].len() - 2]);
    for (i, band) in bands.iter().enumerate().skip(1) {
        let band = parts(band)?;
        if band.tables != first.tables {
            return None;
        }
        // Eight marks take turns.
        out.extend_from_slice(&[0xFF, 0xD0 + ((i - 1) % 8) as u8]);
        out.extend_from_slice(band.data);
    }
    out.extend_from_slice(&[0xFF, 0xD9]);
    Some(out)
}

/// Where the blocks that a JPEG starts with (its header, EXIF and XMP) end.
pub(super) fn after_headers(jpeg: &[u8]) -> Result<usize> {
    let mut at = 2;
    while let Some([0xFF, 0xE0 | 0xE1, high, low]) = jpeg.get(at..at + 4) {
        at += 2 + usize::from(u16::from_be_bytes([*high, *low]));
    }
    ensure!(jpeg.starts_with(&[0xFF, 0xD8]) && at <= jpeg.len(), "not a JPEG");
    Ok(at)
}

/// Puts blocks after those. Any too long to fit are left out.
pub(super) fn with_blocks(jpeg: Vec<u8>, blocks: &[(u8, Vec<u8>)]) -> Result<Vec<u8>> {
    let at = after_headers(&jpeg)?;
    let mut out = Vec::with_capacity(jpeg.len() + 4096);
    out.extend(&jpeg[..at]);
    for (marker, block) in blocks.iter().filter(|(_, b)| b.len() <= LONGEST_BLOCK) {
        out.extend([0xFF, *marker]);
        out.extend((block.len() as u16 + 2).to_be_bytes());
        out.extend(block);
    }
    out.extend(&jpeg[at..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ColourSpace;

    /// Smooth parts, noise and hard edges, the same every time.
    fn picture(width: u32, height: u32) -> Still {
        let mut seed = 0x9e37_79b9u32;
        let mut rgb = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 24) / 8;
                let edge = if (x / 37 + y / 23) % 2 == 0 { 60 } else { 0 };
                let colour = [x * 255 / width, y * 255 / height, (x + y) % 256];
                rgb.extend(colour.map(|c| (c / 2 + noise + edge) as u8));
            }
        }
        Still { width, height, rgb }
    }

    fn extras() -> Extras {
        Extras {
            exif: Some(b"Exif\0\0MM\0*\0\0\0\x08\0\0\0\0\0\0".to_vec()),
            xmp: Some("<x:xmpmeta/>".into()),
            profile: vec![7; 3000],
            space: ColourSpace::Srgb,
            resolution: 300,
        }
    }

    fn pixels(jpeg: &[u8]) -> (u32, u32, Vec<u8>) {
        let picture = image::load_from_memory(jpeg).expect("a JPEG that can be read").to_rgb8();
        (picture.width(), picture.height(), picture.into_raw())
    }

    #[test]
    fn bands_give_the_same_picture_as_the_whole() {
        // Sides that end in the middle of a square, a single row of bands that is
        // not worth it, and a picture too wide for many rows in a band.
        for (width, height) in
            [(640, 480), (333, 517), (8, 1024), (1, 257), (1000, 33), (64000, 70)]
        {
            let still = picture(width, height);
            let plain = whole(&still.rgb, (width, height), 90, Some(&extras())).unwrap();
            let Some(banded) = in_bands(&still, 90, &extras()).unwrap() else {
                assert!(height <= 32, "{width}×{height} was not cut into bands");
                continue;
            };
            assert!(pixels(&banded) == pixels(&plain), "{width}×{height}");
            // Everything that came before the data is still there.
            let head = after_headers(&plain).unwrap();
            assert_eq!(banded[..head], plain[..head], "{width}×{height}");
            assert!(banded.windows(4).any(|w| w == [0xFF, 0xDD, 0, 4]));
        }
    }

    #[test]
    fn a_whole_file_has_its_blocks_and_its_picture() {
        let still = picture(700, 500);
        let file = encode(&still, 85, &extras()).unwrap();
        assert!(file.windows(XMP.len()).any(|w| w == XMP));
        assert!(file.windows(4).any(|w| w == b"Exif"));
        let (width, height, rgb) = pixels(&file);
        assert_eq!((width, height), (700, 500));
        // Compressing loses a little, and no more than that.
        let off: u64 = rgb.iter().zip(&still.rgb).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
        assert!(off / (rgb.len() as u64) < 6, "{}", off / rgb.len() as u64);
    }

    #[test]
    fn files_that_are_not_ours_are_not_joined() {
        let still = picture(64, 64);
        let fine = whole(&still.rgb, (64, 64), 90, None).unwrap();
        assert!(parts(&fine).is_some());
        assert!(joined(&[fine.clone(), fine.clone()], 128, 64).is_some());
        // Cut short anywhere, or with other tables.
        for end in 0..fine.len() {
            assert!(parts(&fine[..end]).is_none(), "{end}");
        }
        let other = whole(&still.rgb, (64, 64), 50, None).unwrap();
        assert!(joined(&[fine.clone(), other], 128, 64).is_none());
        assert!(joined(&[fine.clone(), fine.clone()], 128, 70000).is_none());
        assert!(joined(&[], 128, 64).is_none());
        assert!(parts(b"\xFF\xD8\xFF\xC2\x00\x02").is_none());
    }
}
