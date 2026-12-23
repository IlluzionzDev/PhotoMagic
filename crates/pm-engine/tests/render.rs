//! Renders made-up photos and checks the pixels. Skipped without a GPU.

use half::f16;
use pm_edit::{Crop, Placement, Settings, WhiteBalance};
use pm_engine::{Develop, DisplaySpace, Gpu, Photo, StillRenderer};
use pm_raw::RawPhoto;

const SIZE: (u32, u32) = (600, 400);
/// As-shot gains, so a grey object records these values divided by them.
const GAINS: [f32; 3] = [2.0, 1.0, 1.5];

fn gpu() -> Option<Gpu> {
    let gpu = Gpu::headless().ok();
    if gpu.is_none() {
        eprintln!("skipped: no GPU here");
    }
    gpu
}

/// A photo whose balanced linear RGB at each pixel is given by `scene`.
fn photo_of(scene: impl Fn(u32, u32) -> [f32; 3], quarter_turns: u32) -> RawPhoto {
    let cfa = [0, 1, 1, 2];
    let samples = (0..SIZE.1)
        .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
        .map(|(x, y)| {
            let c = cfa[((y & 1) * 2 + (x & 1)) as usize] as usize;
            let level = (scene(x, y)[c] / GAINS[c]).clamp(0.0, 1.0);
            (512.0 + level * 15000.0) as u16
        })
        .collect();
    RawPhoto {
        width: SIZE.0,
        height: SIZE.1,
        samples,
        cfa,
        black: [512.0; 4],
        white: [15512.0; 4],
        wb: GAINS,
        xyz_to_cam: [
            [0.8532, -0.0701, -0.1167],
            [-0.4095, 1.1879, 0.2508],
            [-0.0797, 0.2424, 0.7010],
        ],
        quarter_turns,
        info: Default::default(),
    }
}

/// Smooth in brightness and colour, like most of a real photo.
fn gradient(x: u32, y: u32) -> [f32; 3] {
    let (u, v) = (x as f32 / SIZE.0 as f32, y as f32 / SIZE.1 as f32);
    [0.02 + 0.3 * u, 0.02 + 0.2 * v, 0.05 + 0.15 * (1.0 - u)]
}

fn load(renderer: &StillRenderer, raw: &RawPhoto) -> Photo {
    let mut photo = renderer.develop.load(raw);
    renderer.develop.add_detail(&mut photo, None);
    photo
}

fn pixel(rgb: &[u8], width: u32, x: u32, y: u32) -> [i32; 3] {
    let at = ((y * width + x) * 3) as usize;
    [rgb[at], rgb[at + 1], rgb[at + 2]].map(i32::from)
}

/// Draws the way the window does.
fn on_screen(gpu: &Gpu, photo: &Photo, settings: &Settings, area: (u32, u32)) -> Vec<[i32; 3]> {
    let develop = Develop::new(gpu, DisplaySpace::Srgb);
    let target = gpu.photo_target(area);
    let placement = Placement::fitted(photo.canvas(settings), [area.0 as f32, area.1 as f32], 0.0);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let view = target.create_view(&Default::default());
    develop.render(&mut encoder, photo, settings, &placement, &view, area);
    gpu.queue.submit([encoder.finish()]);
    let value = |p: &[u8], i: usize| f16::from_le_bytes([p[i], p[i + 1]]).to_f32();
    gpu.read_texture(&target)
        .unwrap()
        .as_chunks::<8>()
        .0
        .iter()
        .map(|p| [0, 2, 4].map(|i| (value(p, i) * 255.0).round() as i32))
        .collect()
}

#[test]
fn grey_stays_grey_until_white_balance_changes() {
    let Some(gpu) = gpu() else { return };
    let renderer = StillRenderer::new(&gpu, DisplaySpace::Srgb);
    let photo = load(&renderer, &photo_of(|_, _| [0.18; 3], 0));
    let middle = |settings: &Settings| {
        pixel(&renderer.render(&photo, settings).unwrap().rgb, SIZE.0, 300, 200)
    };
    let [r, g, b] = middle(&Settings::default());
    assert!((r - g).abs() <= 1 && (b - g).abs() <= 1, "{r} {g} {b}");

    // Choosing the camera's own light by hand changes nothing.
    let shot = photo.as_shot();
    let same = middle(&Settings { white_balance: Some(shot), ..Default::default() });
    assert!((0..3).all(|i| (same[i] - [r, g, b][i]).abs() <= 1), "{same:?}");
    let warmer = WhiteBalance { kelvin: shot.kelvin * 1.3, ..shot };
    let warm = middle(&Settings { white_balance: Some(warmer), ..Default::default() });
    assert!(warm[0] > warm[2] + 10, "{warm:?}");
}

