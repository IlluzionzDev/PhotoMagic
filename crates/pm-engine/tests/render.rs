//! Renders made-up photos and checks the pixels. Skipped without a GPU.

use std::sync::Arc;

use half::f16;
use pm_edit::{
    Crop, Placement, PointColour, Profile, Settings, Slider, Upright, UprightMode, WhiteBalance,
};
use pm_engine::{Develop, DisplaySpace, Gpu, Photo, Scene, Show, Still, StillRenderer, View};
use pm_profile::ProfileLibrary;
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
        reduced: 1.0,
        info: Default::default(),
    }
}

/// Smooth in brightness and colour, like most of a real photo.
fn gradient(x: u32, y: u32) -> [f32; 3] {
    let (u, v) = (x as f32 / SIZE.0 as f32, y as f32 / SIZE.1 as f32);
    [0.02 + 0.3 * u, 0.02 + 0.2 * v, 0.05 + 0.15 * (1.0 - u)]
}

struct Studio {
    gpu: Gpu,
    stills: StillRenderer,
}

/// `None` without a GPU.
fn studio() -> Option<Studio> {
    let gpu = gpu()?;
    let develop = Develop::new(&gpu, Arc::new(ProfileLibrary::builtin()));
    Some(Studio { stills: StillRenderer::new(&gpu, Arc::new(develop)), gpu })
}

impl Studio {
    fn load(&self, raw: &RawPhoto) -> Photo {
        load(&self.stills, raw)
    }

    fn still(&self, photo: &Photo, settings: &Settings) -> Still {
        self.stills.render(photo, settings, DisplaySpace::Srgb).unwrap()
    }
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

/// Draws at full size the way the window does, with some space around it.
fn on_screen(
    studio: &Studio,
    view: &mut View,
    photo: &Photo,
    settings: &Settings,
    margin: u32,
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
        Scene { photo, settings, placement, space: DisplaySpace::Srgb, show: Show::Picture };
    studio.stills.develop.render(&mut encoder, view, &scene, &target);
    gpu.queue.submit([encoder.finish()]);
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

#[test]
fn grey_stays_grey_until_white_balance_changes() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(|_, _| [0.18; 3], 0));
    let middle = |settings: &Settings| pixel(&studio.still(&photo, settings).rgb, SIZE.0, 300, 200);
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
    let Some(studio) = studio() else { return };
    // Grey card on the right, lit by warm light the camera did not correct.
    let warm = [0.30, 0.20, 0.10];
    for turns in 0..4 {
        let scene = |x: u32, _| if x > 450 { warm } else { [0.1, 0.3, 0.1] };
        let photo = studio.load(&photo_of(scene, turns));
        // The card is on the right of the stored photo; follow it as it turns.
        let (w, h) = photo.size(0);
        let at = match turns {
            1 => [w as f32 / 2.0, h as f32 - 40.0],
            2 => [40.0, h as f32 / 2.0],
            3 => [w as f32 / 2.0, 40.0],
            _ => [w as f32 - 40.0, h as f32 / 2.0],
        };
        let light = studio
            .stills
            .develop
            .pick_neutral(&photo, &Settings::default(), at)
            .unwrap()
            .expect("a colour");
        let settings = Settings { white_balance: Some(light), ..Default::default() };
        let still = studio.still(&photo, &settings);
        let [r, g, b] = pixel(&still.rgb, still.width, at[0] as u32, at[1] as u32);
        assert!((r - g).abs() <= 2 && (b - g).abs() <= 2, "turned {turns}: {r} {g} {b}");
    }
}

#[test]
fn blown_highlights_stay_white_whatever_the_white_balance() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(|_, _| [9.0; 3], 0));
    for kelvin in [3000.0, 12000.0] {
        let white_balance = Some(WhiteBalance { kelvin, tint: 0.0 });
        let settings = Settings { white_balance, ..Default::default() };
        let still = studio.still(&photo, &settings);
        assert_eq!(pixel(&still.rgb, SIZE.0, 300, 200), [255; 3], "{kelvin}");
    }
}

