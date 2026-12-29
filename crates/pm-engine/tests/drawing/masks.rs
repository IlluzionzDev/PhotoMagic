//! Masks on made-up photos: that they are in the right place, and change only
//! what they cover. Skipped without a GPU.

use std::sync::Arc;

use crate::common::{
    SIZE, Studio, another_studio, difference, gradient, on_screen, photo_of, pixel, showing,
    small_photo_of, studio,
};
use half::f16;
use pm_edit::{
    Combine, Crop, Dab, Find, Local, LocalSlider, Mask, Part, Path, Settings, Shape, Stroke,
    WhiteBalance,
};
use pm_engine::{Map, Overlay, Photo, Show, Still, View};

fn mask(parts: Vec<Part>) -> Mask {
    Mask { parts, ..Mask::default() }
}

/// The left half, fading out in the middle.
fn left() -> Shape {
    Shape::Linear { from: [0.45, 0.5], to: [0.55, 0.5] }
}

fn stroke(points: &[[f32; 2]], size: f32) -> Stroke {
    let path: Path = points.iter().map(|p| Dab::new(*p, 1.0)).collect();
    Stroke { size, path, ..Stroke::default() }
}

fn brush(strokes: Vec<Stroke>) -> Shape {
    Shape::Brush { strokes }
}

/// How much the first mask covers at some places of the picture shown, given as
/// fractions, from 0 to 100.
fn covered(studio: &Studio, photo: &Photo, settings: &Settings, at: &[[f32; 2]]) -> Vec<i32> {
    let show = Show::Mask(0, Overlay::WhiteOnBlack);
    let pixels = showing(studio, &mut View::default(), photo, settings, 10, show);
    let canvas = photo.canvas(settings);
    let (w, h) = (canvas.width as usize, canvas.height as usize);
    at.iter()
        .map(|[x, y]| {
            let (x, y) = ((x * w as f32) as usize, (y * h as f32) as usize);
            pixels[y.min(h - 1) * w + x.min(w - 1)][0] * 100 / 255
        })
        .collect()
}

#[test]
fn every_mask_slider_changes_what_the_mask_covers_and_nothing_else() {
    let Some(studio) = studio() else { return };
    // Some texture, so that sharpness and noise have something to work on.
    let scene = |x: u32, y: u32| {
        let wave = 1.0 + 0.25 * ((x as f32 * 1.1).sin() * (y as f32 * 0.9).cos());
        gradient(x, y).map(|v| v * wave)
    };
    let photo = studio.load(&photo_of(scene, 0));
    // Something for a mask to take less of. Half of the photo is enough.
    let crop = Some(Crop { height: 0.5, ..Crop::FULL });
    let plain = Settings { noise_luminance: 30.0, crop, ..Settings::default() };
    let before = studio.still(&photo, &plain);
    for slider in LocalSlider::ALL {
        let mut adjust = Local::default();
        // A tint needs a strength to show.
        if *slider == LocalSlider::ColourHue {
            continue;
        }
        for value in [slider.range().1, slider.range().0] {
            slider.set(&mut adjust, value * 0.8);
            if slider.get(&adjust) == 0.0 {
                continue;
            }
            let masks = vec![Mask { adjust, ..mask(vec![left().into()]) }];
            let after = studio.still(&photo, &Settings { masks, ..plain.clone() });
            let mut inside = 0;
            for y in (4..before.height - 4).step_by(3) {
                for x in (4..SIZE.0 - 4).step_by(3) {
                    let (a, b) =
                        (pixel(&before.rgb, SIZE.0, x, y), pixel(&after.rgb, SIZE.0, x, y));
                    let change = (0..3).map(|i| (a[i] - b[i]).abs()).max().unwrap();
                    if x < SIZE.0 * 44 / 100 {
                        inside = inside.max(change);
                    } else if x > SIZE.0 * 56 / 100 {
                        assert!(change <= 1, "{slider:?} {value} reaches {x}, {y}: {a:?} {b:?}");
                    }
                }
            }
            // More than the one level that is allowed outside.
            assert!(inside > 1, "{slider:?} {value} does nothing: {inside}");
        }
    }
}

