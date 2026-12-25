//! Renders made-up photos and checks the pixels. Skipped without a GPU.

mod common;

use std::sync::Arc;

use common::{SIZE, Studio, difference, gradient, on_screen, photo_of, pixel, samples, studio};
use half::f16;
use pm_edit::{
    Crop, Find, PointColour, Profile, Settings, Slider, Upright, UprightMode, WhiteBalance,
};
use pm_engine::{DisplaySpace, Map, Photo, Still, View};
use pm_raw::RawPhoto;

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

/// Brought down far enough to see what is left of the brightest parts.
fn brought_down(studio: &common::Studio, scene: impl Fn(u32, u32) -> [f32; 3]) -> pm_engine::Still {
    let settings = Settings { exposure: -2.5, ..Default::default() };
    studio.still(&studio.load(&photo_of(scene, 0)), &settings)
}

/// Green is full at 1, blue at 1.5 and red at 2: see `GAINS`.
#[test]
fn a_bright_colour_keeps_its_colour_where_one_channel_was_full() {
    let Some(studio) = studio() else { return };
    // A leaf in the sun, with more green than can be counted, in front of a
    // bright wall that would lend it white.
    let leaf = |x: u32, y: u32| (200..400).contains(&x) && (100..300).contains(&y);
    let still = brought_down(&studio, |x, y| {
        if leaf(x, y) { [0.3, 1.0 + x as f32 / 400.0, 0.2] } else { [0.8; 3] }
    });
    for x in [220, 300, 380] {
        let [r, g, b] = pixel(&still.rgb, SIZE.0, x, 200);
        assert!(g > r + 40 && g > b + 40, "at {x}: {r} {g} {b}");
    }
}

#[test]
fn what_was_measured_under_a_full_channel_is_kept() {
    let Some(studio) = studio() else { return };
    // Red is full all over. Blue has stripes that only it can see.
    let stripes = |x: u32, _| [2.6, 0.5, if (x / 20).is_multiple_of(2) { 0.5 } else { 0.25 }];
    let still = brought_down(&studio, stripes);
    let blue = |x: u32| pixel(&still.rgb, SIZE.0, x, 200)[2];
    assert!(blue(210) > blue(230) + 12, "{} and {}", blue(210), blue(230));
}

#[test]
fn white_brighter_than_green_can_count_is_white_whatever_is_around_it() {
    let Some(studio) = studio() else { return };
    for around in [[0.8, 0.8, 0.8], [0.9, 0.2, 0.1], [0.1, 0.3, 0.9]] {
        // Brighter to the right, up to where blue is full too.
        let cloud = |x: u32, y: u32| (150..450).contains(&x) && (100..300).contains(&y);
        let still = brought_down(&studio, |x, y| {
            if cloud(x, y) { [1.1 + (x - 150) as f32 / 600.0; 3] } else { around }
        });
        for x in [170, 250, 330, 430] {
            let [r, g, b] = pixel(&still.rgb, SIZE.0, x, 200);
            assert!((r - g).abs() <= 3 && (b - g).abs() <= 3, "at {x}, {around:?}: {r} {g} {b}");
        }
    }
}

#[test]
fn a_rebuilt_colour_gets_brighter_as_the_light_does() {
    let Some(studio) = studio() else { return };
    // A warm sky that grows brighter to the right: green is full from a third
    // of the way, blue never.
    let still = brought_down(&studio, |x, _| [1.0, 0.8, 0.4].map(|c| c * x as f32 / 300.0));
    let mut before = [0; 3];
    for x in (30..570).step_by(30) {
        let now = pixel(&still.rgb, SIZE.0, x, 200);
        assert!((0..3).all(|i| now[i] >= before[i]), "at {x}: {now:?} after {before:?}");
        // Still as warm as it was.
        assert!(now[0] >= now[1] && now[1] > now[2], "at {x}: {now:?}");
        before = now;
    }
}

/// A photo that grows more vivid to the right, up to the purest colour a
/// camera could record, which no screen can show.
fn ever_more_vivid(pure: [f32; 3]) -> pm_raw::RawPhoto {
    photo_of(|x, _| pure.map(|c| 0.25 * (c + (1.0 - c) * (1.0 - x as f32 / SIZE.0 as f32))), 0)
}

