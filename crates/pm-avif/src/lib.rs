//! Pictures as AVIF files.
//!
//! This is all that uses `rav1e`. That library is built again in every crate that calls
//! it, which took as long as the rest of `pm-export`, and twice because of its tests.

use anyhow::{Context, Result, anyhow, ensure};
use avif_serialize::Aviffy;
use avif_serialize::constants as names;
use rav1e::prelude::*;

/// How many bits each number has. Ten leave no bands in skies.
pub const BITS: u8 = 10;

/// What the purest red, green and blue of a file are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Primaries {
    Srgb,
    DisplayP3,
    Rec2020,
}

/// How brightness is spread over the numbers in a file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Brightness {
    Srgb,
    /// By real brightness (SMPTE ST 2084), for HDR.
    Light,
}

/// A picture as AVIF files keep it: brightness and two colour differences by the weights
/// of Rec. 601, from 0 to the most that fits into [`BITS`].
pub struct Picture<'a> {
    pub width: u32,
    pub height: u32,
    pub planes: [&'a [u16]; 3],
    pub primaries: Primaries,
    pub brightness: Brightness,
    pub exif: Option<&'a [u8]>,
}

/// Turns a picture into a file. The quality goes from 1 to 100.
pub fn encode(picture: &Picture<'_>, quality: u8) -> Result<Vec<u8>> {
    let (width, height) = (picture.width as usize, picture.height as usize);
    ensure!(picture.planes.iter().all(|p| p.len() == width * height), "an incomplete picture");
    let (primaries, named) = match picture.primaries {
        Primaries::Srgb => (ColorPrimaries::BT709, names::ColorPrimaries::Bt709),
        Primaries::Rec2020 => (ColorPrimaries::BT2020, names::ColorPrimaries::Bt2020),
        Primaries::DisplayP3 => (ColorPrimaries::SMPTE432, names::ColorPrimaries::DisplayP3),
    };
    let (transfer, spread_named) = match picture.brightness {
        Brightness::Srgb => (TransferCharacteristics::SRGB, names::TransferCharacteristics::Srgb),
        Brightness::Light => {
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
    for (plane, samples) in frame.planes.iter_mut().zip(picture.planes) {
        plane.copy_from_raw_u8(bytemuck::cast_slice(samples), width * 2, 2);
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
    if let Some(exif) = picture.exif {
        file.set_exif(exif.to_vec());
    }
    let mut out = Vec::new();
    file.set_width(picture.width).set_height(picture.height).set_bit_depth(BITS);
    file.write_slice(&mut out, &data, None).context("cannot put the AVIF file together")?;
    Ok(out)
}