#[test]
fn a_mask_with_nothing_to_do_changes_nothing() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(gradient, 0));
    let before = studio.still(&photo, &Settings::default());
    let bright = Local { exposure: 1.0, texture: 50.0, ..Local::default() };
    let full = Mask { adjust: bright, ..mask(vec![left().into()]) };
    for idle in [
        Mask { on: false, ..full.clone() },
        Mask { amount: 0.0, ..full.clone() },
        Mask { adjust: Local::default(), ..full.clone() },
        Mask { parts: Vec::new(), ..full.clone() },
        mask(vec![brush(Vec::new()).into()]),
    ] {
        let masks = vec![idle];
        let after = studio.still(&photo, &Settings { masks, ..Default::default() });
        assert!(before.rgb == after.rgb);
    }
    // This one covers nothing, but its adjustments get a step of their own to set tone.
    // Not every computer rounds the same in both: on Windows, 3 of 720,000 values differ.
    let masks = vec![Mask { adjust: bright, ..mask(vec![brush(Vec::new()).into()]) }];
    let after = studio.still(&photo, &Settings { masks, ..Default::default() });
    let apart = before.rgb.iter().zip(&after.rgb).map(|(a, b)| a.abs_diff(*b));
    let (most, count) = (apart.clone().max().unwrap(), apart.filter(|d| *d > 0).count());
    assert!(most <= 1 && count * 10_000 < before.rgb.len(), "{count} differ, by up to {most}");
    let masks = vec![full];
    let after = studio.still(&photo, &Settings { masks, ..Default::default() });
    assert!(difference(&before, &after) > 5.0);
}

#[test]
fn an_adjustment_in_a_mask_matches_the_same_one_for_the_whole_photo() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&small_photo_of(gradient, 0));
    let everywhere = Shape::Linear { from: [2.0, 0.5], to: [3.0, 0.5] };
    let whole = Settings {
        exposure: 0.7,
        contrast: 30.0,
        highlights: -40.0,
        shadows: 50.0,
        whites: 20.0,
        blacks: -30.0,
        clarity: 40.0,
        texture: 40.0,
        dehaze: 20.0,
        saturation: -30.0,
        noise_luminance: 30.0,
        ..Default::default()
    };
    let adjust = Local {
        exposure: 0.7,
        contrast: 30.0,
        highlights: -40.0,
        shadows: 50.0,
        whites: 20.0,
        blacks: -30.0,
        clarity: 40.0,
        texture: 40.0,
        dehaze: 20.0,
        saturation: -30.0,
        noise: 30.0,
        ..Local::default()
    };
    // The amount scales it: two halves make a whole.
    let half = Mask { adjust, amount: 50.0, ..mask(vec![everywhere.into()]) };
    let masks = vec![half.clone(), half];
    let masked = studio.still(&photo, &Settings { masks, ..Default::default() });
    let whole = studio.still(&photo, &whole);
    let worst = whole.rgb.iter().zip(&masked.rgb).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
    assert!(worst <= 1, "{worst}");
}

