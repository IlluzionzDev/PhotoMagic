//! The film-like curve every photo gets, and its opposite.
//!
//! A finished picture has had such a curve already. Taking it off again turns the
//! picture back into light, so that every slider works on it as usual, and
//! putting it on at the end gives exactly the picture there was.

/// These match tone.wgsl.
pub const MIDDLE_GREY: f32 = 0.18;
/// In stops.
pub const BASE_EXPOSURE: f32 = 0.85;
pub const BASE_CONTRAST: f32 = 1.6;
/// Stops above a full sensor that reach white.
pub const HEADROOM: f32 = 1.0;

pub fn knee() -> f32 {
    MIDDLE_GREY.powf(BASE_CONTRAST) * (1.0 / MIDDLE_GREY - 1.0)
}

/// Light after exposure, to brightness from 0 to 1.
pub fn shoulder(light: f32) -> f32 {
    let y = light.max(0.0).powf(BASE_CONTRAST);
    y / (y + knee())
}

/// The brightest that `shoulder` is asked for.
pub fn white() -> f32 {
    shoulder((BASE_EXPOSURE + HEADROOM).exp2())
}

/// Brightness in a finished picture, to light where 1 is a full sensor.
pub fn unfinished(brightness: f32) -> f32 {
    let y = brightness.clamp(0.0, 1.0) * white();
    (knee() * y / (1.0 - y)).powf(1.0 / BASE_CONTRAST) * (-BASE_EXPOSURE).exp2()
}

/// Goes on above 1, for highlights brighter than white.
pub fn encode(light: f32) -> f32 {
    if light <= 0.0031308 { light * 12.92 } else { 1.055 * light.powf(1.0 / 2.4) - 0.055 }
}

pub fn decode(encoded: f32) -> f32 {
    if encoded <= 0.04045 { encoded / 12.92 } else { ((encoded + 0.055) / 1.055).powf(2.4) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_curve_can_be_taken_off_again() {
        for brightness in [0.0, 0.001, 0.05, 0.18, 0.5, 0.9, 1.0] {
            let again = shoulder(unfinished(brightness) * BASE_EXPOSURE.exp2()) / white();
            assert!((again - brightness).abs() < 1e-5, "{brightness} became {again}");
        }
        assert!((unfinished(1.0) - HEADROOM.exp2()).abs() < 1e-3);
    }
}
