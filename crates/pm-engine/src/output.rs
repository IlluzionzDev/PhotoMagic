//! What colours turn into in a file or on paper, going by its ICC profile.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use half::f16;
use moxcms::{
    ColorProfile, DataColorSpace, Layout, RenderingIntent, Transform16BitExecutor,
    TransformOptions, Xyzd,
};

use crate::color::{self, Mat3};
use crate::{DisplaySpace, Gpu};

/// Steps along each side of the table that the screen uses.
pub(crate) const STEPS: usize = 49;

/// A file or printer, as the place where colours have to fit in.
pub struct Output {
    profile: ColorProfile,
    intent: RenderingIntent,
    /// How bright its darkest black is, next to its white.
    black: f32,
}

fn encode(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

fn decode(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn whole(v: f32) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0).round() as u16
}

fn options(rendering_intent: RenderingIntent) -> TransformOptions {
    TransformOptions { rendering_intent, ..Default::default() }
}

/// From light in Display P3 to the space that profiles meet in.
fn p3_to_xyz(p3: &ColorProfile) -> Mat3 {
    let [r, g, b] =
        [p3.red_colorant, p3.green_colorant, p3.blue_colorant].map(|c: Xyzd| [c.x, c.y, c.z]);
    std::array::from_fn(|i| [r[i], g[i], b[i]])
}

fn turned(m: &Mat3, v: [f32; 3]) -> [f32; 3] {
    color::apply(m, v.map(f64::from)).map(|v| v as f32)
}

/// In steps of which one can just about be seen.
fn lab(xyz: [f32; 3], white: [f32; 3]) -> [f32; 3] {
    let f = |v: f32| if v > 0.008856 { v.cbrt() } else { 7.787 * v + 16.0 / 116.0 };
    let [x, y, z] = std::array::from_fn(|i| f(xyz[i] / white[i]));
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

impl Output {
    /// `perceptual` moves all colours a little to make room, where the profile
    /// knows how. Otherwise only those that do not fit are changed.
    pub fn new(profile: ColorProfile, perceptual: bool) -> Result<Self> {
        let intent = if perceptual {
            RenderingIntent::Perceptual
        } else {
            RenderingIntent::RelativeColorimetric
        };
        let mut output = Self { profile, intent, black: 0.0 };
        output.layout()?;
        let mut black = [0u16; 3];
        let there = output.out_of_p3(output.intent)?;
        let back = output.to_p3()?;
        // Asked for the black it can do, a printer often gives one a little lighter.
        for _ in 0..4 {
            let asked = [whole(encode(output.black)); 3];
            output.there_and_back(&*there, &*back, &asked, &mut black)?;
            let light = black.map(|v| decode(f32::from(v) / 65535.0));
            output.black = (light.iter().sum::<f32>() / 3.0).min(0.5);
            if output.black < 1e-4 {
                output.black = 0.0;
                break;
            }
        }
        Ok(output)
    }

    fn layout(&self) -> Result<Layout> {
        Ok(match self.profile.color_space {
            DataColorSpace::Rgb => Layout::Rgb,
            DataColorSpace::Cmyk => Layout::Rgba,
            DataColorSpace::Gray => Layout::Gray,
            _ => anyhow::bail!("this kind of colour profile cannot be used"),
        })
    }

    fn out_of_p3(&self, intent: RenderingIntent) -> Result<Arc<Transform16BitExecutor>> {
        let p3 = ColorProfile::new_display_p3();
        let made =
            p3.create_transform_16bit(Layout::Rgb, &self.profile, self.layout()?, options(intent));
        made.ok().context("this colour profile only works in the other direction")
    }

    fn to_p3(&self) -> Result<Arc<Transform16BitExecutor>> {
        let p3 = ColorProfile::new_display_p3();
        let options = options(RenderingIntent::RelativeColorimetric);
        let made = self.profile.create_transform_16bit(self.layout()?, &p3, Layout::Rgb, options);
        made.ok().context("this colour profile cannot be shown on a screen")
    }

    fn there_and_back(
        &self,
        there: &Transform16BitExecutor,
        back: &Transform16BitExecutor,
        from: &[u16],
        to: &mut [u16],
    ) -> Result<()> {
        let mut between = vec![0u16; from.len() / 3 * self.layout()?.channels()];
        there.transform(from, &mut between)?;
        back.transform(&between, to)?;
        Ok(())
    }

    /// Makes room for a black that is not quite black, or shadows would all end up
    /// the same.
    fn lifted(&self, light: f32) -> f32 {
        light * (1.0 - self.black) + self.black
    }

    /// Turns Display P3 into the colours of a file, a row at a time.
    pub fn converter(&self) -> Result<impl Fn(&mut [u16], &mut Vec<u16>) -> Result<()> + Sync> {
        ensure!(self.profile.color_space == DataColorSpace::Rgb, "only RGB files can be written");
        let there = self.out_of_p3(self.intent)?;
        let lifted: Option<Vec<u16>> = (self.black > 0.0).then(|| {
            let lift = |v: u16| whole(encode(self.lifted(decode(f32::from(v) / 65535.0))));
            (0..=u16::MAX).map(lift).collect()
        });
        Ok(move |row: &mut [u16], from: &mut Vec<u16>| {
            from.clear();
            match &lifted {
                Some(table) => from.extend(row.iter().map(|v| table[usize::from(*v)])),
                None => from.extend_from_slice(row),
            }
            Ok(there.transform(from, row)?)
        })
    }
}

/// How to show what colours will turn into.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProofLook {
    /// With the tint of the paper and the greyness of black ink.
    pub paper: bool,
}

