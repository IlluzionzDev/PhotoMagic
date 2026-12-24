//! Photos the way models want them: small, upright, and about as bright as the
//! pictures they were trained with.

use anyhow::{Result, anyhow};
use fast_image_resize as resize;
use pm_engine::Small;
use rayon::prelude::*;
use resize::{PixelType, images::Image};

/// The long side of the maps that are made, and of the picture behind them.
pub(crate) const LONG_SIDE: usize = 1024;

/// How bright a middling pixel should be, from 0 to 1.
const MIDDLE: f32 = 0.45;
/// How far beyond white the brightest parts may go for that.
const BEYOND: f32 = 2.5;

/// What most models were trained with: the usual brightness of red, green and blue
/// in photos, and how much they vary.
pub(crate) const USUAL: [[f32; 3]; 2] = [[0.485, 0.456, 0.406], [0.229, 0.224, 0.225]];

pub(crate) struct Picture {
    pub width: usize,
    pub height: usize,
    /// Cube roots of the camera's colours, which edges are judged by.
    pub guide: Vec<[f32; 3]>,
    /// Ordinary sRGB from 0 to 1.
    pub shown: Vec<[f32; 3]>,
}

/// An area in fractions of the picture: left, top, right and bottom.
pub(crate) type Area = [f32; 4];

pub(crate) const ALL: Area = [0.0, 0.0, 1.0, 1.0];

impl Picture {
    pub fn new(small: &Small) -> Result<Self> {
        let (width, height) = fitted((small.width, small.height), LONG_SIDE);
        let light = scaled(&small.pixels, (small.width, small.height), ALL, (width, height))?;
        let blown = scaled_plane(&small.blown, (small.width, small.height), (width, height))?;
        let m = small.to_srgb;
        let linear: Vec<[f32; 3]> = light
            .par_iter()
            .zip(&blown)
            .map(|(p, blown)| {
                // Where the sensor was full, there is no colour left but white.
                let most = p[0].max(p[1]).max(p[2]);
                let p = p.map(|v| v + (most - v) * blown.clamp(0.0, 1.0));
                m.map(|row| (row[0] * p[0] + row[1] * p[1] + row[2] * p[2]).max(0.0))
            })
            .collect();
        // RAW light says nothing about how bright a photo is meant to be. Most
        // photos have bright parts that are allowed to become white. Those that are
        // still dark after that are lifted.
        let mut levels: Vec<f32> =
            linear.iter().step_by(7).map(|p| p[0].max(p[1]).max(p[2])).collect();
        levels.sort_unstable_by(f32::total_cmp);
        let part = |share: f32| levels[((levels.len() - 1) as f32 * share) as usize];
        let white = 1.0 / part(0.985).max(1e-5);
        let wanted = MIDDLE.powf(2.2) / part(0.5).max(1e-6);
        let gain = wanted.clamp(white, white * BEYOND);
        let middle = encoded(part(0.5) * gain).clamp(0.01, 0.99);
        let lift = (MIDDLE.ln() / middle.ln()).clamp(0.5, 1.0);
        let shown =
            linear.par_iter().map(|p| p.map(|v| encoded(softened(v * gain)).powf(lift))).collect();
        let guide = light.par_iter().map(|p| p.map(|v| v.max(0.0).cbrt())).collect();
        Ok(Self { width, height, guide, shown })
    }

    /// An area of it, stretched to a size. The colours come one after the other,
    /// less `mean` and divided by `spread`.
    pub fn planes(
        &self,
        area: Area,
        size: (usize, usize),
        [mean, spread]: [[f32; 3]; 2],
    ) -> Result<Vec<f32>> {
        let pixels = self.pixels(area, size)?;
        let plane = |c: usize| pixels.iter().map(move |p| (p[c], c));
        Ok((0..3).flat_map(plane).map(|(v, c)| (v - mean[c]) / spread[c]).collect())
    }

    /// The same with the colours of each pixel together, from 0 to 1.
    pub fn pixels(&self, area: Area, size: (usize, usize)) -> Result<Vec<[f32; 3]>> {
        scaled(&self.shown, (self.width, self.height), area, size)
    }
}

/// Leaves dark and middling light alone, and lets bright light approach white.
fn softened(v: f32) -> f32 {
    const FROM: f32 = 0.6;
    if v <= FROM { v } else { 1.0 - (1.0 - FROM) * (-(v - FROM) / (1.0 - FROM)).exp() }
}

