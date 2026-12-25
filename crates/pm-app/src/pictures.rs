//! Draws the photo area: one photo, two side by side, or many small ones to
//! choose from.

use std::collections::HashMap;

use half::f16;
use pm_catalog::PhotoId;
use pm_edit::{Canvas, Placement, Settings};
use pm_engine::{Develop, DisplaySpace, Gpu, Photo, Scene, Show, View};

use crate::model::{Choice, Model};

/// Small pictures are drawn a few at a time, so scrolling stays smooth.
const TILES_PER_FRAME: usize = 3;

pub struct Pictures {
    gpu: Gpu,
    space: DisplaySpace,
    /// The photo being edited, and the one it is compared with.
    views: [View; 2],
    panes: Option<[wgpu::Texture; 2]>,
    tile_view: View,
    tiles: HashMap<String, wgpu::Texture>,
    /// What the tiles were drawn from.
    tiles_of: Option<(Option<PhotoId>, Settings, (u32, u32))>,
}

/// A name to show under a tile, in output pixels.
pub struct Label {
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
}

fn size_of(texture: &wgpu::Texture) -> (u32, u32) {
    (texture.width(), texture.height())
}

impl Pictures {
    pub fn new(gpu: &Gpu, space: DisplaySpace) -> Self {
        Self {
            gpu: gpu.clone(),
            space,
            views: Default::default(),
            panes: None,
            tile_view: View::default(),
            tiles: HashMap::new(),
            tiles_of: None,
        }
    }

    /// Frees everything, for as long as no photo is being shown.
    pub fn forget(&mut self) {
        self.views = Default::default();
        self.panes = None;
        self.forget_tiles();
    }

    pub fn forget_tiles(&mut self) {
        self.tile_view = View::default();
        self.tiles.clear();
        self.tiles_of = None;
    }

    pub fn bytes(&self) -> u64 {
        let texture = |t: &wgpu::Texture| u64::from(t.width()) * u64::from(t.height()) * 8;
        let views = self.views.iter().chain([&self.tile_view]).map(View::bytes);
        let others = self.panes.iter().flatten().chain(self.tiles.values()).map(texture);
        views.sum::<u64>() + others.sum::<u64>()
    }

    /// Whether drawing everything once more would change nothing: not after
    /// only a part of a picture was drawn, or after it was moved.
    pub fn is_settled(&self) -> bool {
        self.views.iter().all(View::is_settled)
    }

    /// The photo on its own. If `target` still holds what this drew last, `kept`
    /// says so, and then only what has changed since is drawn.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        develop: &Develop,
        model: &Model,
        photo: &Photo,
        placement: Placement,
        target: &wgpu::Texture,
        kept: bool,
    ) {
        self.panes = None;
        self.views[1] = View::default();
        let show = model.show_as();
        let settings = &model.shown();
        let headroom = model.headroom;
        let scene = Scene { photo, settings, placement, space: self.space, show, headroom };
        if kept {
            develop.render_changes(encoder, &mut self.views[0], &scene, target);
        } else {
            develop.render(encoder, &mut self.views[0], &scene, target);
        }
    }

    /// The photo on the right, and what it is compared with on the left. Returns
    /// the right-hand picture, for measuring. Only what has changed is drawn,
    /// unless `whole` asks for everything.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_pair(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        develop: &Develop,
        model: &Model,
        photo: &Photo,
        placement: Placement,
        other: Option<(&Photo, Settings)>,
        target: &wgpu::Texture,
        whole: bool,
    ) -> &wgpu::Texture {
        let pane = model.pane().map(|v| v.max(1.0) as u32);
        let size = (pane[0], pane[1]);
        if self.panes.as_ref().is_none_or(|p| size_of(&p[0]) != size) {
            self.panes = None;
        }
        // New ones hold nothing that could be kept.
        let whole = whole || self.panes.is_none();
        let gpu = &self.gpu;
        let [right, left] =
            self.panes.get_or_insert_with(|| [gpu.photo_target(size), gpu.photo_target(size)]);
        let (right, left) = (&*right, &*left);
        let [ours, theirs] = &mut self.views;
        let mut draw = |view: &mut View, scene: &Scene<'_>, pane: &wgpu::Texture| {
            if whole {
                develop.render(encoder, view, scene, pane);
            } else {
                develop.render_changes(encoder, view, scene, pane);
            }
        };
        let settings = &model.shown();
        let headroom = model.headroom;
        let show = model.show_as();
        let scene = Scene { photo, settings, placement, space: self.space, show, headroom };
        draw(ours, &scene, right);
        let other = other.map(|(photo, settings)| {
            let placement = model.place(photo.canvas(&settings));
            let show = Show::Picture;
            let settings = &settings;
            let scene = Scene { photo, settings, placement, space: self.space, show, headroom };
            draw(theirs, &scene, left);
        });
        clear(encoder, target);
        copy(encoder, right, target, [target.width() as i32 - size.0 as i32, 0]);
        if other.is_some() {
            copy(encoder, left, target, [0, 0]);
        }
        right
    }

    /// The photo with each of the choices. Returns the names to show, and
    /// whether some pictures are still missing.
    pub fn draw_tiles(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        develop: &Develop,
        model: &Model,
        photo: Option<&Photo>,
        target: &wgpu::Texture,
    ) -> (Vec<Label>, bool) {
        let choices = model.choices();
        let layout = model.browse_layout();
        let scroll = model.browse.map_or(0.0, |b| b.scroll);
        let height = target.height() as f32;
        let size = (layout.cell.0.max(1.0) as u32, layout.cell.1.max(1.0) as u32);
        let of = Some((model.current(), model.settings(), size));
        if self.tiles_of != of {
            self.tiles.clear();
            self.tiles_of = of;
        }
        clear(encoder, target);

        // Whatever has been scrolled far away is drawn again if it returns.
        let visible = layout.visible(choices.len(), scroll, height);
        let count = visible.len();
        let near = visible.start.saturating_sub(count)..visible.end + count;
        let near: Vec<&Choice> = choices.iter().take(near.end).skip(near.start).collect();
        self.tiles.retain(|id, _| near.iter().any(|c| c.id == *id));

        let mut labels = Vec::new();
        let mut left = TILES_PER_FRAME;
        let mut missing = false;
        for i in visible {
            let choice = &choices[i];
            let [x, y, w, h] = layout.rect(i);
            let y = y - scroll;
            labels.push(Label { name: choice.name.clone(), x, y: y + h + 4.0, width: w });
            if !self.tiles.contains_key(&choice.id) {
                let Some(photo) = photo.filter(|_| left > 0) else {
                    missing |= photo.is_some();
                    continue;
                };
                left -= 1;
                let settings = &model.with_choice(choice);
                let canvas: Canvas = photo.canvas(settings);
                let area = [size.0 as f32, size.1 as f32];
                let placement = Placement::fitted(canvas, area, 0.0);
                let show = Show::Picture;
                let scene =
                    Scene { photo, settings, placement, space: self.space, show, headroom: 0.0 };
                let tile = self.gpu.photo_target(size);
                develop.render(encoder, &mut self.tile_view, &scene, &tile);
                self.tiles.insert(choice.id.clone(), tile);
            }
            copy(encoder, &self.tiles[&choice.id], target, [x as i32, y.round() as i32]);
        }
        (labels, missing)
    }
}