/// A sun too bright for the sensor, in a yellow sky, brought back down.
#[test]
fn a_blown_sun_is_no_grey_hole_in_the_sky() {
    let Some(studio) = studio() else { return };
    let sky = |x: u32, y: u32| {
        let distance = (x as f32 - 300.0).hypot(y as f32 - 200.0);
        [1.0, 0.9, 0.5].map(|c| c * 0.3 * (400.0 / (distance + 60.0)))
    };
    let photo = studio.load(&photo_of(sky, 0));
    let settings = Settings { exposure: -2.0, highlights: -100.0, ..Default::default() };
    let still = studio.still(&photo, &settings);
    let yellowness = |x: u32| {
        let [r, _, b] = pixel(&still.rgb, SIZE.0, x, 200);
        r - b
    };
    let (sky, sun) = (yellowness(60), yellowness(300));
    assert!(sky > 40 && sun * 2 > sky, "sky {sky}, sun {sun}");
}

#[test]
fn a_crop_exports_exactly_those_pixels() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(gradient, 0));
    let whole = studio.still(&photo, &Settings::default());
    assert_eq!((whole.width, whole.height), SIZE);
    // 150 to 450 across, 100 to 300 down.
    let crop = Crop { width: 0.5, height: 0.5, ..Crop::FULL };
    let settings = Settings { crop: Some(crop), ..Default::default() };
    let part = studio.still(&photo, &settings);
    assert_eq!((part.width, part.height), (300, 200));
    for (x, y) in [(0, 0), (299, 0), (0, 199), (150, 77), (299, 199)] {
        let a = pixel(&part.rgb, 300, x, y);
        let b = pixel(&whole.rgb, 600, x + 150, y + 100);
        assert!((0..3).all(|i| (a[i] - b[i]).abs() <= 2), "{x},{y}: {a:?} {b:?}");
    }
}

#[test]
fn tiles_join_without_seams() {
    let Some(studio) = studio() else { return };
    // Large enough for several tiles.
    let mut raw = photo_of(gradient, 0);
    let (width, height) = (4200u32, 2200u32);
    let flat = photo_of(|_, _| [0.2, 0.1, 0.05], 0);
    raw.samples = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .map(|(x, y)| flat.samples[((y % 2) * SIZE.0 + x % 2) as usize])
        .collect();
    (raw.width, raw.height) = (width, height);
    let photo = studio.load(&raw);
    let crop = Some(Crop::FULL.with_angle(3.0, (width, height)));
    let still = studio.still(&photo, &Settings { crop, ..Default::default() });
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
    let Some(studio) = studio() else { return };
    for turns in 0..4 {
        let photo = studio.load(&photo_of(gradient, turns));
        let size = photo.size(1);
        let settings = Settings {
            white_balance: Some(WhiteBalance { kelvin: 6200.0, tint: 8.0 }),
            exposure: 0.4,
            contrast: 20.0,
            shadows: 50.0,
            highlights: -40.0,
            clarity: 30.0,
            texture: 40.0,
            dehaze: 15.0,
            vibrance: 25.0,
            profile: Some(Profile { name: "Warm print".into(), amount: 80.0 }),
            mixer_saturation: [20.0; 8],
            grade_shadows: [220.0, 30.0, 5.0],
            noise_luminance: 30.0,
            distortion: 10.0,
            perspective_vertical: 20.0,
            vignette_amount: -40.0,
            grain_amount: 30.0,
            curve: vec![[0.0, 0.0].into(), [0.3, 0.4].into(), [1.0, 1.0].into()],
            turns: 1,
            crop: Some(Crop { width: 0.6, height: 0.6, ..Crop::FULL }.with_angle(4.0, size)),
            ..Default::default()
        };
        let still = studio.still(&photo, &settings);
        // Shown at exactly the exported size, so pixels correspond one to one.
        let screen = on_screen(&studio, &mut View::default(), &photo, &settings, 40);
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
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(rings, 0));
    let still = studio.still(&photo, &Settings::untouched());
    // What each level of grey becomes, from a flat photo of it.
    let expected: Vec<i32> = [0.08, 0.14, 0.20, 0.26, 0.32]
        .map(|grey| {
            let flat = studio.load(&photo_of(|_, _| [grey; 3], 0));
            pixel(&studio.still(&flat, &Settings::untouched()).rgb, SIZE.0, 300, 200)[1]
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

/// Every kind of colour and brightness, with edges and some noise.
fn busy(x: u32, y: u32) -> [f32; 3] {
    let hue = x as f32 / SIZE.0 as f32 * std::f32::consts::TAU;
    let level = 0.01 + 0.5 * (y as f32 / SIZE.1 as f32).powi(2);
    let edge = if (x / 40 + y / 40).is_multiple_of(2) { 1.0 } else { 0.7 };
    let speck = 1.0 + 0.05 * (((x * 7919 + y * 104_729) % 97) as f32 / 97.0 - 0.5);
    [0.0, 2.1, 4.2].map(|shift| level * edge * speck * (1.0 + 0.7 * (hue + shift).cos()))
}

fn difference(a: &Still, b: &Still) -> f32 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let sum: u64 = a.rgb.iter().zip(&b.rgb).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
    sum as f32 / a.rgb.len() as f32
}

#[test]
fn every_slider_changes_the_picture_and_resetting_it_restores_it() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(busy, 0));
    // Some sliders only matter once another one is up.
    let ready = Settings {
        profile: Some(Profile { name: "Vivid".into(), amount: 100.0 }),
        white_balance: Some(photo.as_shot()),
        grade_shadows: [30.0, 30.0, 0.0],
        grade_midtones: [200.0, 30.0, 0.0],
        grade_highlights: [100.0, 30.0, 0.0],
        grade_global: [30.0, 30.0, 0.0],
        sharpen_amount: 80.0,
        noise_luminance: 60.0,
        noise_colour: 60.0,
        defringe_purple: 10.0,
        defringe_green: 10.0,
        vignetting: 30.0,
        vignette_amount: -50.0,
        grain_amount: 50.0,
        ..Default::default()
    };
    let grey = Settings { monochrome: true, ..ready.clone() };
    let (before, before_grey) = (studio.still(&photo, &ready), studio.still(&photo, &grey));
    for slider in Slider::ALL {
        // These need a measured lens, which a made-up photo does not have.
        if matches!(slider, Slider::LensDistortion | Slider::LensVignetting) {
            continue;
        }
        let is_grey = format!("{slider:?}").starts_with("Grey");
        let (from, before) = if is_grey { (&grey, &before_grey) } else { (&ready, &before) };
        let (low, high) = slider.range();
        let start = slider.get(from).unwrap();
        let mut most = 0.0f32;
        for end in [low, high] {
            let mut settings = from.clone();
            slider.set(&mut settings, end, None);
            let moved = studio.still(&photo, &settings);
            most = most.max(difference(&moved, before));
        }
        assert!(most > 0.002, "{slider:?} from {start} does nothing: {most}");
    }
    assert_eq!(difference(&studio.still(&photo, &ready), &before), 0.0);
}