fn encoded(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// A size with the same shape, and at most this many pixels on its long side.
pub(crate) fn fitted((width, height): (usize, usize), long_side: usize) -> (usize, usize) {
    let scale = (long_side as f32 / width.max(height) as f32).min(1.0);
    let side = |v: usize| ((v as f32 * scale).round() as usize).max(1);
    (side(width), side(height))
}

/// An area of a picture in another size.
pub(crate) fn scaled(
    pixels: &[[f32; 3]],
    from: (usize, usize),
    area: Area,
    to: (usize, usize),
) -> Result<Vec<[f32; 3]>> {
    let flat = resized(bytemuck::cast_slice(pixels), PixelType::F32x3, from, area, to)?;
    Ok(flat.as_chunks::<3>().0.to_vec())
}

/// The same for a single number at each place.
pub(crate) fn scaled_plane(
    values: &[f32],
    from: (usize, usize),
    to: (usize, usize),
) -> Result<Vec<f32>> {
    resized(bytemuck::cast_slice(values), PixelType::F32, from, ALL, to)
}

fn resized(
    bytes: &[u8],
    kind: PixelType,
    from: (usize, usize),
    [left, top, right, bottom]: Area,
    to: (usize, usize),
) -> Result<Vec<f32>> {
    let failed = |e: &dyn std::fmt::Display| anyhow!("the picture could not be resized: {e}");
    let source = Image::from_vec_u8(from.0 as u32, from.1 as u32, bytes.to_vec(), kind)
        .map_err(|e| failed(&e))?;
    let mut target = Image::new(to.0 as u32, to.1 as u32, kind);
    let (w, h) = (from.0 as f64, from.1 as f64);
    let (left, top) = (f64::from(left) * w, f64::from(top) * h);
    let size = (f64::from(right) * w - left, f64::from(bottom) * h - top);
    let options = resize::ResizeOptions::new()
        .resize_alg(resize::ResizeAlg::Convolution(resize::FilterType::Bilinear))
        .crop(left, top, size.0.min(w - left), size.1.min(h - top))
        .use_alpha(false);
    resize::Resizer::new().resize(&source, &mut target, &options).map_err(|e| failed(&e))?;
    let read = |b: &[u8; 4]| f32::from_ne_bytes(*b);
    Ok(target.buffer().as_chunks::<4>().0.iter().map(read).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    fn small((width, height): (usize, usize), pixels: Vec<[f32; 3]>) -> Small {
        let blown = vec![0.0; pixels.len()];
        Small { width, height, pixels, blown, to_srgb: PLAIN }
    }

    #[test]
    fn blown_parts_are_white_and_not_pink() {
        let pixels = (0..300 * 200)
            .map(|i| if i % 300 < 150 { [0.2; 3] } else { [2.0, 1.0, 1.5] })
            .collect();
        let mut small = small((300, 200), pixels);
        small.blown = (0..300 * 200).map(|i| f32::from(u8::from(i % 300 >= 150))).collect();
        let sky = Picture::new(&small).unwrap().shown[100 * 300 + 280];
        assert!(sky.iter().all(|v| *v > 0.95), "{sky:?}");
    }

    #[test]
    fn dark_photos_are_brightened_for_the_models() {
        let (width, height) = (300, 200);
        // Dim red on the left and a little lighter blue on the right.
        let pixels = (0..width * height)
            .map(|i| if i % width < 150 { [0.01, 0.002, 0.002] } else { [0.002, 0.002, 0.02] })
            .collect();
        let picture = Picture::new(&small((width, height), pixels)).unwrap();
        assert_eq!((picture.width, picture.height), (300, 200));
        let (red, blue) = (picture.shown[100 * 300 + 20], picture.shown[100 * 300 + 280]);
        assert!(red[0] > 0.6 && red[2] < red[0] && blue[2] > 0.85, "{red:?} {blue:?}");
        // What edges are judged by stays as the camera saw it.
        assert!((picture.guide[100 * 300 + 280][2] - 0.02f32.cbrt()).abs() < 1e-4);
    }

    #[test]
    fn areas_are_cut_out_at_the_right_place() {
        let (width, height) = (200, 100);
        let pixels = (0..width * height)
            .map(|i| [(i % width) as f32 / 200.0, (i / width) as f32 / 100.0, 1.0])
            .collect();
        let picture = Picture::new(&small((width, height), pixels)).unwrap();
        let whole = picture.pixels(ALL, (20, 10)).unwrap();
        let part = picture.pixels([0.5, 0.5, 1.0, 1.0], (10, 5)).unwrap();
        for y in 0..4 {
            for x in 1..9 {
                let (a, b) = (part[y * 10 + x], whole[(y + 5) * 20 + x + 10]);
                assert!((0..3).all(|c| (a[c] - b[c]).abs() < 0.01), "{x} {y}: {a:?} {b:?}");
            }
        }
        let planes = picture.planes(ALL, (20, 10), USUAL).unwrap();
        assert!((planes[200 + 25] - (whole[25][1] - 0.456) / 0.224).abs() < 1e-5);
    }

    #[test]
    fn sizes_keep_their_shape() {
        assert_eq!(fitted((3000, 2000), 1024), (1024, 683));
        assert_eq!(fitted((500, 900), 1024), (500, 900));
    }
}