#[test]
fn shapes_stay_on_the_same_part_of_the_photo() {
    let Some(studio) = studio() else { return };
    // Three places: well inside, well outside, and halfway.
    let shapes = [
        ("linear", Shape::Linear { from: [0.3, 0.5], to: [0.5, 0.5] }, [0.1, 0.5], [0.4, 0.5]),
        (
            "radial",
            Shape::Radial { centre: [0.3, 0.3], radius: [0.3, 0.1], angle: 90.0, feather: 50.0 },
            // Turned on its side, so it is taller than wide.
            [0.3, 0.25],
            [0.3 + 0.075 / 1.664, 0.3],
        ),
        ("brush", brush(vec![stroke(&[[0.2, 0.2], [0.2, 0.7]], 0.1)]), [0.2, 0.6], [0.2, 0.2]),
    ];
    for (name, shape, inside, edge) in shapes {
        // By the camera, by hand, and both at once.
        for (camera_turns, by_hand) in [(0, 0..4), (1, 2..3), (2, 1..2), (3, 3..4)] {
            let photo = studio.load(&small_photo_of(gradient, camera_turns));
            for turns in by_hand {
                let mut settings = Settings { turns, ..Default::default() };
                settings.masks.push(mask(vec![shape.clone().into()]));
                let turned = |[x, y]: [f32; 2]| match turns {
                    1 => [1.0 - y, x],
                    2 => [1.0 - x, 1.0 - y],
                    3 => [y, 1.0 - x],
                    _ => [x, y],
                };
                let places = [inside, [0.9, 0.9], edge].map(turned);
                let found = covered(studio, &photo, &settings, &places);
                let context = format!("{name}, turned {camera_turns} and {turns}: {found:?}");
                assert!(found[0] > 97 && found[1] == 0, "{context}");
                if name != "brush" && camera_turns % 2 == 0 {
                    assert!((45..=55).contains(&found[2]), "{context}");
                }
            }
        }
    }

    // Cropping to the right half leaves out the middle of the shape.
    let photo = studio.load(&small_photo_of(gradient, 0));
    let mut settings = Settings::default();
    settings.masks.push(mask(vec![left().into()]));
    settings.crop = Some(Crop { x: 0.75, width: 0.5, ..Crop::FULL });
    let found = covered(studio, &photo, &settings, &[[0.0, 0.5], [0.2, 0.5]]);
    assert!((45..=55).contains(&found[0]) && found[1] == 0, "{found:?}");
}

/// A map of made-up numbers: how much is covered, by place.
fn map(size: usize, texel: impl Fn(f32, f32) -> [f32; 4]) -> Arc<Map> {
    let (width, height) = (size * 3, size * 2);
    let at = |i: usize, n: usize| (i as f32 + 0.5) / n as f32;
    let texels = (0..width * height)
        .map(|i| texel(at(i % width, width), at(i / width, height)).map(f16::from_f32))
        .collect();
    Arc::new(Map { width, height, texels, focus: 0.0 })
}

#[test]
fn what_was_found_is_covered_wherever_it_is() {
    let Some(studio) = studio() else { return };
    let develop = &studio.stills.develop;
    let mut settings = Settings::default();
    settings.masks.push(mask(vec![Shape::Subject.into()]));
    for camera_turns in 0..4 {
        let mut photo = studio.load(&small_photo_of(gradient, camera_turns));
        assert_eq!(covered(studio, &photo, &settings, &[[0.2, 0.2]]), [0], "nothing found yet");
        // The upper left quarter of the photo as it is seen.
        let corner = map(20, |x, y| [0.0, 0.0, 0.0, f32::from(u8::from(x < 0.5 && y < 0.5))]);
        develop.set_maps(&mut photo, vec![(Find::Subject, corner)]).unwrap();
        for turns in 0..4 {
            let settings = Settings { turns, ..settings.clone() };
            let turned = |[x, y]: [f32; 2]| match turns {
                1 => [1.0 - y, x],
                2 => [1.0 - x, 1.0 - y],
                3 => [y, 1.0 - x],
                _ => [x, y],
            };
            let places = [[0.2, 0.3], [0.8, 0.3], [0.2, 0.8]].map(turned);
            let found = covered(studio, &photo, &settings, &places);
            assert_eq!(found, [100, 0, 0], "turned {camera_turns} and {turns}");
        }
    }
}

