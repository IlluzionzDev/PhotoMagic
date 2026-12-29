use anyhow::Result;
use pm_avif::{BITS, Brightness, Primaries};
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
    let planes = planes(picture, spread);
    let picture = pm_avif::Picture {
        width: picture.width,
        height: picture.height,
        planes: planes.each_ref().map(Vec::as_slice),
        primaries: match extras.space {
            ColourSpace::Srgb => Primaries::Srgb,
            ColourSpace::Rec2020 => Primaries::Rec2020,
            _ => Primaries::DisplayP3,
        },
        brightness: match spread {
            Spread::Srgb => Brightness::Srgb,
            Spread::Light(_) => Brightness::Light,
        },
        exif: extras.exif.as_deref(),
    };
    pm_avif::encode(&picture, quality)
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
