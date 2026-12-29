//! Small pictures and colours for the interface.

use i_slint_core::graphics::{GradientStop, LinearGradientBrush};
use pm_edit::{LocalSlider, PointColour, Slider};
use pm_engine::Histogram;
use pm_engine::color::oklch_to_srgb;
use slint::{Brush, Color, Image, Rgba8Pixel, SharedPixelBuffer};

/// The middle of each colour of the mixer, as hues in OkLCh. These match the
/// ones the engine mixes with.
const MIXER: [f32; 8] = [25.0, 57.0, 103.0, 142.0, 195.0, 260.0, 302.0, 343.0];

const GREY: [f32; 3] = [0.5; 3];

fn colour([r, g, b]: [f32; 3]) -> Color {
    Color::from_rgb_f32(r, g, b)
}

fn blend(colours: impl IntoIterator<Item = [f32; 3]>) -> Brush {
    let colours: Vec<_> = colours.into_iter().map(colour).collect();
    let last = (colours.len() - 1).max(1) as f32;
    let stops = colours.iter().enumerate();
    let stops = stops.map(|(i, c)| GradientStop { color: *c, position: i as f32 / last });
    Brush::LinearGradient(LinearGradientBrush::new(90.0, stops))
}

/// The hue most software means by an angle: 0 is red and 120 is green.
fn plain_hue(degrees: f32) -> [f32; 3] {
    let h = degrees.rem_euclid(360.0) / 60.0;
    [(h - 3.0).abs() - 1.0, 2.0 - (h - 2.0).abs(), 2.0 - (h - 4.0).abs()].map(|v| v.clamp(0.0, 1.0))
}

fn vivid(hue: f32) -> [f32; 3] {
    oklch_to_srgb([0.68, 0.14, hue])
}

/// A hint of what a slider does along its track, for those about colour.
pub fn track(slider: Slider) -> Option<Brush> {
    use Slider as S;
    let offset = |first: S| slider.index().checked_sub(first.index()).filter(|i| *i < 8);
    if let Some(i) = offset(S::HueRed) {
        let before = MIXER[(i + 7) % 8] - if i == 0 { 360.0 } else { 0.0 };
        let after = MIXER[(i + 1) % 8] + if i == 7 { 360.0 } else { 0.0 };
        let half = |a: f32, b: f32| (a + b) / 2.0;
        return Some(blend([half(before, MIXER[i]), MIXER[i], half(after, MIXER[i])].map(vivid)));
    }
    if let Some(i) = offset(S::SaturationRed) {
        return Some(blend([GREY, vivid(MIXER[i])]));
    }
    if let Some(i) = offset(S::LuminanceRed).or_else(|| offset(S::GreyRed)) {
        let shade = |lightness, chroma| oklch_to_srgb([lightness, chroma, MIXER[i]]);
        return Some(blend([shade(0.25, 0.05), shade(0.65, 0.14), shade(0.92, 0.05)]));
    }
    Some(match slider {
        S::Temperature => blend([[0.25, 0.45, 0.85], [0.62, 0.62, 0.62], [0.90, 0.72, 0.20]]),
        S::Tint | S::CalibrateShadows => {
            blend([[0.25, 0.65, 0.30], [0.62, 0.62, 0.62], [0.75, 0.30, 0.70]])
        }
        S::Vibrance | S::Saturation => {
            blend([GREY, vivid(260.0), vivid(142.0), vivid(103.0), vivid(25.0)])
        }
        S::ShadowsHue | S::MidtonesHue | S::HighlightsHue | S::GlobalHue => {
            blend((0..=6).map(|i| plain_hue(i as f32 * 60.0).map(|v| v * 0.75 + 0.1)))
        }
        S::CalibrateRedHue => blend([vivid(343.0), vivid(25.0), vivid(57.0)]),
        S::CalibrateGreenHue => blend([vivid(103.0), vivid(142.0), vivid(195.0)]),
        S::CalibrateBlueHue => blend([vivid(195.0), vivid(260.0), vivid(302.0)]),
        S::CalibrateRedSaturation => blend([GREY, vivid(25.0)]),
        S::CalibrateGreenSaturation => blend([GREY, vivid(142.0)]),
        S::CalibrateBlueSaturation => blend([GREY, vivid(260.0)]),
        _ => return None,
    })
}

