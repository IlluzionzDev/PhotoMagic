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

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use pm_edit::{LENS_REACH, LENS_STEPS, MOST_POINTS, Placement, Settings, curve_tables};
use wgpu::BindingResource as Res;
use wgpu::TextureUsages as Use;

use crate::blur::{self, Blur};
use crate::brush::{self, BrushMaps};
use crate::color::{self, to_gpu, vec4};
use crate::develop::view;
use crate::found;
use crate::gpu::Step;
use crate::look::GpuLook;
use crate::masks::{Layer, Locals, MaskParams, Plan};
use crate::photo::{scaled, unturned};
use crate::repair::{self, Area, Repairs};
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
    /// What the picture that was drawn last shows, if it was all of a scene.
    shown: Option<Shown>,
    /// How many pixels the stages worked out for it, all of them together.
    drawn: u64,
}

/// Everything a picture was drawn from.
struct Shown {
    /// The photo, and what it had of the things that arrive later.
    photo: [u64; 4],
    settings: Settings,
    placement: Placement,
    space: DisplaySpace,
    show: Show,
    headroom: f32,
    /// Whether the stages hold this picture too. Not after it was moved: then
    /// they were only used to work out what came into view.
    settled: bool,
}

impl Shown {
    fn of(scene: &Scene<'_>) -> Self {
        Self {
            photo: parts_of(scene.photo),
            settings: scene.settings.clone(),
            placement: scene.placement,
            space: scene.space,
            show: scene.show,
            headroom: scene.headroom,
            settled: true,
        }
    }
}

/// What tells a photo from another, and from itself before something was added.
fn parts_of(photo: &Photo) -> [u64; 4] {
    [
        photo.id,
        u64::from(photo.detail.is_some()),
        photo.maps.as_ref().map_or(0, |m| u64::from(m.id) + 1),
        photo.fills.as_ref().map_or(0, |f| u64::from(f.id) + 1),
    ]
}

/// What has to happen to a picture for it to show another scene.
enum Difference {
    Nothing,
    /// The picture has moved by this many pixels.
    Moved([i32; 2]),
    /// These parts of the photo look different: boxes in centred places.
    Places(Vec<Area>),
    Everything,
}

/// Pixels of a view: left, top, right, bottom.
type Rect = [u32; 4];

/// Moving a picture leaves nothing to draw everything from, so drawing strips
/// of it pays off until they are nearly all of it.
const WORTH_MOVING: f64 = 0.8;

/// The pixels that a stage works out. See `Region` in the shaders.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Region {
    start: [u32; 2],
    end: [u32; 2],
    /// Where noise reduction keeps what it adds up.
    keep: Rect,
    /// The blocks of four that noise reduction halves along with its last layer
    /// at full size.
    blocks: Rect,
}

impl Region {
    fn of(rect: Rect) -> Self {
        Self { start: [rect[0], rect[1]], end: [rect[2], rect[3]], keep: rect, blocks: [0; 4] }
    }

    fn whole((width, height): (u32, u32)) -> Self {
        Self::of([0, 0, width, height])
    }

    fn size(&self) -> (u32, u32) {
        (self.end[0].saturating_sub(self.start[0]), self.end[1].saturating_sub(self.start[1]))
    }
}

/// How much of a scene to draw.
#[derive(Clone, Copy)]
enum What {
    Everything,
    /// What begins this many pixels into it and is as large as the target, or as
    /// `extent` says. With `aside`, the result goes to the first layer and not to
    /// the target, and the stages hold nothing of use afterwards.
    Part {
        offset: [i32; 2],
        extent: (u32, u32),
        aside: bool,
    },
    /// Everything, but the stages already hold the scene as it was before
    /// something changed within these pixels.
    Changed(Rect),
}

fn is_empty(rect: Rect) -> bool {
    rect[0] >= rect[2] || rect[1] >= rect[3]
}

/// A box with `by` pixels more on every side, as far as `size` goes.
fn grown(rect: Rect, by: u32, size: (u32, u32)) -> Rect {
    grown_by(rect, [by, by], size)
}

fn grown_by(rect: Rect, [across, down]: [u32; 2], (width, height): (u32, u32)) -> Rect {
    if is_empty(rect) {
        return [0; 4];
    }
    [
        rect[0].saturating_sub(across),
        rect[1].saturating_sub(down),
        (rect[2] + across).min(width),
        (rect[3] + down).min(height),
    ]
}

/// The box around two boxes.
fn around(a: Rect, b: Rect) -> Rect {
    match (is_empty(a), is_empty(b)) {
        (true, _) => b,
        (_, true) => a,
        _ => [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])],
    }
}

/// The blocks of four that hold any of some pixels, and one more on every side.
fn halves_of(rect: Rect, phase: [u32; 2], half: (u32, u32)) -> Rect {
    if is_empty(rect) {
        return [0; 4];
    }
    let first = |i: usize| (rect[i] + phase[i]) / 2;
    let end = |i: usize| (rect[i + 2] - 1 + phase[i]) / 2 + 1;
    grown([first(0), first(1), end(0), end(1)], 1, half)
}

/// The pixels that some blocks of four hold.
fn pixels_of(rect: Rect, phase: [u32; 2], (width, height): (u32, u32)) -> Rect {
    if is_empty(rect) {
        return [0; 4];
    }
    let first = |i: usize| (2 * rect[i]).saturating_sub(phase[i]);
    let end = |i: usize| (2 * rect[i + 2]).saturating_sub(phase[i]);
    [first(0), first(1), end(0).min(width), end(1).min(height)]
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
    /// Two layers at half size.
    small: [wgpu::TextureView; 2],
    /// What to do to each pixel, at full size and then at half size, with room
    /// for so many planes: see `changes.wgsl`.
    changes: wgpu::Buffer,
    planes: u32,
}

