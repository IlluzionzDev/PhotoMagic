use std::sync::{Arc, Mutex, PoisonError};

use pm_edit::{Canvas, LensCurve, Settings, Warp, WhiteBalance};
use pm_profile::{Lens, LensDatabase, Shot};
use pm_raw::PhotoInfo;

use crate::color;
use crate::develop::DemosaicParams;
use crate::fill::Fills;
use crate::found::Maps;
use crate::measure::Measurements;

/// Dimensions as stored, and the turns needed to show the photo upright.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frame {
    pub width: u32,
    pub height: u32,
    pub quarter_turns: u32,
}

/// Two rows of an affine map.
pub(crate) type Rows = [[f64; 3]; 2];

/// Takes a map to a picture that was turned clockwise, as fractions of its
/// size, back to the picture before it was turned.
pub(crate) fn unturned([u, v]: Rows, quarter_turns: u32) -> Rows {
    let flip = |row: [f64; 3]| [-row[0], -row[1], 1.0 - row[2]];
    match quarter_turns % 4 {
        1 => [v, flip(u)],
        2 => [flip(u), flip(v)],
        3 => [flip(v), u],
        _ => [u, v],
    }
}

pub(crate) fn scaled([u, v]: Rows, x: f64, y: f64) -> Rows {
    [u.map(|n| n * x), v.map(|n| n * y)]
}

impl Frame {
    pub fn turned(self, turns: u32) -> Self {
        Self { quarter_turns: (self.quarter_turns + turns) % 4, ..self }
    }

    pub fn size(&self) -> (u32, u32) {
        if self.quarter_turns % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }
}

/// The camera's own rendering, shown until the RAW is ready.
pub struct PreviewImage {
    pub(crate) frame: Frame,
    pub(crate) texture: wgpu::TextureView,
}

/// What is known about the lens a photo was taken with.
struct Optics {
    make: String,
    model: String,
    shot: Option<Shot>,
    /// The lens found from the photo's own details.
    found: Option<(String, Arc<LensCurve>)>,
    /// The last lens chosen by hand.
    chosen: Mutex<Option<(String, Option<Arc<LensCurve>>)>>,
}

impl Optics {
    fn new(info: &PhotoInfo) -> Self {
        let (make, model) = (info.capture.make.clone(), info.capture.model.clone());
        let database = LensDatabase::bundled();
        let shot = info.focal_length.filter(|f| *f > 0.0).map(|focal| Shot {
            focal,
            aperture: info.aperture,
            crop: database.crop(&make, &model).unwrap_or(1.5),
        });
        let found = shot.and_then(|shot| {
            let lens = database.find(&make, &model, &info.lens)?;
            Some((lens.name.clone(), Arc::new(lens.curve(shot))))
        });
        Self { make, model, shot, found, chosen: Mutex::default() }
    }

    fn focal(&self) -> Option<f32> {
        // Half the diagonal of a 36 × 24 mm frame.
        self.shot.map(|shot| shot.focal * shot.crop / 21.633)
    }

    fn curve(&self, chosen: Option<&str>) -> Option<Arc<LensCurve>> {
        let Some(name) = chosen else { return self.found.as_ref().map(|f| f.1.clone()) };
        let mut last = self.chosen.lock().unwrap_or_else(PoisonError::into_inner);
        if last.as_ref().is_none_or(|(n, _)| n != name) {
            let lens = LensDatabase::bundled().named(name);
            let curve = lens.zip(self.shot).map(|(lens, shot)| Arc::new(lens.curve(shot)));
            *last = Some((name.to_owned(), curve));
        }
        last.as_ref().and_then(|(_, curve)| curve.clone())
    }
}

/// The focal length in half diagonals of the sensor, and what the lens does, as
/// far as a photo's details tell.
pub fn lens_of(info: &PhotoInfo) -> (Option<f32>, Option<Arc<LensCurve>>) {
    let optics = Optics::new(info);
    (optics.focal(), optics.found.map(|(_, curve)| curve))
}

/// A decoded photo on the GPU.
///
/// Every photo has a half-size image, which is enough whenever it is fitted to
/// the screen. Full resolution takes four times the memory, so only the photo
/// being worked on should have it: see [`crate::Develop::add_detail`].
pub struct Photo {
    /// Tells photos apart when deciding what has to be drawn again.
    pub(crate) id: u64,
    pub(crate) frame: Frame,
    pub(crate) source: Source,
    pub(crate) half: wgpu::TextureView,
    pub(crate) detail: Option<wgpu::Texture>,
    pub(crate) analysis: wgpu::TextureView,
    pub(crate) haze: wgpu::TextureView,
    pub(crate) spill: wgpu::TextureView,
    pub(crate) luma_camera: [f32; 4],
    pub(crate) wb: [f32; 3],
    /// The white-balanced level at which each colour of the sensor is full,
    /// then 1. All 0 for a photo that is not a sensor's mosaic.
    pub(crate) full: [f32; 4],
    pub(crate) xyz_to_cam: [[f32; 3]; 3],
    pub(crate) measured: Arc<Measurements>,
    /// Where things are that masks are about.
    pub(crate) maps: Option<Maps>,
    /// What is in the place of things that were removed.
    pub(crate) fills: Option<Fills>,
    optics: Arc<Optics>,
}

