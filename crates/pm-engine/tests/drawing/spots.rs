//! Healing, cloning and red eyes on made-up photos. Skipped without a GPU.

use crate::common::{SIZE, Studio, gradient, on_screen, photo_of, pixel, small_photo_of, studio};
use std::sync::Arc;

use half::f16;
use pm_edit::{Crop, Dab, Mask, Path, Settings, Shape, Spot, SpotKind};
use pm_engine::{FILL_SIDE, Fill, Photo, View};

/// Half the diagonal in pixels.
fn unit() -> f32 {
    (SIZE.0 as f32).hypot(SIZE.1 as f32) / 2.0
}

fn fraction([x, y]: [f32; 2]) -> [f32; 2] {
    [x / SIZE.0 as f32, y / SIZE.1 as f32]
}

/// A round spot; everything in pixels.
fn round(at: [f32; 2], radius: f32, offset: [f32; 2]) -> Spot {
    Spot {
        path: Path::point(fraction(at)),
        size: radius / unit(),
        offset: fraction(offset),
        ..Spot::default()
    }
}

/// Without anything that looks at the pixels around each pixel.
fn with(spots: Vec<Spot>) -> Settings {
    Settings { spots, sharpen_amount: 0.0, noise_colour: 0.0, ..Settings::default() }
}

/// `scene` with dark specks on it.
fn dusty(specks: &[([f32; 2], f32)]) -> impl Fn(u32, u32) -> [f32; 3] + '_ {
    move |x, y| {
        let near = |(at, r): &([f32; 2], f32)| (x as f32 - at[0]).hypot(y as f32 - at[1]) < *r;
        gradient(x, y).map(|v| if specks.iter().any(near) { v * 0.3 } else { v })
    }
}

/// The largest difference between two pictures, inside or outside a circle.
fn worst(a: &[u8], b: &[u8], at: [f32; 2], radius: f32, inside: bool) -> i32 {
    let mut worst = 0;
    for y in 2..SIZE.1 - 2 {
        for x in 2..SIZE.0 - 2 {
            let far = (x as f32 + 0.5 - at[0]).hypot(y as f32 + 0.5 - at[1]);
            if (far < radius) == inside {
                let (a, b) = (pixel(a, SIZE.0, x, y), pixel(b, SIZE.0, x, y));
                worst = (0..3).map(|i| (a[i] - b[i]).abs()).fold(worst, i32::max);
            }
        }
    }
    worst
}

fn render(studio: &Studio, photo: &Photo, settings: &Settings) -> Vec<u8> {
    studio.still(photo, settings).rgb
}

#[test]
fn a_healed_speck_leaves_nothing_behind() {
    let Some(studio) = studio() else { return };
    let speck = [200.0, 150.0];
    let clean = render(studio, &studio.load(&photo_of(gradient, 0)), &with(vec![]));
    let photo = studio.load(&photo_of(dusty(&[(speck, 8.0)]), 0));
    let before = render(studio, &photo, &with(vec![]));
    assert!(worst(&before, &clean, speck, 8.0, true) > 40);
    // The source is somewhere much brighter and of another colour.
    let after = render(studio, &photo, &with(vec![round(speck, 14.0, [220.0, 90.0])]));
    let left = worst(&after, &clean, speck, 16.0, true);
    assert!(left <= 3, "{left}");
    // Nothing else changes at all.
    assert_eq!(worst(&after, &before, speck, 16.0, false), 0);
}

#[test]
fn a_line_is_healed_along_its_whole_length() {
    let Some(studio) = studio() else { return };
    let wire = |x: u32, y: u32| {
        let on = (y as f32 - 100.0 - 0.3 * x as f32).abs() < 3.0 && (100..400).contains(&x);
        gradient(x, y).map(|v| if on { v * 0.2 } else { v })
    };
    let clean = render(studio, &studio.load(&photo_of(gradient, 0)), &with(vec![]));
    let photo = studio.load(&photo_of(wire, 0));
    let ends = [[96.0, 128.8], [250.0, 175.0], [404.0, 221.2]];
    let path: Path = ends.iter().map(|p| Dab::new(fraction(*p), 1.0)).collect();
    let spot = Spot { path, ..round([0.0, 0.0], 10.0, [0.0, 60.0]) };
    let after = render(studio, &photo, &with(vec![spot]));
    let left = worst(&after, &clean, [0.0, 0.0], 0.0, false);
    assert!(left <= 4, "{left}");
}

