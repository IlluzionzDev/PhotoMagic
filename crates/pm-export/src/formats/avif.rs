use anyhow::{Context, Result, anyhow};
use avif_serialize::Aviffy;
use avif_serialize::constants as names;
use rav1e::prelude::*;
use rayon::prelude::*;

use super::Extras;
use crate::ColourSpace;
use crate::picture::Picture;

/// How brightness is spread over the numbers in a file.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Spread {
    Srgb,
}

pub(super) fn encode(picture: &Picture, quality: u8, extras: &Extras) -> Result<Vec<u8>> {
    write(picture, quality, extras, Spread::Srgb)
}

/// Ten bits for each colour, which leaves no bands in skies.
const BITS: u8 = 10;

/// Brightness and two colour differences, by the weights of Rec. 601. That is what
/// every AVIF reader expects unless told otherwise.
fn planes(picture: &Picture) -> [Vec<u16>; 3] {
    let most = f32::from((1u16 << BITS) - 1);
    let middle = f32::from(1u16 << (BITS - 1));
    let parts = |p: &[u16]| {
        let [r, g, b] = [p[0], p[1], p[2]].map(|v| f32::from(v) / 65535.0 * most);
        let y = 0.299 * r + 0.587 * g + 0.114 * b;
        [y, middle + (b - y) * 0.5 / (1.0 - 0.114), middle + (r - y) * 0.5 / (1.0 - 0.299)]
    };
    std::array::from_fn(|i| {
        let one = |p: &[u16]| parts(p)[i].round().clamp(0.0, most) as u16;
        picture.rgb.par_chunks_exact(3).map(one).collect()
    })
}

fn write(picture: &Picture, quality: u8, extras: &Extras, spread: Spread) -> Result<Vec<u8>> {
    let (width, height) = (picture.width as usize, picture.height as usize);
    let (primaries, named) = match extras.space {
        ColourSpace::Srgb => (ColorPrimaries::BT709, names::ColorPrimaries::Bt709),
        ColourSpace::Rec2020 => (ColorPrimaries::BT2020, names::ColorPrimaries::Bt2020),
        _ => (ColorPrimaries::SMPTE432, names::ColorPrimaries::DisplayP3),
    };
    let (transfer, spread_named) = match spread {
        Spread::Srgb => (TransferCharacteristics::SRGB, names::TransferCharacteristics::Srgb),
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
    for (plane, samples) in frame.planes.iter_mut().zip(planes(picture)) {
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