#[test]
fn the_picker_makes_what_it_is_pointed_at_grey() {
    let Some(gpu) = gpu() else { return };
    let renderer = StillRenderer::new(&gpu, DisplaySpace::Srgb);
    // Grey card on the right, lit by warm light the camera did not correct.
    let warm = [0.30, 0.20, 0.10];
    for turns in 0..4 {
        let scene = |x: u32, _| if x > 450 { warm } else { [0.1, 0.3, 0.1] };
        let photo = load(&renderer, &photo_of(scene, turns));
        // The card is on the right of the stored photo; follow it as it turns.
        let (w, h) = photo.size(0);
        let at = match turns {
            1 => [w as f32 / 2.0, h as f32 - 40.0],
            2 => [40.0, h as f32 / 2.0],
            3 => [w as f32 / 2.0, 40.0],
            _ => [w as f32 - 40.0, h as f32 / 2.0],
        };
        let light = renderer.develop.pick_neutral(&photo, 0, at).unwrap().expect("a colour");
        let settings = Settings { white_balance: Some(light), ..Default::default() };
        let still = renderer.render(&photo, &settings).unwrap();
        let [r, g, b] = pixel(&still.rgb, still.width, at[0] as u32, at[1] as u32);
        assert!((r - g).abs() <= 2 && (b - g).abs() <= 2, "turned {turns}: {r} {g} {b}");
    }
}

#[test]
fn blown_highlights_stay_white_whatever_the_white_balance() {
    let Some(gpu) = gpu() else { return };
    let renderer = StillRenderer::new(&gpu, DisplaySpace::Srgb);
    let photo = load(&renderer, &photo_of(|_, _| [9.0; 3], 0));
    for kelvin in [3000.0, 12000.0] {
        let white_balance = Some(WhiteBalance { kelvin, tint: 0.0 });
        let settings = Settings { white_balance, ..Default::default() };
        let still = renderer.render(&photo, &settings).unwrap();
        assert_eq!(pixel(&still.rgb, SIZE.0, 300, 200), [255; 3], "{kelvin}");
    }
}

#[test]
fn a_crop_exports_exactly_those_pixels() {
    let Some(gpu) = gpu() else { return };
    let renderer = StillRenderer::new(&gpu, DisplaySpace::Srgb);
    let photo = load(&renderer, &photo_of(gradient, 0));
    let whole = renderer.render(&photo, &Settings::default()).unwrap();
    assert_eq!((whole.width, whole.height), SIZE);
    // 150 to 450 across, 100 to 300 down.
    let crop = Crop { width: 0.5, height: 0.5, ..Crop::FULL };
    let settings = Settings { crop: Some(crop), ..Default::default() };
    let part = renderer.render(&photo, &settings).unwrap();
    assert_eq!((part.width, part.height), (300, 200));
    for (x, y) in [(0, 0), (299, 0), (0, 199), (150, 77), (299, 199)] {
        let a = pixel(&part.rgb, 300, x, y);
        let b = pixel(&whole.rgb, 600, x + 150, y + 100);
        assert!((0..3).all(|i| (a[i] - b[i]).abs() <= 2), "{x},{y}: {a:?} {b:?}");
    }
}