#[test]
fn colours_too_vivid_for_the_screen_keep_their_shading() {
    let Some(studio) = studio() else { return };
    // Green is where Display P3 reaches furthest beyond sRGB, and red is the
    // channel that would be cut off there.
    let photo = studio.load(&ever_more_vivid([0.0, 1.0, 0.0]));
    let still = studio.still(&photo, &Settings::default());
    let wide = studio.stills.render(&photo, &Settings::default(), DisplaySpace::DisplayP3).unwrap();
    // Over a column, as single pixels are rounded up or down by the noise
    // that keeps the light of an area what it is.
    let red = |still: &pm_engine::Still, x: u32| {
        (150..250).map(|y| pixel(&still.rgb, SIZE.0, x, y)[0] as f32).sum::<f32>() / 100.0
    };
    // Halfway there it is outside sRGB already, and still not at the edge.
    assert!(red(&wide, 330) > 30.0 && red(&still, 330) >= 5.0, "{}", red(&still, 330));
    let mut before = 255.0;
    for x in (30..420).step_by(30) {
        let now = red(&still, x);
        assert!(now < before, "{now} after {before} at {x}");
        before = now;
    }
    // Nothing gets more of a channel on the way to having none of it.
    for x in (420..600).step_by(30) {
        assert!(red(&still, x) <= before + 0.15, "{} after {before} at {x}", red(&still, x));
        before = red(&still, x);
    }
}

#[test]
fn colours_that_the_screen_can_show_are_left_alone() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(gradient, 0));
    let still = studio.still(&photo, &Settings::default());
    let wide = studio.stills.render(&photo, &Settings::default(), DisplaySpace::DisplayP3).unwrap();
    // Linear Display P3 to linear sRGB.
    let to_srgb = [
        [1.224_94, -0.224_94, 0.0],
        [-0.042_057, 1.042_057, 0.0],
        [-0.019_638, -0.078_636, 1.098_274],
    ];
    let decode = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    let encode =
        |v: f32| if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    let (mut vivid, mut pale) = (0, 0);
    for (x, y) in
        (20..SIZE.1).step_by(45).flat_map(|y| (20..SIZE.0).step_by(45).map(move |x| (x, y)))
    {
        let light = pixel(&wide.rgb, SIZE.0, x, y).map(|v| decode(v as f32 / 255.0));
        let there = to_srgb.map(|row| (0..3).map(|c| row[c] * light[c]).sum::<f32>());
        let top = there.iter().copied().fold(0.0, f32::max);
        let low = there.iter().copied().fold(1.0, f32::min);
        // Closer to the edge than this, colours give way to those outside.
        if low < 0.15 * top {
            continue;
        }
        if low < 0.4 * top {
            vivid += 1
        } else {
            pale += 1
        };
        for (want, have) in there.iter().zip(pixel(&still.rgb, SIZE.0, x, y)) {
            // Display P3 came in steps of its own.
            let want = encode(*want) * 255.0;
            assert!((have as f32 - want).abs() < 2.5, "{have} for {want} at {x},{y}");
        }
    }
    assert!(vivid >= 10 && pale >= 5, "{vivid} vivid colours and {pale} pale ones");
}

/// A sky gets lighter by less than one of the 256 steps of a file from one
/// pixel to the next. Rounding must not turn that into bands.
#[test]
fn areas_keep_their_light_when_a_picture_is_rounded_for_a_file() {
    let Some(studio) = studio() else { return };
    let sky = |x: u32, _: u32| [0.10 + 0.02 * x as f32 / SIZE.0 as f32; 3];
    let photo = studio.load(&photo_of(sky, 0));
    let settings = Settings::default();
    let rounded = studio.still(&photo, &settings);
    let exact = studio.stills.render_deep(&photo, &settings, DisplaySpace::Srgb).unwrap();
    let (mut worst, mut far) = (0.0f32, 0);
    for part in 0..24u32 {
        let (mut sums, mut count) = ([0.0f32; 2], 0.0);
        for y in 40..SIZE.1 - 40 {
            for x in 60 + part * 20..80 + part * 20 {
                let at = ((y * SIZE.0 + x) * 3 + 1) as usize;
                let (have, want) = (f32::from(rounded.rgb[at]), f32::from(exact.rgb[at]) / 257.0);
                // The picture of 16 bits is rounded too, by a 257th of a step.
                far += usize::from((have - want).abs() >= 1.0 + 1.0 / 257.0);
                sums = [sums[0] + have, sums[1] + want];
                count += 1.0;
            }
        }
        worst = worst.max((sums[0] - sums[1]).abs() / count);
    }
    // No pixel goes further than to the step above or below, and over an area
    // of 6400 pixels the steps come as often as the light asks for.
    assert!(far == 0 && worst < 0.02, "{far} pixels far off, areas off by {worst}");
}

