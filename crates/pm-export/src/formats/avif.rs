use anyhow::{Context, Result, anyhow};
use avif_serialize::Aviffy;
use avif_serialize::constants as names;
use rav1e::prelude::*;
use rayon::prelude::*;

use super::Extras;
use crate::ColourSpace;
use crate::picture::{Picture, decode};

/// How brightness is spread over the numbers in a file.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Spread {
    Srgb,
    /// By real brightness (SMPTE ST 2084), for HDR. The picture's largest number is
    /// this many times as bright as white.
    Light(f32),
}

/// How bright white is, in candelas per square metre (ITU-R BT.2408).
const WHITE: f32 = 203.0;

/// The number for a brightness, as HDR screens expect it.
fn by_light(nits: f32) -> f32 {
    let y = (nits / 10_000.0).clamp(0.0, 1.0).powf(0.159_301_76);
    ((0.835_937_5 + 18.851_563 * y) / (1.0 + 18.6875 * y)).powf(78.84375)
}

/// What to write for each number in a picture, from 0 to 1.
fn table(spread: Spread) -> Vec<f32> {
    let number = |v: u16| {
        let v = f32::from(v) / 65535.0;
        match spread {
            Spread::Srgb => v,
            Spread::Light(peak) => by_light(decode(v) * peak * WHITE),
        }
    };
    (0..=u16::MAX).into_par_iter().map(number).collect()
}

/// Ten bits for each colour, which leaves no bands in skies.
const BITS: u8 = 10;

/// Brightness and two colour differences, by the weights of Rec. 601. That is what
/// every AVIF reader expects unless told otherwise.
fn planes(picture: &Picture, spread: Spread) -> [Vec<u16>; 3] {
    let table = table(spread);
    let most = f32::from((1u16 << BITS) - 1);
    let middle = f32::from(1u16 << (BITS - 1));
    let parts = |p: &[u16]| {
        let [r, g, b] = [p[0], p[1], p[2]].map(|v| table[usize::from(v)] * most);
        let y = 0.299 * r + 0.587 * g + 0.114 * b;
        [y, middle + (b - y) * 0.5 / (1.0 - 0.114), middle + (r - y) * 0.5 / (1.0 - 0.299)]
    };
    std::array::from_fn(|i| {
        let one = |p: &[u16]| parts(p)[i].round().clamp(0.0, most) as u16;
        picture.rgb.par_chunks_exact(3).map(one).collect()
    })
}

pub(super) fn encode(
    picture: &Picture,
    quality: u8,
    extras: &Extras,
    spread: Spread,
) -> Result<Vec<u8>> {
    let (width, height) = (picture.width as usize, picture.height as usize);
    let (primaries, named) = match extras.space {
        ColourSpace::Srgb => (ColorPrimaries::BT709, names::ColorPrimaries::Bt709),
        ColourSpace::Rec2020 => (ColorPrimaries::BT2020, names::ColorPrimaries::Bt2020),
        _ => (ColorPrimaries::SMPTE432, names::ColorPrimaries::DisplayP3),
    };
    let (transfer, spread_named) = match spread {
        Spread::Srgb => (TransferCharacteristics::SRGB, names::TransferCharacteristics::Srgb),
        Spread::Light(_) => {
            (TransferCharacteristics::SMPTE2084, names::TransferCharacteristics::Smpte2084)
        }
    };
    let mut speed_settings = SpeedSettings::from_preset(9);
    speed_settings.rdo_lookahead_frames = 1;
    speed_settings.scene_detection_mode = SceneDetectionSpeed::None;
    speed_settings.multiref = false;
    // Good photos keep their fine grain, which these would smooth away.
    let fine = quality >= 70;
    (speed_settings.cdef, speed_settings.lrf) = (!fine, false);
    // High qualities are close together, as small differences show there.
    let share = f32::from(quality.clamp(1, 100)) / 100.0;
    let step = if share >= 0.8 { (1.0 - share) * 2.6 } else { 0.52 + (0.8 - share) * 0.6 };
    let config = EncoderConfig {
        width,
        height,
        bit_depth: usize::from(BITS),
        chroma_sampling: ChromaSampling::Cs444,
        pixel_range: PixelRange::Full,
        color_description: Some(ColorDescription {
            color_primaries: primaries,
            transfer_characteristics: transfer,
            matrix_coefficients: MatrixCoefficients::BT601,
        }),
        still_picture: true,
        quantizer: (step * 255.0).round() as usize,
        tiles: rayon::current_num_threads().min(width * height / (512 * 512)).max(1),
        speed_settings,
        ..Default::default()
    };
    let failed = |e: &dyn std::fmt::Display| anyhow!("the AVIF encoder failed: {e}");
    let mut context: rav1e::Context<u16> =
        Config::new().with_encoder_config(config).new_context().map_err(|e| failed(&e))?;
    let mut frame = context.new_frame();
    for (plane, samples) in frame.planes.iter_mut().zip(planes(picture, spread)) {
        plane.copy_from_raw_u8(bytemuck::cast_slice(&samples), width * 2, 2);
    }
    context.send_frame(frame).map_err(|e| failed(&e))?;
    context.flush();
    let mut data = Vec::new();
    loop {
        match context.receive_packet() {
            Ok(packet) => data.extend(packet.data),
            Err(EncoderStatus::Encoded) => {}
            Err(EncoderStatus::LimitReached) => break,
            Err(e) => return Err(failed(&e)),
        }
    }
    let mut file = Aviffy::new();
    file.set_color_primaries(named)
        .set_transfer_characteristics(spread_named)
        .set_matrix_coefficients(names::MatrixCoefficients::Bt601)
        .set_full_color_range(true);
    if let Some(exif) = &extras.exif {
        file.set_exif(exif.clone());
    }
    let mut out = Vec::new();
    file.set_width(picture.width).set_height(picture.height).set_bit_depth(BITS);
    file.write_slice(&mut out, &data, None).context("cannot put the AVIF file together")?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brightness_follows_the_standard() {
        // From ITU-R BT.2100 and BT.2408.
        for (nits, expected) in [(0.0, 0.0), (100.0, 0.508), (203.0, 0.581), (10_000.0, 1.0)] {
            let found = by_light(nits);
            assert!((found - expected).abs() < 0.001, "{nits}: {found}");
        }
    }
}