/// A table for the screen: what each colour becomes, and by how much it changes.
#[derive(Clone)]
pub struct Proof {
    pub(crate) table: wgpu::TextureView,
}

/// Something to bind while there is no proof.
pub(crate) fn empty_table(gpu: &Gpu) -> wgpu::TextureView {
    upload(gpu, 1, &[[f16::ZERO; 4]])
}

fn upload(gpu: &Gpu, side: u32, texels: &[[f16; 4]]) -> wgpu::TextureView {
    let size = wgpu::Extent3d { width: side, height: side, depth_or_array_layers: side };
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("soft proof"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(texels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(side * 8),
            rows_per_image: Some(side),
        },
        size,
    );
    texture.create_view(&Default::default())
}

impl Proof {
    pub fn new(gpu: &Gpu, output: &Output, look: ProofLook, display: DisplaySpace) -> Result<Self> {
        let texels = table(output, look, display)?;
        Ok(Self { table: upload(gpu, STEPS as u32, &texels) })
    }
}

/// The colour on screen for every step of red, then green, then blue. The fourth
/// number is how visible the difference is, in tenths of what counts as clear.
fn table(output: &Output, look: ProofLook, display: DisplaySpace) -> Result<Vec<[f16; 4]>> {
    let p3 = ColorProfile::new_display_p3();
    let to_xyz = p3_to_xyz(&p3);
    let white = turned(&to_xyz, [1.0; 3]);
    let (to_p3, from_p3) = match display {
        DisplaySpace::Srgb => (color::srgb_to_p3(), color::invert(&color::srgb_to_p3())),
        DisplaySpace::DisplayP3 => (color::IDENTITY, color::IDENTITY),
    };
    let paper = match output.profile.media_white_point.filter(|_| look.paper) {
        Some(tint) => {
            let tint = [tint.x as f32, tint.y as f32, tint.z as f32];
            turned(&color::invert(&to_xyz), tint).map(|v| v.clamp(0.0, 1.0))
        }
        None => [1.0; 3],
    };

    let step = |i: usize| i as f32 / (STEPS - 1) as f32;
    let light: Vec<[f32; 3]> = (0..STEPS.pow(3))
        .map(|i| {
            let shown = [i % STEPS, i / STEPS % STEPS, i / STEPS / STEPS].map(|v| decode(step(v)));
            turned(&to_p3, shown)
        })
        .collect();
    let from: Vec<u16> =
        light.iter().flat_map(|p| p.map(|v| whole(encode(output.lifted(v))))).collect();
    let back = output.to_p3()?;
    let through = |intent| -> Result<Vec<[f32; 3]>> {
        let mut to = vec![0u16; from.len()];
        output.there_and_back(&*output.out_of_p3(intent)?, &*back, &from, &mut to)?;
        let light = |p: &[u16; 3]| p.map(|v| decode(f32::from(v) / 65535.0));
        Ok(to.as_chunks::<3>().0.iter().map(light).collect())
    };
    let lowered = |p: [f32; 3]| p.map(|v| ((v - output.black) / (1.0 - output.black)).max(0.0));

    // Whether a colour fits has nothing to do with making room for others.
    let exact = through(RenderingIntent::RelativeColorimetric)?;
    let shown = match output.intent {
        RenderingIntent::RelativeColorimetric => exact.clone(),
        other => through(other)?,
    };
    let texel = |((light, exact), shown): ((&[f32; 3], &[f32; 3]), &[f32; 3])| {
        let seen = |p: [f32; 3]| lab(turned(&to_xyz, p), white);
        let (a, b) = (seen(*light), seen(lowered(*exact)));
        let change = (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt();
        let shown = if look.paper { *shown } else { lowered(*shown) };
        let shown = turned(&from_p3, std::array::from_fn(|i| shown[i] * paper[i]));
        let [r, g, b] = shown.map(|v| f16::from_f32(encode(v)));
        [r, g, b, f16::from_f32(change / 10.0)]
    };
    Ok(light.iter().zip(&exact).zip(&shown).map(texel).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(table: &[[f16; 4]], [r, g, b]: [usize; 3]) -> [f32; 4] {
        table[(b * STEPS + g) * STEPS + r].map(f16::to_f32)
    }

    fn made(profile: ColorProfile, paper: bool) -> Vec<[f16; 4]> {
        let output = Output::new(profile, false).unwrap();
        table(&output, ProofLook { paper }, DisplaySpace::DisplayP3).unwrap()
    }

    #[test]
    fn colours_that_fit_stay_and_others_are_marked() {
        let last = STEPS - 1;
        let table = made(ColorProfile::new_srgb(), false);
        for grey in [0, 10, 24, last] {
            let [r, g, b, change] = at(&table, [grey; 3]);
            let expected = grey as f32 / last as f32;
            assert!([r, g, b].iter().all(|v| (v - expected).abs() < 0.003), "{r} {g} {b}");
            assert!(change < 0.1, "{change}");
        }
        // The greenest green of Display P3 does not exist in sRGB.
        let [r, _, _, change] = at(&table, [0, last, 0]);
        assert!(change > 0.5 && r > 0.3, "{r} {change}");
        // A wider space holds everything, though the reddest red only just.
        let wide = made(ColorProfile::new_bt2020(), false);
        assert!(wide.iter().all(|p| p[3].to_f32() < 0.2));
    }

    #[test]
    fn colours_for_a_file_are_the_ones_shown() {
        let output = Output::new(ColorProfile::new_adobe_rgb(), false).unwrap();
        assert_eq!(output.black, 0.0);
        let convert = output.converter().unwrap();
        let mut row = [30_000u16, 40_000, 20_000];
        convert(&mut row, &mut Vec::new()).unwrap();
        let mut back = [0u16; 3];
        output.to_p3().unwrap().transform(&row, &mut back).unwrap();
        assert!(back.iter().zip([30_000u16, 40_000, 20_000]).all(|(a, b)| a.abs_diff(b) < 150));
    }

    /// Every Mac has a simple profile for printing.
    #[cfg(target_os = "macos")]
    #[test]
    fn paper_is_neither_white_nor_as_dark() {
        let path = "/System/Library/ColorSync/Profiles/Generic CMYK Profile.icc";
        let Ok(bytes) = std::fs::read(path) else { return };
        let profile = || ColorProfile::new_from_slice(&bytes).unwrap();
        let last = STEPS - 1;
        let (plain, paper) = (made(profile(), false), made(profile(), true));
        let [black, white] = [at(&plain, [0; 3]), at(&plain, [last; 3])];
        assert!(black[..3].iter().all(|v| *v < 0.03), "{black:?}");
        assert!(white[..3].iter().all(|v| *v > 0.98), "{white:?}");
        assert!(at(&paper, [0; 3])[0] > black[0] + 0.05, "{:?}", at(&paper, [0; 3]));
        assert!(at(&paper, [last; 3])[2] < 0.99, "{:?}", at(&paper, [last; 3]));
        // Shadows stay apart.
        let ramp: Vec<f32> = (0..8).map(|i| at(&plain, [i; 3])[1]).collect();
        assert!(ramp.windows(2).all(|w| w[1] > w[0]), "{ramp:?}");
        assert!(at(&plain, [0, 0, last])[3] > 0.5, "screen blue cannot be printed");
        assert!(Output::new(profile(), false).unwrap().converter().is_err());
    }
}
