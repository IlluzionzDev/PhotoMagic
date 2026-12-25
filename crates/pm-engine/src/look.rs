use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use half::f16;
use pm_edit::{LENS_STEPS, Profile};
use pm_profile::{CameraProfile, Gamma, HsvTable, Look, Lut, Primaries, ProfileLibrary};
use wgpu::TextureUsages as Use;

use crate::Gpu;
use crate::color::{self, Mat3};

/// Tables a profile needs on the GPU, and the numbers that go with them.
pub(crate) struct GpuLook {
    pub lut: wgpu::TextureView,
    pub hue: wgpu::TextureView,
    pub look: wgpu::TextureView,
    pub hue_size: [f32; 4],
    pub look_size: [f32; 4],
    /// 0 none, 1 LUT, 2 camera profile, 3 black and white LUT.
    pub kind: f32,
    pub gamma: f32,
    /// Display P3 to the LUT's own primaries, both linear.
    pub look_to_lut: Mat3,
    /// Balanced camera colour to the working space, if the profile has its own.
    pub camera_to_work: Option<Mat3>,
    /// The profile's own tone curve, sampled at even steps of the square root.
    pub curve: Option<[f32; LENS_STEPS]>,
    pub exposure: f32,
    pub monochrome: bool,
}

/// By name and colour of the light. None if it could not be used.
type Ready = HashMap<(String, u32), Option<Arc<GpuLook>>>;

/// Looks up profiles and keeps the ones used lately on the GPU.
pub(crate) struct LookCache {
    gpu: Gpu,
    library: Arc<ProfileLibrary>,
    blank: wgpu::TextureView,
    none: Arc<GpuLook>,
    ready: Mutex<Ready>,
}

/// Enough for a screen full of presets with different profiles.
const MOST_KEPT: usize = 64;

impl LookCache {
    pub fn new(gpu: &Gpu, library: Arc<ProfileLibrary>) -> Self {
        let blank = table(gpu, [1; 3], &[[f16::ZERO; 4]]);
        let none = Arc::new(GpuLook {
            lut: blank.clone(),
            hue: blank.clone(),
            look: blank.clone(),
            hue_size: [0.0; 4],
            look_size: [0.0; 4],
            kind: 0.0,
            gamma: 1.0,
            look_to_lut: color::IDENTITY,
            camera_to_work: None,
            curve: None,
            exposure: 0.0,
            monochrome: false,
        });
        Self { gpu: gpu.clone(), library, blank, none, ready: Mutex::default() }
    }

