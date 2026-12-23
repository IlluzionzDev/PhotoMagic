use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use wgpu::BindingResource as Res;

use crate::color::to_gpu;
use crate::{DisplaySpace, Gpu};

/// Thumbnails are stored in square atlas layers of this size.
pub const THUMB: u32 = 384;
const NOT_LOADED: u32 = u32::MAX;

/// Where cells sit. Positions are in physical pixels.
#[derive(Clone, Copy, Debug)]
pub struct GridLayout {
    pub columns: usize,
    pub cell: (f32, f32),
    pub gap: f32,
    /// Room for a name under each cell.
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

    /// Where a photo of the given aspect ratio sits, centred in its cell.
    fn fitted(&self, index: usize, aspect: f32) -> [f32; 4] {
        let [x, y, w, h] = self.rect(index);
        let (width, height) = (w.min(h * aspect), h.min(w / aspect));
        [x + ((w - width) / 2.0).round(), y + ((h - height) / 2.0).round(), width, height]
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

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Cell {
    rect: [f32; 4],
    layer: u32,
    state: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    srgb_to_display: [[f32; 4]; 3],
    size: [f32; 2],
    scroll: f32,
    corner: f32,
}

/// Decides which atlas layer each thumbnail lives in, reusing the layer that
/// has gone unseen the longest.
struct Slots {
    layers: HashMap<usize, u32>,
    owner: Vec<Option<usize>>,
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

    fn see(&mut self, index: usize) -> Option<u32> {
        let layer = *self.layers.get(&index)?;
        self.last_seen[layer as usize] = self.clock;
        Some(layer)
    }

    fn claim(&mut self, index: usize) -> Option<u32> {
        let layer = (0..self.owner.len()).min_by_key(|l| self.last_seen[*l])?;
        if let Some(old) = self.owner[layer].replace(index) {
            self.layers.remove(&old);
        }
        self.layers.insert(index, layer as u32);
        self.last_seen[layer] = self.clock;
        Some(layer as u32)
    }
}

/// How a cell in the grid stands out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mark {
    pub current: bool,
    /// One of several chosen photos.
    pub selected: bool,
    pub edited: bool,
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
    /// Width over height of the photo in each atlas layer.
    aspects: Vec<f32>,
}

const MAX_CELLS: usize = 4096;

impl ThumbnailGrid {
    pub fn new(gpu: &Gpu, display: DisplaySpace, capacity: u32) -> Self {
        let capacity = capacity.min(gpu.device.limits().max_texture_array_layers).min(1024);
        let atlas = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("thumbnails"),
            size: wgpu::Extent3d { width: THUMB, height: THUMB, depth_or_array_layers: capacity },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let shader = gpu.shader("grid", include_str!("shaders/grid.wgsl"));
        let attributes = wgpu::vertex_attr_array![0 => Float32x4, 1 => Uint32, 2 => Uint32];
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
            aspects: vec![1.5; capacity as usize],
            display,
            gpu: gpu.clone(),
        }
    }

    /// How many thumbnails fit.
    pub fn capacity(&self) -> u32 {
        self.aspects.len() as u32
    }

    pub fn has(&self, index: usize) -> bool {
        self.slots.layers.contains_key(&index)
    }

    /// Stores a `THUMB`-square RGBA thumbnail, replacing the stalest one. The
    /// photo fills the square; `aspect` is its true width over height.
    pub fn insert(&mut self, index: usize, rgba: &[u8], aspect: f32) {
        if self.has(index) || rgba.len() != (THUMB * THUMB * 4) as usize {
            return;
        }
        let Some(layer) = self.slots.claim(index) else {
            return;
        };
        self.aspects[layer as usize] = aspect;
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
                bytes_per_row: Some(THUMB * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d { width: THUMB, height: THUMB, depth_or_array_layers: 1 },
        );
    }

    /// Draws the visible cells. Returns how many were still loading.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        layout: &GridLayout,
        count: usize,
        mark: &dyn Fn(usize) -> Mark,
        scroll: f32,
        target: &wgpu::TextureView,
        size: (u32, u32),
    ) -> usize {
        self.slots.clock += 1;
        let mut blank = 0;
        let cells: Vec<Cell> = layout
            .visible(count, scroll, size.1 as f32)
            .take(MAX_CELLS)
            .map(|index| {
                let layer = self.slots.see(index);
                blank += usize::from(layer.is_none());
                Cell {
                    rect: match layer {
                        Some(layer) => layout.fitted(index, self.aspects[layer as usize]),
                        None => layout.rect(index),
                    },
                    layer: layer.unwrap_or(NOT_LOADED),
                    state: {
                        let Mark { current, selected, edited } = mark(index);
                        u32::from(current) | u32::from(edited) << 1 | u32::from(selected) << 2
                    },
                }
            })
            .collect();
        self.gpu.queue.write_buffer(
            &self.params,
            0,
            bytemuck::bytes_of(&Params {
                srgb_to_display: to_gpu(&self.display.srgb_to_display()),
                size: [size.0 as f32, size.1 as f32],
                scroll,
                corner: 6.0,
            }),
        );
        self.gpu.queue.write_buffer(&self.cells, 0, bytemuck::cast_slice(&cells));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("grid"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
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
        let [x, y, w, h] = layout.fitted(7, 2.0 / 3.0);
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
