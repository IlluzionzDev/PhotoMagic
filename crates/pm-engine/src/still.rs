use anyhow::Result;
use bytemuck::{Pod, Zeroable};
use pm_edit::{Placement, Settings};
use wgpu::BindingResource as Res;
use wgpu::TextureUsages as Use;

use std::sync::Arc;

use crate::gpu::Room;
use crate::{Develop, DisplaySpace, Gpu, Photo, Scene, Show, View};

/// A finished picture in memory, as packed RGB with 8 or 16 bits.
pub struct Still<T = u8> {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<T>,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    offset: [u32; 4],
    peak: [f32; 4],
}

/// Large enough to be efficient, small enough not to hold up the window, which
/// shares the GPU.
const TILE: u32 = 1024;

/// Extra pixels drawn around each tile, so that sharpening and noise reduction
/// see the same neighbours on both sides of a seam.
const MARGIN: u32 = 48;

/// Renders photos at full size with the same shaders as the screen. It can run
/// on another thread while the user keeps editing.
pub struct StillRenderer {
    gpu: Gpu,
    pub develop: Arc<Develop>,
    finish: wgpu::ComputePipeline,
    finish_deep: wgpu::ComputePipeline,
}

/// What a tile is rounded to.
#[derive(Clone, Copy, PartialEq)]
enum Depth {
    Eight,
    Sixteen,
}

/// Where tiles are drawn, one after the other. Setting this up takes a while, so
/// a photo does it once.
struct Bench {
    depth: Depth,
    size: (u32, u32),
    target: wgpu::Texture,
    output: wgpu::Texture,
    room: Room,
}

impl StillRenderer {
    pub fn new(gpu: &Gpu, develop: Arc<Develop>) -> Self {
        let shader = gpu.shader("finish", include_str!("shaders/finish.wgsl"));
        Self {
            develop,
            finish: gpu.compute(&shader, "main"),
            finish_deep: gpu.compute(&shader, "deep"),
            gpu: gpu.clone(),
        }
    }

    pub fn render(&self, photo: &Photo, settings: &Settings, space: DisplaySpace) -> Result<Still> {
        self.whole(photo, settings, space, Depth::Eight, 0.0)
    }

    /// The same with 16 bits, and without the noise that hides rounding to 8.
    pub fn render_deep(
        &self,
        photo: &Photo,
        settings: &Settings,
        space: DisplaySpace,
    ) -> Result<Still<u16>> {
        self.whole(photo, settings, space, Depth::Sixteen, 0.0)
    }

    /// With highlights as bright as the photo's own limit for HDR. The largest
    /// number stands for light that is `settings.hdr` stops brighter than white.
    pub fn render_bright(
        &self,
        photo: &Photo,
        settings: &Settings,
        space: DisplaySpace,
    ) -> Result<Still<u16>> {
        self.whole(photo, settings, space, Depth::Sixteen, settings.hdr.max(0.0))
    }

    fn whole<T: Pod>(
        &self,
        photo: &Photo,
        settings: &Settings,
        space: DisplaySpace,
        depth: Depth,
        headroom: f32,
    ) -> Result<Still<T>> {
        let mut settings = settings.clone();
        photo.measure_upright(&mut settings);
        let settings = &settings;
        let mut view = View::default();
        let canvas = photo.canvas(settings);
        let (width, height) = (canvas.width as u32, canvas.height as u32);
        let mut rgb = vec![T::zeroed(); width as usize * height as usize * 3];
        let stride = width as usize * 3;
        // All of one size, so that everything can be used again.
        let [across, down] = [width, height].map(|side| side.div_ceil(side.div_ceil(TILE)));
        let bench = self.bench((across, down), depth)?;
        for top in (0..height).step_by(down as usize) {
            for left in (0..width).step_by(across as usize) {
                let size = ((width - left).min(across), (height - top).min(down));
                let margin = MARGIN as f32;
                let origin = [margin - left as f32, margin - top as f32];
                let placement = Placement { canvas, zoom: 1.0, origin };
                let show = Show::Picture;
                let scene = Scene { photo, settings, placement, space, show, headroom };
                let tile = self.tile(&mut view, &scene, [left, top], &bench)?;
                let tile: Vec<T> = bytemuck::pod_collect_to_vec(&tile);
                let rows = tile.chunks_exact(across as usize * 4).take(size.1 as usize);
                for (row, source) in rows.enumerate() {
                    let start = (top as usize + row) * stride + left as usize * 3;
                    let out = &mut rgb[start..start + size.0 as usize * 3];
                    for (to, from) in
                        out.as_chunks_mut::<3>().0.iter_mut().zip(source.as_chunks::<4>().0)
                    {
                        *to = [from[0], from[1], from[2]];
                    }
                }
            }
        }
        Ok(Still { width, height, rgb })
    }

    /// The whole photo at a smaller size, for thumbnails.
    pub fn small(
        &self,
        photo: &Photo,
        settings: &Settings,
        long_side: u32,
        space: DisplaySpace,
    ) -> Result<Still> {
        let mut settings = settings.clone();
        photo.measure_upright(&mut settings);
        let settings = &settings;
        let canvas = photo.canvas(settings);
        let zoom = (long_side as f32 / canvas.width.max(canvas.height)).min(1.0);
        let side = |length: f32| ((length * zoom).round() as u32).max(1);
        let (width, height) = (side(canvas.width), side(canvas.height));
        let placement = Placement { canvas, zoom, origin: [MARGIN as f32; 2] };
        let show = Show::Picture;
        let scene = Scene { photo, settings, placement, space, show, headroom: 0.0 };
        let bench = self.bench((width, height), Depth::Eight)?;
        let rgba = self.tile(&mut View::default(), &scene, [0, 0], &bench)?;
        let rgb = rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        Ok(Still { width, height, rgb })
    }

    fn bench(&self, size: (u32, u32), depth: Depth) -> Result<Bench> {
        let format = match depth {
            Depth::Eight => wgpu::TextureFormat::Rgba8Unorm,
            Depth::Sixteen => wgpu::TextureFormat::Rgba16Uint,
        };
        let usage = Use::STORAGE_BINDING | Use::COPY_SRC;
        let output = self.gpu.texture("tile", size, 1, format, usage);
        let target = self.gpu.photo_target((size.0 + 2 * MARGIN, size.1 + 2 * MARGIN));
        Ok(Bench { depth, size, target, room: self.gpu.room_for(&output)?, output })
    }

    fn tile(
        &self,
        view: &mut View,
        scene: &Scene<'_>,
        offset: [u32; 2],
        bench: &Bench,
    ) -> Result<Vec<u8>> {
        let Bench { depth, size, target, output, room } = bench;
        let (pipeline, slot) = match depth {
            Depth::Eight => (&self.finish, 2),
            Depth::Sixteen => (&self.finish_deep, 3),
        };
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        self.develop.render(&mut encoder, view, scene, target);
        let params = self.gpu.uniform(&Params {
            offset: [offset[0], offset[1], MARGIN, 0],
            peak: [scene.headroom.exp2(), 0.0, 0.0, 0.0],
        });
        let group = self.gpu.bind(
            &pipeline.get_bind_group_layout(0),
            &[
                (0, params.as_entire_binding()),
                (1, Res::TextureView(&target.create_view(&Default::default()))),
                (slot, Res::TextureView(&output.create_view(&Default::default()))),
            ],
        );
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(size.0.div_ceil(8), size.1.div_ceil(8), 1);
        drop(pass);
        self.gpu.read(encoder, output, room)
    }
}
