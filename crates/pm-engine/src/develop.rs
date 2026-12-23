use bytemuck::{Pod, Zeroable};
use pm_raw::{Preview, RawPhoto};
use wgpu::BindingResource as Res;
use wgpu::TextureUsages as Use;

use crate::color::{self, to_gpu, vec4};
use crate::{DisplaySpace, Gpu, curve_table};

/// Everything the sliders control. All values are neutral at zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// Stops, from -5 to 5.
    pub exposure: f32,
    // The rest run from -1 to 1.
    pub temperature: f32,
    pub tint: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    pub clarity: f32,
    pub vibrance: f32,
    pub saturation: f32,
    pub curve: [f32; 256],
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            exposure: 0.0,
            temperature: 0.0,
            tint: 0.0,
            contrast: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            whites: 0.0,
            blacks: 0.0,
            clarity: 0.0,
            vibrance: 0.0,
            saturation: 0.0,
            curve: curve_table(&[]),
        }
    }
}

/// Which part of the photo is visible.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Screen pixels per photo pixel, or `None` to fit the photo to the view.
    pub zoom: Option<f32>,
    /// The upright photo position shown at the centre, from 0 to 1.
    pub centre: [f32; 2],
}

impl Default for View {
    fn default() -> Self {
        Self { zoom: None, centre: [0.5, 0.5] }
    }
}

/// Dimensions as stored, and the turns needed to show the photo upright.
#[derive(Clone, Copy, Debug)]
struct Frame {
    width: u32,
    height: u32,
    quarter_turns: u32,
}

/// The camera's own rendering, shown until the RAW is ready.
pub struct PreviewImage {
    frame: Frame,
    texture: wgpu::TextureView,
}

/// A decoded photo on the GPU.
///
/// Every photo has a half-size image, which is enough whenever it is fitted to
/// the screen. Full resolution takes four times the memory, so only the photo
/// being worked on should have it: see [`Develop::add_detail`].
pub struct Photo {
    frame: Frame,
    mosaic: wgpu::TextureView,
    demosaic_params: wgpu::Buffer,
    half: wgpu::TextureView,
    detail: Option<wgpu::Texture>,
    analysis: wgpu::TextureView,
    camera_to_work: color::Mat3,
    luma_camera: [f32; 4],
}

impl Photo {
    /// Size once turned upright.
    pub fn size(&self) -> (u32, u32) {
        self.frame.size()
    }

    pub fn has_detail(&self) -> bool {
        self.detail.is_some()
    }

    /// Gives up full resolution, so its memory can serve another photo.
    pub fn take_detail(&mut self) -> Option<wgpu::Texture> {
        self.detail.take()
    }

    /// The zoom at which the whole photo just fits.
    pub fn fit_zoom(&self, view: (u32, u32)) -> f32 {
        self.frame.fit_zoom(view)
    }
}

impl Frame {
    fn size(&self) -> (u32, u32) {
        if self.quarter_turns % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }

    fn fit_zoom(&self, (width, height): (u32, u32)) -> f32 {
        let (w, h) = self.size();
        (width as f32 / w as f32).min(height as f32 / h as f32)
    }

