use std::borrow::Cow;

use anyhow::Result;
use png::{BitDepth, ColorType, Compression, Encoder, Info, PixelDimensions, Unit};
use rayon::prelude::*;

use super::{Extras, Pixels};

pub(super) fn encode(pixels: &Pixels, extras: &Extras) -> Result<Vec<u8>> {
    let (width, height) = pixels.size();
    let mut info = Info::with_size(width, height);
    info.color_type = ColorType::Rgb;
    info.icc_profile = Some(Cow::Borrowed(&extras.profile));
    info.exif_metadata = extras.exif.as_deref().map(Cow::Borrowed);
    let per_metre = (f64::from(extras.resolution) / 0.0254).round() as u32;
    info.pixel_dims = Some(PixelDimensions { xppu: per_metre, yppu: per_metre, unit: Unit::Meter });
    let samples: Cow<'_, [u8]> = match pixels {
        Pixels::Eight(still) => Cow::Borrowed(&still.rgb),
        Pixels::Sixteen(picture) | Pixels::Shining(picture, _) | Pixels::Bright(picture, _) => {
            info.bit_depth = BitDepth::Sixteen;
            let mut bytes = vec![0u8; picture.rgb.len() * 2];
            let pairs = bytes.par_chunks_exact_mut(2).zip(&picture.rgb);
            pairs.for_each(|(out, v)| out.copy_from_slice(&v.to_be_bytes()));
            Cow::Owned(bytes)
        }
    };
    let mut out = Vec::with_capacity(samples.len() / 2);
    let mut encoder = Encoder::with_info(&mut out, info)?;
    encoder.set_compression(Compression::Fast);
    if let Some(xmp) = &extras.xmp {
        encoder.add_itxt_chunk("XML:com.adobe.xmp".into(), xmp.clone())?;
    }
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&samples)?;
    writer.finish()?;
    Ok(out)
}