/// The green of what a window shows at a zoom, as light, and its size.
fn shown_at(studio: &Studio, photo: &Photo, settings: &Settings, zoom: f32) -> (usize, Vec<f32>) {
    let canvas = photo.canvas(settings);
    let size = ((canvas.width * zoom).round() as u32, (canvas.height * zoom).round() as u32);
    let target = studio.gpu.photo_target(size);
    let placement =
        pm_edit::Placement::zoomed(canvas, [size.0 as f32, size.1 as f32], zoom, [0.5, 0.5]);
    let show = pm_engine::Show::Picture;
    let space = DisplaySpace::Srgb;
    let scene = pm_engine::Scene { photo, settings, placement, space, show, headroom: 0.0 };
    let mut encoder = studio.gpu.device.create_command_encoder(&Default::default());
    studio.stills.develop.render(&mut encoder, &mut View::default(), &scene, &target);
    studio.gpu.queue.submit([encoder.finish()]);
    let bytes = studio.gpu.read_texture(&target).unwrap();
    let decode = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    let green = |p: &[u8; 8]| decode(f16::from_le_bytes([p[2], p[3]]).to_f32());
    (size.0 as usize, bytes.as_chunks::<8>().0.iter().map(green).collect())
}

/// Between half and all of its size, a pixel of the window covers more than one
/// pixel of the photo and fewer than four. It must show all of what it covers:
/// a single read in its middle turns fine stripes into coarse ones that are not
/// in the photo.
#[test]
fn a_view_between_half_and_full_size_shows_all_that_each_pixel_covers() {
    let Some(studio) = studio() else { return };
    let settings = Settings { sharpen_amount: 0.0, ..Default::default() };
    let stripes = |x: u32, y: u32| {
        [0.18 + 0.05 * ((x as f32 * 0.37 + y as f32 * 0.21) * std::f32::consts::TAU).sin(); 3]
    };
    let photo = studio.load(&photo_of(stripes, 0));
    let (full_width, full) = shown_at(&studio, &photo, &settings, 1.0);
    let full_height = full.len() / full_width;
    let mean = full.iter().sum::<f32>() / full.len() as f32;
    // Read once in the middle, the four zooms were off by 0.0046, 0.0091, 0.0107
    // and 0.0270.
    for (zoom, most) in [(0.9, 0.0045), (0.75, 0.0055), (2.0 / 3.0, 0.006), (0.55, 0.004)] {
        let (width, small) = shown_at(&studio, &photo, &settings, zoom);
        let height = small.len() / width;
        let scale = 1.0 / zoom;
        let (mut off, mut left, mut count) = (0.0f64, 0.0f64, 0.0f64);
        for y in 8..height - 8 {
            for x in 8..width - 8 {
                // The average of the full picture over the square that the pixel covers.
                let (x0, x1) = (x as f32 * scale, (x + 1) as f32 * scale);
                let (y0, y1) = (y as f32 * scale, (y + 1) as f32 * scale);
                let (mut total, mut area) = (0.0f32, 0.0f32);
                for fy in y0 as usize..(y1.ceil() as usize).min(full_height) {
                    let tall = (y1.min(fy as f32 + 1.0) - y0.max(fy as f32)).max(0.0);
                    for fx in x0 as usize..(x1.ceil() as usize).min(full_width) {
                        let wide = (x1.min(fx as f32 + 1.0) - x0.max(fx as f32)).max(0.0);
                        total += full[fy * full_width + fx] * wide * tall;
                        area += wide * tall;
                    }
                }
                let want = total / area;
                off += f64::from((small[y * width + x] - want).powi(2));
                left += f64::from((want - mean).powi(2));
                count += 1.0;
            }
        }
        let (off, left) = ((off / count).sqrt(), (left / count).sqrt());
        assert!(off < most && off < left * 0.25, "at {zoom}: off by {off}, of {left}");
    }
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
    let mut flat = photo_of(|_, _| [0.2, 0.1, 0.05], 0);
    let flat = samples(&mut flat);
    *samples(&mut raw) = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .map(|(x, y)| flat[((y % 2) * SIZE.0 + x % 2) as usize])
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
    // The simplest filters scored 17.6 and 4.5, and choosing a direction for
    // each pixel without looking at the brightness around it 8.5 and 2.6.
    let (colour, error) = (colour / count, error / count);
    assert!(colour < 4.6 && error < 1.7, "false colour {colour:.2}, error in green {error:.2}");
}