#[test]
fn nothing_stale_is_shown_when_settings_change() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(busy, 0));
    let mut view = View::default();
    // Each step changes something in a different stage, forwards and back.
    let steps: Vec<Settings> = vec![
        Settings::default(),
        Settings { exposure: 1.0, ..Default::default() },
        Settings { exposure: 1.0, noise_luminance: 80.0, ..Default::default() },
        Settings { exposure: 1.0, noise_luminance: 80.0, distortion: 30.0, ..Default::default() },
        Settings { distortion: 30.0, vignette_amount: -60.0, ..Default::default() },
        Settings {
            profile: Some(Profile { name: "Sepia".into(), amount: 100.0 }),
            ..Default::default()
        },
        Settings {
            profile: Some(Profile { name: "Red filter".into(), amount: 100.0 }),
            ..Default::default()
        },
        Settings::untouched(),
        Settings { turns: 2, ..Default::default() },
        Settings::default(),
    ];
    for (i, settings) in steps.iter().enumerate() {
        let kept = on_screen(&studio, &mut view, &photo, settings, 0);
        let fresh = on_screen(&studio, &mut View::default(), &photo, settings, 0);
        assert!(kept == fresh, "step {i} shows something old");
    }
}

/// A flat grey photo with a known amount of noise.
fn noisy() -> RawPhoto {
    let mut raw = photo_of(|_, _| [0.12; 3], 0);
    let mut seed = 5u32;
    for sample in &mut raw.samples {
        let mut sum = 0.0;
        for _ in 0..12 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            sum += (seed >> 8) as f32 / (1 << 24) as f32;
        }
        let level = f32::from(*sample) - 512.0;
        *sample = (512.0 + level + (sum - 6.0) * (level * 12.0).sqrt()) as u16;
    }
    raw
}