/// The same for the adjustments of a mask.
pub fn local_track(slider: LocalSlider) -> Option<Brush> {
    use LocalSlider as L;
    match slider {
        L::Temperature => track(Slider::Temperature),
        L::Tint => track(Slider::Tint),
        L::Saturation => track(Slider::Saturation),
        L::ColourHue => track(Slider::GlobalHue),
        // Every hue there is, starting and ending opposite the one in the middle.
        L::Hue => Some(blend((0..=8).map(|i| vivid(i as f32 * 45.0 + 205.0)))),
        _ => None,
    }
}

/// A colour picked for a mask: lightness, and both colour axes relative to it.
pub fn sample([lightness, a, b]: &[f32; 3]) -> Color {
    let hue = b.atan2(*a).to_degrees();
    colour(oklch_to_srgb([*lightness, a.hypot(*b) * lightness, hue]))
}

/// A picked colour as it was, and roughly as it will be.
pub fn swatch(p: &PointColour) -> [Color; 2] {
    let shift = |v: f32| v / 100.0;
    let before = [p.lightness, p.vividness * p.lightness, p.hue];
    let lightness = (p.lightness * (1.0 + 0.5 * shift(p.luminance_shift))).clamp(0.0, 1.0);
    let after = [
        lightness,
        p.vividness * lightness * (1.0 + shift(p.saturation_shift)),
        p.hue + (shift(p.hue_shift) * 0.8).to_degrees(),
    ];
    [before, after].map(|c| colour(oklch_to_srgb(c)))
}

/// Hue around the edge, fading to grey in the middle.
pub fn wheel() -> Image {
    const SIZE: usize = 300;
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(SIZE as u32, SIZE as u32);
    let middle = SIZE as f32 / 2.0;
    for (i, pixel) in pixels.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = ((i % SIZE) as f32 + 0.5 - middle, (i / SIZE) as f32 + 0.5 - middle);
        let far = x.hypot(y);
        let hue = plain_hue((-y).atan2(x).to_degrees());
        // Not as bright as it could be: the photo beside it is what counts.
        let strength = (far / middle).min(1.0) * 0.72;
        let shade = |v: f32| ((0.40 + (v * 0.80 - 0.40) * strength) * 255.0) as u8;
        // A soft edge.
        let alpha = ((middle - far).clamp(0.0, 1.0) * 255.0) as u8;
        *pixel = Rgba8Pixel { r: shade(hue[0]), g: shade(hue[1]), b: shade(hue[2]), a: alpha };
    }
    Image::from_rgba8(pixels)
}

/// Whether more than a trace of the picture is pure black, or has a colour at
/// its limit.
pub fn clipped(h: &Histogram) -> [bool; 2] {
    let total: u32 = h.green.iter().sum();
    let some = |count: u32| count > total / 2000;
    [
        some(h.red[0].min(h.green[0]).min(h.blue[0])),
        some(h.red[255].max(h.green[255]).max(h.blue[255])),
    ]
}