/// Copies a whole picture to a place in another, leaving out what does not fit.
fn copy(
    encoder: &mut wgpu::CommandEncoder,
    from: &wgpu::Texture,
    to: &wgpu::Texture,
    [x, y]: [i32; 2],
) {
    let span = |at: i32, from: u32, to: u32| {
        let skip = (-at).max(0) as u32;
        let start = at.max(0) as u32;
        let length = from.saturating_sub(skip).min(to.saturating_sub(start));
        (skip, start, length)
    };
    let (skip_x, to_x, width) = span(x, from.width(), to.width());
    let (skip_y, to_y, height) = span(y, from.height(), to.height());
    if width == 0 || height == 0 {
        return;
    }
    let place = |texture, x, y| wgpu::TexelCopyTextureInfo {
        texture,
        mip_level: 0,
        origin: wgpu::Origin3d { x, y, z: 0 },
        aspect: wgpu::TextureAspect::All,
    };
    encoder.copy_texture_to_texture(
        place(from, skip_x, skip_y),
        place(to, to_x, to_y),
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
}

/// Leaves only the surroundings.
pub fn clear(encoder: &mut wgpu::CommandEncoder, target: &wgpu::Texture) {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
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
}

/// A colour-space check: each row is sRGB's purest colour on the left and the
/// display's purest on the right. On a P3 screen the halves must differ.
pub fn draw_chart(gpu: &Gpu, target: &wgpu::Texture, display: DisplaySpace) {
    let (width, height) = (target.width() as usize, target.height() as usize);
    let encode =
        |x: f64| if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
    let pixel = |c: [f64; 3]| [c[0], c[1], c[2], 1.0].map(f16::from_f64);
    let mut data = Vec::with_capacity(width * height);
    for y in 0..height {
        let mut pure = [0.0; 3];
        pure[(y * 3 / height).min(2)] = 1.0;
        let srgb = match display {
            DisplaySpace::Srgb => pure,
            DisplaySpace::DisplayP3 => {
                pm_engine::color::apply(&pm_engine::color::srgb_to_p3(), pure)
                    .map(|v| encode(v.max(0.0)))
            }
        };
        let (left, right) = (pixel(srgb), pixel(pure));
        data.extend((0..width).map(|x| if x < width / 2 { left } else { right }));
    }
    gpu.queue.write_texture(
        target.as_image_copy(),
        bytemuck::cast_slice(&data),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width as u32 * 8),
            rows_per_image: None,
        },
        target.size(),
    );
}