/// How uneven a flat picture is: in brightness, and in colour.
fn unevenness(still: &Still) -> (f32, f32) {
    let pixels = still.rgb.as_chunks::<3>().0;
    let spread = |f: &dyn Fn(&[u8; 3]) -> f32| {
        let mean = pixels.iter().map(f).sum::<f32>() / pixels.len() as f32;
        (pixels.iter().map(|p| (f(p) - mean).powi(2)).sum::<f32>() / pixels.len() as f32).sqrt()
    };
    let light = spread(&|p| p.iter().map(|v| f32::from(*v)).sum::<f32>() / 3.0);
    let red = spread(&|p| f32::from(p[0]) - f32::from(p[1]));
    let blue = spread(&|p| f32::from(p[2]) - f32::from(p[1]));
    (light, red.max(blue))
}

#[test]
fn noise_reduction_smooths_flat_areas_but_keeps_edges() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&noisy());
    let with = |light: f32, colour: f32| {
        let settings =
            Settings { noise_luminance: light, noise_colour: colour, ..Settings::untouched() };
        unevenness(&studio.still(&photo, &settings))
    };
    let (raw, usual, half, full) =
        (with(0.0, 0.0), with(0.0, 25.0), with(50.0, 25.0), with(100.0, 100.0));
    println!("noise: none {raw:?}, usual {usual:?}, half {half:?}, full {full:?}");
    assert!(usual.1 < raw.1 * 0.35, "colour noise {raw:?} {usual:?}");
    assert!(half.0 < usual.0 * 0.5, "brightness noise {usual:?} {half:?}");
    assert!(full.0 < raw.0 * 0.25 && full.1 < raw.1 * 0.2, "{raw:?} {full:?}");

    let edge = |x: u32, _| if x < 300 { [0.05; 3] } else { [0.3; 3] };
    let photo = studio.load(&photo_of(edge, 0));
    let settings =
        Settings { noise_luminance: 100.0, noise_colour: 100.0, ..Settings::untouched() };
    let still = studio.still(&photo, &settings);
    let [a, b] = [290, 310].map(|x| pixel(&still.rgb, SIZE.0, x, 200)[1]);
    let [c, d] = [297, 302].map(|x| pixel(&still.rgb, SIZE.0, x, 200)[1]);
    assert!((a - c).abs() <= 4 && (b - d).abs() <= 4, "{a} {c} {d} {b}");
}

#[test]
fn colour_controls_move_colours_the_right_way() {
    let Some(studio) = studio() else { return };
    // Moderately vivid orange, green and blue.
    let scene = |x: u32, _| {
        [[0.30, 0.18, 0.10], [0.12, 0.20, 0.10], [0.07, 0.18, 0.28]][(x / 200) as usize]
    };
    let photo = studio.load(&photo_of(scene, 0));
    let show = |settings: &Settings| {
        let still = studio.still(&photo, settings);
        [100, 300, 500].map(|x| pixel(&still.rgb, SIZE.0, x, 200))
    };
    let start = show(&Settings::default());

    // Only the blue patch reacts to the blue slider.
    let mut settings = Settings::default();
    settings.mixer_saturation[5] = -100.0;
    settings.mixer_luminance[5] = -50.0;
    let mixed = show(&settings);
    assert_eq!(mixed[0], start[0]);
    let strength = |c: [i32; 3]| c.iter().max().unwrap() - c.iter().min().unwrap();
    assert!(strength(mixed[2]) < strength(start[2]) / 2, "{mixed:?} {start:?}");

    let grey = show(&Settings { monochrome: true, ..Default::default() });
    assert!(grey.iter().all(|c| strength(*c) <= 2), "{grey:?}");
    let mut settings = Settings { monochrome: true, ..Default::default() };
    settings.grey_mix[5] = 100.0;
    assert!(show(&settings)[2][1] > grey[2][1] + 15);

    // A picked colour changes by itself.
    let develop = &studio.stills.develop;
    let picked = develop.pick_colour(&photo, &Settings::default(), [300.0, 200.0]).unwrap();
    assert!((100.0..170.0).contains(&picked.hue), "green came out as {picked:?}");
    let point_colours = vec![PointColour { saturation_shift: -100.0, ..picked }];
    let pointed = show(&Settings { point_colours, ..Default::default() });
    assert!(strength(pointed[1]) < 12, "{pointed:?}");
    assert_eq!((pointed[0], pointed[2]), (start[0], start[2]));

    // Grading tints without changing brightness much.
    let graded = show(&Settings { grade_global: [0.0, 100.0, 0.0], ..Default::default() });
    assert!(graded[1][0] > start[1][0] + 10 && graded[1][1] < start[1][1], "{graded:?}");

    // The red primary moves towards yellow.
    let calibrated = show(&Settings { calibrate_red: [100.0, 0.0], ..Default::default() });
    assert!(calibrated[0][1] > start[0][1] + 5, "{calibrated:?} {start:?}");
}

