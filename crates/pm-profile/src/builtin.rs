//! The looks that come with PhotoMagic. Each is a small formula on sRGB-encoded
//! colour, turned into a table when it is first used.

use crate::Lut;

type Colour = [f32; 3];

fn luma([r, g, b]: Colour) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn mix(a: Colour, b: Colour, t: f32) -> Colour {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn saturate(c: Colour, by: f32) -> Colour {
    mix([luma(c); 3], c, by)
}

/// More for muted colours than for vivid ones.
fn enliven(c: Colour, by: f32) -> Colour {
    let top = c.iter().copied().fold(0.0, f32::max);
    let bottom = c.iter().copied().fold(1.0, f32::min);
    saturate(c, 1.0 + by * (1.0 - (top - bottom)))
}

/// An S-curve that leaves black, white and the middle alone.
fn contrast(c: Colour, by: f32) -> Colour {
    c.map(|v| {
        let v = v.clamp(0.0, 1.0);
        v + by * (v * v * (3.0 - 2.0 * v) - v)
    })
}

/// Lifts black and lowers white, like an old print.
fn fade(c: Colour, black: f32, white: f32) -> Colour {
    c.map(|v| black + v * (white - black))
}

/// Tints the dark and light ends in different directions.
fn split(c: Colour, dark: Colour, light: Colour) -> Colour {
    let y = luma(c);
    let (low, high) = ((1.0 - y) * (1.0 - y), y * y);
    // Both ends stay neutral, so black and white are still black and white.
    let room = 4.0 * y * (1.0 - y);
    std::array::from_fn(|i| c[i] + room * (dark[i] * low + light[i] * high))
}

/// How much a colour belongs to a hue, given in degrees.
fn towards(c: Colour, hue: f32, width: f32) -> f32 {
    let [r, g, b] = c;
    let (x, y) = (r - 0.5 * (g + b), 0.866 * (g - b));
    let here = y.atan2(x).to_degrees();
    let off = (here - hue + 540.0).rem_euclid(360.0) - 180.0;
    let near = (1.0 - off.abs() / width).max(0.0);
    near * (x.hypot(y) * 3.0).min(1.0)
}

fn grey(c: Colour, weights: Colour) -> Colour {
    // Weighted in linear light, like a coloured filter in front of the lens.
    let light: f32 = (0..3).map(|i| c[i].powf(2.2) * weights[i]).sum();
    [light.clamp(0.0, 1.0).powf(1.0 / 2.2); 3]
}

type Formula = fn(Colour) -> Colour;

/// Name, group, whether it is black and white, and the formula.
const LOOKS: [(&str, &str, bool, Formula); 16] = [
    ("Flat", "Basic", false, |c| fade(contrast(saturate(c, 0.9), -0.45), 0.03, 0.97)),
    ("Vivid", "Basic", false, |c| contrast(enliven(c, 0.45), 0.25)),
    ("Portrait", "Basic", false, |c| {
        let skin = towards(c, 25.0, 35.0);
        let c = mix(enliven(c, 0.08), saturate(c, 0.94), skin);
        contrast(c.map(|v| v + skin * 0.02 * (1.0 - v)), -0.08)
    }),
    ("Landscape", "Basic", false, |c| {
        let (sky, leaf) = (towards(c, 220.0, 50.0), towards(c, 105.0, 50.0));
        let c = saturate(c, 1.05 + 0.3 * sky + 0.22 * leaf);
        contrast(c.map(|v| v * (1.0 - 0.10 * sky)), 0.22)
    }),
    ("Warm print", "Film-like", false, |c| {
        let c = split(contrast(saturate(c, 0.94), 0.2), [0.00, 0.01, 0.03], [0.06, 0.02, -0.06]);
        fade(c, 0.025, 0.985)
    }),
    ("Cool slide", "Film-like", false, |c| {
        split(contrast(enliven(c, 0.25), 0.35), [-0.04, 0.0, 0.06], [0.0, 0.01, 0.02])
    }),
    ("Soft negative", "Film-like", false, |c| {
        let c = split(contrast(saturate(c, 0.86), -0.12), [-0.02, 0.03, 0.03], [0.05, 0.02, -0.02]);
        fade(c, 0.04, 0.98)
    }),
    ("Faded", "Film-like", false, |c| {
        let c = split(saturate(c, 0.72), [0.02, 0.0, 0.05], [0.04, 0.03, -0.03]);
        fade(contrast(c, -0.1), 0.09, 0.95)
    }),
    ("Teal and orange", "Film-like", false, |c| {
        split(contrast(enliven(c, 0.12), 0.22), [-0.10, 0.02, 0.07], [0.09, 0.02, -0.07])
    }),
    ("Bleached", "Film-like", false, |c| contrast(saturate(c, 0.42), 0.55)),
    ("Neutral grey", "Black and white", true, |c| grey(c, [0.2126, 0.7152, 0.0722])),
    ("Strong grey", "Black and white", true, |c| contrast(grey(c, [0.30, 0.62, 0.08]), 0.6)),
    ("Red filter", "Black and white", true, |c| contrast(grey(c, [0.85, 0.20, -0.05]), 0.3)),
    ("Green filter", "Black and white", true, |c| contrast(grey(c, [0.10, 0.85, 0.05]), 0.1)),
    ("Soft grey", "Black and white", true, |c| {
        fade(contrast(grey(c, [0.35, 0.55, 0.10]), -0.15), 0.05, 0.97)
    }),
    ("Sepia", "Black and white", true, |c| {
        let c = grey(c, [0.30, 0.60, 0.10]);
        split(c, [0.10, 0.02, -0.08], [0.06, 0.02, -0.07])
    }),
];

pub fn names() -> impl Iterator<Item = (&'static str, &'static str)> {
    LOOKS.into_iter().map(|(name, group, ..)| (name, group))
}

pub fn look(name: &str) -> Option<Lut> {
    let (.., monochrome, formula) = LOOKS.into_iter().find(|look| look.0 == name)?;
    Some(Lut { monochrome, ..Lut::from_fn(33, formula) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_keep_greys_in_order_and_mostly_neutral() {
        for (name, _) in names() {
            let lut = look(name).unwrap();
            let ramp: Vec<f32> = (0..=20).map(|i| luma(lut.sample([i as f32 / 20.0; 3]))).collect();
            assert!(ramp.windows(2).all(|w| w[1] > w[0]), "{name}: {ramp:?}");
            assert!(ramp[0] < 0.1 && ramp[20] > 0.94, "{name}: {ramp:?}");
            for end in [0.0, 1.0] {
                let [r, g, b] = lut.sample([end; 3]);
                assert!((r - g).abs() < 1e-3 && (b - g).abs() < 1e-3, "{name} tints {end}");
            }
        }
    }

    #[test]
    fn black_and_white_looks_have_no_hue_of_their_own() {
        for (name, _) in names().filter(|(n, _)| *n != "Sepia") {
            let lut = look(name).unwrap();
            let [r, g, b] = lut.sample([0.8, 0.3, 0.2]);
            assert_eq!(lut.monochrome, r == g && g == b, "{name}");
        }
    }
}