#[test]
fn distances_are_covered_by_their_range() {
    let Some(studio) = studio() else { return };
    let mut photo = studio.load(&small_photo_of(gradient, 0));
    // From near on the left to far on the right, and a sky in the upper half.
    let depth = map(100, |x, _| [0.0, 0.0, 0.0, x]);
    let sky = map(100, |_, y| [0.0, 0.0, 0.0, f32::from(u8::from(y < 0.5))]);
    let maps = vec![(Find::Sky, sky), (Find::Depth, depth)];
    studio.stills.develop.set_maps(&mut photo, maps).unwrap();
    let places = [0.05, 0.3, 0.5, 0.7, 0.95].map(|x| [x, 0.75]);
    let test = |range, falloff| {
        let mut settings = Settings::default();
        settings.masks.push(mask(vec![Shape::Depth { range, falloff }.into()]));
        covered(studio, &photo, &settings, &places)
    };
    assert_eq!(test([0.0, 100.0], [0.0; 2]), [100; 5]);
    assert_eq!(test([0.0, 40.0], [0.0; 2]), [100, 100, 0, 0, 0]);
    assert_eq!(test([40.0, 60.0], [5.0; 2]), [0, 0, 100, 0, 0]);
    let half = test([90.0, 100.0], [40.0, 0.0]);
    assert!(half[2] == 0 && (45..=55).contains(&half[3]) && half[4] == 100, "{half:?}");
}

#[test]
fn a_tiny_map_still_follows_the_finest_edge() {
    let Some(studio) = studio() else { return };
    // Bright from one pixel to the next. The map has one texel for ten pixels.
    const EDGE: u32 = 333;
    let light = |bright: bool| if bright { 0.512f32 } else { 0.064 };
    let mut photo = studio.load(&photo_of(|x, _| [light(x >= EDGE); 3], 0));
    // With cube roots of 0.8 and 0.4, this makes 1 of one and 0 of the other.
    let follows = map(20, |_, _| [0.0, 2.5, 0.0, -1.0]);
    studio.stills.develop.set_maps(&mut photo, vec![(Find::Subject, follows)]).unwrap();
    let mut settings = Settings::default();
    settings.masks.push(mask(vec![Shape::Subject.into()]));
    let places =
        [-3i32, -2, 2, 3].map(|off| [(EDGE as i32 + off) as f32 / SIZE.0 as f32 + 0.0005, 0.5]);
    let found = covered(studio, &photo, &settings, &places);
    assert!(found[0] <= 2 && found[1] <= 5 && found[2] >= 95 && found[3] >= 98, "{found:?}");
}

#[test]
fn the_small_version_is_the_photo_as_it_is_seen() {
    let Some(studio) = studio() else { return };
    for turns in 0..4 {
        // Red in the corner that ends up at the upper left.
        let photo = studio.load(&photo_of(
            |x, y| {
                let (x, y) = (x < SIZE.0 / 4, y < SIZE.1 / 4);
                let (right, bottom) = (!x, !y);
                let here = match turns {
                    1 => x && bottom,
                    2 => right && bottom,
                    3 => right && y,
                    _ => x && y,
                };
                if here { [0.4, 0.1, 0.1] } else { [0.1; 3] }
            },
            turns,
        ));
        let small = studio.stills.develop.small(&photo, 100).unwrap();
        let (w, h) = (small.width, small.height);
        let tall = turns % 2 == 1;
        assert_eq!((w, h), if tall { (100, 150) } else { (150, 100) }, "{turns}");
        let red = |x: usize, y: usize| small.pixels[y * w + x][0] > 0.2;
        assert!(red(2, 2) && !red(w - 3, h - 3), "{turns}");
        assert!(!red(w - 3, h / 2) && !red(w / 2, h - 3), "{turns}");
    }
}

#[test]
fn maps_survive_being_kept() {
    let map = map(7, |x, y| [x, y, -1.5, 0.25]);
    let bytes = map.to_bytes();
    let back = Map::from_bytes(&bytes).unwrap();
    assert!((back.width, back.height) == (21, 14) && back.texels == map.texels);
    assert!(Map::from_bytes(&bytes[..bytes.len() - 1]).is_err() && Map::from_bytes(&[]).is_err());
}

