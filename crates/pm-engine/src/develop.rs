use std::sync::Arc;

use anyhow::Result;
use bytemuck::{Pod, Zeroable};
use half::f16;
use half::slice::HalfFloatSliceExt;
use pm_edit::{Canvas, Find, Placement, PointColour, Settings, WhiteBalance};
use pm_profile::ProfileLibrary;
use pm_raw::{Finished, Mosaic, Pixels, Preview, RawPhoto};
use rayon::prelude::*;
use wgpu::BindingResource as Res;
use wgpu::TextureUsages as Use;

use crate::color::{self, to_gpu, vec4};
use crate::curve;
use crate::gpu::{Pieces, Step};
use crate::look::LookCache;
use crate::masks;
use crate::measure::{measure, to_look};
use crate::photo::{Clean, Frame, Parts, Source, scaled, unturned};
use crate::spill::Spill;
use crate::view::Stages;
use crate::{DisplaySpace, Gpu, Photo, PreviewImage, Scene, Show, View};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct DemosaicParams {
    black: [f32; 4],
    scale: [f32; 4],
    wb: [f32; 4],
    cfa: [u32; 4],
    size: [u32; 4],
    /// How much of the samples without noise to use.
    pub clean: [f32; 4],
    /// Where each kind of pixel is full, in parts of white.
    full: [f32; 4],
    /// One over what each kind of pixel reads when it is full, with the white
    /// balance: worked out once here, not for every pixel.
    fill: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ColourParams {
    to_look: [[f32; 4]; 3],
    wb: [f32; 4],
    size: [u32; 4],
    curve: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct AnalyseParams {
    luma: [f32; 4],
    airlight: [f32; 4],
    direction: [i32; 2],
    radius: [i32; 2],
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

/// Turns RAW data into a displayable image. It keeps nothing about the photos
/// it works on, so one is enough for the whole app, on any thread.
pub struct Develop {
    pub(crate) gpu: Gpu,
    pub(crate) sampler: wgpu::Sampler,
    pub(crate) looks: LookCache,
    pub(crate) stages: Stages,
    demosaic_half: Step,
    /// The four steps of full-resolution demosaicing.
    detail: [Step; 5],
    /// The same two sizes for photos that need no demosaicing.
    colour_half: Step,
    colour_full: Step,
    mip: Step,
    prepare: Step,
    blur: Step,
    coefficients: Step,
    prepare_haze: Step,
    coefficients_haze: Step,
    blur_final: Step,
    preview: Step,
}

pub(crate) fn view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&Default::default())
}

fn mip_view(texture: &wgpu::Texture, level: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        base_mip_level: level,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

/// Where something was before any correction. `at` is in pixels of the corrected,
/// upright photo, and the answer a fraction of the photo as it was taken.
fn source_place(photo: &Photo, settings: &Settings, at: [f32; 2]) -> [f32; 2] {
    let (w, h) = photo.size(settings.turns);
    let fraction =
        [[0.0, 0.0, f64::from(at[0]) / f64::from(w)], [0.0, 0.0, f64::from(at[1]) / f64::from(h)]];
    let (w, h) = photo.size(0);
    let [[.., x], [.., y]] = scaled(unturned(fraction, settings.turns), f64::from(w), f64::from(h));
    let [x, y] = photo.warp(settings).to_source([x as f32, y as f32]);
    [x / w as f32, y / h as f32]
}

impl Develop {
    /// Tone is set by a step that is built for the masks of the edit at hand,
    /// and until that is ready, by one that suits any masks. This keeps to the
    /// second, for tests that compare the two.
    pub fn suit_any_masks(&self) {
        self.stages.fits.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn new(gpu: &Gpu, profiles: Arc<ProfileLibrary>) -> Self {
        let demosaic = gpu.shader("demosaic", include_str!("shaders/demosaic.wgsl"));
        let detail = gpu.shader("detail", include_str!("shaders/detail.wgsl"));
        let colour = gpu.shader("colour", include_str!("shaders/colour.wgsl"));
        let mip = gpu.shader("mip", include_str!("shaders/mip.wgsl"));
        let analyse = gpu.shader("analyse", include_str!("shaders/analyse.wgsl"));
        let preview = gpu.shader("preview", include_str!("shaders/preview.wgsl"));
        // Steps are built in the background in the order they are asked for:
        // what shows a photo for the first time comes first.
        let preview = gpu.compute(&preview, "main");
        let demosaic_half = gpu.compute(&demosaic, "half");
        let mip = gpu.compute(&mip, "main");
        Self {
            sampler: gpu.sampler(),
            looks: LookCache::new(gpu, profiles),
            preview,
            demosaic_half,
            mip,
            prepare: gpu.compute(&analyse, "prepare"),
            blur: gpu.compute(&analyse, "blur"),
            coefficients: gpu.compute(&analyse, "coefficients"),
            prepare_haze: gpu.compute(&analyse, "prepare_haze"),
            coefficients_haze: gpu.compute(&analyse, "coefficients_haze"),
            blur_final: gpu.compute(&analyse, "blur_final"),
            stages: Stages::new(gpu),
            detail: ["differences", "choose", "refine", "level_greens", "colours"]
                .map(|step| gpu.compute(&detail, step)),
            colour_half: gpu.compute_later(&colour, "half"),
            colour_full: gpu.compute_later(&colour, "full"),
            gpu: gpu.clone(),
        }
    }

    /// Call after profiles have been added or replaced.
    pub fn forget_profiles(&self) {
        self.looks.clear();
    }

    /// Whether a photo with these settings is black and white because of its
    /// profile.
    pub fn is_monochrome(&self, settings: &Settings) -> bool {
        settings.monochrome || self.looks.get(settings.profile.as_ref(), 5500.0).monochrome
    }

    pub(crate) fn pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::ComputePipeline,
        entries: &[(u32, Res<'_>)],
        (width, height): (u32, u32),
    ) {
        let group = self.gpu.bind(&pipeline.get_bind_group_layout(0), entries);
        let mut pass = self.gpu.begin(encoder, pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    /// Uploads a photo and prepares it for viewing fitted to the screen.
    pub fn load(&self, raw: &RawPhoto) -> Photo {
        self.prepare(raw, false)
    }

    /// The same for threads in the background. The window's frames never have to
    /// wait long for this, but whoever calls it does.
    pub fn load_patiently(&self, raw: &RawPhoto) -> Photo {
        self.prepare(raw, true)
    }

    fn prepare(&self, raw: &RawPhoto, patient: bool) -> Photo {
        let mut pieces = self.gpu.pieces(patient);
        let source = self.upload(raw, &mut pieces);
        let camera_to_work = color::camera_to_work(&raw.xyz_to_cam);
        let luma_work = color::work_luma();
        let luma_camera: [f64; 3] =
            std::array::from_fn(|c| (0..3).map(|r| luma_work[r] * camera_to_work[r][c]).sum());
        let luma = vec4(luma_camera);
        let quarter_turns = raw.quarter_turns;
        let frame = Frame { width: raw.width, height: raw.height, quarter_turns };
        // The graphics card makes the small photo while the processor measures:
        // neither has to wait for the other.
        let half = self.fill_half(&source, frame, &mut pieces);
        let measured = measure(raw, [luma[0], luma[1], luma[2]]);
        let (analysis, haze) = self.analysed(&half, frame, luma, measured.airlight, &mut pieces);
        drop(pieces);
        let parts = Parts {
            frame,
            source,
            half,
            analysis,
            haze,
            spill: self.upload_spill(&measured.spill),
            luma_camera: luma,
            measured,
        };
        Photo::new(raw, parts)
    }

    /// Sends samples without noise to the graphics card. There has to be one for
    /// each of the photo's own.
    pub fn upload_clean(&self, photo: &Photo, samples: &[u16], patient: bool) -> Result<Clean> {
        let size = (photo.frame.width, photo.frame.height);
        let right = photo.is_mosaic() && samples.len() == size.0 as usize * size.1 as usize;
        anyhow::ensure!(right, "these samples belong to another photo");
        let usage = Use::TEXTURE_BINDING | Use::COPY_DST;
        let format = wgpu::TextureFormat::R16Uint;
        let texture = self.gpu.texture("clean", size, 1, format, usage);
        let mut pieces = self.gpu.pieces(patient);
        self.gpu.fill_texture(&texture, bytemuck::cast_slice(samples), size.0 * 2, &mut pieces);
        Ok(Clean(view(&texture)))
    }

    /// The same photo with as much of its noise gone as `amount` says, from 0 to
    /// 1. It comes without full resolution.
    pub fn denoised(&self, photo: &Photo, clean: &Clean, amount: f32, patient: bool) -> Photo {
        let mut new = photo.share();
        let Some(mut mosaic) = photo.source.mosaic else { return new };
        mosaic.clean[0] = amount.clamp(0.0, 1.0);
        new.source.params = self.gpu.uniform(&mosaic);
        new.source.mosaic = Some(mosaic);
        new.source.clean = Some(clean.clone());
        let airlight = photo.measured.airlight;
        let mut pieces = self.gpu.pieces(patient);
        new.half = self.fill_half(&new.source, photo.frame, &mut pieces);
        (new.analysis, new.haze) =
            self.analysed(&new.half, photo.frame, photo.luma_camera, airlight, &mut pieces);
        drop(pieces);
        new.id = Photo::next_id();
        new
    }

    /// The photo at half size.
    fn fill_half(
        &self,
        source: &Source,
        frame: Frame,
        pieces: &mut Pieces<'_>,
    ) -> wgpu::TextureView {
        let gpu = &self.gpu;
        let half_size = (frame.width / 2, frame.height / 2);
        let mips = half_size.0.max(half_size.1).ilog2() + 1;
        let usage = Use::TEXTURE_BINDING | Use::STORAGE_BINDING | Use::COPY_SRC;
        let half = gpu.texture("half", half_size, mips, wgpu::TextureFormat::Rgba16Float, usage);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let first = mip_view(&half, 0);
        let mut entries = vec![
            (0, source.params.as_entire_binding()),
            (1, Res::TextureView(&source.view)),
            (2, Res::TextureView(&first)),
        ];
        if source.is_mosaic {
            entries.push((3, Res::TextureView(source.clean())));
        }
        self.pass(
            &mut encoder,
            if source.is_mosaic { &self.demosaic_half } else { &self.colour_half },
            &entries,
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
        pieces.submit(encoder);
        view(&half)
    }

    /// What local adjustments need to know about a photo, from its half size.
    fn analysed(
        &self,
        half: &wgpu::TextureView,
        frame: Frame,
        luma: [f32; 4],
        airlight: [f32; 3],
        pieces: &mut Pieces<'_>,
    ) -> (wgpu::TextureView, wgpu::TextureView) {
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let size = (frame.width, frame.height);
        let (analysis, haze) = self.analyse(&mut encoder, half, size, luma, airlight);
        pieces.submit(encoder);
        (analysis, haze)
    }

    /// Sends what the file holds to the graphics card, with what is needed to
    /// make sense of it.
    fn upload(&self, raw: &RawPhoto, pieces: &mut Pieces<'_>) -> Source {
        use wgpu::TextureFormat as Format;
        let gpu = &self.gpu;
        let wb = [raw.wb[0], raw.wb[1], raw.wb[2], 0.0];
        let size = [raw.width, raw.height, 0, 0];
        let colour = |srgb: Option<bool>| {
            let knee = srgb.map_or(0.0, |_| curve::knee());
            let gain = (-curve::BASE_EXPOSURE).exp2();
            gpu.uniform(&ColourParams {
                to_look: to_gpu(&to_look(srgb.unwrap_or(false))),
                wb,
                size,
                curve: [knee, curve::BASE_CONTRAST, curve::white(), gain],
            })
        };
        let mut mosaic = None;
        let (format, bytes, params): (_, &[u8], _) = match &raw.pixels {
            Pixels::Mosaic(Mosaic { samples, cfa, black, white, full }) => {
                let scale: [f32; 4] = std::array::from_fn(|i| 1.0 / (white[i] - black[i]).max(1.0));
                let params = mosaic.insert(DemosaicParams {
                    black: *black,
                    scale,
                    wb,
                    cfa: *cfa,
                    size,
                    clean: [0.0; 4],
                    full: std::array::from_fn(|i| ((full[i] - black[i]) * scale[i]).max(0.1)),
                    fill: std::array::from_fn(|i| {
                        let most = ((full[i] - black[i]) * scale[i]).max(0.1);
                        1.0 / (most * wb[cfa[i] as usize % 3]).max(1e-6)
                    }),
                });
                (Format::R16Uint, bytemuck::cast_slice(samples), gpu.uniform(params))
            }
            Pixels::Light(pixels) => {
                (Format::Rgba16Float, bytemuck::cast_slice(pixels), colour(None))
            }
            Pixels::Finished(Finished::Eight { pixels, srgb }) => {
                (Format::Rgba8Unorm, bytemuck::cast_slice(pixels), colour(Some(*srgb)))
            }
            Pixels::Finished(Finished::Sixteen { pixels, srgb }) => {
                (Format::Rgba16Float, bytemuck::cast_slice(pixels), colour(Some(*srgb)))
            }
        };
        let usage = Use::TEXTURE_BINDING | Use::COPY_DST;
        let texture = gpu.texture("source", (raw.width, raw.height), 1, format, usage);
        let texel = format.block_copy_size(None).expect("a plain format");
        gpu.fill_texture(&texture, bytes, raw.width * texel, pieces);
        let is_mosaic = mosaic.is_some();
        Source { view: view(&texture), params, texel, is_mosaic, mosaic, clean: None }
    }

    fn upload_spill(&self, spill: &Spill) -> wgpu::TextureView {
        let size = (spill.width as u32, spill.height as u32);
        let usage = Use::TEXTURE_BINDING | Use::COPY_DST;
        let format = wgpu::TextureFormat::Rgba16Float;
        let texture = self.gpu.texture("spill", size, 1, format, usage);
        self.gpu.queue.write_texture(
            texture.as_image_copy(),
            bytemuck::cast_slice(&spill.texels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.0 * 8),
                rows_per_image: None,
            },
            texture.size(),
        );
        view(&texture)
    }

    /// Prepares full resolution, for zooming in. Allocating this much
    /// memory costs more than filling it, so pass in a texture that another
    /// photo has given up if there is one.
    pub fn add_detail(&self, photo: &mut Photo, reuse: Option<wgpu::Texture>) {
        let size = (photo.frame.width, photo.frame.height);
        let detail = reuse
            .filter(|t| (t.width(), t.height()) == size)
            .unwrap_or_else(|| self.new_detail(size));
        self.fill_detail(&photo.source, &detail, false);
        photo.detail = Some(detail);
    }

    /// The same for threads in the background: see [`Self::load_patiently`].
    pub fn add_detail_patiently(&self, photo: &mut Photo, reuse: Option<wgpu::Texture>) {
        let size = (photo.frame.width, photo.frame.height);
        let detail = reuse
            .filter(|t| (t.width(), t.height()) == size)
            .unwrap_or_else(|| self.new_detail(size));
        self.fill_detail(&photo.source, &detail, true);
        photo.detail = Some(detail);
    }

    fn new_detail(&self, size: (u32, u32)) -> wgpu::Texture {
        let usage = Use::TEXTURE_BINDING | Use::STORAGE_BINDING;
        self.gpu.texture("detail", size, 1, wgpu::TextureFormat::Rgba16Float, usage)
    }

    /// Every colour at each place in full resolution, before white balance. The
    /// last number tells how far a colour has run into the sensor's limit.
    pub fn light(&self, raw: &RawPhoto) -> Result<Vec<[f16; 4]>> {
        let usage = Use::STORAGE_BINDING | Use::COPY_SRC;
        let format = wgpu::TextureFormat::Rgba16Float;
        let detail = self.gpu.texture("light", (raw.width, raw.height), 1, format, usage);
        let source = self.upload(raw, &mut self.gpu.pieces(true));
        self.fill_detail(&source, &detail, true);
        let room = self.gpu.room_for(&detail)?;
        let encoder = self.gpu.device.create_command_encoder(&Default::default());
        let reading = self.gpu.start_reading(encoder, &detail, &room);
        let less = raw.wb.map(|gain| 1.0 / gain);
        let width = raw.width as usize;
        // Straight from the graphics card's memory into the numbers that are
        // kept, a row at a time on every processor core.
        self.gpu.finish_reading(&room, reading, |rows| {
            let rows: Vec<&[u8]> = rows.collect();
            let mut pixels = vec![[f16::ZERO; 4]; width * rows.len()];
            let scratch = || (vec![[0.0f32; 4]; width], vec![[f16::ZERO; 4]; width]);
            let all = pixels.par_chunks_mut(width).zip(rows);
            all.for_each_init(scratch, |(light, less_light), (out, row)| {
                // The memory may start at any byte.
                bytemuck::cast_slice_mut::<[f16; 4], u8>(out).copy_from_slice(row);
                out.as_flattened().convert_to_f32_slice(light.as_flattened_mut());
                for [r, g, b, _] in light.iter_mut() {
                    (*r, *g, *b) = (*r * less[0], *g * less[1], *b * less[2]);
                }
                less_light.as_flattened_mut().convert_from_f32_slice(light.as_flattened());
                // The last number stays as it came.
                for (out, less) in out.iter_mut().zip(less_light.iter()) {
                    out[..3].copy_from_slice(&less[..3]);
                }
            });
            pixels
        })
    }

    fn fill_detail(&self, source: &Source, detail: &wgpu::Texture, patient: bool) {
        let size = (detail.width(), detail.height());
        if !source.is_mosaic {
            let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
            let entries = [
                (0, source.params.as_entire_binding()),
                (1, Res::TextureView(&source.view)),
                (2, Res::TextureView(&view(detail))),
            ];
            self.pass(&mut encoder, &self.colour_full, &entries, size);
            self.gpu.queue.submit([encoder.finish()]);
            return;
        }
        // Only the red and blue pixels of each row: see detail.wgsl.
        let half = (size.0 + 2 * DETAIL_MARGIN).div_ceil(2);
        let scratch: [_; 2] = std::array::from_fn(|_| {
            let size = (half, DETAIL_STRIP + 2 * DETAIL_MARGIN);
            let usage = Use::TEXTURE_BINDING | Use::STORAGE_BINDING;
            view(&self.gpu.texture("scratch", size, 1, wgpu::TextureFormat::Rgba16Float, usage))
        });
        let whole = view(detail);
        // One strip at a time, so other drawing can slip in between.
        let mut pieces = self.gpu.pieces(patient);
        for top in (0..size.1).step_by(DETAIL_STRIP as usize) {
            let height = DETAIL_STRIP.min(size.1 - top);
            let strip = self.gpu.uniform(&[top, height, 0, 0]);
            let params = (0, source.params.as_entire_binding());
            let strip = (2, strip.as_entire_binding());
            let input = |i: usize| (3, Res::TextureView(&scratch[i]));
            let output = |i: usize| (4, Res::TextureView(&scratch[i]));
            let around = (half, height + 2 * DETAIL_MARGIN);
            let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
            let mut step = |step: usize, entries: &[_], size| {
                self.pass(&mut encoder, &self.detail[step], entries, size);
            };
            let mosaic = (1, Res::TextureView(&source.view));
            let clean = (5, Res::TextureView(source.clean()));
            let sensor = [params.clone(), strip.clone(), mosaic, clean];
            step(0, &[sensor.as_slice(), &[output(0)]].concat(), around);
            step(1, &[sensor.as_slice(), &[input(0), output(1)]].concat(), around);
            step(2, &[params.clone(), strip.clone(), input(1), output(0)], around);
            step(3, &[params.clone(), strip.clone(), input(0), output(1)], around);
            let result = (4, Res::TextureView(&whole));
            step(4, &[params, strip, input(1), result], (size.0, height));
            pieces.submit(encoder);
        }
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
        let mut pieces = self.gpu.pieces(false);
        self.gpu.fill_texture(&texture, &preview.rgba, preview.width * 4, &mut pieces);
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
        space: DisplaySpace,
        target: &wgpu::Texture,
    ) {
        let size = (target.width(), target.height());
        let frame = preview.frame.turned(settings.turns);
        let canvas = Canvas::cropped(frame.size(), settings.crop);
        let placement = Placement::fitted(canvas, [size.0 as f32, size.1 as f32], 0.0);
        let [to_photo_x, to_photo_y] = preview_mapping(frame, &placement);
        let params = self.gpu.uniform(&PreviewParams {
            srgb_to_display: to_gpu(&space.srgb_to_display()),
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
                (3, Res::TextureView(&view(target))),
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
        airlight: [f32; 3],
    ) -> (wgpu::TextureView, wgpu::TextureView) {
        let scale = (ANALYSIS_SIZE as f32 / width.max(height) as f32).min(1.0);
        let size = ((width as f32 * scale) as u32, (height as f32 * scale) as u32);
        let usage = Use::TEXTURE_BINDING | Use::STORAGE_BINDING;
        let scratch: [_; 2] = std::array::from_fn(|_| {
            view(&self.gpu.texture("analysis", size, 1, wgpu::TextureFormat::Rgba32Float, usage))
        });
        let [result, haze] = std::array::from_fn(|_| {
            view(&self.gpu.texture("analysis", size, 1, wgpu::TextureFormat::Rgba16Float, usage))
        });
        let airlight = [airlight[0], airlight[1], airlight[2], 0.0];

        let radius = [size.0.max(size.1) as i32 / 40, size.0.max(size.1) as i32 / 160];
        let params =
            |direction| self.gpu.uniform(&AnalyseParams { luma, airlight, direction, radius });
        let (across, down) = (params([1, 0]), params([0, 1]));

        for (prepare, coefficients, result) in [
            (&self.prepare, &self.coefficients, &result),
            (&self.prepare_haze, &self.coefficients_haze, &haze),
        ] {
            self.pass(
                encoder,
                prepare,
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
            step(coefficients, None, &scratch[0], &scratch[1], 3);
            step(&self.blur, Some(&across), &scratch[1], &scratch[0], 3);
            step(&self.blur_final, Some(&down), &scratch[0], result, 4);
        }
        (result, haze)
    }

    /// Finds the white balance that makes one spot of the photo grey. `at` is in
    /// pixels of the corrected, upright photo. Waits for the GPU, so use it for
    /// clicks only.
    pub fn pick_neutral(
        &self,
        photo: &Photo,
        settings: &Settings,
        at: [f32; 2],
    ) -> anyhow::Result<Option<WhiteBalance>> {
        // A blown-out spot has no colour left to measure.
        let (colour, clipped) = self.camera_colour(photo, settings, at)?;
        Ok(if clipped { None } else { photo.neutral_light(colour) })
    }

    /// The colour at one spot, as colour ranges store it. For clicks only.
    pub fn pick_sample(
        &self,
        photo: &Photo,
        settings: &Settings,
        at: [f32; 2],
    ) -> anyhow::Result<[f32; 3]> {
        Ok(masks::sample(photo, self.camera_colour(photo, settings, at)?.0))
    }

    /// The brightness at one spot from 0 to 100, as luminance ranges count it.
    /// For clicks only.
    pub fn pick_lightness(
        &self,
        photo: &Photo,
        settings: &Settings,
        at: [f32; 2],
    ) -> anyhow::Result<f32> {
        Ok(masks::lightness(photo, self.camera_colour(photo, settings, at)?.0))
    }

    /// How far away the thing at one spot is, from 0 to 100, if depth was found in
    /// the photo. For clicks only.
    pub fn pick_depth(
        &self,
        photo: &Photo,
        settings: &Settings,
        at: [f32; 2],
    ) -> anyhow::Result<Option<f32>> {
        let Some(map) = photo.map(&Find::Depth) else { return Ok(None) };
        let (colour, _) = self.camera_colour(photo, settings, at)?;
        Ok(Some(map.at(source_place(photo, settings, at), colour) * 100.0))
    }

    /// What the camera saw at one spot, before any adjustment, and whether the
    /// sensor was full there. `at` is in pixels of the corrected, upright photo.
    fn camera_colour(
        &self,
        photo: &Photo,
        settings: &Settings,
        at: [f32; 2],
    ) -> anyhow::Result<([f32; 3], bool)> {
        const SPOT: u32 = 6;
        let [x, y] = source_place(photo, settings, at).map(f64::from);
        let [[.., x], [.., y]] =
            unturned([[0.0, 0.0, x], [0.0, 0.0, y]], photo.frame.quarter_turns);
        let corner = |at: f64, size: u32| {
            let size = size / 2;
            ((at * f64::from(size)) as i64 - i64::from(SPOT / 2)).clamp(0, i64::from(size - SPOT))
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
        let mean =
            std::array::from_fn(|c| texels.iter().map(|t| t[c]).sum::<f32>() / texels.len() as f32);
        Ok((mean, texels.iter().any(|t| t[3] > 0.01)))
    }

    /// The colour at one spot of the photo, as the colour mixer sees it. `at` is
    /// in pixels of the corrected, upright photo. For clicks only.
    pub fn pick_colour(
        &self,
        photo: &Photo,
        settings: &Settings,
        at: [f32; 2],
    ) -> anyhow::Result<PointColour> {
        const SPOT: u32 = 7;
        let target = self.gpu.photo_target((SPOT, SPOT));
        let settings = Settings { crop: None, ..settings.clone() };
        let canvas = photo.canvas(&settings);
        let zoom = if photo.has_detail() { 1.0 } else { 0.5 };
        let middle = SPOT as f32 / 2.0;
        let origin = [middle - at[0] * zoom, middle - at[1] * zoom];
        let scene = Scene {
            photo,
            settings: &settings,
            placement: Placement { canvas, zoom, origin },
            space: DisplaySpace::DisplayP3,
            show: Show::Probe,
            headroom: 0.0,
        };
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        self.render(&mut encoder, &mut View::default(), &scene, &target);
        self.gpu.queue.submit([encoder.finish()]);
        let bytes = self.gpu.read_texture(&target)?;
        // Hues are averaged as directions, so red does not come out as cyan.
        let mut sum = [0.0f32; 4];
        for p in bytes.as_chunks::<8>().0 {
            let [hue, vivid, light, inside] =
                [0, 2, 4, 6].map(|i| f16::from_le_bytes([p[i], p[i + 1]]).to_f32());
            if inside > 0.0 {
                sum[0] += vivid * hue.cos();
                sum[1] += vivid * hue.sin();
                sum[2] += light;
                sum[3] += 1.0;
            }
        }
        let [x, y, light] = [0, 1, 2].map(|i| sum[i] / sum[3].max(1.0));
        Ok(PointColour {
            hue: y.atan2(x).to_degrees().rem_euclid(360.0),
            vividness: x.hypot(y),
            lightness: light,
            ..Default::default()
        })
    }
}

fn preview_mapping(frame: Frame, placement: &Placement) -> [[f32; 4]; 2] {
    let (w, h) = frame.size();
    let fractions = scaled(placement.output_to_photo(), 1.0 / f64::from(w), 1.0 / f64::from(h));
    unturned(fractions, frame.quarter_turns)
        .map(|row| [row[0] as f32, row[1] as f32, row[2] as f32, 0.0])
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
            let rows = preview_mapping(frame, &placement);
            let [u, v] = rows.map(|r| r[0] * left + r[1] * top + r[2]);
            assert!((u - corner.0).abs() < 1e-4 && (v - corner.1).abs() < 1e-4, "{turns}: {u} {v}");
        }
    }
}