#[test]
fn profiles_apply_by_their_amount_and_missing_ones_do_nothing() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(busy, 0));
    let with = |name: &str, amount| {
        let profile = Some(Profile { name: name.into(), amount });
        studio.still(&photo, &Settings { profile, ..Default::default() })
    };
    let plain = studio.still(&photo, &Settings::default());
    let [none, half, full] = [0.0, 50.0, 100.0].map(|a| difference(&with("Bleached", a), &plain));
    assert!(none < 0.02 && half > 1.0 && full > half * 1.5, "{none} {half} {full}");
    assert_eq!(difference(&with("No such profile", 100.0), &plain), 0.0);
    let grey = with("Neutral grey", 100.0);
    assert!(grey.rgb.as_chunks::<3>().0.iter().all(|p| p[0].abs_diff(p[1]) <= 3));
}

#[test]
fn dehaze_clears_haze_and_can_add_it() {
    let Some(studio) = studio() else { return };
    // Stripes that fade into a bright haze towards the top.
    let hazy = |x: u32, y: u32| {
        let clear = if (x / 30).is_multiple_of(2) { 0.02 } else { 0.25 };
        let through = 0.25 + 0.75 * y as f32 / SIZE.1 as f32;
        [0.55f32, 0.57, 0.6].map(|haze| clear * through + haze * (1.0 - through))
    };
    let photo = studio.load(&photo_of(hazy, 0));
    let contrast = |dehaze: f32| {
        let still = studio.still(&photo, &Settings { dehaze, ..Settings::untouched() });
        let [a, b] = [285, 315].map(|x| pixel(&still.rgb, SIZE.0, x, 60)[1]);
        (a - b).abs()
    };
    let (less, plain, more) = (contrast(-60.0), contrast(0.0), contrast(60.0));
    assert!(more as f32 > plain as f32 * 1.4 && less < plain, "{less} {plain} {more}");
}

#[test]
fn a_leaning_photo_is_straightened_when_exported() {
    let Some(studio) = studio() else { return };
    // Windows drawn on a wall, photographed level.
    let wall =
        |x: u32, y: u32| if (x / 50 + y / 50).is_multiple_of(2) { [0.05; 3] } else { [0.3; 3] };
    let photo = studio.load(&photo_of(wall, 0));
    let upright = Upright { mode: UprightMode::Full, ..Default::default() };
    let mut settings = Settings { upright, ..Settings::untouched() };
    photo.measure_upright(&mut settings);
    let angles = settings.upright.angles.unwrap();
    assert!(angles.iter().all(|a| a.abs() < 0.6), "{angles:?}");
    // Empty corners are white in a file.
    let tilted =
        Settings { perspective_rotate: 10.0, perspective_scale: 60.0, ..Settings::untouched() };
    let still = studio.still(&photo, &tilted);
    assert_eq!(pixel(&still.rgb, SIZE.0, 3, 3), [255; 3]);
}

#[test]
fn auto_light_brings_a_dark_photo_up() {
    let Some(studio) = studio() else { return };
    let dark = studio.load(&photo_of(|x, y| gradient(x, y).map(|v| v * 0.08), 0));
    let bright = studio.load(&photo_of(|x, y| gradient(x, y).map(|v| v * 3.0), 0));
    let (up, down) =
        (dark.auto_light(&Settings::default()), bright.auto_light(&Settings::default()));
    assert!(up.exposure > 1.0 && down.exposure < -0.2, "{} {}", up.exposure, down.exposure);
}