#[test]
fn parts_add_subtract_and_intersect() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&small_photo_of(gradient, 0));
    let top = Shape::Linear { from: [0.5, 0.48], to: [0.5, 0.52] };
    // Top left, top right, bottom left, bottom right.
    let corners = [[0.1, 0.1], [0.9, 0.1], [0.1, 0.9], [0.9, 0.9]];
    let test = |parts: Vec<Part>, inverted: bool| {
        let mut settings = Settings::default();
        settings.masks.push(Mask { inverted, ..mask(parts) });
        covered(studio, &photo, &settings, &corners)
    };
    let with = |how, inverted| vec![left().into(), Part { how, inverted, shape: top.clone() }];
    assert_eq!(test(with(Combine::Add, false), false), [100, 100, 100, 0]);
    assert_eq!(test(with(Combine::Subtract, false), false), [0, 0, 100, 0]);
    assert_eq!(test(with(Combine::Intersect, false), false), [100, 0, 0, 0]);
    assert_eq!(test(with(Combine::Intersect, true), false), [0, 0, 100, 0]);
    assert_eq!(test(with(Combine::Intersect, false), true), [0, 100, 100, 100]);
    // The first part always adds, whatever it says.
    let first = Part { how: Combine::Subtract, inverted: false, shape: left() };
    assert_eq!(test(vec![first], false), [100, 0, 100, 0]);
}

#[test]
fn ranges_find_brightness_and_colour() {
    let Some(studio) = studio() else { return };
    // Four patches: dark grey, bright grey, red and blue.
    let scene = |x: u32, _| match x * 4 / SIZE.0 {
        0 => [0.02; 3],
        1 => [0.5; 3],
        2 => [0.30, 0.06, 0.05],
        _ => [0.15, 0.20, 0.60],
    };
    let photo = studio.load(&photo_of(scene, 0));
    let places = [[0.12, 0.5], [0.37, 0.5], [0.62, 0.5], [0.87, 0.5]];
    let develop = &studio.stills.develop;
    let at = |i: usize| places[i].map(|v| v * 100.0).map(|v| v / 100.0);
    let pick = |i: usize| [at(i)[0] * SIZE.0 as f32, at(i)[1] * SIZE.1 as f32];
    let plain = Settings::default();

    for (i, expected) in [(0, [100, 0, 0, 0]), (1, [0, 100, 0, 0])] {
        let light = develop.pick_lightness(&photo, &plain, pick(i)).unwrap();
        let range = [light - 5.0, light + 5.0];
        let shape = Shape::Luminance { range, falloff: [5.0; 2] };
        let settings = Settings { masks: vec![mask(vec![shape.into()])], ..plain.clone() };
        assert_eq!(covered(studio, &photo, &settings, &places), expected, "{range:?}");
    }
    for (i, expected) in [(2, [0, 0, 100, 0]), (3, [0, 0, 0, 100])] {
        let sample = develop.pick_sample(&photo, &plain, pick(i)).unwrap();
        let shape = Shape::Colour { samples: vec![sample], range: 50.0 };
        let mut settings = Settings { masks: vec![mask(vec![shape.into()])], ..plain.clone() };
        assert_eq!(covered(studio, &photo, &settings, &places), expected, "{sample:?}");
        // What a range covers must not move while the photo is edited.
        settings.exposure = 1.5;
        settings.white_balance = Some(WhiteBalance { kelvin: 9000.0, tint: 30.0 });
        assert_eq!(covered(studio, &photo, &settings, &places), expected);
    }
}

#[test]
fn strokes_build_up_erase_and_keep_to_their_density() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&small_photo_of(gradient, 0));
    let line = [[0.2, 0.5], [0.8, 0.5]];
    let soft = Stroke { flow: 50.0, ..stroke(&line, 0.1) };
    let at = [[0.5, 0.5], [0.5, 0.9]];
    let middle = |strokes: Vec<Stroke>| {
        let mut settings = Settings::default();
        settings.masks.push(mask(vec![brush(strokes).into()]));
        let found = covered(studio, &photo, &settings, &at);
        assert_eq!(found[1], 0);
        found[0]
    };
    let near = |a: i32, b: i32| assert!((a - b).abs() <= 1, "{a} instead of {b}");
    near(middle(vec![soft.clone()]), 50);
    near(middle(vec![soft.clone(), soft.clone()]), 75);
    // Going over the same place within one stroke does not count twice.
    let back = Stroke { flow: 50.0, ..stroke(&[line[0], line[1], line[0]], 0.1) };
    near(middle(vec![back]), 50);
    let thin = Stroke { density: 60.0, flow: 100.0, ..soft.clone() };
    near(middle(vec![thin.clone(), thin.clone()]), 60);
    let erase = Stroke { erase: true, ..soft.clone() };
    near(middle(vec![thin, erase]), 30);
    let press = |p: f32| Stroke {
        path: line.iter().map(|at| Dab::new(*at, p)).collect(),
        ..stroke(&line, 0.1)
    };
    near(middle(vec![press(0.4)]), 40);
}

