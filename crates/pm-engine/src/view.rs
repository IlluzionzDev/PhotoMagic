//! Draws a photo in five stages, each of which is only done again when
//! something it depends on has changed. Moving a slider usually repeats just
//! the last two.
//!
//! 1. Geometry: lens, perspective, crop and zoom, in one resampling step.
//! 2. Covers: how much each mask covers each pixel.
//! 3. Noise: noise reduction and texture.
//! 4. Tone: everything that looks at one pixel at a time.
//! 5. Effects: sharpening, defringing, vignette, grain and the final colours.
//!
//! The last three add up the adjustments of all masks at each pixel as they go.

use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use pm_edit::{LENS_REACH, LENS_STEPS, MOST_POINTS, Placement, Settings, curve_tables};
use wgpu::BindingResource as Res;
use wgpu::TextureUsages as Use;

use crate::blur::{self, Blur};
use crate::brush::BrushMaps;
use crate::color::{self, to_gpu, vec4};
use crate::develop::view;
use crate::found;
use crate::look::GpuLook;
use crate::masks::{Layer, Locals, MaskParams, Plan};
use crate::photo::{scaled, unturned};
use crate::repair::Repairs;
use crate::{Develop, DisplaySpace, Gpu, Photo};

/// What to draw instead of the finished picture, if anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Show {
    #[default]
    Picture,
    /// For choosing a crop: the area outside the photo is left transparent.
    WholePhoto,
    /// White where sharpening applies, black where it is held back.
    SharpeningMask,
    /// The picture, with one of its masks laid over it.
    Mask(usize, Overlay),
    /// Small spots stand out in white on black. From 0 to 100, how faint they
    /// may be.
    Dust(u8),
    /// Hue, vividness and lightness as numbers.
    Probe,
}

/// How to show what a mask covers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overlay {
    #[default]
    Red,
    Green,
    Blue,
    White,
    /// Only the mask, without the photo.
    WhiteOnBlack,
}

impl Overlay {
    pub const ALL: [Self; 5] =
        [Self::Red, Self::Green, Self::Blue, Self::White, Self::WhiteOnBlack];
}

/// Everything that decides what a picture looks like.
#[derive(Clone, Copy)]
pub struct Scene<'a> {
    pub photo: &'a Photo,
    pub settings: &'a Settings,
    pub placement: Placement,
    pub space: DisplaySpace,
    pub show: Show,
    /// How many stops brighter than white the screen or file can go.
    pub headroom: f32,
}

impl Scene<'_> {
    /// As far as the photo makes use of it.
    fn headroom(&self) -> f32 {
        self.headroom.min(self.settings.hdr).max(0.0)
    }
}

/// The unfinished stages of one picture on screen. Letting go of it frees the
/// memory; the next drawing then takes a little longer.
#[derive(Default)]
pub struct View {
    size: (u32, u32),
    layers: Option<Layers>,
    /// What geometry, noise reduction and tone were last made from.
    made_from: [Vec<u8>; 3],
    repairs: Repairs,
    blur: Blur,
    /// The same for each layer of masks.
    covers_from: Vec<Vec<u8>>,
    maps: BrushMaps,
}

struct Layers {
    base: wgpu::TextureView,
    local: wgpu::TextureView,
    toned: wgpu::TextureView,
    /// Four masks to a layer, if there are any.
    covers: Option<wgpu::TextureView>,
    /// Only needed for noise reduction and texture.
    smooth: Option<Smooth>,
    /// Brightness blurred from side to side, for sharpening.
    blurred: Option<wgpu::Buffer>,
}

struct Smooth {
    spare: wgpu::TextureView,
    /// Two layers at half size.
    small: [wgpu::TextureView; 2],
    /// What to do to each pixel, at full size and then at half size.
    changes: wgpu::Buffer,
}

impl View {
    /// GPU memory in use.
    pub fn bytes(&self) -> u64 {
        let Some(layers) = &self.layers else { return 0 };
        let smooth = if layers.smooth.is_some() { 27 } else { 0 };
        let blurred = if layers.blurred.is_some() { 4 } else { 0 };
        let covers = layers.covers.as_ref().map_or(0, |c| c.texture().depth_or_array_layers());
        let area = area(self.size);
        (24 + smooth + blurred + u64::from(covers) * 4) * area
            + self.maps.bytes()
            + self.blur.bytes()
    }
}

impl Layers {
    fn new(gpu: &Gpu, size: (u32, u32)) -> Self {
        let make = || layer(gpu, size);
        Self {
            base: make(),
            local: make(),
            toned: make(),
            covers: None,
            smooth: None,
            blurred: None,
        }
    }
}

fn area((width, height): (u32, u32)) -> u64 {
    u64::from(width) * u64::from(height)
}

fn room(gpu: &Gpu, label: &str, size: u64) -> wgpu::Buffer {
    gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::STORAGE,
        mapped_at_creation: false,
    })
}

fn halved((width, height): (u32, u32)) -> (u32, u32) {
    (width.div_ceil(2), height.div_ceil(2))
}

pub(crate) fn layer(gpu: &Gpu, size: (u32, u32)) -> wgpu::TextureView {
    let usage = Use::TEXTURE_BINDING | Use::STORAGE_BINDING | Use::COPY_SRC;
    view(&gpu.texture("layer", size, 1, wgpu::TextureFormat::Rgba16Float, usage))
}

