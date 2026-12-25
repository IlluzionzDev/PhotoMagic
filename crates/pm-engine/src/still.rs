use anyhow::Result;
use bytemuck::{Pod, Zeroable};
use pm_edit::{Placement, Settings};
use wgpu::BindingResource as Res;
use wgpu::TextureUsages as Use;

use std::sync::{Arc, Mutex, PoisonError};

use crate::gpu::{Reading, Room};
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

/// Extra pixels drawn around a small picture that is drawn in one piece. They
/// make no difference to it.
const MARGIN: u32 = 48;

/// Renders photos at full size with the same shaders as the screen. It can run
/// on another thread while the user keeps editing.
pub struct StillRenderer {
    gpu: Gpu,
    pub develop: Arc<Develop>,
    finish: wgpu::ComputePipeline,
    finish_deep: wgpu::ComputePipeline,
    /// The full resolution of a photo that is done with, for the next one.
    spare: Mutex<Option<wgpu::Texture>>,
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
    /// Extra pixels drawn around each tile, so that sharpening and noise
    /// reduction see the same neighbours on both sides of a seam.
    margin: u32,
    target: wgpu::Texture,
    output: wgpu::Texture,
    /// Two, so that one tile can be drawn while the one before it is taken out.
    rooms: [Room; 2],
}

/// A tile that the graphics card is drawing, or has drawn.
struct Tile {
    reading: Reading,
    room: usize,
    /// Where it belongs in the picture, and how much of it does.
    place: [u32; 2],
    size: (u32, u32),
}

impl StillRenderer {
    pub fn new(gpu: &Gpu, develop: Arc<Develop>) -> Self {
        let shader = gpu.shader("finish", include_str!("shaders/finish.wgsl"));
        Self {
            develop,
            finish: gpu.compute(&shader, "main"),
            finish_deep: gpu.compute(&shader, "deep"),
            gpu: gpu.clone(),
            spare: Mutex::default(),
        }
    }

    /// Prepares full resolution for a photo from a thread in the background, as
    /// [`Develop::add_detail_patiently`] does. A batch of photos is quicker this
    /// way: making room for full resolution takes about as long as filling it,
    /// and here the room of a photo that was [recycled](Self::recycle) is used.
    pub fn add_detail(&self, photo: &mut Photo) {
        let spare = self.spare.lock().unwrap_or_else(PoisonError::into_inner).take();
        self.develop.add_detail_patiently(photo, spare);
    }

    /// Takes what the next photo can use of one that is done with.
    pub fn recycle(&self, mut photo: Photo) {
        if let Some(detail) = photo.take_detail() {
            *self.spare.lock().unwrap_or_else(PoisonError::into_inner) = Some(detail);
        }
    }

    /// Lets go of what was kept for the next photo, when none is coming.
    pub fn rest(&self) {
        *self.spare.lock().unwrap_or_else(PoisonError::into_inner) = None;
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
        let mut still = Still { width, height, rgb: Vec::new() };
        still.rgb = vec![T::zeroed(); width as usize * height as usize * 3];
        // All of one size, so that everything can be used again.
        let [across, down] = [width, height].map(|side| side.div_ceil(side.div_ceil(TILE)));
        // Every tile is a part of the same view, so that they fit together.
        let placement = Placement { canvas, zoom: 1.0, origin: [0.0; 2] };
        let show = Show::Picture;
        let scene = Scene { photo, settings, placement, space, show, headroom };
        // As far as anything in this picture looks: with less around a tile its
        // edges would show, and more would be drawn for nothing.
        let bench = self.bench((across, down), self.develop.reach(&scene), depth)?;
        // The graphics card draws a tile while the one before it is taken out,
        // so neither it nor the processor waits for the other.
        let mut before: Option<Tile> = None;
        let places = (0..height)
            .step_by(down as usize)
            .flat_map(|top| (0..width).step_by(across as usize).map(move |left| [left, top]));
        for (count, place) in places.enumerate() {
            let size = ((width - place[0]).min(across), (height - place[1]).min(down));
            let room = count % 2;
            let reading = self.tile(&mut view, &scene, place, &bench, room);
            if let Some(tile) = before.replace(Tile { reading, room, place, size }) {
                self.take(&bench, tile, &mut still)?;
            }
        }
        if let Some(tile) = before {
            self.take(&bench, tile, &mut still)?;
        }
        Ok(still)
    }