/// The sides of a map are no whole number of the groups a graphics card works
/// in. What is left over must not land in the next row, or in the next map.
#[test]
fn painting_at_an_edge_stays_out_of_the_other_edge_and_the_other_brush() {
    let Some(studio) = studio() else { return };
    for turns in 0..4 {
        let photo = studio.load(&photo_of(gradient, turns));
        let middle = stroke(&[[0.4, 0.5], [0.6, 0.5]], 0.03);
        let edges =
            [stroke(&[[0.0, 1.0], [1.0, 1.0]], 0.03), stroke(&[[1.0, 0.0], [1.0, 1.0]], 0.03)];
        // Not alike, so that each brush keeps its own map.
        let other = stroke(&[[0.5, 0.4], [0.5, 0.6]], 0.02);
        // Both do something, or only the one that is shown would have a map.
        let lighter = |strokes: Vec<Stroke>| Mask {
            adjust: Local { exposure: 0.5, ..Local::default() },
            ..mask(vec![brush(strokes).into()])
        };
        let masks = vec![lighter(vec![middle.clone()]), lighter(vec![other])];
        let mut settings = Settings { masks, ..Settings::default() };
        let mut view = View::default();
        let canvas = photo.canvas(&settings);
        let (w, h) = (canvas.width as usize, canvas.height as usize);
        let mut shown = |settings: &Settings, mask: usize| {
            let show = Show::Mask(mask, Overlay::WhiteOnBlack);
            showing(studio, &mut view, &photo, settings, 0, show)
        };
        shown(&settings, 0);
        // Only the first brush is painted again, along the bottom and the right.
        settings.masks[0].parts = vec![brush(vec![middle.clone(), edges[0].clone()]).into()];
        shown(&settings, 0);
        settings.masks[0].parts = vec![brush([vec![middle], edges.to_vec()].concat()).into()];
        let first = shown(&settings, 0);
        let second = shown(&settings, 1);
        for y in 0..h * 8 / 10 {
            assert_eq!(first[y * w][0], 0, "at the left of row {y}, turned {turns} times");
        }
        for x in 0..w * 8 / 10 {
            assert_eq!(first[x][0], 0, "at the top of column {x}, turned {turns} times");
            assert_eq!(second[x][0], 0, "the other brush in column {x}, turned {turns} times");
            assert_eq!(second[(h - 1) * w + x][0], 0, "the other brush, below column {x}");
        }
        for y in 0..h {
            assert_eq!(second[y * w][0], 0, "the other brush in row {y}, turned {turns} times");
            assert_eq!(second[y * w + w - 1][0], 0, "the other brush, right of row {y}");
        }
    }
}

