use bytemuck::{Pod, Zeroable};
use half::f16;
use pm_edit::{Canvas, Placement, Settings, WhiteBalance, curve_table};
use pm_raw::{Preview, RawPhoto};
use wgpu::BindingResource as Res;
use wgpu::TextureUsages as Use;

use crate::color::{self, to_gpu, vec4};
use crate::{DisplaySpace, Gpu};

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
    wb: [f32; 3],
    xyz_to_cam: [[f32; 3]; 3],
}

impl Photo {
    /// Size once turned upright, plus any extra quarter turns.
    pub fn size(&self, turns: u32) -> (u32, u32) {
        self.frame.turned(turns).size()
    }

    pub fn has_detail(&self) -> bool {
        self.detail.is_some()
    }

    /// Gives up full resolution, so its memory can serve another photo.
    pub fn take_detail(&mut self) -> Option<wgpu::Texture> {
        self.detail.take()
    }

    /// GPU memory in use, or needed once full resolution is added.
    pub fn bytes(&self, with_detail: bool) -> u64 {
        let pixels = u64::from(self.frame.width) * u64::from(self.frame.height);
        // The mosaic, then a quarter of the pixels plus a third for its mips.
        pixels * 2 + pixels / 4 * 8 * 4 / 3 + if with_detail { pixels * 8 } else { 0 }
    }

    /// The white balance chosen by the camera.
    pub fn as_shot(&self) -> WhiteBalance {
        color::gains_to_light(&self.xyz_to_cam, self.wb)
    }

    /// Channel gains relative to the camera's own white balance.
    fn balance(&self, wanted: Option<WhiteBalance>) -> [f32; 3] {
        let Some(light) = wanted else { return [1.0; 3] };
        let gains = color::light_to_gains(&self.xyz_to_cam, light);
        std::array::from_fn(|i| gains[i] / self.wb[i])
    }

    /// The white balance that would turn a colour from this photo grey.
    fn neutral_light(&self, rgb: [f32; 3]) -> Option<WhiteBalance> {
        if rgb.iter().any(|v| *v < 1e-4) {
            return None;
        }
        let gains = std::array::from_fn(|i| self.wb[i] * rgb[1] / rgb[i]);
        Some(color::gains_to_light(&self.xyz_to_cam, gains))
    }

    /// The whole picture, or the cropped part of it, ready to be placed.
    pub fn canvas(&self, settings: &Settings) -> Canvas {
        Canvas::cropped(self.size(settings.turns), settings.crop)
    }
}

impl Frame {
    fn turned(self, turns: u32) -> Self {
        Self { quarter_turns: (self.quarter_turns + turns) % 4, ..self }
    }

    fn size(&self) -> (u32, u32) {
        if self.quarter_turns % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }

    /// Maps output pixels to stored photo coordinates, as two affine rows.
    fn mapping(&self, placement: &Placement) -> [[f32; 4]; 2] {
        let (w, h) = self.size();
        let [x, y] = placement.output_to_photo();
        let u = x.map(|v| v / f64::from(w));
        let v = y.map(|v| v / f64::from(h));
        let flip = |row: [f64; 3]| [-row[0], -row[1], 1.0 - row[2]];
        // Undo the turns to reach the stored photo.
        let rows = match self.quarter_turns {
            1 => [v, flip(u)],
            2 => [flip(u), flip(v)],
            3 => [flip(v), u],
            _ => [u, v],
        };
        rows.map(|row| [row[0] as f32, row[1] as f32, row[2] as f32, 0.0])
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
    area: [f32; 4],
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
    area: [f32; 4],
}

/// Rows demosaiced at a time, and the extra pixels around them that the shader
/// needs. The margin must match `MARGIN` in detail.wgsl.
const DETAIL_STRIP: u32 = 256;
const DETAIL_MARGIN: u32 = 8;

/// Long side of the small copy used for local analysis.
const ANALYSIS_SIZE: u32 = 512;

/// Turns RAW data into a displayable image.
pub struct Develop {
    gpu: Gpu,
    display: DisplaySpace,
    sampler: wgpu::Sampler,
    demosaic_half: wgpu::ComputePipeline,
    /// The four steps of full-resolution demosaicing.
    detail: [wgpu::ComputePipeline; 4],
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
        let detail = gpu.shader("detail", include_str!("shaders/detail.wgsl"));
        let mip = gpu.shader("mip", include_str!("shaders/mip.wgsl"));
        let analyse = gpu.shader("analyse", include_str!("shaders/analyse.wgsl"));
        let tone = gpu.shader("tone", include_str!("shaders/tone.wgsl"));
        let preview = gpu.shader("preview", include_str!("shaders/preview.wgsl"));
        Self {
            display,
            sampler: gpu.sampler(),
            demosaic_half: gpu.compute(&demosaic, "half"),
            detail: ["differences", "choose", "refine", "colours"]
                .map(|step| gpu.compute(&detail, step)),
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
        let usage = Use::TEXTURE_BINDING | Use::STORAGE_BINDING | Use::COPY_SRC;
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
            wb: raw.wb,
            xyz_to_cam: raw.xyz_to_cam,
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
        let scratch: [_; 2] = std::array::from_fn(|_| {
            let size = (size.0 + 2 * DETAIL_MARGIN, DETAIL_STRIP + 2 * DETAIL_MARGIN);
            let usage = Use::TEXTURE_BINDING | Use::STORAGE_BINDING;
            view(&self.gpu.texture("scratch", size, 1, wgpu::TextureFormat::Rgba16Float, usage))
        });
        let whole = view(&detail);
        for top in (0..size.1).step_by(DETAIL_STRIP as usize) {
            let height = DETAIL_STRIP.min(size.1 - top);
            let strip = self.gpu.uniform(&[top, height, 0, 0]);
            let params = (0, photo.demosaic_params.as_entire_binding());
            let strip = (2, strip.as_entire_binding());
            let input = |i: usize| (3, Res::TextureView(&scratch[i]));
            let output = |i: usize| (4, Res::TextureView(&scratch[i]));
            let around = (size.0 + 2 * DETAIL_MARGIN, height + 2 * DETAIL_MARGIN);
            let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
            let mut step = |step: usize, entries: &[_], size| {
                self.pass(&mut encoder, &self.detail[step], entries, size);
            };
            let mosaic = (1, Res::TextureView(&photo.mosaic));
            step(0, &[params.clone(), mosaic, strip.clone(), output(0)], around);
            step(1, &[params.clone(), strip.clone(), input(0), output(1)], around);
            step(2, &[params.clone(), strip.clone(), input(1), output(0)], around);
            let result = (4, Res::TextureView(&whole));
            step(3, &[params, strip, input(0), result], (size.0, height));
            // One at a time, so other drawing can slip in between.
            self.gpu.queue.submit([encoder.finish()]);
        }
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

    /// Draws a preview fitted to the view, cropped like the finished photo.
    pub fn render_preview(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        preview: &PreviewImage,
        settings: &Settings,
        target: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        let frame = preview.frame.turned(settings.turns);
        let canvas = Canvas::cropped(frame.size(), settings.crop);
        let placement = Placement::fitted(canvas, [size.0 as f32, size.1 as f32], 0.0);
        let [to_photo_x, to_photo_y] = frame.mapping(&placement);
        let params = self.gpu.uniform(&PreviewParams {
            srgb_to_display: to_gpu(&self.display.srgb_to_display()),
            to_photo_x,
            to_photo_y,
            area: placement.bounds(),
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

    /// Records the merged adjustment pass for whatever `placement` shows.
    pub fn render(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        photo: &Photo,
        settings: &Settings,
        placement: &Placement,
        target: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        let zoom = placement.zoom;
        let [to_photo_x, to_photo_y] = photo.frame.turned(settings.turns).mapping(placement);
        let detail = photo.detail.as_ref().filter(|_| needs_detail(zoom)).map(view);
        let (source, level) = match &detail {
            Some(detail) => (detail, 0.0),
            None => (&photo.half, (0.5 / zoom).log2().max(0.0)),
        };
        let sharp = detail.is_some() && !placement.canvas.is_straight();
        let balance = photo.balance(settings.white_balance);
        // Sliders run from -100 to 100; the shader works from -1 to 1.
        let unit = |v: f32| v / 100.0;
        let params = ToneParams {
            camera_to_work: to_gpu(&photo.camera_to_work),
            work_to_display: to_gpu(&self.display.work_to_display()),
            to_photo_x,
            to_photo_y,
            luma_camera: photo.luma_camera,
            luma_work: vec4(color::work_luma()),
            area: placement.bounds(),
            balance: [balance[0], balance[1], balance[2], level],
            light: [
                settings.exposure,
                unit(settings.contrast),
                unit(settings.highlights),
                unit(settings.shadows),
            ],
            ends: [
                unit(settings.whites),
                unit(settings.blacks),
                unit(settings.clarity),
                f32::from(u8::from(sharp)),
            ],
            colour: [unit(settings.vibrance), unit(settings.saturation), 0.0, 0.0],
        };
        self.gpu.queue.write_buffer(&self.tone_params, 0, bytemuck::bytes_of(&params));
        self.gpu.queue.write_buffer(
            &self.curve,
            0,
            bytemuck::cast_slice(&curve_table(&settings.curve)),
        );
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

    /// Finds the white balance that makes one spot of the photo grey. `at` is in
    /// pixels of the upright photo. Waits for the GPU, so use it for clicks only.
    pub fn pick_neutral(
        &self,
        photo: &Photo,
        turns: u32,
        at: [f32; 2],
    ) -> anyhow::Result<Option<WhiteBalance>> {
        const SPOT: u32 = 6;
        let frame = photo.frame.turned(turns);
        let (w, h) = frame.size();
        let (u, v) = (at[0] / w as f32, at[1] / h as f32);
        let (x, y) = match frame.quarter_turns {
            1 => (v, 1.0 - u),
            2 => (1.0 - u, 1.0 - v),
            3 => (1.0 - v, u),
            _ => (u, v),
        };
        let corner = |at: f32, size: u32| {
            let size = size / 2;
            ((at * size as f32) as i64 - i64::from(SPOT / 2)).clamp(0, i64::from(size - SPOT))
                as u32
        };
        let origin = wgpu::Origin3d {
            x: corner(x, photo.frame.width),
            y: corner(y, photo.frame.height),
            z: 0,
        };
        let half = photo.half.texture();
        let spot =
            self.gpu.texture("spot", (SPOT, SPOT), 1, half.format(), Use::COPY_DST | Use::COPY_SRC);
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo { origin, ..half.as_image_copy() },
            spot.as_image_copy(),
            spot.size(),
        );
        self.gpu.queue.submit([encoder.finish()]);
        let bytes = self.gpu.read_texture(&spot)?;
        let texels: Vec<[f32; 4]> = bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|p| [0, 2, 4, 6].map(|i| f16::from_le_bytes([p[i], p[i + 1]]).to_f32()))
            .collect();
        // A blown-out spot has no colour left to measure.
        if texels.iter().any(|t| t[3] > 0.01) {
            return Ok(None);
        }
        let mean =
            std::array::from_fn(|c| texels.iter().map(|t| t[c]).sum::<f32>() / texels.len() as f32);
        Ok(photo.neutral_light(mean))
    }
}

/// Whether a zoom shows more than the half-size image holds.
pub fn needs_detail(zoom: f32) -> bool {
    zoom > 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_photos_map_to_the_right_corner() {
        // Upright size is 100x150 for odd turns, so it fits at 2x with side bars.
        for (turns, corner) in [(0, (0.0, 0.0)), (1, (0.0, 1.0)), (2, (1.0, 1.0)), (3, (1.0, 0.0))]
        {
            let frame = Frame { width: 150, height: 100, quarter_turns: turns };
            let canvas = Canvas::cropped(frame.size(), None);
            let placement = Placement::fitted(canvas, [300.0, 300.0], 0.0);
            let [left, top, ..] = placement.bounds();
            let rows = frame.mapping(&placement);
            let [u, v] = rows.map(|r| r[0] * left + r[1] * top + r[2]);
            assert!((u - corner.0).abs() < 1e-4 && (v - corner.1).abs() < 1e-4, "{turns}: {u} {v}");
        }
    }
}