/// Room for how much a number of masks cover, four to a layer.
fn covers(gpu: &Gpu, (width, height): (u32, u32), layers: u32) -> wgpu::TextureView {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("covers"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: layers },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: Use::TEXTURE_BINDING | Use::STORAGE_BINDING,
        view_formats: &[],
    });
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

pub(crate) struct Stages {
    geometry: wgpu::ComputePipeline,
    repairs: wgpu::ComputePipeline,
    pub lens_blur: blur::Stages,
    pub edges: wgpu::ComputePipeline,
    pub paint: wgpu::ComputePipeline,
    masks: wgpu::ComputePipeline,
    layer: wgpu::ComputePipeline,
    halve: wgpu::ComputePipeline,
    tone: wgpu::ComputePipeline,
    blur: wgpu::ComputePipeline,
    effects: wgpu::ComputePipeline,
    clamped: wgpu::Sampler,
    around: wgpu::Sampler,
    /// Stand in when there are no masks.
    no_covers: wgpu::TextureView,
    pub no_maps: wgpu::Buffer,
    pub nothing_found: wgpu::TextureView,
    no_changes: wgpu::Buffer,
}

impl Stages {
    pub fn new(gpu: &Gpu) -> Self {
        let brush = gpu.shader("brush", include_str!("shaders/brush.wgsl"));
        let masks = gpu.shader("masks", include_str!("shaders/masks.wgsl"));
        macro_rules! joined {
            ($name:literal, $($part:literal),+) => {
                gpu.shader($name, concat!($(include_str!(concat!("shaders/", $part, ".wgsl"))),+))
            };
        }
        let repair: String = (0..4)
            .map(|deeper: u32| {
                let step = include_str!("shaders/earlier.wgsl");
                step.replace("LEVEL", &(deeper + 1).to_string())
                    .replace("DEEPER", &deeper.to_string())
            })
            .chain([include_str!("shaders/repair.wgsl").to_owned()])
            .collect();
        let [geometry, repairs] = [false, true].map(|repairs| {
            let choice = format!("const REPAIRS = {repairs};\n");
            gpu.shader("geometry", &(choice + &repair + include_str!("shaders/geometry.wgsl")))
        });
        let edges = gpu.shader("edges", &(repair + include_str!("shaders/edges.wgsl")));
        let noise = joined!("noise", "local", "changes", "noise");
        let tone = joined!("tone", "local", "changes", "tone");
        let effects = joined!("effects", "local", "effects");
        let sampler = |address_mode_u| {
            gpu.device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            })
        };
        Self {
            geometry: gpu.compute(&geometry, "main"),
            repairs: gpu.compute(&repairs, "main"),
            lens_blur: blur::Stages::new(gpu),
            edges: gpu.compute(&edges, "main"),
            paint: gpu.compute(&brush, "main"),
            masks: gpu.compute(&masks, "main"),
            layer: gpu.compute(&noise, "layer"),
            halve: gpu.compute(&noise, "halve"),
            tone: gpu.compute(&tone, "main"),
            blur: gpu.compute(&effects, "blur"),
            effects: gpu.compute(&effects, "main"),
            clamped: sampler(wgpu::AddressMode::ClampToEdge),
            around: sampler(wgpu::AddressMode::Repeat),
            no_covers: covers(gpu, (1, 1), 1),
            no_maps: gpu.storage(&[0u32; 4]),
            nothing_found: found::layered(&found::room(gpu, (1, 1), 1)),
            no_changes: gpu.uniform(&NoiseParams::zeroed()),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct GeometryParams {
    pub matrix: [[f32; 4]; 3],
    to_uv_x: [f32; 4],
    to_uv_y: [f32; 4],
    luma: [f32; 4],
    pub level: f32,
    pub sharp: u32,
    lens: u32,
    reach: f32,
    /// 1 = something is out of focus.
    blurred: u32,
    pad: [u32; 3],
}

impl GeometryParams {
    /// For drawing the whole photo as it is stored, in some size, without a lens.
    /// Along with it comes how to get from texture coordinates to places.
    pub fn whole(&self, size: (u32, u32)) -> (Self, [[f32; 4]; 2]) {
        let ([a, b, x, _], [c, d, y, _]) = (self.to_uv_x, self.to_uv_y);
        let area = a * d - b * c;
        let back = [
            [d / area, -b / area, (b * y - d * x) / area, 0.0],
            [-c / area, a / area, (c * x - a * y) / area, 0.0],
        ];
        let (w, h) = (size.0 as f32, size.1 as f32);
        let [u, v] = back.map(|row| [row[0] / w, row[1] / h, row[2]]);
        let columns = [0, 1, 2].map(|i| [u[i], v[i], if i == 2 { 1.0 } else { 0.0 }, 0.0]);
        // One step smaller than the copy that already has half the size.
        (Self { matrix: columns, level: 1.0, sharp: 0, lens: 0, blurred: 0, ..*self }, back)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct NoiseParams {
    offset: [f32; 4],
    noise: [f32; 4],
    shrink: [f32; 4],
    gain: [f32; 4],
    spacing: i32,
    first: u32,
    raw: u32,
    halves: u32,
    width: u32,
    start: u32,
    half_width: u32,
    half_start: u32,
    masked: u32,
    pad: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ToneParams {
    camera_to_work: [[f32; 4]; 3],
    work_to_look: [[f32; 4]; 3],
    work_to_lms: [[f32; 4]; 3],
    lms_to_work: [[f32; 4]; 3],
    look_to_lut: [[f32; 4]; 3],
    lut_to_look: [[f32; 4]; 3],
    luma_camera: [f32; 4],
    luma_work: [f32; 4],
    luma_look: [f32; 4],
    balance: [f32; 4],
    haze: [f32; 4],
    light: [f32; 4],
    ends: [f32; 4],
    colour: [f32; 4],
    profile: [f32; 4],
    hue_table: [f32; 4],
    look_table: [f32; 4],
    mixer: [[f32; 4]; 8],
    points: [[[f32; 4]; 2]; MOST_POINTS],
    grades: [[f32; 4]; 4],
    grading: [f32; 4],
    shadow_tint: f32,
    probe: u32,
    headroom: f32,
    pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct EffectsParams {
    look_to_display: [[f32; 4]; 3],
    luma: [f32; 4],
    area: [f32; 4],
    blank: [f32; 4],
    sharpen: [f32; 4],
    purple: [f32; 4],
    green: [f32; 4],
    vignette: [f32; 4],
    grain: [f32; 4],
    overlay: [f32; 4],
    vignette_highlights: f32,
    show: u32,
    width: u32,
    flags: u32,
    sharper: f32,
    limit: f32,
    mask: u32,
    peak: f32,
}

impl NoiseParams {
    fn without_texture(&self) -> Self {
        Self { gain: [0.0, self.gain[1], self.gain[2], 0.0], ..*self }
    }
}

/// Sliders run from -100 to 100; the shaders work from -1 to 1.
fn unit(v: f32) -> f32 {
    v / 100.0
}

/// Remembers what a stage was made from. True if that is new.
pub(crate) fn changed(old: &mut Vec<u8>, parts: &[&[u8]]) -> bool {
    let new = parts.concat();
    let changed = *old != new;
    *old = new;
    changed
}

impl Develop {
    /// Draws all of a photo with its spots repaired, and the surroundings of each
    /// pixel.
    pub(crate) fn draw_whole(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        photo: &Photo,
        settings: &Settings,
        repairs: &Repairs,
        params: &GeometryParams,
        [colours, around]: [&wgpu::TextureView; 2],
    ) {
        let size = (colours.texture().width(), colours.texture().height());
        let params = self.gpu.uniform(params);
        let lens = self.gpu.storage(&vec![[1.0f32; 4]; LENS_STEPS]);
        let entries = [
            (0, params.as_entire_binding()),
            (1, lens.as_entire_binding()),
            (2, Res::TextureView(&photo.half)),
            (3, Res::TextureView(&photo.analysis)),
            (4, Res::TextureView(&photo.haze)),
            (5, Res::Sampler(&self.sampler)),
            (6, Res::TextureView(colours)),
            (7, Res::TextureView(around)),
            (8, Res::TextureView(&photo.spill)),
            (9, repairs.spots(self).as_entire_binding()),
            (10, repairs.lists(self).as_entire_binding()),
            (11, repairs.edges(self).as_entire_binding()),
            (13, Res::TextureView(&photo.half)),
            (14, Res::TextureView(repairs.fills(self, photo))),
            (15, Res::TextureView(&photo.half)),
            (16, Res::TextureView(&photo.half)),
        ];
        self.pass(encoder, &self.stages.geometry, &entries, size);
        if !settings.spots.is_empty() {
            self.pass(encoder, &self.stages.repairs, &entries, size);
        }
    }

    /// Records whatever drawing is needed to show a scene in `target`.
    pub fn render(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        drawing: &mut View,
        scene: &Scene<'_>,
        target: &wgpu::Texture,
    ) {
        let size = (target.width(), target.height());
        if drawing.size != size || drawing.layers.is_none() {
            // Freed first, so the old and new do not need room at once.
            *drawing = View {
                size,
                maps: std::mem::take(&mut drawing.maps),
                repairs: std::mem::take(&mut drawing.repairs),
                blur: std::mem::take(&mut drawing.blur),
                ..View::default()
            };
            drawing.layers = Some(Layers::new(&self.gpu, size));
        }
        let View { layers: Some(layers), made_from, covers_from, maps, repairs, blur, .. } =
            drawing
        else {
            return;
        };
        let (gpu, stages) = (&self.gpu, &self.stages);
        let Scene { photo, settings, .. } = *scene;

        let mut shape = Shape::new(scene);
        let lens = shape.lens();
        let stored = photo.detail.as_ref().filter(|_| shape.detail).map(view);
        let version = repairs.update(self, encoder, photo, settings, &shape.params, &lens);
        blur.update(self, encoder, photo, settings, (repairs, version), &shape.params);
        shape.params.blurred = u32::from(blur.made.is_some());
        let parts = [
            &photo.id.to_le_bytes(),
            &version.to_le_bytes(),
            &blur.version.to_le_bytes(),
            bytes_of(&shape.params),
            cast_slice(&lens),
        ];
        let mut again = changed(&mut made_from[0], &parts);
        let params = gpu.uniform(&shape.params);
        let lens = gpu.storage(&lens);
        if again {
            let entries = [
                (0, params.as_entire_binding()),
                (1, lens.as_entire_binding()),
                (2, Res::TextureView(stored.as_ref().unwrap_or(&photo.half))),
                (3, Res::TextureView(&photo.analysis)),
                (4, Res::TextureView(&photo.haze)),
                (5, Res::Sampler(&self.sampler)),
                (6, Res::TextureView(&layers.base)),
                (7, Res::TextureView(&layers.local)),
                (8, Res::TextureView(&photo.spill)),
                (9, repairs.spots(self).as_entire_binding()),
                (10, repairs.lists(self).as_entire_binding()),
                (11, repairs.edges(self).as_entire_binding()),
                (13, Res::TextureView(&photo.half)),
                (14, Res::TextureView(repairs.fills(self, photo))),
                (15, Res::TextureView(blur.made.as_ref().map_or(&photo.half, |m| &m[0]))),
                (16, Res::TextureView(blur.made.as_ref().map_or(&photo.half, |m| &m[1]))),
            ];
            self.pass(encoder, &stages.geometry, &entries, size);
            if !settings.spots.is_empty() {
                self.pass(encoder, &stages.repairs, &entries, size);
            }
        }

        let mut plan = Plan::new(photo, settings, shape.half, scene.show);
        let strokes: Vec<_> = plan.brushes.iter().map(|b| b.1).collect();
        let places = maps.update(self, encoder, &strokes, shape.half);
        for (([layer, part], _), [place, painted]) in plan.brushes.iter().zip(places) {
            let part = &mut plan.layers[*layer].parts[*part];
            part.extra = place;
            // The shader has no use for this. It shows that the map is new.
            part.a[0] = f32::from_bits(painted);
        }
        plan.params.map = [maps.size.0.max(2) as f32, maps.size.1.max(2) as f32];
        plan.params.map_words = maps.words();
        let count = plan.layers.len();
        let fits = |c: &wgpu::TextureView| c.texture().depth_or_array_layers() as usize == count;
        if !layers.covers.as_ref().is_some_and(fits) {
            layers.covers = (count > 0).then(|| covers(gpu, size, count as u32));
            covers_from.clear();
        }
        covers_from.resize(count, Vec::new());
        let mut new_covers = false;
        for (i, layer) in plan.layers.iter().enumerate() {
            plan.params.layer = i as u32;
            let parts = [
                bytes_of(&plan.params),
                bytes_of(&layer.masks),
                cast_slice(&layer.parts),
                cast_slice(&layer.samples),
            ];
            if changed(&mut covers_from[i], &parts) || again {
                let found = photo.maps.as_ref().map_or(&stages.nothing_found, |m| &m.texture);
                let maps = (&*maps, found);
                self.cover(encoder, layers, maps, &plan.params, layer, [&params, &lens], size);
                new_covers = true;
            }
        }
        let locals = gpu.uniform(&plan.locals);

        let noise = noise_layers(photo, settings, &plan.locals, shape.scale, size);
        // Most masks do nothing here, and then moving one is no reason to start
        // from here again. Texture is only added in the tone stage.
        let less_noise = plan.locals.noise();
        let steps: Vec<_> = noise.iter().map(NoiseParams::without_texture).collect();
        let parts = [cast_slice(&steps), cast_slice(&less_noise)];
        again |= changed(&mut made_from[1], &parts) || (new_covers && !less_noise.is_empty());
        if again && !noise.is_empty() {
            self.reduce_noise(encoder, layers, &noise, &locals, size);
        }

        let kelvin = settings.white_balance.unwrap_or_else(|| photo.as_shot()).kelvin;
        let look = self.looks.get(settings.profile.as_ref(), kelvin);
        let tone = tone_params(scene, &look);
        let curves = curves(settings, &look);
        let name = settings.profile.as_ref().map_or("", |p| p.name.as_str());
        let detail = noise.last().map_or(&[][..], bytes_of);
        let parts =
            [bytes_of(&tone), cast_slice(&curves), bytes_of(&plan.locals), detail, name.as_bytes()];
        let covers = layers.covers.as_ref().unwrap_or(&stages.no_covers);
        if changed(&mut made_from[2], &parts) || again || new_covers {
            let (params, curves) = (gpu.uniform(&tone), gpu.storage(&curves));
            let detail = noise.last().map(|last| gpu.uniform(last));
            let changes = layers.smooth.as_ref().map(|s| &s.changes);
            self.pass(
                encoder,
                &stages.tone,
                &[
                    (0, params.as_entire_binding()),
                    (1, curves.as_entire_binding()),
                    (2, Res::TextureView(&layers.base)),
                    (3, Res::TextureView(&layers.local)),
                    (4, Res::Sampler(&stages.clamped)),
                    (5, Res::Sampler(&stages.around)),
                    (6, Res::TextureView(&look.lut)),
                    (7, Res::TextureView(&look.hue)),
                    (8, Res::TextureView(&look.look)),
                    (9, Res::TextureView(&layers.toned)),
                    (10, detail.as_ref().unwrap_or(&stages.no_changes).as_entire_binding()),
                    (11, changes.unwrap_or(&stages.no_maps).as_entire_binding()),
                    (20, locals.as_entire_binding()),
                    (21, Res::TextureView(covers)),
                ],
                size,
            );
        }
        if scene.show == Show::Probe {
            encoder.copy_texture_to_texture(
                layers.toned.texture().as_image_copy(),
                target.as_image_copy(),
                target.size(),
            );
            return;
        }

        let effects = effects_params(photo, scene, &plan, shape.scale, size.0);
        let params = gpu.uniform(&effects);
        let covers = covers.clone();
        let make = || room(gpu, "blurred", area(size) * 4);
        let blurred = layers.blurred.get_or_insert_with(make);
        if effects.flags & (SHARPEN | DUST) != 0 {
            self.pass(
                encoder,
                &stages.blur,
                &[
                    (0, params.as_entire_binding()),
                    (1, Res::TextureView(&layers.toned)),
                    (2, blurred.as_entire_binding()),
                ],
                size,
            );
        }
        self.pass(
            encoder,
            &stages.effects,
            &[
                (0, params.as_entire_binding()),
                (1, Res::TextureView(&layers.toned)),
                (2, blurred.as_entire_binding()),
                (3, Res::TextureView(&view(target))),
                (21, Res::TextureView(&covers)),
            ],
            size,
        );
    }

    /// Works out how much each of four masks covers each pixel.
    #[allow(clippy::too_many_arguments)]
    fn cover(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        layers: &Layers,
        (maps, found): (&BrushMaps, &wgpu::TextureView),
        params: &MaskParams,
        layer: &Layer,
        [geometry, lens]: [&wgpu::Buffer; 2],
        size: (u32, u32),
    ) {
        let (gpu, stages) = (&self.gpu, &self.stages);
        let Some(output) = &layers.covers else { return };
        let params = gpu.uniform(params);
        let masks = gpu.uniform(&layer.masks);
        // A buffer cannot be empty.
        let some = |empty: bool| if empty { &[0u32; 12][..] } else { &[] };
        let parts = gpu.storage(&[cast_slice(&layer.parts), some(layer.parts.is_empty())].concat());
        let samples =
            gpu.storage(&[cast_slice(&layer.samples), some(layer.samples.is_empty())].concat());
        let maps = maps.buffer.as_ref().unwrap_or(&stages.no_maps);
        self.pass(
            encoder,
            &stages.masks,
            &[
                (0, geometry.as_entire_binding()),
                (1, lens.as_entire_binding()),
                (2, Res::TextureView(&layers.base)),
                (3, Res::TextureView(&layers.local)),
                (4, params.as_entire_binding()),
                (5, masks.as_entire_binding()),
                (6, parts.as_entire_binding()),
                (7, samples.as_entire_binding()),
                (8, maps.as_entire_binding()),
                (9, Res::TextureView(output)),
                (10, Res::TextureView(found)),
                (11, Res::Sampler(&stages.clamped)),
            ],
            size,
        );
    }

    fn reduce_noise(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        layers: &mut Layers,
        noise: &[NoiseParams],
        locals: &wgpu::Buffer,
        size: (u32, u32),
    ) {
        let (gpu, stages) = (&self.gpu, &self.stages);
        let half = halved(size);
        let smooth = layers.smooth.get_or_insert_with(|| Smooth {
            spare: layer(gpu, size),
            small: [layer(gpu, half), layer(gpu, half)],
            changes: room(gpu, "changes", (area(size) + area(half)) * 12),
        });
        // The tone stage always runs after this one, so its layer is free here.
        let full = [&layers.toned, &smooth.spare];
        let small = [&smooth.small[0], &smooth.small[1]];
        let source = |t| (1, Res::TextureView(t));
        let output = |t| (2, Res::TextureView(t));
        let changes = (11, smooth.changes.as_entire_binding());
        let covers = layers.covers.as_ref().unwrap_or(&stages.no_covers);
        let locals = (20, locals.as_entire_binding());
        let covers = (21, Res::TextureView(covers));
        let mut last = &layers.base;
        let mut at_half = false;
        for step in noise {
            let is_half = step.start > 0;
            if is_half && !at_half {
                self.pass(encoder, &stages.halve, &[source(last), output(small[0])], half);
                last = small[0];
                at_half = true;
            }
            let params = gpu.uniform(step);
            let params = (10, params.as_entire_binding());
            let pair = if is_half { small } else { full };
            let next = if std::ptr::eq(last, pair[0]) { pair[1] } else { pair[0] };
            let entries = [
                params,
                source(last),
                output(next),
                changes.clone(),
                locals.clone(),
                covers.clone(),
            ];
            self.pass(encoder, &stages.layer, &entries, if is_half { half } else { size });
            last = next;
        }
    }
}

/// Where each output pixel comes from.
struct Shape {
    params: GeometryParams,
    curve: Option<pm_edit::LensCurve>,
    /// Photo pixels per output pixel.
    scale: f32,
    /// Read the full-resolution image.
    detail: bool,
    /// Half the photo's size, in half diagonals.
    half: [f64; 2],
}

impl Shape {
    fn new(scene: &Scene<'_>) -> Self {
        let Scene { photo, settings, placement, .. } = scene;
        let warp = photo.warp(settings);
        // Output pixels to the photo, then back through any extra turns.
        let (w, h) = photo.size(settings.turns);
        let rows = scaled(placement.output_to_photo(), 1.0 / f64::from(w), 1.0 / f64::from(h));
        let (w, h) = photo.size(0);
        let rows = scaled(unturned(rows, settings.turns), f64::from(w), f64::from(h));
        let matrix = warp.after(rows);

        // Then from centred places to the photo as it is stored.
        let [to_uv_x, to_uv_y] =
            photo.stored(warp.half()).map(|row| [row[0] as f32, row[1] as f32, row[2] as f32, 0.0]);

        // Perspective makes this vary; the middle of the picture is typical.
        let [left, top, right, bottom] = placement.bounds().map(f64::from);
        let middle = [(left + right) / 2.0, (top + bottom) / 2.0];
        let row = |r: usize| matrix[r][0] * middle[0] + matrix[r][1] * middle[1] + matrix[r][2];
        let depth = row(2).max(1e-3);
        let step = |r: usize, c: usize| (matrix[r][c] - row(r) / depth * matrix[2][c]) / depth;
        let area = (step(0, 0) * step(1, 1) - step(0, 1) * step(1, 0)).abs();
        let half_diagonal = f64::from(w).hypot(f64::from(h)) / 2.0;
        let scale = ((area.sqrt() * half_diagonal) as f32).max(1e-3);

        let detail = photo.detail.is_some() && scale < 1.999;
        let aligned = placement.canvas.is_straight() && warp.changes_nothing();
        let params = GeometryParams {
            matrix: to_gpu(&matrix),
            to_uv_x,
            to_uv_y,
            luma: photo.luma_camera,
            level: if detail { 0.0 } else { (scale / 2.0).log2().max(0.0) },
            sharp: u32::from(detail && !aligned),
            lens: u32::from(warp.lens.is_some()),
            reach: LENS_REACH,
            blurred: 0,
            pad: [0; 3],
        };
        Self { params, scale, detail, half: warp.half(), curve: warp.lens }
    }

    fn lens(&self) -> Vec<[f32; 4]> {
        self.curve.as_ref().map_or_else(|| vec![[1.0; 4]; LENS_STEPS], |c| c.0.clone())
    }
}

/// How strong white noise is in each layer of detail, when it was filled in
/// from the sensor's mosaic at full size, and when it was averaged down.
const IN_LAYER_FULL: [f32; 7] = [0.42, 0.24, 0.12, 0.058, 0.029, 0.0145, 0.0072];
const IN_LAYER_SMALL: [f32; 7] = [0.80, 0.273, 0.12, 0.058, 0.029, 0.0145, 0.0072];

/// The steps of noise reduction, finest layer first. Empty if there is nothing
/// to do. `scale` is in photo pixels per output pixel.
fn noise_layers(
    photo: &Photo,
    settings: &Settings,
    locals: &Locals,
    scale: f32,
    size: (u32, u32),
) -> Vec<NoiseParams> {
    let [a, b] = photo.measured.noise;
    let zoom = 1.0 / scale;
    // The deviation of each channel after its square root, as if every pixel
    // had been measured in every colour. Red and blue sites are half as dense
    // in each direction as pixels are, so their noise reaches twice as far.
    let smaller = zoom.min(1.0);
    let [r, g, b_] = std::array::from_fn(|c| {
        (photo.wb[c] * a).sqrt() / 2.0 * [2.0, std::f32::consts::SQRT_2, 2.0][c] * smaller
    });
    let whole = [
        (0.0625 * (r * r + b_ * b_) + 0.25 * g * g).sqrt(),
        (r * r + g * g).sqrt(),
        (b_ * b_ + g * g).sqrt(),
    ];
    let offset = |c: usize| (photo.wb[c] * b / a).min(0.1);
    let offset = [offset(0), offset(1), offset(2), 0.0];

    let light = 5.0 * unit(settings.noise_luminance).powf(0.8);
    let mut colour = 2.4 * (settings.noise_colour / 25.0).powf(0.8);
    // Zoomed out, averaging has already removed the noise of low ISO photos.
    if zoom < 0.5 && whole[1].max(whole[2]) < 0.0025 {
        colour = 0.0;
    }
    let texture = unit(settings.texture);
    let masked = [!locals.texture().is_empty(), !locals.noise().is_empty()];
    let textured = texture != 0.0 || masked[0];
    if light == 0.0 && colour == 0.0 && !textured && !masked[1] {
        return Vec::new();
    }

    // Texture means the same thing whatever the photo's resolution.
    let (w, h) = photo.size(0);
    let relative = 6000.0 / w.max(h) as f32;
    let colour_reach = 4.0 + 28.0 * unit(settings.noise_colour_smoothness);
    let (width, half_width, half_start) = (size.0, halved(size).0, size.0 * size.1);
    let mut layers: Vec<NoiseParams> = Vec::new();
    for i in 0..IN_LAYER_FULL.len() {
        let spacing = ((1 << i) as f32 * zoom.max(1.0)).round().max(1.0);
        // The size of what this layer holds, in photo pixels.
        let holds = spacing * scale;
        let blend = ((zoom - 0.5) * 2.0).clamp(0.0, 1.0);
        let share = IN_LAYER_SMALL[i] + (IN_LAYER_FULL[i] - IN_LAYER_SMALL[i]) * blend;
        let noise = whole.map(|v| v * share);

        let off = ((holds * relative).log2() - 1.6) / 1.1;
        let bell = (-off * off).exp();
        let mut limits = [0.0f32; 3];
        let mut removes = 0.0;
        if holds <= 16.0 {
            let fine = 1.3 - 0.6 * unit(settings.noise_detail);
            let coarse = if holds >= 4.0 { 0.7 * unit(settings.noise_contrast) } else { 0.0 };
            removes = fine * (1.0 - coarse);
            limits[0] = light * removes;
        }
        if holds <= colour_reach {
            limits[1] = colour * (1.3 - 0.6 * unit(settings.noise_colour_detail));
            limits[2] = limits[1];
        }
        let idle = limits == [0.0; 3] && !(masked[1] && removes > 0.0);
        if i > 0 && idle && !(textured && bell > 0.015) {
            // Coarser layers have nothing to do either, but finer ones may.
            if holds * relative > 4.0 {
                break;
            }
        }
        let edge = 0.04 + 7.0 * noise[0];
        // Two steps at full size leave nothing that half size could not hold.
        let is_half = i >= 2 && spacing >= 4.0;
        let first = layers.last().is_none_or(|l| (l.start > 0) != is_half);
        layers.push(NoiseParams {
            offset,
            noise: [noise[0], noise[1], noise[2], bell],
            shrink: [limits[0], limits[1], limits[2], 1.0 / (edge * edge)],
            gain: [texture, unit(settings.noise_luminance), removes, 0.0],
            spacing: if is_half { (spacing / 2.0).round() } else { spacing } as i32,
            first: u32::from(first),
            raw: u32::from(i == 0),
            halves: u32::from(is_half),
            width: if is_half { half_width } else { width },
            start: if is_half { half_start } else { 0 },
            half_width,
            half_start,
            masked: u32::from(masked[0]) + 2 * u32::from(masked[1]),
            pad: [0; 3],
        });
    }
    layers
}

fn tone_params(scene: &Scene<'_>, look: &GpuLook) -> ToneParams {
    let Scene { photo, settings, .. } = *scene;
    let camera_to_work =
        look.camera_to_work.unwrap_or_else(|| color::camera_to_work(&photo.xyz_to_cam));
    let primaries = [settings.calibrate_red, settings.calibrate_green, settings.calibrate_blue];
    let calibration = color::calibration(primaries.map(|p| p.map(unit)));
    let to_lms = color::work_to_lms();
    let balance = photo.balance(settings.white_balance);
    let airlight = photo.measured.airlight;

    let monochrome = settings.monochrome || look.monochrome;
    let mixer = std::array::from_fn(|i| {
        let grey = if monochrome { unit(settings.grey_mix[i]) * 1.5 } else { 0.0 };
        [
            unit(settings.mixer_hue[i]) * 0.52,
            unit(settings.mixer_saturation[i]),
            unit(settings.mixer_luminance[i]) * 1.2,
            grey,
        ]
    });
    // Whether to mix at all: 1 also takes the colour away, 2 does not.
    let mixing = match (settings.monochrome, mixer == [[0.0; 4]; 8]) {
        (true, _) => 1.0,
        (false, false) => 2.0,
        (false, true) => 0.0,
    };
    let mut points = [[[0.0; 4]; 2]; MOST_POINTS];
    for (to, p) in points.iter_mut().zip(&settings.point_colours) {
        *to = [
            [p.hue.to_radians(), p.vividness, p.lightness, unit(p.range)],
            [unit(p.hue_shift) * 0.8, unit(p.saturation_shift), unit(p.luminance_shift) * 1.5, 0.0],
        ];
    }

    let luma_look = color::p3_luma();
    let grades = [
        settings.grade_shadows,
        settings.grade_midtones,
        settings.grade_highlights,
        settings.grade_global,
    ];
    let grading = grades.iter().any(|g| g[1] != 0.0 || g[2] != 0.0);
    let balance_ends = unit(settings.grade_balance) * 0.22;
    let blending = 0.08 + 0.40 * unit(settings.grade_blending);

    let kind = look.kind;
    let amount = settings.profile.as_ref().map_or(0.0, |p| unit(p.amount));
    ToneParams {
        camera_to_work: to_gpu(&color::mul(&calibration, &camera_to_work)),
        work_to_look: to_gpu(&color::work_to_p3()),
        work_to_lms: to_gpu(&to_lms),
        lms_to_work: to_gpu(&color::invert(&to_lms)),
        look_to_lut: to_gpu(&look.look_to_lut),
        lut_to_look: to_gpu(&color::invert(&look.look_to_lut)),
        luma_camera: photo.luma_camera,
        luma_work: vec4(color::work_luma()),
        luma_look: vec4(luma_look),
        balance: [balance[0], balance[1], balance[2], 0.0],
        haze: [airlight[0], airlight[1], airlight[2], unit(settings.dehaze)],
        light: [
            settings.exposure + look.exposure,
            unit(settings.contrast),
            unit(settings.highlights),
            unit(settings.shadows),
        ],
        ends: [unit(settings.whites), unit(settings.blacks), unit(settings.clarity), 0.0],
        colour: [
            unit(settings.vibrance),
            unit(settings.saturation),
            mixing,
            settings.point_colours.len().min(MOST_POINTS) as f32,
        ],
        profile: [kind, amount, look.gamma, f32::from(u8::from(look.curve.is_some()))],
        hue_table: look.hue_size,
        look_table: look.look_size,
        mixer,
        points,
        grades: grades.map(|g| grade(g, luma_look)),
        grading: [0.34 - balance_ends, 0.66 - balance_ends, blending, f32::from(u8::from(grading))],
        shadow_tint: unit(settings.calibrate_shadows),
        probe: u32::from(scene.show == Show::Probe),
        headroom: scene.headroom(),
        pad: 0.0,
    }
}

/// A tint that leaves brightness alone, and a separate change in brightness.
fn grade([hue, saturation, luminance]: [f32; 3], luma: [f64; 3]) -> [f32; 4] {
    let h = hue.rem_euclid(360.0) / 60.0;
    let rgb = [(h - 3.0).abs() - 1.0, 2.0 - (h - 2.0).abs(), 2.0 - (h - 4.0).abs()]
        .map(|v| v.clamp(0.0, 1.0));
    let grey: f32 = (0..3).map(|i| rgb[i] * luma[i] as f32).sum();
    let [r, g, b] = rgb.map(|v| (v - grey) * unit(saturation) * 0.30);
    [r, g, b, unit(luminance) * 0.6]
}

fn curves(settings: &Settings, look: &GpuLook) -> Vec<[f32; 4]> {
    let [red, green, blue] = curve_tables(settings);
    let own = look.curve.unwrap_or([0.0; LENS_STEPS]);
    (0..256).map(|i| [red[i], green[i], blue[i], own[i]]).collect()
}

const SHARPEN: u32 = 1;
const DEFRINGE: u32 = 2;
const CONVERT: u32 = 4;
const DUST: u32 = 8;

fn effects_params(
    photo: &Photo,
    scene: &Scene<'_>,
    plan: &Plan<'_>,
    scale: f32,
    width: u32,
) -> EffectsParams {
    let Scene { settings, placement, space, show, .. } = scene;
    let zoom = 1.0 / scale;
    let (w, h) = photo.size(0);
    let relative = w.max(h) as f32 / 6000.0;
    let mask = *show == Show::SharpeningMask;

    // Sharpening is finer than the pixels of a zoomed-out view. It fades in
    // rather than appearing at one particular zoom.
    let visible = ((zoom - 0.4) / 0.6).clamp(0.0, 1.0);
    let amount = unit(settings.sharpen_amount) * 1.7 * visible;
    let mut spread = (settings.sharpen_radius * 0.8 * zoom.max(0.5)).clamp(0.35, 9.0);
    let fringe = |amount: f32, hues: [f32; 2], start: f32| {
        let [low, high] = hues.map(|h| (start + h * 1.2).to_radians());
        [amount / 20.0, low, high, 0.0]
    };
    let mut flags = 0;
    if mask || amount > 0.0 || (plan.locals.sharpens() && visible > 0.0) {
        flags |= SHARPEN;
    }
    let mut limit = 0.0;
    if let Show::Dust(faint) = *show {
        flags = DUST;
        spread = 3.0;
        limit = 0.05 * (-3.2 * f32::from(faint.min(100)) / 100.0).exp();
    }
    if flags & DUST == 0
        && !mask
        && (settings.defringe_purple > 0.0 || settings.defringe_green > 0.0)
    {
        flags |= DEFRINGE;
    }
    if *space != DisplaySpace::DisplayP3 {
        flags |= CONVERT;
    }
    let blank = if *show == Show::WholePhoto { [0.0; 4] } else { [1.0; 4] };
    EffectsParams {
        look_to_display: to_gpu(&color::mul(
            &space.work_to_display(),
            &color::invert(&color::work_to_p3()),
        )),
        luma: vec4(color::p3_luma()),
        area: placement.bounds(),
        blank,
        sharpen: [amount, spread, unit(settings.sharpen_detail), unit(settings.sharpen_masking)],
        purple: fringe(settings.defringe_purple, settings.defringe_purple_hues, 240.0),
        green: fringe(settings.defringe_green, settings.defringe_green_hues, 60.0),
        vignette: [
            unit(settings.vignette_amount),
            unit(settings.vignette_midpoint),
            unit(settings.vignette_roundness),
            unit(settings.vignette_feather),
        ],
        grain: [
            unit(settings.grain_amount),
            ((0.7 + 3.3 * unit(settings.grain_size)) * relative * zoom).max(0.05),
            unit(settings.grain_roughness),
            zoom,
        ],
        overlay: match *show {
            Show::Mask(_, overlay) => overlay.colour(),
            _ => [0.0; 4],
        },
        vignette_highlights: unit(settings.vignette_highlights),
        show: match (mask, plan.shown) {
            (true, _) => 1,
            (_, Some(_)) => 2,
            _ => 0,
        },
        width,
        flags,
        sharper: if plan.locals.sharpens() { 1.2 * visible } else { 0.0 },
        limit,
        mask: plan.shown.unwrap_or_default(),
        peak: crate::curve::encode(scene.headroom().exp2()),
    }
}