/// Everything that decides what a mask looks like, changed one after the other in
/// one view, must look the same as starting afresh.
#[test]
fn nothing_stale_is_shown_while_masks_change() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&small_photo_of(gradient, 0));
    let mut view = View::default();
    let mut settings = Settings::default();
    let adjust = Local { exposure: 1.5, texture: 30.0, ..Local::default() };
    let zigzag: Vec<[f32; 2]> =
        (0..40).map(|i| [0.1 + 0.02 * i as f32, 0.3 + 0.2 * (i % 2) as f32]).collect();
    let mut check = |settings: &Settings, what: &str| {
        let kept = on_screen(studio, &mut view, &photo, settings, 7);
        let fresh = on_screen(studio, &mut View::default(), &photo, settings, 7);
        assert!(kept == fresh, "{what}");
        kept
    };
    let first = check(&settings, "no masks");
    settings.masks.push(Mask { adjust, ..mask(vec![brush(vec![]).into()]) });
    fn strokes(settings: &mut Settings, i: usize) -> &mut Vec<Stroke> {
        let Shape::Brush { strokes } = &mut settings.masks[i].parts[0].shape else { panic!() };
        strokes
    }
    // Point by point, and in leaps, as with a hand that is quicker than the drawing.
    for i in [1, 2, 3, 4, 9, 10, 25, 39] {
        *strokes(&mut settings, 0) = vec![stroke(&zigzag[..i], 0.05)];
        check(&settings, "a stroke getting longer");
    }
    let long = settings.clone();
    // Simplifying the finished stroke changes it a little everywhere.
    let mut simple = settings.clone();
    strokes(&mut simple, 0)[0].path = strokes(&mut settings, 0)[0].path.simplified([1.0; 2], 0.02);
    check(&simple, "a simpler path");
    strokes(&mut settings, 0).push(Stroke { erase: true, ..stroke(&[[0.5, 0.4]], 0.2) });
    check(&settings, "erasing");
    check(&long, "undone");
    let other = brush(vec![stroke(&[[0.8, 0.8], [0.6, 0.9]], 0.1)]);
    settings.masks.push(Mask { adjust, ..mask(vec![other.into()]) });
    check(&settings, "a second brush");
    settings.masks.remove(0);
    check(&settings, "without the first");
    strokes(&mut settings, 0).push(stroke(&[[0.2, 0.2]], 0.003));
    check(&settings, "a small brush, which needs a finer map");
    settings.masks[0].inverted = true;
    check(&settings, "inverted");
    settings.masks[0].adjust.texture = 0.0;
    check(&settings, "less to do");
    settings.crop = Some(Crop { x: 0.4, width: 0.6, ..Crop::FULL });
    check(&settings, "cropped");
    settings.crop = None;
    settings.masks.clear();
    assert!(check(&settings, "gone again") == first);
}

/// Exports are made in pieces, and must look like the screen.
#[test]
fn masks_look_the_same_on_screen_and_in_a_file() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&small_photo_of(gradient, 0));
    let adjust = Local { exposure: -1.0, clarity: 50.0, noise: 40.0, ..Local::default() };
    let shapes = [
        left(),
        brush(vec![stroke(&[[0.2, 0.2], [0.7, 0.8]], 0.08)]),
        Shape::Radial { centre: [0.7, 0.3], radius: [0.2, 0.3], angle: 20.0, feather: 80.0 },
        Shape::Luminance { range: [40.0, 100.0], falloff: [20.0, 0.0] },
        Shape::Colour { samples: vec![[0.5, 0.1, 0.05]], range: 60.0 },
    ];
    let masks = shapes.map(|s| Mask { adjust, ..mask(vec![s.into()]) }).to_vec();
    let settings = Settings { masks, ..Default::default() };
    let still = studio.still(&photo, &settings);
    let screen = on_screen(studio, &mut View::default(), &photo, &settings, 23);
    let worst = screen
        .iter()
        .flatten()
        .zip(&still.rgb)
        .map(|(a, b)| (a - i32::from(*b)).abs())
        .max()
        .unwrap();
    assert!(worst <= 2, "{worst}");
}