#[test]
fn a_clone_is_an_exact_copy() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(gradient, 0));
    let plain = render(studio, &photo, &with(vec![]));
    let (at, offset) = ([150.0, 150.0], [200, 100]);
    let spot =
        Spot { kind: SpotKind::Clone, feather: 0.0, ..round(at, 20.0, offset.map(|v| v as f32)) };
    let copied = render(studio, &photo, &with(vec![spot.clone()]));
    let half = render(studio, &photo, &with(vec![Spot { opacity: 50.0, ..spot }]));
    for y in 135..165 {
        for x in 135..165 {
            if (x as f32 + 0.5 - at[0]).hypot(y as f32 + 0.5 - at[1]) > 18.0 {
                continue;
            }
            let there = pixel(&plain, SIZE.0, x + offset[0], y + offset[1]);
            let here = pixel(&copied, SIZE.0, x, y);
            assert!((0..3).all(|i| (there[i] - here[i]).abs() <= 1), "{there:?} {here:?}");
            let (own, mixed) = (pixel(&plain, SIZE.0, x, y), pixel(&half, SIZE.0, x, y));
            let between =
                |i: usize| mixed[i] >= own[i].min(here[i]) && mixed[i] <= own[i].max(here[i]);
            assert!((0..3).all(between), "{own:?} {mixed:?} {here:?}");
        }
    }
}

#[test]
fn only_the_red_of_an_eye_turns_grey() {
    let Some(studio) = studio() else { return };
    let eye = [300.0, 200.0];
    let scene = |x: u32, y: u32| {
        let far = (x as f32 + 0.5 - eye[0]).hypot(y as f32 + 0.5 - eye[1]);
        match far {
            f if f < 3.0 => [0.8; 3],
            f if f < 14.0 => [0.45, 0.05, 0.06],
            _ => [0.35, 0.27, 0.24],
        }
    };
    let photo = studio.load(&photo_of(scene, 0));
    let before = render(studio, &photo, &with(vec![]));
    let kind = SpotKind::RedEye;
    let mut dark = Vec::new();
    for darken in [0.0, 100.0] {
        let spot = Spot { kind, darken, feather: 10.0, ..round(eye, 24.0, [0.0; 2]) };
        let after = render(studio, &photo, &with(vec![spot]));
        let pupil = pixel(&after, SIZE.0, 309, 200);
        let grey = pupil.iter().max().unwrap() - pupil.iter().min().unwrap();
        assert!(grey <= 12, "{pupil:?}");
        dark.push(pupil[1]);
        // The light in the middle and the skin around it stay.
        for at in [[300, 200], [318, 200], [300, 219]] {
            let (a, b) =
                (pixel(&before, SIZE.0, at[0], at[1]), pixel(&after, SIZE.0, at[0], at[1]));
            assert!((0..3).all(|i| (a[i] - b[i]).abs() <= 2), "{at:?}: {a:?} {b:?}");
        }
    }
    assert!(dark[0] > dark[1] + 10, "{dark:?}");
}

/// The source of a spot can lie in one that was repaired before.
#[test]
fn spots_build_on_earlier_ones() {
    let Some(studio) = studio() else { return };
    let specks = [([200.0, 150.0], 8.0), ([260.0, 150.0], 8.0), ([320.0, 150.0], 8.0)];
    let clean = render(studio, &studio.load(&photo_of(gradient, 0)), &with(vec![]));
    let photo = studio.load(&photo_of(dusty(&specks), 0));
    // Each is healed from the one to its right, starting with the last.
    let spots = vec![
        round(specks[2].0, 14.0, [60.0, 0.0]),
        round(specks[1].0, 14.0, [60.0, 0.0]),
        round(specks[0].0, 14.0, [60.0, 0.0]),
    ];
    let after = render(studio, &photo, &with(spots.clone()));
    let left = worst(&after, &clean, [0.0; 2], 0.0, false);
    assert!(left <= 3, "{left}");
    // The other way around, they copy each other's specks.
    let backwards = spots.into_iter().rev().collect();
    let after = render(studio, &photo, &with(backwards));
    assert!(worst(&after, &clean, [0.0; 2], 0.0, false) > 40);
}