    /// Forgets everything, after profiles have been added or replaced.
    pub fn clear(&self) {
        self.ready.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    pub fn get(&self, profile: Option<&Profile>, kelvin: f32) -> Arc<GpuLook> {
        let Some(profile) = profile else { return self.none.clone() };
        // Camera profiles change gradually with the light. LUTs do not.
        let step = (1e6 / kelvin.max(1000.0) / 2.0).round() as u32;
        let mut ready = self.ready.lock().unwrap_or_else(PoisonError::into_inner);
        for key in [(profile.name.clone(), 0), (profile.name.clone(), step)] {
            if let Some(found) = ready.get(&key) {
                return found.clone().unwrap_or_else(|| self.none.clone());
            }
        }
        let look = self.library.get(&profile.name);
        let (step, made) = match look.as_deref() {
            Some(Look::Lut(lut)) => (0, Some(Arc::new(self.lut(lut)))),
            Some(Look::Camera(camera)) => {
                let kelvin = 1e6 / (step.max(1) as f32 * 2.0);
                (step.max(1), Some(Arc::new(self.camera(camera, kelvin))))
            }
            None => (0, None),
        };
        if ready.len() >= MOST_KEPT {
            ready.clear();
        }
        ready.insert((profile.name.clone(), step), made.clone());
        made.unwrap_or_else(|| self.none.clone())
    }

    fn lut(&self, lut: &Lut) -> GpuLook {
        let texels: Vec<[f16; 4]> =
            lut.data.iter().map(|c| [c[0], c[1], c[2], 1.0].map(f16::from_f32)).collect();
        GpuLook {
            lut: table(&self.gpu, [lut.size as u32; 3], &texels),
            kind: if lut.monochrome { 3.0 } else { 1.0 },
            gamma: match lut.gamma {
                Gamma::Linear => 0.0,
                Gamma::Srgb => 1.0,
                Gamma::Power18 => 1.8,
                Gamma::Power22 => 2.2,
                Gamma::Rec2020 => 2.4,
            },
            look_to_lut: color::p3_to(lut.primaries),
            monochrome: lut.monochrome,
            hue: self.blank.clone(),
            look: self.blank.clone(),
            ..self.plain()
        }
    }

    fn camera(&self, profile: &CameraProfile, kelvin: f32) -> GpuLook {
        let light = profile.at(kelvin);
        let camera_to_work = match &light.forward {
            Some(forward) => color::forward_to_work(forward),
            None => color::camera_to_work(&light.to_camera),
        };
        let (hue, hue_size) = self.hue_table(light.table.as_ref());
        let (look, look_size) = self.hue_table(profile.look.as_ref());
        GpuLook {
            hue,
            look,
            hue_size,
            look_size,
            kind: 2.0,
            camera_to_work: Some(camera_to_work),
            curve: (!profile.tone_curve.is_empty()).then(|| sampled(&profile.tone_curve)),
            exposure: profile.exposure,
            ..self.plain()
        }
    }

    fn plain(&self) -> GpuLook {
        GpuLook {
            lut: self.blank.clone(),
            hue: self.blank.clone(),
            look: self.blank.clone(),
            ..*self.none
        }
    }

    fn hue_table(&self, table_: Option<&HsvTable>) -> (wgpu::TextureView, [f32; 4]) {
        let Some(t) = table_ else { return (self.blank.clone(), [0.0; 4]) };
        // Hue goes along x, where the sampler can wrap around.
        let mut texels = Vec::with_capacity(t.data.len());
        for value in 0..t.values {
            for saturation in 0..t.saturations {
                texels.extend((0..t.hues).map(|hue| {
                    let [h, s, v] = t.data[(value * t.hues + hue) * t.saturations + saturation];
                    [h, s, v, 0.0].map(f16::from_f32)
                }));
            }
        }
        let size = [t.hues, t.saturations, t.values];
        let view = table(&self.gpu, size.map(|v| v as u32), &texels);
        let [h, s, v] = size.map(|v| v as f32);
        (view, [h, s, v, f32::from(u8::from(t.encoded))])
    }
}

/// A profile's tone curve at even steps of the square root of light.
fn sampled(points: &[[f32; 2]]) -> [f32; LENS_STEPS] {
    std::array::from_fn(|i| {
        let x = (i as f32 / 255.0).powi(2);
        let next = points.partition_point(|p| p[0] < x).clamp(1, points.len() - 1);
        let ([x0, y0], [x1, y1]) = (points[next - 1], points[next]);
        (y0 + (y1 - y0) * ((x - x0) / (x1 - x0)).clamp(0.0, 1.0)).clamp(0.0, 1.0)
    })
}

fn table(gpu: &Gpu, size: [u32; 3], texels: &[[f16; 4]]) -> wgpu::TextureView {
    let extent = wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: size[2] };
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("table"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: Use::TEXTURE_BINDING | Use::COPY_DST,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(texels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size[0] * 8),
            rows_per_image: Some(size[1]),
        },
        extent,
    );
    texture.create_view(&Default::default())
}

impl From<Primaries> for color::Chromaticities {
    fn from(primaries: Primaries) -> Self {
        match primaries {
            Primaries::Srgb => color::SRGB,
            Primaries::AdobeRgb => color::ADOBE_RGB,
            Primaries::ProPhoto => color::PROPHOTO,
            Primaries::DisplayP3 => color::DISPLAY_P3,
            Primaries::Rec2020 => color::REC2020,
        }
    }
}