/// The photo as its file holds it, from which full resolution is made.
#[derive(Clone)]
pub(crate) struct Source {
    pub view: wgpu::TextureView,
    pub params: wgpu::Buffer,
    /// Bytes for each pixel.
    pub texel: u32,
    /// Whether it needs demosaicing.
    pub is_mosaic: bool,
    /// How the mosaic is to be read, to change how much noise stays in it.
    pub mosaic: Option<DemosaicParams>,
    pub clean: Option<Clean>,
}

/// The samples of a photo without their noise, on the GPU.
#[derive(Clone)]
pub struct Clean(pub(crate) wgpu::TextureView);

pub(crate) struct Parts {
    pub frame: Frame,
    pub source: Source,
    pub half: wgpu::TextureView,
    pub analysis: wgpu::TextureView,
    pub haze: wgpu::TextureView,
    pub spill: wgpu::TextureView,
    pub luma_camera: [f32; 4],
    pub measured: Measurements,
}

/// The white-balanced level at which each colour of a sensor is full, then 1.
fn full_levels(raw: &pm_raw::RawPhoto) -> [f32; 4] {
    let Some(mosaic) = raw.mosaic() else { return [0.0; 4] };
    let mut full = [f32::MAX, f32::MAX, f32::MAX, 1.0];
    for kind in 0..4 {
        let colour = mosaic.cfa[kind] as usize % 3;
        let part = (mosaic.full[kind] - mosaic.black[kind])
            / (mosaic.white[kind] - mosaic.black[kind]).max(1.0);
        full[colour] = full[colour].min(part * raw.wb[colour]);
    }
    full
}

impl Source {
    /// Without clean samples nothing reads them, but something has to be there.
    pub fn clean(&self) -> &wgpu::TextureView {
        self.clean.as_ref().map_or(&self.view, |clean| &clean.0)
    }
}

impl Photo {
    pub(crate) fn next_id() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn new(raw: &pm_raw::RawPhoto, parts: Parts) -> Self {
        Self {
            id: Self::next_id(),
            frame: parts.frame,
            source: parts.source,
            half: parts.half,
            detail: None,
            analysis: parts.analysis,
            haze: parts.haze,
            spill: parts.spill,
            luma_camera: parts.luma_camera,
            wb: raw.wb,
            full: full_levels(raw),
            xyz_to_cam: raw.xyz_to_cam,
            measured: Arc::new(parts.measured),
            maps: None,
            fills: None,
            optics: Arc::new(Optics::new(&raw.info)),
        }
    }

    /// The same photo for use on another thread. It shares the memory, but
    /// comes without full resolution.
    pub fn share(&self) -> Self {
        Self {
            id: self.id,
            frame: self.frame,
            source: self.source.clone(),
            half: self.half.clone(),
            detail: None,
            analysis: self.analysis.clone(),
            haze: self.haze.clone(),
            spill: self.spill.clone(),
            luma_camera: self.luma_camera,
            wb: self.wb,
            full: self.full,
            xyz_to_cam: self.xyz_to_cam,
            measured: self.measured.clone(),
            maps: self.maps.clone(),
            fills: self.fills.clone(),
            optics: self.optics.clone(),
        }
    }

    /// Size once turned upright, plus any extra quarter turns.
    pub fn size(&self, turns: u32) -> (u32, u32) {
        self.frame.turned(turns).size()
    }

    /// From a centred place, in halves of the photo's diagonal, to the photo as it
    /// is stored, in fractions.
    pub(crate) fn stored(&self, half: [f64; 2]) -> Rows {
        let across = [[0.5 / half[0], 0.0, 0.5], [0.0, 0.5 / half[1], 0.5]];
        unturned(across, self.frame.quarter_turns)
    }

    /// Whether noise can be taken out of its samples.
    pub fn is_mosaic(&self) -> bool {
        self.source.is_mosaic
    }

    /// How much of the samples without noise it shows, from 0 to 1.
    pub fn denoised(&self) -> f32 {
        self.source.mosaic.map_or(0.0, |m| m.clean[0])
    }

    /// Its samples without noise, if it has them.
    pub fn clean(&self) -> Option<Clean> {
        self.source.clean.clone()
    }

    pub fn has_detail(&self) -> bool {
        self.detail.is_some()
    }

    /// Gives up full resolution, so its memory can serve another photo.
    pub fn take_detail(&mut self) -> Option<wgpu::Texture> {
        self.detail.take()
    }

