use anyhow::{Result, ensure};
use image::codecs::jpeg::{JpegEncoder, PixelDensity};
use image::{ExtendedColorType, ImageEncoder};
use pm_engine::Still;

use super::Extras;

/// What a block of XMP in a JPEG starts with.
pub(super) const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

/// The most that fits in one block, whose length has 16 bits.
const LONGEST_BLOCK: usize = 65_533;

pub(super) fn encode(still: &Still, quality: u8, extras: &Extras) -> Result<Vec<u8>> {
    let (width, height) = (still.width, still.height);
    ensure!(width.max(height) <= 65535, "JPEG files cannot be larger than 65,535 pixels");
    let mut out = Vec::with_capacity(still.rgb.len() / 6);
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    encoder.set_pixel_density(PixelDensity::dpi(extras.resolution as u16));
    encoder.set_icc_profile(extras.profile.clone())?;
    if let Some(exif) = &extras.exif {
        encoder.set_exif_metadata(exif.clone())?;
    }
    encoder.write_image(&still.rgb, width, height, ExtendedColorType::Rgb8)?;
    match &extras.xmp {
        Some(xmp) => with_blocks(out, &[(0xE1, [XMP, xmp.as_bytes()].concat())]),
        None => Ok(out),
    }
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
