//! Made-up photos, and ways to look at what they turn into.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use half::f16;
use pm_edit::{Placement, Settings};
use pm_engine::{Develop, DisplaySpace, Gpu, Photo, Scene, Show, Still, StillRenderer, View};
use pm_profile::ProfileLibrary;
use pm_raw::{Mosaic, Pixels, RawPhoto};

pub const SIZE: (u32, u32) = (600, 400);
/// Half of it.
pub const SMALL: (u32, u32) = (300, 200);
/// As-shot gains, so a grey object records these values divided by them.
pub const GAINS: [f32; 3] = [2.0, 1.0, 1.5];

/// A photo whose balanced linear RGB at each pixel is given by `scene`.
pub fn photo_of(scene: impl Fn(u32, u32) -> [f32; 3], quarter_turns: u32) -> RawPhoto {
    sized(SIZE, scene, quarter_turns)
}

/// The same scene at half the size, with a quarter of the work, for tests that do not
/// depend on single pixels. Without a graphics card, drawing takes nearly all their time.
pub fn small_photo_of(scene: impl Fn(u32, u32) -> [f32; 3], quarter_turns: u32) -> RawPhoto {
    sized(SMALL, |x, y| scene(x * 2, y * 2), quarter_turns)
}

fn sized(
    (width, height): (u32, u32),
    scene: impl Fn(u32, u32) -> [f32; 3],
    quarter_turns: u32,
) -> RawPhoto {
    let cfa = [0, 1, 1, 2];
    let samples = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .map(|(x, y)| {
            let c = cfa[((y & 1) * 2 + (x & 1)) as usize] as usize;
            let level = (scene(x, y)[c] / GAINS[c]).clamp(0.0, 1.0);
            (512.0 + level * 15000.0) as u16
        })
        .collect();
    RawPhoto {
        width,
        height,
        pixels: Pixels::Mosaic(Mosaic {
            samples,
            cfa,
            black: [512.0; 4],
            white: [15512.0; 4],
            full: [15512.0; 4],
        }),
        wb: GAINS,
        xyz_to_cam: [
            [0.8532, -0.0701, -0.1167],
            [-0.4095, 1.1879, 0.2508],
            [-0.0797, 0.2424, 0.7010],
        ],
        quarter_turns,
        reduced: 1.0,
        info: Default::default(),
    }
}

/// The sensor data of a made-up photo.
pub fn samples(raw: &mut RawPhoto) -> &mut Vec<u16> {
    match &mut raw.pixels {
        Pixels::Mosaic(mosaic) => &mut mosaic.samples,
        _ => unreachable!("made-up photos are mosaics"),
    }
}

/// Smooth in brightness and colour, like most of a real photo.
pub fn gradient(x: u32, y: u32) -> [f32; 3] {
    let (u, v) = (x as f32 / SIZE.0 as f32, y as f32 / SIZE.1 as f32);
    [0.02 + 0.3 * u, 0.02 + 0.2 * v, 0.05 + 0.15 * (1.0 - u)]
}

pub struct Studio {
    pub gpu: Gpu,
    pub stills: StillRenderer,
    pub profiles: Arc<ProfileLibrary>,
}

/// The one that every test draws with, like everything in the app does. `None` without
/// a GPU.
pub fn studio() -> Option<&'static Studio> {
    static STUDIO: OnceLock<Option<Studio>> = OnceLock::new();
    STUDIO.get_or_init(another_studio).as_ref()
}

/// One of its own, for a test that changes how it works. Slow, as all its steps are
/// built again.
pub fn another_studio() -> Option<Studio> {
    let gpu = Gpu::for_tests()?;
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("profiles");
    let _ = std::fs::remove_dir_all(&folder);
    let profiles = Arc::new(ProfileLibrary::open(&folder));
    let develop = Develop::new(&gpu, profiles.clone());
    Some(Studio { stills: StillRenderer::new(&gpu, Arc::new(develop)), gpu, profiles })
}

impl Studio {
    pub fn load(&self, raw: &RawPhoto) -> Photo {
        let mut photo = self.stills.develop.load(raw);
        self.stills.develop.add_detail(&mut photo, None);
        photo
    }

    pub fn still(&self, photo: &Photo, settings: &Settings) -> Still {
        self.stills.render(photo, settings, DisplaySpace::Srgb).unwrap()
    }
}

pub fn pixel(rgb: &[u8], width: u32, x: u32, y: u32) -> [i32; 3] {
    let at = ((y * width + x) * 3) as usize;
    [rgb[at], rgb[at + 1], rgb[at + 2]].map(i32::from)
}

/// Draws at full size the way the window does, with some space around it.
pub fn on_screen(
    studio: &Studio,
    view: &mut View,
    photo: &Photo,
    settings: &Settings,
    margin: u32,
) -> Vec<[i32; 3]> {
    showing(studio, view, photo, settings, margin, Show::Picture)
}

/// The same for something other than the finished picture.
pub fn showing(
    studio: &Studio,
    view: &mut View,
    photo: &Photo,
    settings: &Settings,
    margin: u32,
    show: Show,
) -> Vec<[i32; 3]> {
    let gpu = &studio.gpu;
    let canvas = photo.canvas(settings);
    let (width, height) = (canvas.width as u32, canvas.height as u32);
    let area = (width + 2 * margin, height + 2 * margin);
    let target = gpu.photo_target(area);
    let room = [area.0 as f32, area.1 as f32];
    let placement = Placement::fitted(photo.canvas(settings), room, margin as f32);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let scene =
        Scene { photo, settings, placement, space: DisplaySpace::Srgb, show, headroom: 0.0 };
    studio.stills.develop.render(&mut encoder, view, &scene, &target);
    gpu.submit(encoder);
    let value = |p: &[u8], i: usize| f16::from_le_bytes([p[i], p[i + 1]]).to_f32();
    let bytes = gpu.read_texture(&target).unwrap();
    let pixels = bytes.as_chunks::<8>().0;
    (0..height)
        .flat_map(|y| {
            let start = ((y + margin) * area.0 + margin) as usize;
            &pixels[start..start + width as usize]
        })
        .map(|p| [0, 2, 4].map(|i| (value(p, i) * 255.0).round() as i32))
        .collect()
}

pub fn difference(a: &Still, b: &Still) -> f32 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let sum: u64 = a.rgb.iter().zip(&b.rgb).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
    sum as f32 / a.rgb.len() as f32
}