    /// Maps output pixels to stored photo coordinates, as two affine rows.
    fn mapping(&self, view: &View, target: (u32, u32)) -> ([f32; 4], [f32; 4], f32) {
        let zoom = view.zoom.unwrap_or_else(|| self.fit_zoom(target));
        let centre = if view.zoom.is_some() { view.centre } else { [0.5, 0.5] };
        let (w, h) = self.size();
        // Upright coordinates: u = ax * x + cx, v = ay * y + cy.
        let (ax, ay) = (1.0 / (w as f32 * zoom), 1.0 / (h as f32 * zoom));
        let cx = centre[0] - ax * target.0 as f32 / 2.0;
        let cy = centre[1] - ay * target.1 as f32 / 2.0;
        // Undo the rotation to reach the stored, unrotated photo.
        let (x, y) = match self.quarter_turns {
            1 => ([0.0, ay, cy, 0.0], [-ax, 0.0, 1.0 - cx, 0.0]),
            2 => ([-ax, 0.0, 1.0 - cx, 0.0], [0.0, -ay, 1.0 - cy, 0.0]),
            3 => ([0.0, -ay, 1.0 - cy, 0.0], [ax, 0.0, cx, 0.0]),
            _ => ([ax, 0.0, cx, 0.0], [0.0, ay, cy, 0.0]),
        };
        (x, y, zoom)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DemosaicParams {
    black: [f32; 4],
    scale: [f32; 4],
    wb: [f32; 4],
    cfa: [u32; 4],
    size: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct AnalyseParams {
    luma: [f32; 4],
    direction: [i32; 2],
    radius: [i32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ToneParams {
    camera_to_work: [[f32; 4]; 3],
    work_to_display: [[f32; 4]; 3],
    to_photo_x: [f32; 4],
    to_photo_y: [f32; 4],
    luma_camera: [f32; 4],
    luma_work: [f32; 4],
    balance: [f32; 4],
    light: [f32; 4],
    ends: [f32; 4],
    colour: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PreviewParams {
    srgb_to_display: [[f32; 4]; 3],
    to_photo_x: [f32; 4],
    to_photo_y: [f32; 4],
}

/// Long side of the small copy used for local analysis.
const ANALYSIS_SIZE: u32 = 512;

/// Turns RAW data into a displayable image.
pub struct Develop {
    gpu: Gpu,
    display: DisplaySpace,
    sampler: wgpu::Sampler,
    demosaic_half: wgpu::ComputePipeline,
    demosaic_full: wgpu::ComputePipeline,
    mip: wgpu::ComputePipeline,
    prepare: wgpu::ComputePipeline,
    blur: wgpu::ComputePipeline,
    coefficients: wgpu::ComputePipeline,
    blur_final: wgpu::ComputePipeline,
    tone: wgpu::ComputePipeline,
    preview: wgpu::ComputePipeline,
    tone_params: wgpu::Buffer,
    curve: wgpu::Buffer,
}

fn view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&Default::default())
}

fn mip_view(texture: &wgpu::Texture, level: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        base_mip_level: level,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

impl Develop {
    pub fn new(gpu: &Gpu, display: DisplaySpace) -> Self {
        let demosaic = gpu.shader("demosaic", include_str!("shaders/demosaic.wgsl"));
        let mip = gpu.shader("mip", include_str!("shaders/mip.wgsl"));
        let analyse = gpu.shader("analyse", include_str!("shaders/analyse.wgsl"));
        let tone = gpu.shader("tone", include_str!("shaders/tone.wgsl"));
        let preview = gpu.shader("preview", include_str!("shaders/preview.wgsl"));
        Self {
            display,
            sampler: gpu.sampler(),
            demosaic_half: gpu.compute(&demosaic, "half"),
            demosaic_full: gpu.compute(&demosaic, "full"),
            mip: gpu.compute(&mip, "main"),
            prepare: gpu.compute(&analyse, "prepare"),
            blur: gpu.compute(&analyse, "blur"),
            coefficients: gpu.compute(&analyse, "coefficients"),
            blur_final: gpu.compute(&analyse, "blur_final"),
            tone: gpu.compute(&tone, "main"),
            preview: gpu.compute(&preview, "main"),
            tone_params: gpu.uniform(&ToneParams::zeroed()),
            curve: gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("curve"),
                size: 256 * 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            gpu: gpu.clone(),
        }
    }

    fn pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::ComputePipeline,
        entries: &[(u32, Res<'_>)],
        (width, height): (u32, u32),
    ) {
        let group = self.gpu.bind(&pipeline.get_bind_group_layout(0), entries);
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    /// Uploads a photo and prepares it for viewing fitted to the screen.
    pub fn load(&self, raw: &RawPhoto) -> Photo {
        let gpu = &self.gpu;
        let size = (raw.width, raw.height);
        let mosaic = gpu.texture(
            "mosaic",
            size,
            1,
            wgpu::TextureFormat::R16Uint,
            Use::TEXTURE_BINDING | Use::COPY_DST,
        );
        gpu.queue.write_texture(
            mosaic.as_image_copy(),
            bytemuck::cast_slice(&raw.samples),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(raw.width * 2),
                rows_per_image: None,
            },
            mosaic.size(),
        );

        let mosaic = view(&mosaic);

        let params = gpu.uniform(&DemosaicParams {
            black: raw.black,
            scale: std::array::from_fn(|i| 1.0 / (raw.white[i] - raw.black[i]).max(1.0)),
            wb: [raw.wb[0], raw.wb[1], raw.wb[2], 0.0],
            cfa: raw.cfa,
            size: [raw.width, raw.height, 0, 0],
        });
        let half_size = (raw.width / 2, raw.height / 2);
        let mips = half_size.0.max(half_size.1).ilog2() + 1;
        let usage = Use::TEXTURE_BINDING | Use::STORAGE_BINDING;
        let half = gpu.texture("half", half_size, mips, wgpu::TextureFormat::Rgba16Float, usage);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        self.pass(
            &mut encoder,
            &self.demosaic_half,
            &[
                (0, params.as_entire_binding()),
                (1, Res::TextureView(&mosaic)),
                (2, Res::TextureView(&mip_view(&half, 0))),
            ],
            half_size,
        );
        for level in 1..mips {
            self.pass(
                &mut encoder,
                &self.mip,
                &[
                    (0, Res::TextureView(&mip_view(&half, level - 1))),
                    (1, Res::Sampler(&self.sampler)),
                    (2, Res::TextureView(&mip_view(&half, level))),
                ],
                ((half_size.0 >> level).max(1), (half_size.1 >> level).max(1)),
            );
        }

        let camera_to_work = color::camera_to_work(&raw.xyz_to_cam);
        let luma_work = color::work_luma();
        let luma_camera: [f64; 3] =
            std::array::from_fn(|c| (0..3).map(|r| luma_work[r] * camera_to_work[r][c]).sum());
        let half = view(&half);
        let analysis = self.analyse(&mut encoder, &half, size, vec4(luma_camera));
        gpu.queue.submit([encoder.finish()]);

        Photo {
            frame: Frame { width: raw.width, height: raw.height, quarter_turns: raw.quarter_turns },
            mosaic,
            demosaic_params: params,
            half,
            detail: None,
            analysis,
            camera_to_work,
            luma_camera: vec4(luma_camera),
        }
    }

    /// Demosaics at full resolution, for zooming in. Allocating this much
    /// memory costs more than filling it, so pass in a texture that another
    /// photo has given up if there is one.
    pub fn add_detail(&self, photo: &mut Photo, reuse: Option<wgpu::Texture>) {
        let size = (photo.frame.width, photo.frame.height);
        let detail = reuse.filter(|t| (t.width(), t.height()) == size).unwrap_or_else(|| {
            let usage = Use::TEXTURE_BINDING | Use::STORAGE_BINDING;
            self.gpu.texture("detail", size, 1, wgpu::TextureFormat::Rgba16Float, usage)
        });
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        self.pass(
            &mut encoder,
            &self.demosaic_full,
            &[
                (0, photo.demosaic_params.as_entire_binding()),
                (1, Res::TextureView(&photo.mosaic)),
                (2, Res::TextureView(&view(&detail))),
            ],
            size,
        );
        self.gpu.queue.submit([encoder.finish()]);
        photo.detail = Some(detail);
    }

    /// Uploads an sRGB preview. `quarter_turns` comes from the RAW file.
    pub fn load_preview(&self, preview: &Preview, quarter_turns: u32) -> PreviewImage {
        let texture = self.gpu.texture(
            "preview",
            (preview.width, preview.height),
            1,
            wgpu::TextureFormat::Rgba8Unorm,
            Use::TEXTURE_BINDING | Use::COPY_DST,
        );
        self.gpu.queue.write_texture(
            texture.as_image_copy(),
            &preview.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(preview.width * 4),
                rows_per_image: None,
            },
            texture.size(),
        );
        PreviewImage {
            frame: Frame { width: preview.width, height: preview.height, quarter_turns },
            texture: view(&texture),
        }
    }

    pub fn render_preview(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        preview: &PreviewImage,
        target: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        let (to_photo_x, to_photo_y, _) = preview.frame.mapping(&View::default(), size);
        let params = self.gpu.uniform(&PreviewParams {
            srgb_to_display: to_gpu(&self.display.srgb_to_display()),
            to_photo_x,
            to_photo_y,
        });
        self.pass(
            encoder,
            &self.preview,
            &[
                (0, params.as_entire_binding()),
                (1, Res::TextureView(&preview.texture)),
                (2, Res::Sampler(&self.sampler)),
                (3, Res::TextureView(target)),
            ],
            size,
        );
    }

    fn analyse(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        base: &wgpu::TextureView,
        (width, height): (u32, u32),
        luma: [f32; 4],
    ) -> wgpu::TextureView {
        let scale = (ANALYSIS_SIZE as f32 / width.max(height) as f32).min(1.0);
        let size = ((width as f32 * scale) as u32, (height as f32 * scale) as u32);
        let usage = Use::TEXTURE_BINDING | Use::STORAGE_BINDING;
        let scratch: [_; 2] = std::array::from_fn(|_| {
            view(&self.gpu.texture("analysis", size, 1, wgpu::TextureFormat::Rgba32Float, usage))
        });
        let result =
            view(&self.gpu.texture("analysis", size, 1, wgpu::TextureFormat::Rgba16Float, usage));

        let radius = [size.0.max(size.1) as i32 / 40, size.0.max(size.1) as i32 / 160];
        let params = |direction| self.gpu.uniform(&AnalyseParams { luma, direction, radius });
        let (across, down) = (params([1, 0]), params([0, 1]));

        self.pass(
            encoder,
            &self.prepare,
            &[
                (0, across.as_entire_binding()),
                (1, Res::TextureView(base)),
                (2, Res::Sampler(&self.sampler)),
                (3, Res::TextureView(&scratch[0])),
            ],
            size,
        );
        let mut step = |pipeline, params: Option<&wgpu::Buffer>, from, to, slot| {
            let mut entries = vec![(1, Res::TextureView(from)), (slot, Res::TextureView(to))];
            if let Some(params) = params {
                entries.push((0, params.as_entire_binding()));
            }
            self.pass(encoder, pipeline, &entries, size);
        };
        step(&self.blur, Some(&across), &scratch[0], &scratch[1], 3);
        step(&self.blur, Some(&down), &scratch[1], &scratch[0], 3);
        step(&self.coefficients, None, &scratch[0], &scratch[1], 3);
        step(&self.blur, Some(&across), &scratch[1], &scratch[0], 3);
        step(&self.blur_final, Some(&down), &scratch[0], &result, 4);
        result
    }

    /// Records the merged adjustment pass for the visible area.
    pub fn render(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        photo: &Photo,
        settings: &Settings,
        view: &View,
        target: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        let (to_photo_x, to_photo_y, zoom) = photo.frame.mapping(view, size);
        let warmth = settings.temperature * 0.6;
        // Half size is sharp enough until pixels are shown at over half scale.
        let detail = photo.detail.as_ref().filter(|_| zoom > 0.5).map(crate::develop::view);
        let (source, level) = match &detail {
            Some(detail) => (detail, 0.0),
            None => (&photo.half, (0.5 / zoom).log2().max(0.0)),
        };
        let params = ToneParams {
            camera_to_work: to_gpu(&photo.camera_to_work),
            work_to_display: to_gpu(&self.display.work_to_display()),
            to_photo_x,
            to_photo_y,
            luma_camera: photo.luma_camera,
            luma_work: vec4(color::work_luma()),
            balance: [warmth.exp2(), (-settings.tint * 0.4).exp2(), (-warmth).exp2(), level],
            light: [settings.exposure, settings.contrast, settings.highlights, settings.shadows],
            ends: [settings.whites, settings.blacks, settings.clarity, 0.0],
            colour: [settings.vibrance, settings.saturation, 0.0, 0.0],
        };
        self.gpu.queue.write_buffer(&self.tone_params, 0, bytemuck::bytes_of(&params));
        self.gpu.queue.write_buffer(&self.curve, 0, bytemuck::cast_slice(&settings.curve));
        self.pass(
            encoder,
            &self.tone,
            &[
                (0, self.tone_params.as_entire_binding()),
                (1, self.curve.as_entire_binding()),
                (2, Res::TextureView(source)),
                (3, Res::TextureView(&photo.analysis)),
                (4, Res::Sampler(&self.sampler)),
                (5, Res::TextureView(target)),
            ],
            size,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(rows: ([f32; 4], [f32; 4], f32), x: f32, y: f32) -> (f32, f32) {
        let row = |r: [f32; 4]| r[0] * x + r[1] * y + r[2];
        (row(rows.0), row(rows.1))
    }

    #[test]
    fn rotated_photos_map_to_the_right_corner() {
        let size = (300, 300);
        // Upright size is 100x150 for odd turns, so it fits at 2x with side bars.
        for (turns, corner) in [(0, (0.0, 0.0)), (1, (0.0, 1.0)), (2, (1.0, 1.0)), (3, (1.0, 0.0))]
        {
            let frame = Frame { width: 150, height: 100, quarter_turns: turns };
            let (w, h) = frame.size();
            let zoom = frame.fit_zoom(size);
            let left = (300.0 - w as f32 * zoom) / 2.0;
            let top = (300.0 - h as f32 * zoom) / 2.0;
            let (u, v) = at(frame.mapping(&View::default(), size), left, top);
            assert!((u - corner.0).abs() < 1e-4 && (v - corner.1).abs() < 1e-4, "{turns}: {u} {v}");
        }
    }
}