#[test]
fn spots_stay_on_the_photo_and_files_match_the_screen() {
    let Some(studio) = studio() else { return };
    let speck = [200.0, 150.0];
    for camera_turns in 0..4usize {
        // Where that speck is once the photo is upright.
        let [u, v] = fraction(speck);
        let upright = match camera_turns {
            1 => [1.0 - v, u],
            2 => [1.0 - u, 1.0 - v],
            3 => [v, 1.0 - u],
            _ => [u, v],
        };
        let clean = studio.load(&photo_of(gradient, camera_turns as u32));
        let photo = studio.load(&photo_of(dusty(&[(speck, 8.0)]), camera_turns as u32));
        let offset = if camera_turns % 2 == 0 { [0.2, 0.1] } else { [0.1, 0.2] };
        let spot = Spot { path: Path::point(upright), offset, ..round(speck, 14.0, [0.0; 2]) };
        // Everything for an upright photo, and one of them for each of the others.
        let edits = [(0, 0.0, 0.0), (1, 3.0, 0.0), (2, 0.0, 25.0)];
        let tried = if camera_turns == 0 { 0..3 } else { camera_turns - 1..camera_turns };
        for (turns, angle, vertical) in edits[tried].iter().copied() {
            let size = clean.size(turns);
            let settings = Settings {
                turns,
                perspective_vertical: vertical,
                crop: Some(Crop { width: 0.9, height: 0.9, ..Crop::FULL }.with_angle(angle, size)),
                clarity: 40.0,
                shadows: 40.0,
                ..with(vec![spot.clone()])
            };
            let context = format!("turned {camera_turns} and {turns}");
            let healed = studio.still(&photo, &settings);
            let ideal = studio.still(&clean, &Settings { spots: vec![], ..settings.clone() });
            let off = healed.rgb.iter().zip(&ideal.rgb).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(off.unwrap() <= 5, "{context}: {off:?}");
            let screen = on_screen(studio, &mut View::default(), &photo, &settings, 9);
            let off = screen.iter().flatten().zip(&healed.rgb);
            let off: Vec<_> = off.map(|(a, b)| (a - i32::from(*b)).abs()).collect();
            // Drivers round a little differently, which shows in a few places.
            let (most, rough) = (off.iter().max(), off.iter().filter(|o| **o > 2).count());
            assert!(
                *most.unwrap() <= 3 && rough * 1000 <= off.len(),
                "{context}: {most:?} {rough}"
            );
        }
    }
}

#[test]
fn nothing_stale_is_shown_while_spots_change() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&small_photo_of(dusty(&[([200.0, 150.0], 8.0)]), 0));
    let other = studio.load(&small_photo_of(dusty(&[([240.0, 150.0], 8.0)]), 0));
    let mut view = View::default();
    let mut check = |photo: &Photo, settings: &Settings, what: &str| {
        let kept = on_screen(studio, &mut view, photo, settings, 7);
        let fresh = on_screen(studio, &mut View::default(), photo, settings, 7);
        assert!(kept == fresh, "{what}");
        kept
    };
    let mut settings = Settings::default();
    let first = check(&photo, &settings, "none");
    settings.spots.push(round([200.0, 150.0], 14.0, [60.0, 0.0]));
    check(&photo, &settings, "one");
    check(&other, &settings, "the same in another photo");
    check(&photo, &settings, "back again");
    settings.spots[0].offset = [0.0, 0.2];
    check(&photo, &settings, "another source");
    settings.spots[0].size *= 1.5;
    check(&photo, &settings, "larger");
    settings
        .spots
        .push(Spot { kind: SpotKind::Clone, ..round([200.0, 250.0], 14.0, [0.0, -100.0]) });
    check(&photo, &settings, "two");
    settings.lens_distortion = 30.0;
    check(&photo, &settings, "through a lens");
    settings.masks.push(Mask {
        parts: vec![Shape::Luminance { range: [0.0, 50.0], falloff: [0.0, 10.0] }.into()],
        adjust: pm_edit::Local { exposure: 1.0, ..Default::default() },
        ..Mask::default()
    });
    check(&photo, &settings, "with a mask");
    assert!(check(&photo, &Settings::default(), "none again") == first);
}

#[test]
fn sources_are_found_where_nothing_is_in_the_way() {
    let Some(studio) = studio() else { return };
    // Stripes on the left, plain on the right.
    let scene = |x: u32, y: u32| {
        let stripes = x < 280 && (y / 9).is_multiple_of(2);
        let speck = (x as f32 - 310.0).hypot(y as f32 - 200.0) < 8.0;
        [if stripes || speck { 0.05 } else { 0.3 }; 3]
    };
    let spot = round([310.0, 200.0], 14.0, [0.0; 2]);
    for turns in 0..4 {
        let photo = studio.load(&photo_of(scene, turns));
        let [u, v] = fraction([310.0, 200.0]);
        let upright = match turns {
            1 => [1.0 - v, u],
            2 => [1.0 - u, 1.0 - v],
            3 => [v, 1.0 - u],
            _ => [u, v],
        };
        let spot = Spot { path: Path::point(upright), ..spot.clone() };
        let develop = &studio.stills.develop;
        let mut seen: Vec<[f32; 2]> = Vec::new();
        for skip in 0..3 {
            let [x, y] = develop.find_source(&photo, &[], &spot, skip).unwrap();
            // Back to the photo as it is stored, in pixels.
            let [x, y] = match turns {
                1 => [y, -x],
                2 => [-x, -y],
                3 => [-y, x],
                _ => [x, y],
            };
            let at = [310.0 + x * SIZE.0 as f32, 200.0 + y * SIZE.1 as f32];
            assert!(at[0] > 293.0 && at[0] < 586.0, "turned {turns}, {skip}: {at:?}");
            assert!((at[0] - 310.0).hypot(at[1] - 200.0) > 26.0, "{at:?}");
            assert!(!seen.contains(&at));
            seen.push(at);
        }
        // Places that are repaired themselves are avoided.
        let first = develop.find_source(&photo, &[], &spot, 0).unwrap();
        let taken = Spot { path: spot.path.moved(first), ..spot.clone() };
        let second = develop.find_source(&photo, &[taken], &spot, 0).unwrap();
        assert_ne!(first, second);
    }
}