impl View {
    /// GPU memory in use.
    /// Whether the stages hold the picture that was drawn last. Not after it was
    /// moved: then the next change of another kind takes as long as a first
    /// drawing does, unless [`Develop::render`] has put that right in the meantime.
    pub fn is_settled(&self) -> bool {
        self.shown.as_ref().is_none_or(|s| s.settled)
    }

    /// How many pixels the stages worked out for the picture that was drawn last,
    /// all of them together: a measure of the work that it took.
    pub fn pixels_drawn(&self) -> u64 {
        self.drawn
    }

    pub fn bytes(&self) -> u64 {
        let Some(layers) = &self.layers else { return 0 };
        // Two layers at half size, and the changes at full and at half size.
        let smooth = layers.smooth.as_ref().map_or(0, |s| 4 + 5 * u64::from(s.planes));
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

/// The most that half the size can take: its blocks of four keep to the
/// picture, so there can be half a block more at either end.
fn halved((width, height): (u32, u32)) -> (u32, u32) {
    (width.div_ceil(2) + 1, height.div_ceil(2) + 1)
}

pub(crate) fn layer(gpu: &Gpu, size: (u32, u32)) -> wgpu::TextureView {
    let usage = Use::TEXTURE_BINDING | Use::STORAGE_BINDING | Use::COPY_SRC | Use::COPY_DST;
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
    geometry: Step,
    repairs: Step,
    pub lens_blur: blur::Stages,
    pub edges: Step,
    pub paint: Step,
    masks: Step,
    /// Noise reduction: a layer, and one that halves what it leaves.
    layer: Step,
    halved: Step,
    tone: Step,
    /// The same step, built for the masks of one edit: for how many layers of
    /// them there are, and which adjustments any of them makes.
    fitted: Mutex<HashMap<(u32, u32), Step>>,
    /// Off only where a test compares the two.
    pub fits: AtomicBool,
    tone_shader: wgpu::ShaderModule,
    blur: Step,
    effects: Step,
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
        let tone = joined!("tone", "local", "changes", "gamut", "tone");
        let effects = joined!("effects", "local", "gamut", "effects");
        let sampler = |address_mode_u| {
            gpu.device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            })
        };
        // Asked for in the order they are built in: first what every photo needs.
        let geometry = gpu.compute(&geometry, "main");
        let [layer, halved] = ["layer", "halved"].map(|entry| gpu.compute(&noise, entry));
        let plain = gpu.compute_fitted(&tone, "main", &fitted_to((0, 0)));
        let [blur, effects] = ["blur", "main"].map(|entry| gpu.compute(&effects, entry));
        Self {
            geometry,
            layer,
            halved,
            fitted: Mutex::new(HashMap::from([((0, 0), plain)])),
            fits: AtomicBool::new(true),
            blur,
            effects,
            tone: gpu.compute(&tone, "main"),
            tone_shader: tone,
            masks: gpu.compute_later(&masks, "main"),
            paint: gpu.compute_later(&brush, "main"),
            repairs: gpu.compute_later(&repairs, "main"),
            edges: gpu.compute_later(&edges, "main"),
            lens_blur: blur::Stages::new(gpu),
            clamped: sampler(wgpu::AddressMode::ClampToEdge),
            around: sampler(wgpu::AddressMode::Repeat),
            no_covers: covers(gpu, (1, 1), 1),
            no_maps: gpu.storage(&[0u32; 4]),
            nothing_found: found::layered(&found::room(gpu, (1, 1), 1)),
            no_changes: gpu.uniform(&NoiseParams::zeroed()),
        }
    }

    /// The step that sets tone, and whether it is the one built for these masks.
    ///
    /// The first time, building that takes up to half a second. A window does not
    /// wait for it and goes on with the step that suits any masks. Everything
    /// else waits, so that the same edit always gives the same picture.
    fn tone_for(&self, gpu: &Gpu, locals: &Locals) -> (Step, bool) {
        if !self.fits.load(Ordering::Relaxed) {
            return (self.tone.clone(), false);
        }
        let masks = locals.fit();
        let mut fitted = self.fitted.lock().unwrap_or_else(PoisonError::into_inner);
        if fitted.len() >= MOST_FITTED && !fitted.contains_key(&masks) {
            // The system still has them, and builds them again in no time.
            fitted.retain(|kept, _| *kept == (0, 0));
        }
        let build = || gpu.compute_fitted(&self.tone_shader, "main", &fitted_to(masks));
        let step = fitted.entry(masks).or_insert_with(build);
        if step.is_built() || !gpu.shown {
            (step.clone(), true)
        } else {
            (self.tone.clone(), false)
        }
    }
}