/// Tone is set by a step that is built for the masks at hand. A window draws
/// with one that suits any masks until that is ready.
#[test]
fn the_step_built_for_some_masks_gives_the_picture_that_the_one_for_any_masks_gives() {
    let (Some(fitted), Some(any)) = (studio(), another_studio()) else { return };
    any.stills.develop.suit_any_masks();
    let raw = small_photo_of(gradient, 0);
    let adjust = |i: usize| Local {
        exposure: 0.5 - 0.2 * i as f32,
        contrast: 20.0,
        highlights: -30.0,
        clarity: 30.0,
        dehaze: 10.0,
        saturation: 25.0,
        hue: 15.0,
        temperature: -20.0,
        sharpness: 30.0,
        ..Local::default()
    };
    let shape = |i: usize| match i % 3 {
        0 => Shape::Linear { from: [0.1 * i as f32, 0.2], to: [0.9, 0.1 * i as f32] },
        1 => brush(vec![stroke(&[[0.1, 0.1 * i as f32], [0.9, 0.8]], 0.1)]),
        _ => {
            let centre = [0.1 * i as f32, 0.5];
            Shape::Radial { centre, radius: [0.3, 0.2], angle: 10.0, feather: 70.0 }
        }
    };
    // None, some in one layer, and so many that there are three layers.
    for count in [0, 1, 4, 9] {
        let masks = (0..count).map(|i| Mask { adjust: adjust(i), ..mask(vec![shape(i).into()]) });
        let settings = Settings { exposure: 0.3, masks: masks.collect(), ..Default::default() };
        let stills = [fitted, &any].map(|s| s.still(&s.load(&raw), &settings));
        let screens = [fitted, &any]
            .map(|s| on_screen(s, &mut View::default(), &s.load(&raw), &settings, 23));
        let apart = stills[0].rgb.iter().zip(&stills[1].rgb).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(apart.unwrap() <= 1, "{count} masks in a file: {apart:?}");
        let pairs = screens[0].iter().flatten().zip(screens[1].iter().flatten());
        let apart = pairs.map(|(a, b)| (a - b).abs()).max().unwrap();
        assert!(apart <= 1, "{count} masks on screen: {apart}");
    }
    // The masks do something, or the same picture would say nothing.
    let plain = Settings { exposure: 0.3, ..Default::default() };
    let one = Mask { adjust: adjust(0), ..mask(vec![shape(0).into()]) };
    let masked = Settings { masks: vec![one], ..plain.clone() };
    let photo = fitted.load(&raw);
    assert!(difference(&fitted.still(&photo, &plain), &fitted.still(&photo, &masked)) > 1.0);
}

#[test]
fn only_what_is_out_of_focus_is_blurred() {
    let Some(studio) = studio() else { return };
    // Fine stripes everywhere, near on the left and far on the right.
    let stripes = |x: u32, _: u32| if x % 8 < 4 { [0.1; 3] } else { [0.4; 3] };
    for turns in [0, 1] {
        let mut photo = studio.load(&photo_of(stripes, turns));
        let depth = map(100, |x, _| [0.0, 0.0, 0.0, f32::from(u8::from(x > 0.5))]);
        let develop = &studio.stills.develop;
        let settings = |amount, focus| Settings {
            blur_amount: amount,
            blur_focus: focus,
            sharpen_amount: 0.0,
            noise_colour: 0.0,
            ..Settings::default()
        };
        let plain = studio.still(&photo, &settings(0.0, 0.0));
        // As long as nobody knows the distances, nothing happens.
        assert_eq!(difference(&plain, &studio.still(&photo, &settings(100.0, 1.0))), 0.0);
        develop.set_maps(&mut photo, vec![(Find::Depth, depth)]).unwrap();
        // How much each half varies.
        let contrast = |still: &Still| {
            let (w, h) = (still.width, still.height);
            [w / 8..w * 3 / 8, w * 5 / 8..w * 7 / 8].map(|xs| {
                let all = xs.flat_map(|x| (h / 4..h * 3 / 4).map(move |y| (x, y)));
                let all: Vec<i32> = all.map(|(x, y)| pixel(&still.rgb, w, x, y)[1]).collect();
                all.iter().max().unwrap() - all.iter().min().unwrap()
            })
        };
        let [left, right] = contrast(&plain);
        assert!(left > 60 && right > 60, "{left} {right}");
        let [near, far] = contrast(&studio.still(&photo, &settings(100.0, 1.0)));
        assert!(near == left && far < right / 3, "{turns}: {near} and {far} of {left}");
        let [near, far] = contrast(&studio.still(&photo, &settings(100.0, 100.0)));
        assert!(near < left / 3 && far == right, "{turns}: {near} and {far} of {left}");
    }
}