#[test]
fn tiles_join_without_seams() {
    let Some(gpu) = gpu() else { return };
    let renderer = StillRenderer::new(&gpu, DisplaySpace::Srgb);
    // Large enough for several tiles.
    let mut raw = photo_of(gradient, 0);
    let (width, height) = (4200u32, 2200u32);
    let flat = photo_of(|_, _| [0.2, 0.1, 0.05], 0);
    raw.samples = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .map(|(x, y)| flat.samples[((y % 2) * SIZE.0 + x % 2) as usize])
        .collect();
    (raw.width, raw.height) = (width, height);
    let photo = load(&renderer, &raw);
    let crop = Some(Crop::FULL.with_angle(3.0, (width, height)));
    let still = renderer.render(&photo, &Settings { crop, ..Default::default() }).unwrap();
    let first = pixel(&still.rgb, still.width, 5, 5);
    for y in (0..still.height).step_by(7) {
        for x in (0..still.width).step_by(5) {
            let here = pixel(&still.rgb, still.width, x, y);
            assert!((0..3).all(|i| (here[i] - first[i]).abs() <= 2), "{x},{y}: {here:?}");
        }
    }
}

#[test]
fn the_screen_and_the_export_agree() {
    let Some(gpu) = gpu() else { return };
    let renderer = StillRenderer::new(&gpu, DisplaySpace::Srgb);
    for turns in 0..4 {
        let photo = load(&renderer, &photo_of(gradient, turns));
        let size = photo.size(1);
        let settings = Settings {
            white_balance: Some(WhiteBalance { kelvin: 6200.0, tint: 8.0 }),
            exposure: 0.4,
            contrast: 20.0,
            shadows: 50.0,
            highlights: -40.0,
            clarity: 30.0,
            vibrance: 25.0,
            curve: vec![[0.0, 0.0].into(), [0.3, 0.4].into(), [1.0, 1.0].into()],
            turns: 1,
            crop: Some(Crop { width: 0.6, height: 0.6, ..Crop::FULL }.with_angle(4.0, size)),
            ..Default::default()
        };
        let still = renderer.render(&photo, &settings).unwrap();
        // Shown at exactly the exported size, so pixels correspond one to one.
        let screen = on_screen(&gpu, &photo, &settings, (still.width, still.height));
        let mut worst = 0;
        for (a, b) in screen.iter().zip(still.rgb.as_chunks::<3>().0) {
            worst = (0..3).map(|i| (a[i] - i32::from(b[i])).abs()).max().unwrap().max(worst);
        }
        assert!(worst <= 2, "turned {turns}: differs by up to {worst} levels");
    }
}

/// Rings that get finer towards the edge. They are pure grey, so any colour in
/// the result was invented while filling in the sensor's mosaic.
fn rings(x: u32, y: u32) -> [f32; 3] {
    let (x, y) = (x as f32 - 300.0, y as f32 - 200.0);
    let grey = 0.2 + 0.12 * ((x * x + y * y) * std::f32::consts::PI * 0.32 / 300.0).cos();
    [grey; 3]
}

#[test]
fn fine_grey_detail_stays_grey_and_sharp() {
    let Some(gpu) = gpu() else { return };
    let renderer = StillRenderer::new(&gpu, DisplaySpace::Srgb);
    let photo = load(&renderer, &photo_of(rings, 0));
    let still = renderer.render(&photo, &Settings::default()).unwrap();
    // What each level of grey becomes, from a flat photo of it.
    let expected: Vec<i32> = [0.08, 0.14, 0.20, 0.26, 0.32]
        .map(|grey| {
            let flat = load(&renderer, &photo_of(|_, _| [grey; 3], 0));
            pixel(&renderer.render(&flat, &Settings::default()).unwrap().rgb, SIZE.0, 300, 200)[1]
        })
        .into();
    let expected = |grey: f32| {
        let at = ((grey - 0.08) / 0.06).clamp(0.0, 3.999);
        let (i, f) = (at as usize, at.fract());
        expected[i] as f32 * (1.0 - f) + expected[i + 1] as f32 * f
    };
    let (mut colour, mut error, mut count) = (0.0, 0.0, 0.0);
    for y in 8..SIZE.1 - 8 {
        for x in 8..SIZE.0 - 8 {
            let [r, g, b] = pixel(&still.rgb, SIZE.0, x, y).map(|v| v as f32);
            colour += (r - g).abs() + (b - g).abs();
            error += (g - expected(rings(x, y)[1])).abs();
            count += 1.0;
        }
    }
    // The simpler filters used before scored 17.6 and 4.5.
    let (colour, error) = (colour / count, error / count);
    assert!(colour < 9.0 && error < 2.7, "false colour {colour:.2}, error in green {error:.2}");
}