/// The same colour everywhere, and detail from a place to the right, if any.
fn plain(colour: [f32; 3], shift: Option<f32>) -> Fill {
    let texel = |c: [f32; 4]| vec![c.map(f16::from_f32); FILL_SIDE * FILL_SIDE];
    let field = shift.map_or([0.0; 4], |x| [x, 0.0, 1.0, 0.0]);
    Fill { colours: texel([colour[0], colour[1], colour[2], 1.0]), field: texel(field) }
}

#[test]
fn removed_things_show_what_they_were_filled_with() {
    let Some(studio) = studio() else { return };
    let speck = [200.0, 150.0];
    let mut photo = studio.load(&photo_of(dusty(&[(speck, 8.0)]), 0));
    let removed = Spot { kind: SpotKind::Remove, ..round(speck, 14.0, [0.0; 2]) };
    let settings = with(vec![removed]);
    let before = render(studio, &photo, &with(vec![]));
    // As long as nobody knows what to put there, it stays.
    assert_eq!(worst(&render(studio, &photo, &settings), &before, speck, 30.0, true), 0);

    let removals = photo.removals(&settings);
    assert!(removals.len() == 1 && !photo.has_fill(&removals[0]) && removals[0].earlier.is_empty());
    let fills = |colour| vec![(removals[0].clone(), Arc::new(plain(colour, None)))];
    studio.stills.develop.set_fills(&mut photo, fills([0.4, 0.1, 0.1])).unwrap();
    assert!(photo.has_fill(&removals[0]));
    let after = render(studio, &photo, &settings);
    let [r, g, b] = [0, 1, 2].map(|c| pixel(&after, SIZE.0, 200, 150)[c]);
    assert!(r > g + 40 && r > b + 40, "{r} {g} {b}");
    assert_eq!(worst(&after, &before, speck, 14.0 * 1.2 + 2.0, false), 0);
    // Something moved needs another fill.
    let moved = Spot { kind: SpotKind::Remove, ..round([210.0, 150.0], 14.0, [0.0; 2]) };
    let moved = with(vec![moved]);
    assert!(!photo.has_fill(&photo.removals(&moved)[0]));
    assert_eq!(worst(&render(studio, &photo, &moved), &before, speck, 40.0, true), 0);
    // And a healed spot can take from a filled place.
    let mut both = settings.clone();
    both.spots.push(Spot {
        kind: SpotKind::Clone,
        feather: 0.0,
        ..round([300.0, 150.0], 6.0, [-100.0, 0.0])
    });
    let copied = render(studio, &photo, &both);
    let (a, b) = (pixel(&copied, SIZE.0, 300, 150), pixel(&copied, SIZE.0, 200, 150));
    assert!((0..3).all(|c| (a[c] - b[c]).abs() <= 2), "{a:?} {b:?}");
}

#[test]
fn a_removal_knows_what_was_removed_before_it() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&photo_of(gradient, 0));
    let removed = |at| Spot { kind: SpotKind::Remove, ..round(at, 10.0, [0.0; 2]) };
    let spots = vec![
        removed([100.0, 100.0]),
        round([120.0, 100.0], 9.0, [50.0, 0.0]),
        removed([140.0, 100.0]),
    ];
    let removals = photo.removals(&with(spots.clone()));
    // Healed spots do not count, and what comes later neither.
    assert_eq!(removals.iter().map(|r| r.earlier.len()).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(photo.removals(&with(spots[..2].to_vec())), removals[..1]);
    let [_, outline] = [0, 1].map(|_| removals[1].outline());
    let [left, top, right, bottom] = removals[1].area;
    let at = fraction([140.0, 100.0]);
    let middle = [(at[0] - left) / (right - left), (at[1] - top) / (bottom - top)];
    assert!((outline(middle) + 1.0).abs() < 0.05, "{}", outline(middle));
}
