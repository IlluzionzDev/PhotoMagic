use std::collections::HashMap;
use std::time::{Duration, Instant};

use bytemuck::{Pod, Zeroable};
use wgpu::BindingResource as Res;

use crate::color::to_gpu;
use crate::{DisplaySpace, Gpu};

const NOT_LOADED: u32 = u32::MAX;

/// How long one picture takes to turn into another.
const FADE: Duration = Duration::from_millis(160);

/// Where a photo of the given shape sits, centred in a space.
fn fitted([x, y, w, h]: [f32; 4], aspect: f32) -> [f32; 4] {
    // The space was made for it, but ends on whole pixels.
    if (w / h / aspect - 1.0).abs() < 0.04 {
        return [x, y, w, h];
    }
    let (width, height) = (w.min(h * aspect), h.min(w / aspect));
    [x + ((w - width) / 2.0).round(), y + ((h - height) / 2.0).round(), width, height]
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Cell {
    place: [f32; 4],
    photo: [f32; 4],
    layer: u32,
    state: u32,
    /// The place in a stack, and how many there are.
    stack: u32,
    /// Room for a ring, and below that for stars and flags.
    around: [f32; 2],
    /// The layer with the picture before this one, and how much of this one is there.
    before: u32,
    share: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    srgb_to_display: [[f32; 4]; 3],
    size: [f32; 2],
    scale: f32,
    surround: f32,
}

/// Decides which atlas layer each thumbnail lives in, reusing the layer that
/// has gone unseen the longest.
struct Slots {
    layers: HashMap<i64, u32>,
    /// The pictures that thumbnails had before, while they fade away.
    aside: HashMap<i64, u32>,
    owner: Vec<Option<i64>>,
    last_seen: Vec<u64>,
    clock: u64,
}

impl Slots {
    fn new(capacity: usize) -> Self {
        // The clock starts at 1 so that untouched layers always look oldest.
        Self {
            layers: HashMap::new(),
            aside: HashMap::new(),
            owner: vec![None; capacity],
            last_seen: vec![0; capacity],
            clock: 1,
        }
    }

    /// Starts out with what the first so many layers of another have.
    fn take_over(&mut self, other: &Self, layers: usize) {
        self.owner[..layers].copy_from_slice(&other.owner[..layers]);
        self.last_seen[..layers].copy_from_slice(&other.last_seen[..layers]);
        let owned = self.owner.iter().enumerate();
        self.layers = owned.filter_map(|(l, key)| Some(((*key)?, l as u32))).collect();
        self.clock = other.clock;
    }

    fn see(&mut self, key: i64) -> Option<u32> {
        let layer = *self.layers.get(&key)?;
        self.last_seen[layer as usize] = self.clock;
        Some(layer)
    }

    fn claim(&mut self, key: i64) -> Option<u32> {
        // Rather one that fades away than one that is on show.
        let order = |l: &usize| (self.last_seen[*l], self.owner[*l].is_some());
        let layer = (0..self.owner.len()).min_by_key(order)?;
        if let Some(old) = self.owner[layer].replace(key) {
            self.layers.remove(&old);
        }
        self.aside.retain(|_, l| *l != layer as u32);
        self.layers.insert(key, layer as u32);
        self.last_seen[layer] = self.clock;
        Some(layer as u32)
    }

    /// Keeps the picture for a moment, so that the next one gets a layer of its own. Not
    /// if there is no layer that can be spared.
    fn set_aside(&mut self, key: i64) -> bool {
        if self.last_seen.iter().all(|seen| *seen >= self.clock) {
            return false;
        }
        let Some(layer) = self.layers.remove(&key) else { return false };
        if let Some(earlier) = self.aside.insert(key, layer) {
            self.last_seen[earlier as usize] = 0;
        }
        (self.owner[layer as usize], self.last_seen[layer as usize]) = (None, self.clock);
        true
    }

    fn see_aside(&mut self, key: i64) -> Option<u32> {
        let layer = *self.aside.get(&key)?;
        self.last_seen[layer as usize] = self.clock;
        Some(layer)
    }
}

/// What is drawn on and around a thumbnail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mark {
    pub current: bool,
    /// One of several chosen photos.
    pub selected: bool,
    pub edited: bool,
    pub stars: u8,
    /// 1 for picked and -1 for rejected.
    pub flag: i8,
    /// 0 for none, then red, yellow, green, blue and purple.
    pub label: u8,
    pub copy: bool,
    pub missing: bool,
    /// Dimmed, as something to pass over.
    pub faded: bool,
    /// Out of focus.
    pub soft: bool,
    pub closed_eyes: bool,
    /// Under the pointer, so it shows what can be clicked.
    pub hovered: bool,
    /// Whether it is ticked, if there is anything to tick.
    pub tick: Option<bool>,
    /// In the library already, as something to import.
    pub known: bool,
    /// Counting from 1, and how many there are in all. 0 if not in a stack.
    pub stack: (u16, u16),
}

