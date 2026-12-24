use anyhow::{Result, anyhow, ensure};
use zune_core::bit_depth::BitDepth;
use zune_core::colorspace::{ColorPrimaries, ColorSpace, SingleColorPrimary};
use zune_core::options::EncoderOptions;
use zune_jpegxl::JxlSimpleEncoder;

use super::{Extras, Pixels};
use crate::ColourSpace;

/// Exactly the same pixels in a smaller file. Encoders for smaller files yet have
/// licences that do not fit this app.
pub(super) fn encode(pixels: &Pixels, extras: &Extras) -> Result<Vec<u8>> {
    let (width, height) = pixels.size();
    let (bytes, depth): (&[u8], _) = match pixels {
        Pixels::Eight(still) => (&still.rgb, BitDepth::Eight),
        Pixels::Sixteen(picture) | Pixels::Shining(picture, _) | Pixels::Bright(picture, _) => {
            (bytemuck::cast_slice(&picture.rgb), BitDepth::Sixteen)
        }
    };
    let options = EncoderOptions::new(width as usize, height as usize, ColorSpace::RGB, depth);
    let mut encoder = JxlSimpleEncoder::new(bytes, options);
    let named = match extras.space {
        ColourSpace::Srgb => None,
        ColourSpace::Rec2020 => Some([[0.708, 0.292], [0.170, 0.797], [0.131, 0.046]]),
        _ => Some([[0.680, 0.320], [0.265, 0.690], [0.150, 0.060]]),
    };
    if let Some(named) = named {
        encoder.set_color_primaries(primaries(named));
    }
    let mut picture = Vec::new();
    encoder.encode(&mut picture).map_err(|e| anyhow!("the JPEG XL encoder failed: {e:?}"))?;

    // A bare picture is a proper file, but details need boxes around everything.
    if extras.exif.is_none() && extras.xmp.is_none() {
        return Ok(picture);
    }
    let mut out = Vec::with_capacity(picture.len() + 4096);
    let mut add = |name: &[u8; 4], parts: &[&[u8]]| -> Result<()> {
        let length = 8 + parts.iter().map(|p| p.len()).sum::<usize>();
        ensure!(length <= u32::MAX as usize, "the picture is too large");
        out.extend((length as u32).to_be_bytes());
        out.extend(name);
        parts.iter().for_each(|p| out.extend(*p));
        Ok(())
    };
    add(b"JXL ", &[&[0x0D, 0x0A, 0x87, 0x0A]])?;
    add(b"ftyp", &[b"jxl \0\0\0\0jxl "])?;
    if let Some(exif) = &extras.exif {
        add(b"Exif", &[&[0; 4], exif])?;
    }
    if let Some(xmp) = &extras.xmp {
        add(b"xml ", &[xmp.as_bytes()])?;
    }
    add(b"jxlc", &[&picture])?;
    Ok(out)
}

fn primaries(xy: [[f64; 2]; 3]) -> ColorPrimaries {
    let place = |[x, y]: [f64; 2]| SingleColorPrimary { x, y, z: 1.0 - x - y };
    let [red, green, blue] = xy.map(place);
    ColorPrimaries { red, green, blue, white_point: place([0.3127, 0.3290]) }
}