/// The numbers that `local.wgsl` leaves open, for so many layers of masks that
/// make these adjustments.
fn fitted_to((layers, used): (u32, u32)) -> [(&'static str, f64); 3] {
    [("FITTED", 1.0), ("LAYERS", f64::from(layers)), ("USED", f64::from(used))]
}

/// More than a long evening of editing one photo brings together.
const MOST_FITTED: usize = 48;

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
    /// How far from the middle of a pixel the photo is read, in its own pixels,
    /// when it is shown at between half and all of its size. Otherwise 0.
    spread: f32,
    /// Where the part that is drawn begins in the whole view.
    pub offset: [i32; 2],
    /// A pixel of the whole view that stays on the same part of the picture when
    /// the picture is moved by whole pixels.
    pub anchor: [i32; 2],
    /// How much is drawn.
    pub extent: [u32; 2],
    /// The level at which each colour of the sensor is full, and 1 if known.
    full: [f32; 4],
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
        let whole = Self { matrix: columns, level: 1.0, sharp: 0, lens: 0, blurred: 0, ..*self };
        (Self { offset: [0; 2], anchor: [0; 2], extent: [size.0, size.1], ..whole }, back)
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
    /// How many planes of changes there are: colour, then brightness, then
    /// texture.
    planes: u32,
    phase: [u32; 2],
    extent: [u32; 2],
    half_extent: [u32; 2],
    /// 1 = no layer reads what this one leaves.
    last: u32,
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
    /// How gently colours come inside the look's primaries, or 0 to cut off.
    ease: f32,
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
    /// How gently colours come inside the screen's primaries, and 1 to do so.
    ease: [f32; 4],
    vignette_highlights: f32,
    show: u32,
    width: u32,
    flags: u32,
    sharper: f32,
    limit: f32,
    mask: u32,
    peak: f32,
    offset: [i32; 2],
    extent: [u32; 2],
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
        let params = self.gpu.uniform(&GeometryParams { extent: [size.0, size.1], ..*params });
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
        self.pass_over(encoder, &self.stages.geometry, &entries, Region::whole(size));
        if !settings.spots.is_empty() {
            self.pass_over(encoder, &self.stages.repairs, &entries, Region::whole(size));
        }
    }

    /// Runs a stage for some of the pixels. Returns how many.
    fn pass_over(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::ComputePipeline,
        entries: &[(u32, Res<'_>)],
        region: Region,
    ) -> u64 {
        let size = region.size();
        if size.0 == 0 || size.1 == 0 {
            return 0;
        }
        let pixels = self.gpu.uniform(&region);
        let mut entries = entries.to_vec();
        entries.push((30, pixels.as_entire_binding()));
        self.pass(encoder, pipeline, &entries, size);
        area(size)
    }

    /// Records whatever drawing is needed to show a scene in `target`.
    pub fn render(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        drawing: &mut View,
        scene: &Scene<'_>,
        target: &wgpu::Texture,
    ) {
        drawing.drawn = 0;
        self.draw(encoder, drawing, scene, What::Everything, target);
        drawing.shown = (scene.show != Show::Probe).then(|| Shown::of(scene));
    }

    /// The same for a part of the scene: `target` shows what begins `offset`
    /// pixels into it. It comes out exactly as it does in the whole, but for a
    /// band along its edges that is as wide as [`Self::reach`] says.
    pub fn render_part(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        drawing: &mut View,
        scene: &Scene<'_>,
        offset: [i32; 2],
        target: &wgpu::Texture,
    ) {
        let extent = (target.width(), target.height());
        drawing.drawn = 0;
        self.draw(encoder, drawing, scene, What::Part { offset, extent, aside: false }, target);
        drawing.shown = None;
    }

    /// How many pixels away something can be and still change what a pixel of
    /// this scene looks like: as far as noise reduction and sharpening look.
    pub fn reach(&self, scene: &Scene<'_>) -> u32 {
        reach_of(scene, &Shape::new(scene))
    }

    /// Like [`Self::render`], for a `target` that still holds what this view drew
    /// into it last. Only what looks different is drawn again, and what has moved
    /// is moved.
    ///
    /// The result is that of `render`, except after moving: then a band as wide
    /// as [`Self::reach`], along the edges that the picture moved towards, still
    /// shows what was worked out with more of the picture around it, until
    /// `render` is called.
    pub fn render_changes(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        drawing: &mut View,
        scene: &Scene<'_>,
        target: &wgpu::Texture,
    ) {
        let size = (target.width(), target.height());
        let fits = drawing.size == size && drawing.layers.is_some();
        let settled = drawing.is_settled();
        drawing.drawn = 0;
        let done = match drawing.shown.as_ref().filter(|_| fits).map(|s| difference(s, scene)) {
            Some(Difference::Nothing) => return,
            Some(Difference::Moved(by)) => self.shift(encoder, drawing, scene, by, target),
            // The stages hold everything but what has changed.
            Some(Difference::Places(places)) if settled => {
                let pixels = pixels_showing(&Shape::new(scene), &places, size);
                let changed = What::Changed(pixels.unwrap_or([0; 4]));
                self.draw(encoder, drawing, scene, changed, target);
                drawing.shown = Some(Shown::of(scene));
                return;
            }
            Some(Difference::Places(places)) => {
                self.redraw_places(encoder, drawing, scene, &places, target)
            }
            Some(Difference::Everything) | None => false,
        };
        if done {
            drawing.shown = Some(Shown { settled: false, ..Shown::of(scene) });
        } else {
            self.render(encoder, drawing, scene, target);
        }
    }

    /// Moves the picture, and draws what has come into view. False if drawing
    /// everything is no slower.
    fn shift(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        drawing: &mut View,
        scene: &Scene<'_>,
        [dx, dy]: [i32; 2],
        target: &wgpu::Texture,
    ) -> bool {
        let (width, height) = drawing.size;
        let reach = reach_of(scene, &Shape::new(scene));
        let (across, down) = (dx.unsigned_abs(), dy.unsigned_abs());
        if across >= width || down >= height {
            return false;
        }
        // What was drawn close to an edge took the edge for its surroundings.
        // Further in, that is not right any more, so it is drawn again as well.
        let wide = if across > 0 { (across + reach).min(width) } else { 0 };
        let tall = if down > 0 { (down + reach).min(height) } else { 0 };
        let (left, right) = if dx > 0 { (wide, width) } else { (0, width - wide) };
        let mut strips: Vec<Rect> = Vec::new();
        if dx > 0 {
            strips.push([0, 0, wide, height]);
        } else if dx < 0 {
            strips.push([width - wide, 0, width, height]);
        }
        if dy > 0 && left < right {
            strips.push([left, 0, right, tall]);
        } else if dy < 0 && left < right {
            strips.push([left, height - tall, right, height]);
        }
        if !worth_it(&strips, reach, drawing.size) {
            return false;
        }
        let Some(layers) = &drawing.layers else { return false };
        // What stays in view, by way of a layer: nothing can be copied onto
        // itself, and the stages hold nothing that is still of use.
        let from = [(-dx).max(0) as u32, (-dy).max(0) as u32];
        let to = [dx.max(0) as u32, dy.max(0) as u32];
        let (kept, through) = ((width - across, height - down), layers.toned.texture().clone());
        copy(encoder, (target, from), (&through, to), kept);
        copy(encoder, (&through, to), (target, to), kept);
        for strip in strips {
            self.redraw(encoder, drawing, scene, strip, reach, target);
        }
        true
    }

    /// Draws again where some parts of the photo are shown, without anything in
    /// the stages to go by. False if drawing everything is no slower.
    fn redraw_places(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        drawing: &mut View,
        scene: &Scene<'_>,
        places: &[Area],
        target: &wgpu::Texture,
    ) -> bool {
        let shape = Shape::new(scene);
        let Some(changed) = pixels_showing(&shape, places, drawing.size) else { return true };
        // Sharpening and noise reduction carry a change this much further.
        let reach = reach_of(scene, &shape);
        let rect = grown(changed, reach, drawing.size);
        if !worth_it(&[rect], reach, drawing.size) {
            return false;
        }
        self.redraw(encoder, drawing, scene, rect, reach, target);
        true
    }

    /// Draws the pixels in `rect` again, in a corner of the stages, and puts them
    /// into `target`.
    fn redraw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        drawing: &mut View,
        scene: &Scene<'_>,
        rect: Rect,
        reach: u32,
        target: &wgpu::Texture,
    ) {
        let ([left, top, ..], extent) = with_surroundings(rect, reach, drawing.size);
        let part = What::Part { offset: [left as i32, top as i32], extent, aside: true };
        self.draw(encoder, drawing, scene, part, target);
        let Some(layers) = &drawing.layers else { return };
        let within = [rect[0] - left, rect[1] - top];
        let size = (rect[2] - rect[0], rect[3] - rect[1]);
        copy(encoder, (layers.base.texture(), within), (target, [rect[0], rect[1]]), size);
        // Whatever the stages held, it is gone.
        drawing.made_from = Default::default();
        drawing.covers_from.clear();
    }

    /// Records the drawing of a scene, or of some of it.
    fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        drawing: &mut View,
        scene: &Scene<'_>,
        what: What,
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
        let View {
            layers: Some(layers), made_from, covers_from, maps, repairs, blur, drawn, ..
        } = drawing
        else {
            return;
        };
        let (offset, extent, aside) = match what {
            What::Part { offset, extent, aside } => (offset, extent, aside),
            What::Everything | What::Changed(_) => ([0; 2], size, false),
        };
        // Where the photo, the masks or both look different. Every stage adds
        // how far it carries that.
        let all = [0, 0, extent.0, extent.1];
        let mut touched = match what {
            What::Changed(rect) => rect,
            What::Everything | What::Part { .. } => all,
        };
        let (gpu, stages) = (&self.gpu, &self.stages);
        let Scene { photo, settings, .. } = *scene;

        let mut shape = Shape::new(scene);
        shape.params.offset = offset;
        shape.params.extent = [extent.0, extent.1];
        let anchor = shape.params.anchor;
        let phase = [0, 1].map(|i| (anchor[i] + offset[i]).rem_euclid(2) as u32);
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
            *drawn += self.pass_over(encoder, &stages.geometry, &entries, Region::of(touched));
            if !settings.spots.is_empty() {
                *drawn += self.pass_over(encoder, &stages.repairs, &entries, Region::of(touched));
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
        let held = layers.covers.as_ref().map_or(0, |c| c.texture().depth_or_array_layers());
        if held as usize != count {
            layers.covers = (count > 0).then(|| covers(gpu, size, count as u32));
            covers_from.clear();
            // New ones hold nothing yet.
            touched = all;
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
                // A mask that goes by colour looks two pixels around.
                let region = Region::of(grown(touched, 2, extent));
                let buffers = [&params, &lens];
                *drawn += self.cover(encoder, layers, maps, &plan.params, layer, buffers, region);
                new_covers = true;
            }
        }
        let locals = gpu.uniform(&plan.locals);

        let noise = noise_layers(photo, settings, &plan.locals, shape.scale, (extent, phase));
        // Most masks do nothing here, and then moving one is no reason to start
        // from here again. Texture is only added in the tone stage.
        let less_noise = plan.locals.noise();
        let steps: Vec<_> = noise.iter().map(NoiseParams::without_texture).collect();
        let parts = [cast_slice(&steps), cast_slice(&less_noise)];
        let different = changed(&mut made_from[1], &parts);
        // What it reads has changed, or what it does. The latter is never only
        // true of a few pixels.
        let read = if different { all } else { grown(touched, 2, extent) };
        again |= different || (new_covers && !less_noise.is_empty());
        // Where the picture differs once the colours are worked out, and where
        // that has to be done again: also where noise reduction used the layer.
        let mut differs = if again || new_covers { read } else { [0; 4] };
        let mut used = differs;
        if again && !noise.is_empty() {
            let (pixels, [more, also]) =
                self.reduce_noise(encoder, layers, &noise, &locals, (size, read));
            (differs, used) = (around(differs, more), around(used, also));
            *drawn += pixels;
        }

        let kelvin = settings.white_balance.unwrap_or_else(|| photo.as_shot()).kelvin;
        let look = self.looks.get(settings.profile.as_ref(), kelvin);
        let tone = tone_params(scene, &look);
        let curves = curves(settings, &look);
        let name = settings.profile.as_ref().map_or("", |p| p.name.as_str());
        let detail = noise.last().map_or(&[][..], bytes_of);
        let (step, is_fitted) = stages.tone_for(gpu, &plan.locals);
        // Two steps may round the last digit differently, so parts of a picture
        // never come from both.
        let which = [u8::from(is_fitted)];
        let parts = [
            bytes_of(&tone),
            cast_slice(&curves),
            bytes_of(&plan.locals),
            detail,
            name.as_bytes(),
            &which,
        ];
        let covers = layers.covers.as_ref().unwrap_or(&stages.no_covers);
        if changed(&mut made_from[2], &parts) {
            (differs, used) = (all, all);
        }
        if !is_empty(around(used, differs)) {
            let (params, curves) = (gpu.uniform(&tone), gpu.storage(&curves));
            let detail = noise.last().map(|last| gpu.uniform(last));
            let changes = layers.smooth.as_ref().map(|s| &s.changes);
            *drawn += self.pass_over(
                encoder,
                &step,
                &[
                    (0, params.as_entire_binding()),
                    (1, curves.as_entire_binding()),
                    (2, Res::TextureView(&layers.base)),
                    (3, Res::TextureView(&layers.local)),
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
                Region::of(around(used, differs)),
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

        let mut effects = effects_params(photo, scene, &plan, shape.scale, extent.0);
        (effects.offset, effects.extent) = (offset, [extent.0, extent.1]);
        let params = gpu.uniform(&effects);
        let covers = covers.clone();
        let make = || room(gpu, "blurred", area(size) * 4);
        let blurred = layers.blurred.get_or_insert_with(make);
        // Everything, unless the stages before this one say that only some of
        // the picture differs from the one in the target.
        if !matches!(what, What::Changed(_)) {
            differs = all;
        }
        let far = effects_reach(&effects);
        if effects.flags & (SHARPEN | DUST) != 0 {
            // From side to side here, and from top to bottom in the next step.
            *drawn += self.pass_over(
                encoder,
                &stages.blur,
                &[
                    (0, params.as_entire_binding()),
                    (1, Res::TextureView(&layers.toned)),
                    (2, blurred.as_entire_binding()),
                ],
                Region::of(grown_by(differs, [far, 0], extent)),
            );
        }
        let output = if aside { layers.base.clone() } else { view(target) };
        *drawn += self.pass_over(
            encoder,
            &stages.effects,
            &[
                (0, params.as_entire_binding()),
                (1, Res::TextureView(&layers.toned)),
                (2, blurred.as_entire_binding()),
                (3, Res::TextureView(&output)),
                (21, Res::TextureView(&covers)),
            ],
            Region::of(grown(differs, far, extent)),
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
        region: Region,
    ) -> u64 {
        let (gpu, stages) = (&self.gpu, &self.stages);
        let Some(output) = &layers.covers else { return 0 };
        let params = gpu.uniform(params);
        let masks = gpu.uniform(&layer.masks);
        // A buffer cannot be empty.
        let some = |empty: bool| if empty { &[0u32; 12][..] } else { &[] };
        let parts = gpu.storage(&[cast_slice(&layer.parts), some(layer.parts.is_empty())].concat());
        let samples =
            gpu.storage(&[cast_slice(&layer.samples), some(layer.samples.is_empty())].concat());
        let maps = maps.buffer.as_ref().unwrap_or(&stages.no_maps);
        self.pass_over(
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
            region,
        )
    }

    /// Works out what noise reduction and texture do, where what they read has
    /// changed: in `read`. Returns how many pixels that took, where the result
    /// differs, and where the layer of the tone stage was used on the way.
    fn reduce_noise(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        layers: &mut Layers,
        noise: &[NoiseParams],
        locals: &wgpu::Buffer,
        (size, read): ((u32, u32), Rect),
    ) -> (u64, [Rect; 2]) {
        let (gpu, stages) = (&self.gpu, &self.stages);
        let Some(first) = noise.first() else { return (0, [[0; 4]; 2]) };
        let most = halved(size);
        let words = (area(size) + area(most)) * 4;
        // More planes than before need more room. Every pixel is worked out
        // anew then, as the layers are no longer what they were made from.
        let planes = first.planes;
        if layers.smooth.as_ref().is_some_and(|s| s.planes < planes) {
            layers.smooth = None;
        }
        let smooth = layers.smooth.get_or_insert_with(|| Smooth {
            small: [layer(gpu, most), layer(gpu, most)],
            changes: room(gpu, "changes", words * u64::from(planes)),
            planes,
        });
        let (extent, half) =
            ((first.extent[0], first.extent[1]), (first.half_extent[0], first.half_extent[1]));
        let phase = first.phase;
        // Each layer carries a change as far as it looks, and has to be worked
        // out as far around that as the layers after it look.
        let reach = |half: bool| -> u32 {
            let steps = noise.iter().filter(|n| (n.start > 0) == half);
            steps.map(|n| n.spacing as u32).sum()
        };
        let kept = grown(read, reach(false), extent);
        let kept_half = grown(halves_of(kept, phase, half), reach(true), half);
        let halved = grown(kept_half, reach(true), half);
        let needed = around(kept, pixels_of(halved, phase, extent));
        let differs = around(kept, grown(pixels_of(kept_half, phase, extent), 2, extent));

        let changes = (11, smooth.changes.as_entire_binding());
        let covers = layers.covers.as_ref().unwrap_or(&stages.no_covers);
        let locals = (20, locals.as_entire_binding());
        let covers = (21, Res::TextureView(covers));
        let (mut pixels, mut used) = (0, [0; 4]);
        let ends = noise.iter().position(|step| step.start > 0).unwrap_or(noise.len());
        let (full, halves) = noise.split_at(ends);
        // As `noise_layers` plans them: the first two at full size, the rest not.
        debug_assert!(full.len() <= 2 && (halves.is_empty() || full.len() == 2));
        let numbers = |step: &NoiseParams, last: bool| {
            gpu.uniform(&NoiseParams { last: u32::from(last), ..*step })
        };

        // At full size. The tone stage always runs after this one, so its layer
        // is free here.
        let all = [changes, locals, covers];
        fn of<'a>(
            params: &'a wgpu::Buffer,
            source: &'a wgpu::TextureView,
            output: &'a wgpu::TextureView,
            rest: &[(u32, Res<'a>)],
        ) -> Vec<(u32, Res<'a>)> {
            let mut entries = vec![
                (10, params.as_entire_binding()),
                (1, Res::TextureView(source)),
                (2, Res::TextureView(output)),
            ];
            entries.extend(rest.iter().cloned());
            entries
        }
        match full {
            [only] => {
                let params = numbers(only, true);
                let region = Region { keep: kept, ..Region::of(needed) };
                let entries = of(&params, &layers.base, &layers.toned, &all);
                pixels += self.pass_over(encoder, &stages.layer, &entries, region);
            }
            [one, two, ..] => {
                let params = numbers(one, false);
                let around = grown(needed, two.spacing as u32, extent);
                let region = Region { keep: kept, ..Region::of(around) };
                let entries = of(&params, &layers.base, &layers.toned, &all);
                pixels += self.pass_over(encoder, &stages.layer, &entries, region);
                used = around;

                let blocks = if halves.is_empty() { [0; 4] } else { halved };
                let region = Region { keep: kept, blocks, ..Region::of(needed) };
                let size = region.size();
                if size.0 > 0 && size.1 > 0 {
                    let params = numbers(two, true);
                    let pixels_to_do = gpu.uniform(&region);
                    let mut entries = of(&params, &layers.toned, &smooth.small[0], &all);
                    entries.push((30, pixels_to_do.as_entire_binding()));
                    // One of them works out a block of four, and a block can
                    // begin one pixel before the first of these.
                    let groups = |i: usize| {
                        let early = (region.start[i] + phase[i]) % 2;
                        (region.end[i] - region.start[i] + early).div_ceil(16)
                    };
                    let group = gpu.bind(&stages.halved.get_bind_group_layout(0), &entries);
                    let mut pass = gpu.begin(encoder, &stages.halved);
                    pass.set_bind_group(0, &group, &[]);
                    pass.dispatch_workgroups(groups(0), groups(1), 1);
                    pixels += area(size);
                }
            }
            [] => {}
        }

        // At half size: from one layer to the other and back.
        let mut after = reach(true);
        for (i, step) in halves.iter().enumerate() {
            after -= step.spacing as u32;
            let region = Region { keep: kept_half, ..Region::of(grown(kept_half, after, half)) };
            let params = numbers(step, i + 1 == halves.len());
            let entries = of(&params, &smooth.small[i % 2], &smooth.small[(i + 1) % 2], &all);
            pixels += self.pass_over(encoder, &stages.layer, &entries, region);
        }
        (pixels, [differs, used])
    }
}

/// What has to happen to the picture that was drawn last for it to show `scene`.
fn difference(shown: &Shown, scene: &Scene<'_>) -> Difference {
    let Scene { photo, settings, placement, space, show, headroom } = *scene;
    let was = shown.placement;
    let same = shown.photo == parts_of(photo)
        && shown.space == space
        && shown.show == show
        && show != Show::Probe
        && shown.headroom == headroom
        && was.canvas == placement.canvas
        && was.zoom == placement.zoom;
    if !same {
        return Difference::Everything;
    }
    let by = [0, 1].map(|i| placement.origin[i] - was.origin[i]);
    if shown.settings == *settings {
        if by == [0.0; 2] {
            return Difference::Nothing;
        }
        // Only by whole pixels does every pixel show what another showed before.
        let anchor = |origin: [f32; 2]| origin.map(|v| (v + 0.5).floor());
        let (before, after) = (anchor(was.origin), anchor(placement.origin));
        let whole = (0..2).all(|i| by[i].fract() == 0.0 && after[i] - before[i] == by[i]);
        let near = by.iter().all(|d| d.abs() < 32768.0);
        return if whole && near {
            Difference::Moved(by.map(|d| d as i32))
        } else {
            Difference::Everything
        };
    }
    if by != [0.0; 2] {
        return Difference::Everything;
    }
    changed_places(&shown.settings, settings, photo, show)
        .map_or(Difference::Everything, Difference::Places)
}

/// Where a photo looks different after an edit that only painted with brushes or
/// changed spots: boxes in centred places. `None` after any other edit.
fn changed_places(old: &Settings, new: &Settings, photo: &Photo, show: Show) -> Option<Vec<Area>> {
    if old.masks == new.masks && old.spots == new.spots {
        return None;
    }
    let mut like = old.clone();
    like.masks.clone_from(&new.masks);
    like.spots.clone_from(&new.spots);
    if like != *new {
        return None;
    }
    let mut places = Vec::new();
    if old.masks.len() != new.masks.len() {
        return None;
    }
    let mut strokes = Vec::new();
    for (before, after) in old.masks.iter().zip(&new.masks).filter(|(a, b)| a != b) {
        // The same mask but for what was painted?
        let mut like = before.clone();
        if like.parts.len() != after.parts.len() {
            return None;
        }
        for (part, other) in like.parts.iter_mut().zip(&after.parts) {
            if let (
                pm_edit::Shape::Brush { strokes: from },
                pm_edit::Shape::Brush { strokes: to },
            ) = (&mut part.shape, &other.shape)
            {
                strokes.push((std::mem::replace(from, to.clone()), to.as_slice()));
            }
        }
        if like != *after {
            return None;
        }
    }
    let half = photo.warp(new).half();
    if !strokes.is_empty() {
        // A finer brush can ask for finer maps, and then all of them are new.
        let maps = |settings: &Settings| {
            let plan = Plan::new(photo, settings, half, show);
            let brushes: Vec<&[pm_edit::Stroke]> = plan.brushes.iter().map(|b| b.1).collect();
            (!brushes.is_empty()).then(|| brush::map_size(&brushes, half))
        };
        if let (Some(before), Some(after)) = (maps(old), maps(new))
            && before != after
        {
            return None;
        }
        places.extend(brush::changed_places(&strokes, half));
    }
    if old.spots != new.spots {
        // What is out of focus spreads a spot much further than it is wide.
        if new.blur_amount > 0.0 {
            return None;
        }
        places.extend(repair::changed_places(&old.spots, &new.spots, repair::half_of(photo))?);
    }
    Some(places)
}

/// How many pixels away something can be and still change what a pixel looks
/// like.
fn reach_of(scene: &Scene<'_>, shape: &Shape) -> u32 {
    let Scene { photo, settings, .. } = *scene;
    let plan = Plan::new(photo, settings, shape.half, scene.show);
    let noise = noise_layers(photo, settings, &plan.locals, shape.scale, ((8, 8), [0; 2]));
    let effects = effects_params(photo, scene, &plan, shape.scale, 8);
    // Masks that go by colour look two pixels around.
    let mut reach = 2;
    let mut halves = 0;
    for step in &noise {
        match step.start > 0 {
            true => halves += 2 * step.spacing as u32,
            false => reach += step.spacing as u32,
        }
    }
    // Halving, and blending between the halves afterwards.
    if halves > 0 {
        reach += halves + 4;
    }
    reach + effects_reach(&effects)
}

/// How far the last stage looks around each pixel.
fn effects_reach(effects: &EffectsParams) -> u32 {
    let mut reach = 1;
    if effects.flags & (SHARPEN | DUST) != 0 {
        reach = ((effects.sharpen[1] * 2.5).ceil() as u32).clamp(1, 24);
    }
    if effects.flags & DEFRINGE != 0 {
        reach = reach.max(3);
    }
    reach
}

/// A box of pixels with as many pixels around it as it needs to come out right,
/// as far as the view goes, and the size of that.
fn with_surroundings(rect: Rect, reach: u32, size: (u32, u32)) -> (Rect, (u32, u32)) {
    let all = grown(rect, reach, size);
    (all, (all[2] - all[0], all[3] - all[1]))
}

/// Whether drawing these boxes, with what has to be drawn around them, is
/// quicker than drawing everything.
fn worth_it(rects: &[Rect], reach: u32, size: (u32, u32)) -> bool {
    let drawn = |rect: &Rect| area(with_surroundings(*rect, reach, size).1) as f64;
    rects.iter().map(drawn).sum::<f64>() < WORTH_MOVING * area(size) as f64
}

/// The pixels of a view that show any of some parts of the photo, which are
/// boxes in centred places. Nothing if none of them is in view.
fn pixels_showing(shape: &Shape, places: &[Area], (width, height): (u32, u32)) -> Option<Rect> {
    const STEP: usize = 16;
    if places.is_empty() {
        return None;
    }
    let (params, lens) = (&shape.params, shape.lens());
    let m = params.matrix;
    // Where the corner of a pixel is in the photo, as `geometry.wgsl` finds it.
    let place = |x: u32, y: u32| {
        let (x, y) = (x as f32, y as f32);
        let h = [0, 1, 2].map(|row| m[0][row] * x + m[1][row] * y + m[2][row]);
        let mut at = [h[0] / h[2], h[1] / h[2]];
        if params.lens == 1 {
            let along = (at[0].hypot(at[1]) / params.reach).min(1.0) * 255.0;
            let i = (along as usize).min(254);
            let bend = lens[i][1] + (lens[i + 1][1] - lens[i][1]) * (along - i as f32);
            at = at.map(|v| v * bend);
        }
        (h[2] > 1e-3 && at[0].is_finite() && at[1].is_finite()).then_some(at)
    };
    // Red and blue are read a little to the side of green.
    let apart = |l: &[f32; 4]| (l[0] - l[1]).abs().max((l[2] - l[1]).abs());
    let fringe =
        if params.lens == 1 { lens.iter().map(apart).fold(0.0, f32::max) * 1.5 } else { 0.0 };
    let steps = |length: u32| (0..length).step_by(STEP).chain([length]).collect::<Vec<u32>>();
    let (columns, rows) = (steps(width), steps(height));
    let grid: Vec<Vec<Option<[f32; 2]>>> =
        rows.iter().map(|y| columns.iter().map(|x| place(*x, *y)).collect()).collect();
    let mut found: Option<Rect> = None;
    for j in 0..rows.len() - 1 {
        for i in 0..columns.len() - 1 {
            let corners = [grid[j][i], grid[j][i + 1], grid[j + 1][i], grid[j + 1][i + 1]];
            let shows = match corners {
                [Some(a), Some(b), Some(c), Some(d)] => {
                    let all = [a, b, c, d];
                    let low = |k: usize| all.iter().map(|p| p[k]).fold(f32::MAX, f32::min);
                    let high = |k: usize| all.iter().map(|p| p[k]).fold(f32::MIN, f32::max);
                    // The cell is not quite straight between its corners.
                    let more = fringe + 0.25 * (high(0) - low(0)).max(high(1) - low(1));
                    let cell = [low(0) - more, low(1) - more, high(0) + more, high(1) + more];
                    places.iter().any(|p| repair::overlap(cell, *p))
                }
                // Behind the camera: nothing can be said.
                _ => true,
            };
            if shows {
                let cell = [columns[i], rows[j], columns[i + 1], rows[j + 1]];
                found = Some(found.map_or(cell, |f| {
                    [f[0].min(cell[0]), f[1].min(cell[1]), f[2].max(cell[2]), f[3].max(cell[3])]
                }));
            }
        }
    }
    found
}

/// Copies a box of pixels from a place in one picture to a place in another.
fn copy(
    encoder: &mut wgpu::CommandEncoder,
    (from, [x, y]): (&wgpu::Texture, [u32; 2]),
    (to, [to_x, to_y]): (&wgpu::Texture, [u32; 2]),
    (width, height): (u32, u32),
) {
    if width == 0 || height == 0 {
        return;
    }
    let place = |texture, x, y| wgpu::TexelCopyTextureInfo {
        texture,
        mip_level: 0,
        origin: wgpu::Origin3d { x, y, z: 0 },
        aspect: wgpu::TextureAspect::All,
    };
    let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
    encoder.copy_texture_to_texture(place(from, x, y), place(to, to_x, to_y), size);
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
        // Between half and all of its size, a pixel of the screen covers more
        // than one pixel of the photo. The reads are spread so that together
        // they are as wide as what it covers: one read mixes pixels as a tent
        // two pixels wide does, and a square of `scale` pixels over pixels of
        // one is wider than that by (scale² - 1) / 12, counted as the mean
        // square of the distance. A turned or bent picture near its full size
        // is better off with the careful reading that keeps it sharp.
        let wide = detail && scale > if aligned { 1.0 } else { 1.25 };
        let spread = if wide { ((scale * scale - 1.0) / 12.0).sqrt() } else { 0.0 };
        let params = GeometryParams {
            matrix: to_gpu(&matrix),
            to_uv_x,
            to_uv_y,
            luma: photo.luma_camera,
            level: if detail { 0.0 } else { (scale / 2.0).log2().max(0.0) },
            sharp: u32::from(detail && !aligned && spread == 0.0),
            lens: u32::from(warp.lens.is_some()),
            reach: LENS_REACH,
            blurred: 0,
            spread,
            offset: [0; 2],
            // To the nearest pixel, so that it stays put when the picture all but
            // fits its place.
            anchor: placement.origin.map(|v| (v + 0.5).floor() as i32),
            extent: [0; 2],
            full: photo.full,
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
    (size, phase): ((u32, u32), [u32; 2]),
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
    let extent = [size.0, size.1];
    let half_extent = [0, 1].map(|i| (extent[i] + phase[i]).div_ceil(2));
    let (width, half_width, half_start) = (size.0, half_extent[0], size.0 * size.1);
    // Colour noise alone leaves brightness as it is, and texture counts for
    // nothing while nothing asks for it.
    let planes = match (textured, light != 0.0 || masked[1]) {
        (true, _) => 3,
        (false, true) => 2,
        (false, false) => 1,
    };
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
        // From the third on they are at least four pixels apart.
        let is_half = i >= 2;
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
            planes,
            phase,
            extent,
            half_extent,
            last: 0,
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
        // Sliders can take a colour further out than any camera does. A
        // finished picture keeps the colours it came with.
        ease: if photo.is_mosaic() { color::ease_room(1.5) } else { 0.0 },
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
    let look_to_display =
        color::mul(&space.work_to_display(), &color::invert(&color::work_to_p3()));
    // A finished picture keeps the colours it came with, up to the very edge.
    let [r, g, b] = color::reach(&look_to_display).map(color::ease_room);
    let ease = [r, g, b, if photo.is_mosaic() { 1.0 } else { 0.0 }];
    EffectsParams {
        look_to_display: to_gpu(&look_to_display),
        ease,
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
        offset: [0; 2],
        extent: [0; 2],
    }
}