/// How large the marks under a picture are, for clicking them. 1 is their full size.
/// The same for all in a row, unless one is very narrow.
pub fn mark_unit(width: f32, height: f32, scale: f32) -> f32 {
    scale * (height / (147.0 * scale)).min(width / (98.0 * scale)).clamp(0.55, 1.0)
}

impl Mark {
    fn bits(self) -> u32 {
        let flag = match self.flag {
            0 => 0,
            1.. => 1,
            _ => 2,
        };
        u32::from(self.current)
            | u32::from(self.edited) << 1
            | u32::from(self.selected) << 2
            | u32::from(self.stars.min(5)) << 3
            | flag << 6
            | u32::from(self.label.min(5)) << 8
            | u32::from(self.copy) << 11
            | u32::from(self.missing) << 12
            | u32::from(self.faded) << 13
            | u32::from(self.soft) << 14
            | u32::from(self.closed_eyes) << 15
            | u32::from(self.hovered) << 16
            | u32::from(self.tick.is_some()) << 17
            | u32::from(self.tick == Some(true)) << 18
            | u32::from(self.known) << 19
    }
}

/// One thumbnail to draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    /// Which picture.
    pub key: i64,
    /// The space for the picture, in pixels of the target.
    pub rect: [f32; 4],
    /// Room around the picture for a ring, and below that for stars and flags.
    /// None of it may reach into the room of another.
    pub frame: f32,
    pub footer: f32,
    pub mark: Mark,
}

/// What a layer of the atlas holds.
#[derive(Clone, Copy)]
struct Held {
    /// The settings the picture was made with. `None` if it is only standing in.
    look: Option<u64>,
    aspect: f32,
}

/// Draws any number of thumbnails from a fixed amount of GPU memory. The least
/// recently seen thumbnails are replaced as new ones scroll into view.
pub struct ThumbnailGrid {
    gpu: Gpu,
    display: DisplaySpace,
    pipeline: wgpu::RenderPipeline,
    params: wgpu::Buffer,
    cells: wgpu::Buffer,
    atlas: wgpu::Texture,
    group: wgpu::BindGroup,
    slots: Slots,
    held: Vec<Held>,
    /// Those that take the place of another, and since when.
    fading: HashMap<i64, Instant>,
    /// Whether they do so little by little. It takes a few layers more.
    pub fades: bool,
    side: u32,
    /// Physical pixels per interface unit.
    pub scale: f32,
    /// Brightness of the grey behind.
    pub surround: f32,
}

const MAX_CELLS: usize = 4096;

