use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use wgpu::BindingResource as Res;

use crate::color::to_gpu;
use crate::{DisplaySpace, Gpu};

const NOT_LOADED: u32 = u32::MAX;

/// Where cells sit. Positions are in physical pixels.
#[derive(Clone, Copy, Debug)]
pub struct GridLayout {
    pub columns: usize,
    pub cell: (f32, f32),
    pub gap: f32,
    /// Room under each cell for a name, or for stars and flags.
    pub caption: f32,
}

impl GridLayout {
    pub fn new(view_width: f32, target_cell: f32, gap: f32) -> Self {
        let columns = (((view_width - gap) / (target_cell + gap)) as usize).max(1);
        let width = (view_width - gap * (columns + 1) as f32) / columns as f32;
        Self { columns, cell: (width, (width * 2.0 / 3.0).round()), gap, caption: 0.0 }
    }

    fn row_height(&self) -> f32 {
        self.cell.1 + self.caption + self.gap
    }

    pub fn content_height(&self, count: usize) -> f32 {
        count.div_ceil(self.columns) as f32 * self.row_height() + self.gap
    }

    pub fn visible(&self, count: usize, scroll: f32, view_height: f32) -> std::ops::Range<usize> {
        let first = (scroll.max(0.0) / self.row_height()) as usize;
        let last = ((scroll + view_height).max(0.0) / self.row_height()) as usize + 1;
        (first * self.columns).min(count)..(last * self.columns).min(count)
    }

    /// The top and bottom of a photo's row, including the gaps around it.
    pub fn row_span(&self, index: usize) -> (f32, f32) {
        let top = (index / self.columns) as f32 * self.row_height();
        (top, top + self.row_height() + self.gap)
    }

    pub fn hit(&self, count: usize, x: f32, y: f32) -> Option<usize> {
        let column = ((x - self.gap / 2.0) / (self.cell.0 + self.gap)) as usize;
        let row = (y.max(0.0) / self.row_height()) as usize;
        let index = row * self.columns + column.min(self.columns - 1);
        (index < count).then_some(index)
    }

    /// Left, top, width and height, before scrolling.
    pub fn rect(&self, index: usize) -> [f32; 4] {
        let (row, column) = (index / self.columns, index % self.columns);
        [
            self.gap + column as f32 * (self.cell.0 + self.gap),
            self.gap + row as f32 * self.row_height(),
            self.cell.0,
            self.cell.1,
        ]
    }
}

/// Where a photo of the given shape sits, centred in a space.
fn fitted([x, y, w, h]: [f32; 4], aspect: f32) -> [f32; 4] {
    let (width, height) = (w.min(h * aspect), h.min(w / aspect));
    [x + ((w - width) / 2.0).round(), y + ((h - height) / 2.0).round(), width, height]
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Cell {
    card: [f32; 4],
    photo: [f32; 4],
    layer: u32,
    state: u32,
    /// The place in a stack, and how many there are.
    stack: u32,
    footer: f32,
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
    owner: Vec<Option<i64>>,
    last_seen: Vec<u64>,
    clock: u64,
}

impl Slots {
    fn new(capacity: usize) -> Self {
        // The clock starts at 1 so that untouched layers always look oldest.
        Self {
            layers: HashMap::new(),
            owner: vec![None; capacity],
            last_seen: vec![0; capacity],
            clock: 1,
        }
    }

    fn see(&mut self, key: i64) -> Option<u32> {
        let layer = *self.layers.get(&key)?;
        self.last_seen[layer as usize] = self.clock;
        Some(layer)
    }

    fn claim(&mut self, key: i64) -> Option<u32> {
        let layer = (0..self.owner.len()).min_by_key(|l| self.last_seen[*l])?;
        if let Some(old) = self.owner[layer].replace(key) {
            self.layers.remove(&old);
        }
        self.layers.insert(key, layer as u32);
        self.last_seen[layer] = self.clock;
        Some(layer as u32)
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
    /// Counting from 1, and how many there are in all. 0 if not in a stack.
    pub stack: (u16, u16),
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
    }
}

/// One thumbnail to draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    /// Which picture.
    pub key: i64,
    /// The space for the picture, in pixels of the target.
    pub rect: [f32; 4],
    /// Space around the picture for a frame, and below it for stars and flags.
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
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let shader = gpu.shader("grid", include_str!("shaders/grid.wgsl"));
        let attributes = wgpu::vertex_attr_array![
            0 => Float32x4, 1 => Float32x4, 2 => Uint32, 3 => Uint32, 4 => Uint32, 5 => Float32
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
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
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
            side,
            scale: 1.0,
            surround: 0.115,
            display,
            gpu: gpu.clone(),
        }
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
        self.slots.clock += 1;
        let mut blank = 0;
        let cells: Vec<Cell> = tiles
            .iter()
            .take(MAX_CELLS)
            .map(|tile| {
                let layer = self.slots.see(tile.key);
                blank += usize::from(layer.is_none());
                let aspect = layer.map(|l| self.held[l as usize].aspect);
                let ([x, y, w, h], frame) = (tile.rect, tile.frame);
                let (place, count) = tile.mark.stack;
                Cell {
                    card: [x - frame, y - frame, w + 2.0 * frame, h + 2.0 * frame + tile.footer],
                    photo: aspect.map_or(tile.rect, |a| fitted(tile.rect, a)),
                    layer: layer.unwrap_or(NOT_LOADED),
                    state: tile.mark.bits(),
                    stack: u32::from(place) | u32::from(count) << 16,
                    footer: tile.footer,
                }
            })
            .collect();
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
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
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
    fn only_visible_cells_are_drawn() {
        let layout = GridLayout::new(1700.0, 220.0, 12.0);
        let range = layout.visible(50_000, 100_000.0, 1300.0);
        assert!(range.len() < 80, "{range:?}");
        let end = layout.content_height(50_000) - 1300.0;
        assert_eq!(layout.visible(50_000, end, 1300.0).end, 50_000);
    }

    #[test]
    fn portrait_photos_keep_their_shape_inside_the_cell() {
        let layout = GridLayout::new(1700.0, 220.0, 12.0);
        let cell = layout.rect(7);
        let [x, y, w, h] = fitted(cell, 2.0 / 3.0);
        assert!((w / h - 2.0 / 3.0).abs() < 1e-3);
        assert!(x > cell[0] && x + w < cell[0] + cell[2]);
        assert!((y, h) == (cell[1], cell[3]));
    }

    #[test]
    fn clicking_a_cell_finds_that_cell() {
        let layout = GridLayout::new(1700.0, 220.0, 12.0);
        for index in [0, 5, 6, 777] {
            let [x, y, w, h] = layout.rect(index);
            assert_eq!(layout.hit(1000, x + w / 2.0, y + h / 2.0), Some(index));
        }
    }
}