/// The three colours as soft shapes that overlap in grey. Transparent where there
/// is nothing.
pub fn histogram(h: &Histogram) -> Image {
    const SIZE: (usize, usize) = (512, 144);
    // For no colour, red, green, red and green, blue, and so on.
    const INKS: [[f32; 3]; 8] = [
        [0.0, 0.0, 0.0],
        [0.80, 0.32, 0.29],
        [0.36, 0.65, 0.37],
        [0.79, 0.69, 0.36],
        [0.31, 0.47, 0.83],
        [0.73, 0.42, 0.74],
        [0.36, 0.69, 0.76],
        [0.56, 0.56, 0.56],
    ];
    let smooth = |bins: &[u32; 256]| -> Vec<f32> {
        let at = |i: isize| bins[i.clamp(0, 255) as usize] as f32;
        let around = [1.0, 4.0, 7.0, 4.0, 1.0];
        (0..256)
            .map(|i| (-2..3).map(|d| at(i + d) * around[(d + 2) as usize]).sum::<f32>() / 17.0)
            .collect()
    };
    let bins = [smooth(&h.red), smooth(&h.green), smooth(&h.blue)];
    // Ignore the end bins when scaling, so clipping does not flatten the rest.
    let middle = bins.iter().flat_map(|c| &c[4..252]).copied();
    let peak = middle.fold(1.0, f32::max);
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(SIZE.0 as u32, SIZE.1 as u32);
    for (i, pixel) in pixels.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (i % SIZE.0, SIZE.1 - 1 - i / SIZE.0);
        let along = x as f32 / (SIZE.0 - 1) as f32 * 255.0;
        // How much of the pixel each colour covers.
        let covers = |c: &Vec<f32>| {
            let left = along as usize;
            let count = c[left] + (c[(left + 1).min(255)] - c[left]) * along.fract();
            let height = (count / peak).sqrt().min(1.0) * SIZE.1 as f32;
            (height - y as f32).clamp(0.0, 1.0)
        };
        let covers = [covers(&bins[0]), covers(&bins[1]), covers(&bins[2])];
        let mut colour = [0.0; 4];
        for (set, ink) in INKS.iter().enumerate().skip(1) {
            let share = |c: usize| if set >> c & 1 == 1 { covers[c] } else { 1.0 - covers[c] };
            let share = share(0) * share(1) * share(2);
            colour[3] += share;
            (0..3).for_each(|c| colour[c] += share * ink[c]);
        }
        let alpha = colour[3];
        let byte = |c: usize| (colour[c] / alpha.max(1e-4) * 255.0).round() as u8;
        *pixel = Rgba8Pixel { r: byte(0), g: byte(1), b: byte(2), a: (alpha * 235.0) as u8 };
    }
    Image::from_rgba8(pixels)
}

#[cfg(test)]
mod tests {
    /// The parts of a colour of six digits. One of eight lets some of what is
    /// behind it through.
    fn seen(hex: &str, behind: [f64; 3]) -> [f64; 3] {
        let part = |i: usize| {
            let digits = hex.get(1 + 2 * i..3 + 2 * i);
            digits.map_or(1.0, |d| f64::from(u8::from_str_radix(d, 16).unwrap()) / 255.0)
        };
        [0, 1, 2].map(|i| behind[i] + (part(i) - behind[i]) * part(3))
    }

    /// How far apart two colours are in brightness, as the guidelines for readable
    /// text measure it.
    fn contrast(a: [f64; 3], b: [f64; 3]) -> f64 {
        let brightness = |colour: [f64; 3]| {
            let linear =
                |v: f64| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
            0.2126 * linear(colour[0]) + 0.7152 * linear(colour[1]) + 0.0722 * linear(colour[2])
        };
        let (a, b) = (brightness(a), brightness(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_can_be_read() {
        let theme = include_str!("../../pm-ui/ui/theme.slint");
        let colour = |name: &str, light: bool| {
            let line = theme.lines().find(|l| l.contains(&format!("<color> {name}:"))).unwrap();
            let (first, second) = line.split_once("light ? ").unwrap().1.split_once(" : ").unwrap();
            if light { first } else { second.trim_end_matches(';') }
        };
        for light in [false, true] {
            let far = |text: &str, behind: &str, least: f64| {
                let panel = seen(colour("panel", light), [0.0; 3]);
                let behind_it = seen(colour(behind, light), panel);
                let found = contrast(seen(colour(text, light), behind_it), behind_it);
                assert!(found >= least, "{text} on {behind} has {found:.2}, light: {light}");
            };
            for behind in ["panel", "raised", "sunken", "hover"] {
                far("text", behind, 4.5);
                far("bright", behind, 4.5);
                far("quiet", behind, 4.5);
            }
            // Next to the name in a chosen line, which is easier to read.
            far("quiet", "chosen", 4.0);
            far("bright", "chosen", 4.5);
            far("bright", "strong", 4.5);
            far("problem", "panel", 4.5);
            far("accent", "panel", if light { 3.0 } else { 4.5 });
            far("on-accent", "accent", 4.5);
            // The ring around what has the keyboard, and the handle of a slider.
            far("knob", "panel", 3.0);
        }
    }
}