    /// Waits for a tile, and puts it where it belongs in the picture.
    fn take<T: Pod>(&self, bench: &Bench, tile: Tile, still: &mut Still<T>) -> Result<()> {
        let Tile { reading, room, place: [left, top], size } = tile;
        let stride = still.width as usize * 3;
        self.gpu.finish_reading(&bench.rooms[room], reading, |rows| {
            for (row, source) in rows.take(size.1 as usize).enumerate() {
                let start = (top as usize + row) * stride + left as usize * 3;
                let out = &mut still.rgb[start..start + size.0 as usize * 3];
                // What the graphics card hands over starts at a round address,
                // but nothing promises that.
                let copied: Vec<T>;
                let source: &[T] = match bytemuck::try_cast_slice(source) {
                    Ok(source) => source,
                    Err(_) => {
                        copied = bytemuck::pod_collect_to_vec(source);
                        &copied
                    }
                };
                for (to, from) in
                    out.as_chunks_mut::<3>().0.iter_mut().zip(source.as_chunks::<4>().0)
                {
                    *to = [from[0], from[1], from[2]];
                }
            }
        })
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
        let placement = Placement { canvas, zoom, origin: [0.0; 2] };
        let show = Show::Picture;
        let scene = Scene { photo, settings, placement, space, show, headroom: 0.0 };
        let bench = self.bench((width, height), MARGIN, Depth::Eight)?;
        let reading = self.tile(&mut View::default(), &scene, [0, 0], &bench, 0);
        let mut still = Still { width, height, rgb: vec![0; width as usize * height as usize * 3] };
        self.take(
            &bench,
            Tile { reading, room: 0, place: [0, 0], size: (width, height) },
            &mut still,
        )?;
        Ok(still)
    }

    fn bench(&self, size: (u32, u32), margin: u32, depth: Depth) -> Result<Bench> {
        let format = match depth {
            Depth::Eight => wgpu::TextureFormat::Rgba8Unorm,
            Depth::Sixteen => wgpu::TextureFormat::Rgba16Uint,
        };
        let usage = Use::STORAGE_BINDING | Use::COPY_SRC;
        let output = self.gpu.texture("tile", size, 1, format, usage);
        let target = self.gpu.photo_target((size.0 + 2 * margin, size.1 + 2 * margin));
        let rooms = [self.gpu.room_for(&output)?, self.gpu.room_for(&output)?];
        Ok(Bench { depth, size, margin, target, rooms, output })
    }

    /// Starts drawing a tile, which ends up in one of the rooms.
    fn tile(
        &self,
        view: &mut View,
        scene: &Scene<'_>,
        offset: [u32; 2],
        bench: &Bench,
        room: usize,
    ) -> Reading {
        let Bench { depth, size, margin, target, output, rooms } = bench;
        let (pipeline, slot) = match depth {
            Depth::Eight => (&self.finish, 2),
            Depth::Sixteen => (&self.finish_deep, 3),
        };
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let part = offset.map(|at| at as i32 - *margin as i32);
        self.develop.render_part(&mut encoder, view, scene, part, target);
        let params = self.gpu.uniform(&Params {
            offset: [offset[0], offset[1], *margin, 0],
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
        let mut pass = self.gpu.begin(&mut encoder, pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(size.0.div_ceil(8), size.1.div_ceil(8), 1);
        drop(pass);
        self.gpu.start_reading(encoder, output, &rooms[room])
    }
}