/// Every kind of colour and brightness, with edges and some noise.
fn busy(x: u32, y: u32) -> [f32; 3] {
    let hue = x as f32 / SIZE.0 as f32 * std::f32::consts::TAU;
    let level = 0.01 + 0.5 * (y as f32 / SIZE.1 as f32).powi(2);
    let edge = if (x / 40 + y / 40).is_multiple_of(2) { 1.0 } else { 0.7 };
    let speck = 1.0 + 0.05 * (((x * 7919 + y * 104_729) % 97) as f32 / 97.0 - 0.5);
    [0.0, 2.1, 4.2].map(|shift| level * edge * speck * (1.0 + 0.7 * (hue + shift).cos()))
}

/// The same photo, with everything on the left near and on the right far away.
fn busy_with_distances(studio: &Studio) -> Photo {
    let mut photo = studio.load(&photo_of(busy, 0));
    let texels = (0..60 * 40).map(|i| [0.0, 0.0, 0.0, (i % 60) as f32 / 59.0].map(f16::from_f32));
    let map = Map { width: 60, height: 40, texels: texels.collect(), focus: 0.0 };
    studio.stills.develop.set_maps(&mut photo, vec![(Find::Depth, Arc::new(map))]).unwrap();
    photo
}

#[test]
fn every_slider_changes_the_picture_and_resetting_it_restores_it() {
    let Some(studio) = studio() else { return };
    let photo = busy_with_distances(&studio);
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
    // Blur would hide what others do to edges.
    let soft = Settings { blur_amount: 50.0, ..ready.clone() };
    let [before, before_grey, before_soft] =
        [&ready, &grey, &soft].map(|settings| studio.still(&photo, settings));
    for slider in Slider::ALL {
        // These need a measured lens, which a made-up photo does not have.
        if matches!(slider, Slider::LensDistortion | Slider::LensVignetting) {
            continue;
        }
        // This one needs a screen with room above white, and that one samples
        // without noise.
        if matches!(slider, Slider::Hdr | Slider::Denoise) {
            continue;
        }
        let name = format!("{slider:?}");
        let (from, before) = match () {
            () if name.starts_with("Grey") => (&grey, &before_grey),
            () if name.starts_with("Blur") => (&soft, &before_soft),
            () => (&ready, &before),
        };
        let (low, high) = slider.range();
        let start = slider.get(from).unwrap();
        let mut most = 0.0f32;
        for end in [low, high] {
            let mut settings = from.clone();
            slider.set(&mut settings, end, None);
            let moved = studio.still(&photo, &settings);
            most = most.max(difference(&moved, before));
        }
        assert!(most > 0.0015, "{slider:?} from {start} does nothing: {most}");
    }
    assert_eq!(difference(&studio.still(&photo, &ready), &before), 0.0);
}

