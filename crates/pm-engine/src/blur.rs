//! Lens blur: a small blurred version of the whole photo, which is mixed in where
//! things are out of focus. See `blur.wgsl`.
//!
//! It does not depend on which part of the photo is on screen, so it is only made
//! again when something about the photo itself changes.

use bytemuck::{Pod, Zeroable, bytes_of};
use pm_edit::{Find, Settings};
use wgpu::BindingResource as Res;

use crate::repair::{Repairs, half_of};
use crate::view::{GeometryParams, changed, layer};
use crate::{Develop, Gpu, Photo};

/// The largest radius at full strength, as a share of the photo's diagonal.
const MOST: f32 = 0.022;
/// How far in front and behind the focus everything is sharp if the range is 100.
const RANGE: f32 = 0.5;
/// Pixels of a tile. The same in `blur.wgsl`.
const TILE: u32 = 16;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    half: [f32; 2],
    layer: u32,
    focus: f32,
    range: f32,
    most: f32,
    glow: f32,
    pad: f32,
    to_place_x: [f32; 4],
    to_place_y: [f32; 4],
}

pub(crate) struct Stages {
    measure: wgpu::ComputePipeline,
    tiles: wgpu::ComputePipeline,
    spread: wgpu::ComputePipeline,
    gather: wgpu::ComputePipeline,
    smooth: wgpu::ComputePipeline,
}

impl Stages {
    pub fn new(gpu: &Gpu) -> Self {
        let blur = gpu.shader("blur", include_str!("shaders/blur.wgsl"));
        Self {
            measure: gpu.compute(&blur, "measure"),
            tiles: gpu.compute(&blur, "tiles"),
            spread: gpu.compute(&blur, "spread"),
            gather: gpu.compute(&blur, "gather"),
            smooth: gpu.compute(&blur, "smooth_out"),
        }
    }
}

/// The blurred version, and what it was made from.
#[derive(Default)]
pub(crate) struct Blur {
    /// The small photo without any blur, as that rarely changes.
    sharp: Option<[wgpu::TextureView; 2]>,
    sharp_from: Vec<u8>,
    /// Colours with how much they show, then the surroundings.
    pub made: Option<[wgpu::TextureView; 2]>,
    made_from: Vec<u8>,
    pub version: u64,
}

fn size_of(photo: &Photo) -> (u32, u32) {
    let half = photo.half.texture();
    ((half.width() / 2).max(1), (half.height() / 2).max(1))
}

impl Blur {
    pub fn bytes(&self) -> u64 {
        let all = self.sharp.iter().chain(&self.made).flatten();
        all.map(|v| u64::from(v.texture().width()) * u64::from(v.texture().height()) * 8).sum()
    }

    /// Brings it up to date. Without any blur, or as long as nobody knows how far
    /// away things are, there is none.
    pub fn update(
        &mut self,
        develop: &Develop,
        encoder: &mut wgpu::CommandEncoder,
        photo: &Photo,
        settings: &Settings,
        repairs: (&Repairs, u64),
        params: &GeometryParams,
    ) {
        let maps = photo.maps.as_ref();
        let depth = maps.and_then(|m| Some((m, m.place(&Find::Depth)?)));
        let Some((maps, place)) = depth.filter(|_| settings.blur_amount > 0.0) else {
            if self.made.is_some() {
                *self = Self { version: self.version + 1, ..Self::default() };
            }
            return;
        };
        let (gpu, stages) = (&develop.gpu, &develop.stages.lens_blur);
        let size = size_of(photo);
        let (across, places) = params.whole(size);
        let (repairs, version) = repairs;
        let from = [&photo.id.to_le_bytes(), &version.to_le_bytes(), bytes_of(&across)];
        let mut again = changed(&mut self.sharp_from, &from);
        if again || self.sharp.is_none() {
            let sharp = [layer(gpu, size), layer(gpu, size)];
            develop.draw_whole(encoder, photo, settings, repairs, &across, [&sharp[0], &sharp[1]]);
            self.sharp = Some(sharp);
            again = true;
        }

        let likely = maps.all[place as usize].1.focus;
        let focus = if settings.blur_focus > 0.0 { settings.blur_focus / 100.0 } else { likely };
        let diagonal = (size.0 as f32).hypot(size.1 as f32);
        let params = Params {
            half: half_of(photo),
            layer: place,
            focus,
            range: settings.blur_range / 100.0 * RANGE,
            most: settings.blur_amount / 100.0 * MOST * diagonal,
            glow: settings.blur_highlights / 100.0 * 8.0,
            pad: 0.0,
            to_place_x: places[0],
            to_place_y: places[1],
        };
        let from = [&maps.id.to_le_bytes()[..], bytes_of(&params)];
        again |= changed(&mut self.made_from, &from);
        if !again && self.made.is_some() {
            return;
        }
        let Some([colours, around]) = &self.sharp else { return };
        let small = (size.0.div_ceil(TILE), size.1.div_ceil(TILE));
        let [measured, tiles, spread] = [size, small, small].map(|size| layer(gpu, size));
        let [gathered, beside] = [size; 2].map(|size| layer(gpu, size));
        let made = self.made.take().filter(|m| {
            let texture = m[0].texture();
            (texture.width(), texture.height()) == size
        });
        let made = made.unwrap_or_else(|| [layer(gpu, size), layer(gpu, size)]);
        let params = gpu.uniform(&params);
        let params = || (0, params.as_entire_binding());
        let texture = Res::TextureView;
        let smoothly = || (4, Res::Sampler(&develop.sampler));
        let measure = [
            params(),
            (1, texture(colours)),
            (3, texture(&maps.texture)),
            smoothly(),
            (5, texture(&measured)),
        ];
        develop.pass(encoder, &stages.measure, &measure, size);
        let entries = [(1, texture(&measured)), (5, texture(&tiles))];
        develop.pass(encoder, &stages.tiles, &entries, small);
        let entries = [params(), (5, texture(&spread)), (7, texture(&tiles))];
        develop.pass(encoder, &stages.spread, &entries, small);
        let entries = [
            (1, texture(&measured)),
            (2, texture(around)),
            smoothly(),
            (5, texture(&gathered)),
            (6, texture(&beside)),
            (7, texture(&spread)),
        ];
        develop.pass(encoder, &stages.gather, &entries, size);
        let entries = [
            (1, texture(&gathered)),
            (2, texture(&beside)),
            smoothly(),
            (5, texture(&made[0])),
            (6, texture(&made[1])),
        ];
        develop.pass(encoder, &stages.smooth, &entries, size);
        self.made = Some(made);
        self.version += 1;
    }
}