    /// GPU memory in use, or needed once full resolution is added.
    pub fn bytes(&self, with_detail: bool) -> u64 {
        let pixels = u64::from(self.frame.width) * u64::from(self.frame.height);
        // The source, then a quarter of the pixels plus a third for its mips.
        let sources = 1 + u64::from(self.source.clean.is_some());
        let layers =
            [self.maps.as_ref().map(|m| &m.texture), self.fills.as_ref().map(|f| &f.texture)];
        pixels * u64::from(self.source.texel) * sources
            + pixels / 4 * 8 * 4 / 3
            + layers
                .iter()
                .flatten()
                .map(|view| {
                    let size = view.texture().size();
                    let area = u64::from(size.width) * u64::from(size.height);
                    area * u64::from(size.depth_or_array_layers) * 8
                })
                .sum::<u64>()
            + if with_detail { pixels * 8 } else { 0 }
    }

    /// The white balance chosen by the camera.
    pub fn as_shot(&self) -> WhiteBalance {
        color::gains_to_light(&self.xyz_to_cam, self.wb)
    }

    /// Channel gains relative to the camera's own white balance.
    pub(crate) fn balance(&self, wanted: Option<WhiteBalance>) -> [f32; 3] {
        let Some(light) = wanted else { return [1.0; 3] };
        let gains = color::light_to_gains(&self.xyz_to_cam, light);
        std::array::from_fn(|i| gains[i] / self.wb[i])
    }

    /// The white balance that would turn a colour from this photo grey.
    pub(crate) fn neutral_light(&self, rgb: [f32; 3]) -> Option<WhiteBalance> {
        if rgb.iter().any(|v| *v < 1e-4) {
            return None;
        }
        let gains = std::array::from_fn(|i| self.wb[i] * rgb[1] / rgb[i]);
        Some(color::gains_to_light(&self.xyz_to_cam, gains))
    }

    /// The whole picture, or the cropped part of it, ready to be placed.
    pub fn canvas(&self, settings: &Settings) -> Canvas {
        Canvas::cropped(self.size(settings.turns), settings.crop)
    }

    /// The lens recognised from the photo's details, if it has been measured.
    pub fn lens(&self) -> Option<&str> {
        self.optics.found.as_ref().map(|f| f.0.as_str())
    }

    /// Lenses that could have been on this camera, for choosing by hand.
    pub fn possible_lenses(&self) -> Vec<&'static Lens> {
        let database = LensDatabase::bundled();
        let mut lenses: Vec<_> = database.fitting(&self.optics.make, &self.optics.model).collect();
        lenses.sort_by(|a, b| a.name.cmp(&b.name));
        lenses.dedup_by(|a, b| a.name == b.name);
        lenses
    }

    /// The focal length in half diagonals of the sensor.
    pub(crate) fn focal(&self) -> Option<f32> {
        self.optics.focal()
    }

    pub(crate) fn lens_curve(&self, settings: &Settings) -> Option<Arc<LensCurve>> {
        self.optics.curve(settings.lens.as_deref())
    }

    /// Lens and perspective corrections, for the photo before extra turns.
    pub fn warp(&self, settings: &Settings) -> Warp {
        let lens = self.lens_curve(settings);
        Warp::new(settings, self.size(0), self.focal(), lens.as_deref())
    }

    /// Lens corrections alone, for drawing lines on the photo. Moving between the
    /// photo as shown and as stored then does not depend on the lines.
    pub fn lens_warp(&self, settings: &Settings) -> Warp {
        let blank = Settings::untouched();
        self.warp(&Settings {
            lens_corrections: settings.lens_corrections,
            lens: settings.lens.clone(),
            lens_distortion: settings.lens_distortion,
            distortion: settings.distortion,
            ..blank
        })
    }

    /// Exposure and the other light sliders, set from what is in the photo.
    pub fn auto_light(&self, settings: &Settings) -> Settings {
        self.measured.auto_light(settings)
    }

    /// How bright the photo looks on the whole with these settings, from 0 to 1.
    /// Goes by the exposure alone, so it compares photos of the same place.
    pub fn brightness(&self, settings: &Settings) -> f32 {
        self.measured.brightness(settings.exposure)
    }

    /// The exposure that makes the photo as bright as another one.
    pub fn match_light(&self, settings: &Settings, brightness: f32) -> Settings {
        let exposure = self.measured.exposure_for(brightness);
        Settings { exposure: (exposure * 100.0).round() / 100.0 + 0.0, ..settings.clone() }
    }

    /// Works out how the camera was tilted from the lines in the photo, if the
    /// settings ask for it and it is not known yet.
    pub fn measure_upright(&self, settings: &mut Settings) {
        if settings.needs_measuring() {
            let lens = self.lens_curve(settings);
            let angles = crate::upright::solve(
                &self.measured.grey,
                self.frame,
                settings,
                self.focal(),
                lens.as_deref(),
            );
            settings.upright.angles = Some(angles);
        }
    }
}