#[test]
fn nothing_stale_is_shown_when_settings_change() {
    let Some(studio) = studio() else { return };
    let photo = busy_with_distances(&studio);
    let mut view = View::default();
    // Each step changes something in a different stage, forwards and back.
    let steps: Vec<Settings> = vec![
        Settings::default(),
        Settings { exposure: 1.0, ..Default::default() },
        Settings { exposure: 1.0, noise_luminance: 80.0, ..Default::default() },
        Settings { exposure: 1.0, noise_luminance: 80.0, distortion: 30.0, ..Default::default() },
        Settings { distortion: 30.0, vignette_amount: -60.0, ..Default::default() },
        Settings { distortion: 30.0, blur_amount: 80.0, ..Default::default() },
        Settings { blur_amount: 80.0, exposure: 0.5, ..Default::default() },
        Settings { blur_amount: 80.0, blur_focus: 100.0, turns: 1, ..Default::default() },
        Settings { blur_amount: 30.0, blur_focus: 100.0, ..Default::default() },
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
    for sample in samples(&mut raw) {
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
fn clean_samples_take_the_place_of_noisy_ones_by_their_amount() {
    let Some(studio) = studio() else { return };
    let develop = &studio.stills.develop;
    let clean = photo_of(|_, _| [0.12; 3], 0);
    let photo = studio.load(&noisy());
    let samples = &clean.mosaic().unwrap().samples;
    let samples = develop.upload_clean(&photo, samples, false).unwrap();
    let settings = Settings::untouched();
    // Without full resolution, the half-size image is what the screen shows.
    let at_half_size =
        |photo: &Photo| on_screen(&studio, &mut View::default(), &photo.share(), &settings, 0);
    let with = |amount: f32| {
        let mut photo = develop.denoised(&photo, &samples, amount, false);
        let fitted = at_half_size(&photo);
        develop.add_detail(&mut photo, None);
        (studio.still(&photo, &settings), fitted)
    };
    let before = studio.still(&photo, &settings);
    let (none, half, full) = (with(0.0), with(0.5), with(1.0));
    assert!(none.0.rgb == before.rgb, "nothing should change without it");
    assert!(none.1 == at_half_size(&photo));
    let truth = studio.load(&clean);
    assert!(full.0.rgb == studio.still(&truth, &settings).rgb, "noise is left");
    assert!(full.1 == at_half_size(&truth));
    let [before, half] = [&before, &half.0].map(|still| unevenness(still).0);
    assert!((0.4..0.6).contains(&(half / before)), "{before} {half}");
    assert!(develop.upload_clean(&photo, &[0; 7], false).is_err());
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

/// A table can hold greys that are grey among colours that are far from what
/// went in. Greys that fall between its entries must not pick up any of that.
#[test]
fn a_table_whose_greys_are_grey_leaves_no_tint_between_its_entries() {
    let Some(gpu) = common::gpu() else { return };
    let folder = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("greys between entries");
    let _ = std::fs::remove_dir_all(&folder);
    let library = pm_profile::ProfileLibrary::open(&folder);
    let lut = pm_profile::Lut::from_fn(9, |[r, g, b]| {
        let off = (r - g).abs() + (g - b).abs() + (b - r).abs();
        if off < 1e-6 { [r; 3] } else { [r + 0.25, g, b - 0.15] }
    });
    let name = library.add_lut("Tinted beside grey", &lut).unwrap();
    let develop = pm_engine::Develop::new(&gpu, Arc::new(library));
    let stills = pm_engine::StillRenderer::new(&gpu, Arc::new(develop));
    // From black to white, left to right.
    let photo =
        common::load(&stills, &photo_of(|x, _| [0.6 * (x as f32 / SIZE.0 as f32).powi(2); 3], 0));
    let profile = Some(Profile { name, amount: 100.0 });
    let settings = Settings { profile, ..Default::default() };
    let still = stills.render(&photo, &settings, pm_engine::DisplaySpace::Srgb).unwrap();
    let mut seen = std::collections::BTreeSet::new();
    for x in (4..SIZE.0 - 4).step_by(3) {
        let [r, g, b] = pixel(&still.rgb, SIZE.0, x, SIZE.1 / 2);
        assert!((r - g).abs() <= 1 && (b - g).abs() <= 1, "at {x}: {r} {g} {b}");
        seen.insert(g);
    }
    // And it was a ramp over most of the range, so every gap between entries was crossed.
    assert!(seen.len() > 100 && seen.first().unwrap() < &30 && seen.last().unwrap() > &200);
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

#[test]
fn highlights_shine_only_where_there_is_room() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(|x, _| [x as f32 / SIZE.0 as f32 * 1.1; 3], 0));
    let plain = Settings::default();
    let hdr = Settings { hdr: 2.0, ..Default::default() };
    // Everywhere else it is the photo it was.
    assert!(difference(&studio.still(&photo, &plain), &studio.still(&photo, &hdr)) < 0.01);

    let deep = |settings: &Settings, bright: bool| {
        let space = DisplaySpace::Srgb;
        let still = if bright {
            studio.stills.render_bright(&photo, settings, space).unwrap()
        } else {
            studio.stills.render_deep(&photo, settings, space).unwrap()
        };
        let peak = if bright { settings.hdr.exp2() } else { 1.0 };
        let row = still.width as usize * 3 * 200;
        let light = |v: u16| {
            let v = f32::from(v) / 65535.0;
            peak * if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        still.rgb[row..][..still.width as usize * 3].chunks(3).map(|p| light(p[1])).collect()
    };
    let (dark, bright): (Vec<f32>, Vec<f32>) = (deep(&plain, false), deep(&hdr, true));
    assert_eq!(deep(&plain, true), dark, "no HDR, no difference");
    for (x, (a, b)) in dark.iter().zip(&bright).enumerate() {
        // Up to the middle tones nothing changes.
        assert!(*a > 0.4 || (a - b).abs() < 0.004, "{x}: {a} {b}");
        assert!(b - a > -0.004 && *b < 4.0, "{x}: {a} {b}");
    }
    assert!(bright.windows(2).all(|w| w[1] > w[0] - 0.02), "brighter light stays brighter");
    let most = bright.iter().copied().fold(0.0, f32::max);
    assert!((1.8..4.0).contains(&most), "{most}");
}