impl ThumbnailGrid {
    /// Pictures are stored as squares with sides of `side` pixels.
    pub fn new(gpu: &Gpu, display: DisplaySpace, side: u32, capacity: u32) -> Self {
        let capacity = capacity.min(gpu.device.limits().max_texture_array_layers).min(1024);
        let atlas = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("thumbnails"),
            size: wgpu::Extent3d { width: side, height: side, depth_or_array_layers: capacity },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let shader = gpu.shader("grid", include_str!("shaders/grid.wgsl"));
        let attributes = wgpu::vertex_attr_array![
            0 => Float32x4, 1 => Float32x4, 2 => Uint32, 3 => Uint32, 4 => Uint32, 5 => Float32x2,
            6 => Uint32, 7 => Float32
        ];
        let pipeline = gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grid"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Cell>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attributes,
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: crate::PHOTO_FORMAT,
                    // Tiles never overlap, and transparent colours stay as they are.
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let params = gpu.uniform(&Params::zeroed());
        let group = gpu.bind(
            &pipeline.get_bind_group_layout(0),
            &[
                (0, params.as_entire_binding()),
                (
                    1,
                    Res::TextureView(&atlas.create_view(&wgpu::TextureViewDescriptor {
                        dimension: Some(wgpu::TextureViewDimension::D2Array),
                        ..Default::default()
                    })),
                ),
                (2, Res::Sampler(&gpu.sampler())),
            ],
        );
        Self {
            pipeline,
            params,
            cells: gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("cells"),
                size: (MAX_CELLS * size_of::<Cell>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            atlas,
            group,
            slots: Slots::new(capacity as usize),
            held: vec![Held { look: None, aspect: 1.5 }; capacity as usize],
            fading: HashMap::new(),
            fades: false,
            side,
            scale: 1.0,
            surround: 0.115,
            display,
            gpu: gpu.clone(),
        }
    }

    /// The same with room for more, and with every picture that is in this one.
    pub fn larger(&self, capacity: u32) -> Self {
        let mut larger = Self::new(&self.gpu, self.display, self.side, capacity);
        let kept = self.capacity().min(larger.capacity());
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(
            self.atlas.as_image_copy(),
            larger.atlas.as_image_copy(),
            wgpu::Extent3d { width: self.side, height: self.side, depth_or_array_layers: kept },
        );
        self.gpu.queue.submit([encoder.finish()]);
        larger.slots.take_over(&self.slots, kept as usize);
        larger.held[..kept as usize].copy_from_slice(&self.held[..kept as usize]);
        (larger.scale, larger.surround) = (self.scale, self.surround);
        larger
    }

    /// Whether it has to be drawn again soon, as a picture is turning into another.
    pub fn is_fading(&self) -> bool {
        !self.fading.is_empty()
    }

    /// How many of these there is nothing to show for yet.
    pub fn missing(&self, tiles: &[Tile]) -> usize {
        let tiles = tiles.iter().take(MAX_CELLS);
        tiles.filter(|t| !self.holds(t.key)).count()
    }

    /// Whether there is any picture of it, even if it only stands in.
    pub fn holds(&self, key: i64) -> bool {
        self.slots.layers.contains_key(&key)
    }

    /// How many thumbnails fit.
    pub fn capacity(&self) -> u32 {
        self.held.len() as u32
    }

    pub fn side(&self) -> u32 {
        self.side
    }

    /// Whether there is a picture made with these settings.
    pub fn has(&self, key: i64, look: u64) -> bool {
        let layer = self.slots.layers.get(&key);
        layer.is_some_and(|l| self.held[*l as usize].look == Some(look))
    }

    /// The picture has changed. The old one stands in until there is another.
    pub fn forget(&mut self, key: i64) {
        if let Some(layer) = self.slots.layers.get(&key) {
            self.held[*layer as usize].look = None;
        }
    }

    pub fn forget_all(&mut self) {
        self.held.iter_mut().for_each(|h| h.look = None);
    }

    /// Stores a square RGBA thumbnail, replacing the one that has gone unseen
    /// the longest. The photo fills the square; `aspect` is its true width over
    /// height. Without a `look` it only stands in until the right one is ready.
    pub fn insert(&mut self, key: i64, look: Option<u64>, rgba: &[u8], aspect: f32) {
        if rgba.len() != (self.side * self.side * 4) as usize {
            return;
        }
        let known = self.slots.see(key);
        if known.is_some_and(|l| look.is_none() && self.held[l as usize].look.is_some()) {
            return;
        }
        // Another shape would have to be stretched meanwhile.
        let alike = |l: u32| (self.held[l as usize].aspect / aspect - 1.0).abs() < 0.02;
        let known = known.filter(|l| {
            let aside = self.fades && look.is_some() && alike(*l) && self.slots.set_aside(key);
            if aside {
                self.fading.insert(key, Instant::now());
            }
            !aside
        });
        let Some(layer) = known.or_else(|| self.slots.claim(key)) else { return };
        self.held[layer as usize] = Held { look, aspect };
        self.gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.atlas,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 0, z: layer },
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.side * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d { width: self.side, height: self.side, depth_or_array_layers: 1 },
        );
    }

    /// Draws thumbnails on an empty target. Returns how many had no picture yet.
    pub fn render(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        tiles: &[Tile],
        target: &wgpu::Texture,
    ) -> usize {
        self.draw(encoder, tiles, target, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT))
    }

    /// The same on top of what is there already.
    pub fn render_over(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        tiles: &[Tile],
        target: &wgpu::Texture,
    ) {
        self.draw(encoder, tiles, target, wgpu::LoadOp::Load);
    }

    fn draw(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        tiles: &[Tile],
        target: &wgpu::Texture,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> usize {
        self.slots.clock += 1;
        let mut blank = 0;
        let cells: Vec<Cell> = tiles
            .iter()
            .take(MAX_CELLS)
            .map(|tile| {
                let layer = self.slots.see(tile.key);
                blank += usize::from(layer.is_none());
                let aspect = layer.map(|l| self.held[l as usize].aspect);
                let (place, count) = tile.mark.stack;
                let since = self.fading.get(&tile.key).map(Instant::elapsed);
                let since = since.filter(|s| *s < FADE);
                let before = since.and_then(|_| self.slots.see_aside(tile.key));
                let share = since.map_or(1.0, |s| s.as_secs_f32() / FADE.as_secs_f32());
                Cell {
                    place: tile.rect,
                    photo: aspect.map_or(tile.rect, |a| fitted(tile.rect, a)),
                    layer: layer.unwrap_or(NOT_LOADED),
                    state: tile.mark.bits(),
                    stack: u32::from(place) | u32::from(count) << 16,
                    around: [tile.frame, tile.footer],
                    before: before.unwrap_or(0),
                    share: if before.is_some() { share } else { 1.0 },
                }
            })
            .collect();
        // Also those that are no longer on show.
        self.fading.retain(|_, since| since.elapsed() < FADE);
        let params = Params {
            srgb_to_display: to_gpu(&self.display.srgb_to_display()),
            size: [target.width() as f32, target.height() as f32],
            scale: self.scale,
            surround: self.surround,
        };
        self.gpu.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        self.gpu.queue.write_buffer(&self.cells, 0, bytemuck::cast_slice(&cells));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("grid"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.create_view(&Default::default()),
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.set_vertex_buffer(0, self.cells.slice(..));
        pass.draw(0..4, 0..cells.len() as u32);
        blank
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_screen_loads_before_the_first_frame() {
        let mut slots = Slots::new(100);
        let layers: std::collections::HashSet<_> =
            (0..80).map(|i| slots.claim(i).unwrap()).collect();
        assert_eq!(layers.len(), 80);
        assert!((0..80).all(|i| slots.see(i).is_some()));
    }

    #[test]
    fn the_stalest_thumbnail_is_replaced() {
        let mut slots = Slots::new(3);
        for i in 0..3 {
            slots.claim(i);
        }
        slots.clock += 1;
        slots.see(0);
        slots.see(2);
        slots.claim(9);
        assert!(slots.see(1).is_none());
        assert!(slots.see(0).is_some() && slots.see(2).is_some() && slots.see(9).is_some());
    }

    #[test]
    fn the_picture_before_stays_while_the_next_one_takes_its_place() {
        let mut slots = Slots::new(3);
        (0..2).for_each(|i| _ = slots.claim(i));
        let old = slots.see(0);
        assert!(slots.set_aside(0));
        let new = slots.claim(0);
        assert!(new.is_some() && new != old && slots.see_aside(0) == old);
        assert!(!slots.set_aside(1), "every layer is in use");
        assert!(slots.see(1).is_some());
        slots.clock += 1;
        slots.see(0);
        slots.see(1);
        assert!(slots.set_aside(0), "the old picture is no longer on show");
        assert_eq!((slots.see_aside(0), slots.claim(0)), (new, old));
        assert!(slots.see(1).is_some());
        // Another photo needs room at the same moment: the old picture goes, not one that
        // is on show.
        slots.claim(2);
        assert!((0..3).all(|i| slots.see(i).is_some()));
        assert!(slots.see_aside(0).is_none());
    }

    #[test]
    fn a_larger_store_has_what_was_in_the_smaller_one() {
        let mut small = Slots::new(3);
        (0..4).for_each(|i| _ = small.claim(i));
        small.clock += 1;
        small.see(2);
        let mut large = Slots::new(5);
        large.take_over(&small, 3);
        assert_eq!(large.layers, small.layers);
        assert!(large.claim(8).unwrap() > 2 && large.claim(9).unwrap() > 2, "empty ones first");
        large.clock += 1;
        large.see(8);
        large.see(9);
        large.claim(10);
        assert!(large.see(2).is_some(), "it was seen last");
    }

    #[test]
    fn photos_keep_their_shape_in_a_space_that_was_not_made_for_them() {
        let place = [20.0, 30.0, 300.0, 200.0];
        let [x, y, w, h] = fitted(place, 2.0 / 3.0);
        assert!((w / h - 2.0 / 3.0).abs() < 1e-3);
        assert!(x > 20.0 && x + w < 320.0);
        assert!((y, h) == (30.0, 200.0));
        assert_eq!(fitted(place, 1.505), place, "a pixel more or less is not a gap");
    }
}
