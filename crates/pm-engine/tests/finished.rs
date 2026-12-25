//! Photos that are not mosaics: finished pictures and merged light.

mod common;

use common::{photo_of, pixel, studio};
use half::f16;
use pm_edit::Settings;
use pm_raw::{Finished, Pixels, RawPhoto};

const SIZE: (u32, u32) = (321, 215);

/// XYZ to Display P3, as finished pictures come with.
const P3: [[f32; 3]; 3] = [
    [2.493_497, -0.931_383_6, -0.402_710_8],
    [-0.829_489, 1.762_664, 0.023_624_69],
    [0.035_845_83, -0.076_172_39, 0.956_884_5],
];

fn photo(pixels: Pixels) -> RawPhoto {
    let (width, height) = SIZE;
    RawPhoto { width, height, pixels, wb: [1.0; 3], xyz_to_cam: P3, ..photo_of(|_, _| [0.1; 3], 0) }
}

/// Every kind of colour, including the brightest and darkest.
fn colours(x: u32, y: u32) -> [u8; 3] {
    let up = |v: u32, of: u32| (v * 255 / (of - 1)) as u8;
    [up(x, SIZE.0), up(y, SIZE.1), up((x * 3 + y * 5) % 256, 256)]
}

fn picture() -> RawPhoto {
    let pixels = (0..SIZE.1).flat_map(|y| (0..SIZE.0).map(move |x| colours(x, y)));
    let pixels = pixels.map(|[r, g, b]| [r, g, b, 255]).collect();
    photo(Pixels::Finished(Finished::Eight { pixels, srgb: true }))
}

#[test]
fn an_untouched_picture_comes_out_as_it_went_in() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&picture());
    let still = studio.still(&photo, &Settings::untouched());
    assert_eq!((still.width, still.height), SIZE);
    let (mut worst, mut rough) = (0, 0);
    for y in 0..SIZE.1 {
        for x in 0..SIZE.0 {
            let have = pixel(&still.rgb, SIZE.0, x, y);
            for (have, want) in have.iter().zip(colours(x, y)) {
                let off = (have - i32::from(want)).abs();
                worst = worst.max(off);
                rough += u32::from(off > 1);
            }
        }
    }
    // Rounding, with the little noise that hides it. Drivers read between the steps of a
    // table more or less exactly, which shows in a few places.
    let most = SIZE.0 * SIZE.1 * 3 / 500;
    assert!(worst <= 2 && rough <= most, "off by {worst}, and by more than 1 in {rough}");
    println!("off by {worst}, and by more than 1 in {rough} of {}", SIZE.0 * SIZE.1 * 3);
}

#[test]
fn sliders_work_on_a_finished_picture() {
    let Some(studio) = studio() else { return };
    let photo = studio.load(&picture());
    let at = |settings: &Settings| pixel(&studio.still(&photo, settings).rgb, SIZE.0, 160, 107);
    let plain = at(&Settings::untouched());
    let brighter = at(&Settings { exposure: 1.0, ..Settings::untouched() });
    let darker = at(&Settings { exposure: -1.0, ..Settings::untouched() });
    assert!(brighter[1] > plain[1] + 25 && darker[1] < plain[1] - 25, "{plain:?}");
    // White comes down to grey rather than staying stuck.
    let white = photo_white(&studio, -1.0);
    assert!((150..250).contains(&white), "{white}");
}

fn photo_white(studio: &common::Studio, exposure: f32) -> i32 {
    let pixels = vec![[255; 4]; (SIZE.0 * SIZE.1) as usize];
    let photo = studio.load(&photo(Pixels::Finished(Finished::Eight { pixels, srgb: true })));
    let still = studio.still(&photo, &Settings { exposure, ..Settings::untouched() });
    pixel(&still.rgb, SIZE.0, 100, 100)[0]
}

#[test]
fn merged_light_looks_like_the_photo_it_came_from() {
    let Some(studio) = studio() else { return };
    let grey = photo_of(|_, _| [0.2; 3], 0);
    let shown = |raw: &RawPhoto, exposure: f32| {
        let settings = Settings { exposure, ..Settings::untouched() };
        let photo = studio.load(raw);
        pixel(&studio.still(&photo, &settings).rgb, raw.width, 100, 100)
    };
    let light = |level: f32| {
        // As recorded, so before white balance.
        let gains = grey.wb;
        let one = [level / gains[0], level / gains[1], level / gains[2], 0.0].map(f16::from_f32);
        let pixels = Pixels::Light(vec![one; (SIZE.0 * SIZE.1) as usize]);
        RawPhoto { width: SIZE.0, height: SIZE.1, pixels, info: Default::default(), ..grey }
    };
    let (a, b) = (shown(&grey, 0.0), shown(&light(0.2), 0.0));
    assert!((0..3).all(|c| (a[c] - b[c]).abs() <= 1), "{a:?} {b:?}");
    // Eight times as much light as a sensor holds is all still there.
    let (a, b) = (shown(&grey, 0.0), shown(&light(8.0), -40f32.log2()));
    assert!((0..3).all(|c| (a[c] - b[c]).abs() <= 1), "{a:?} {b:?}");
}

#[test]
fn the_light_of_a_photo_is_what_was_recorded() {
    let Some(studio) = studio() else { return };
    // A width whose rows do not fill the graphics card's rows of memory.
    let (width, height) = SIZE;
    let recorded = |x: u32, y: u32| {
        let (u, v) = (x as f32 / width as f32, y as f32 / height as f32);
        [0.01 + 3.0 * u, 0.5 * v, 0.2 + u * v, 0.0].map(f16::from_f32)
    };
    let places = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
    let pixels: Vec<[f16; 4]> = places.map(|(x, y)| recorded(x, y)).collect();
    let raw = RawPhoto {
        width,
        height,
        pixels: Pixels::Light(pixels.clone()),
        info: Default::default(),
        ..photo_of(|_, _| [0.1; 3], 0)
    };
    let light = studio.stills.develop.light(&raw).unwrap();
    assert_eq!(light.len(), pixels.len());
    for (i, (have, want)) in light.iter().zip(&pixels).enumerate() {
        for c in 0..3 {
            let (have, want) = (have[c].to_f32(), want[c].to_f32());
            assert!((have - want).abs() <= want * 0.002 + 1e-4, "{have} not {want} at {i}");
        }
        assert_eq!(have[3], f16::ZERO, "nothing is blown out at {i}");
    }
    // A sensor's own photo comes out the same way: before white balance.
    let grey = photo_of(|_, _| [0.2; 3], 0);
    let light = studio.stills.develop.light(&grey).unwrap();
    let middle = light[(200 * grey.width + 300) as usize];
    for c in 0..3 {
        let want = 0.2 / grey.wb[c];
        assert!((middle[c].to_f32() - want).abs() < 0.004, "{middle:?}, colour {c}");
    }
}
