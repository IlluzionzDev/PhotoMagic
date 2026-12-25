//! Filling in the sensor's mosaic at full size.

mod common;

use common::{GAINS, SIZE, photo_of, samples, studio};
use pm_raw::Pixels;

/// Fine detail in every colour, with hard edges.
fn busy(x: u32, y: u32) -> [f32; 3] {
    let (u, v) = (x as f32 * 0.37, y as f32 * 0.23);
    let edge = if (x / 23 + y / 17).is_multiple_of(2) { 1.0 } else { 0.6 };
    [0.0, 2.1, 4.2].map(|shift| edge * (0.25 + 0.1 * (u + shift).sin() + 0.1 * (v - shift).cos()))
}

#[test]
fn a_full_pixel_marks_itself_and_the_eight_around_it() {
    let Some(studio) = studio() else { return };
    // Every kind of pixel, in even and odd columns and rows, at the corners and
    // on both sides of where one strip of the work ends and the next begins.
    let full = [(100, 100), (201, 100), (300, 255), (401, 257), (150, 256), (0, 0), (599, 399)];
    let mut raw = photo_of(|_, _| [0.2; 3], 0);
    for (x, y) in full {
        samples(&mut raw)[(y * SIZE.0 + x) as usize] = 15512;
    }
    let light = studio.stills.develop.light(&raw).unwrap();
    for y in 0..SIZE.1 {
        for x in 0..SIZE.0 {
            let near = full.iter().any(|&(fx, fy)| x.abs_diff(fx) <= 1 && y.abs_diff(fy) <= 1);
            let marked = light[(y * SIZE.0 + x) as usize][3].to_f32();
            assert_eq!(marked, if near { 1.0 } else { 0.0 }, "at {x}, {y}");
        }
    }
}

#[test]
fn working_in_strips_leaves_no_seams() {
    let Some(studio) = studio() else { return };
    // The same scene 64 rows higher: a strip ends in a different place in it.
    const MOVED: u32 = 64;
    let light =
        |moved: u32| studio.stills.develop.light(&photo_of(|x, y| busy(x, y + moved), 0)).unwrap();
    let (here, higher) = (light(0), light(MOVED));
    // The edges of the photo are filled in from fewer pixels.
    for y in 12..SIZE.1 - MOVED - 12 {
        for x in 0..SIZE.0 {
            let a = here[((y + MOVED) * SIZE.0 + x) as usize];
            let b = higher[(y * SIZE.0 + x) as usize];
            assert_eq!(a, b, "at {x}, {y}");
        }
    }
}

#[test]
fn a_sensor_of_odd_width_is_filled_to_its_edge() {
    let Some(studio) = studio() else { return };
    let whole = photo_of(busy, 0);
    let mut narrow = photo_of(busy, 0);
    let width = SIZE.0 - 1;
    let kept = |i: &usize| (*i as u32 % SIZE.0) < width;
    *samples(&mut narrow) =
        (0..(SIZE.0 * SIZE.1) as usize).filter(kept).map(|i| samples(&mut narrow)[i]).collect();
    narrow.width = width;
    let (whole, narrow) = (
        studio.stills.develop.light(&whole).unwrap(),
        studio.stills.develop.light(&narrow).unwrap(),
    );
    assert_eq!(narrow.len(), (width * SIZE.1) as usize);
    for y in 0..SIZE.1 {
        for x in 0..width {
            let (a, b) = (whole[(y * SIZE.0 + x) as usize], narrow[(y * width + x) as usize]);
            if x < width - 12 {
                assert_eq!(a, b, "at {x}, {y}");
            }
            // At the very edge it is still a sensible colour.
            for c in 0..3 {
                let (a, b) = (a[c].to_f32(), b[c].to_f32());
                assert!((a - b).abs() < 0.12 && b.is_finite(), "{a} and {b} at {x}, {y}");
            }
        }
    }
}

/// A grey that grows from black on the left to one and a half times white.
fn ramp(white: f32, full: f32) -> pm_raw::RawPhoto {
    let mut raw = photo_of(|x, _| GAINS.map(|gain| gain * x as f32 / SIZE.0 as f32), 0);
    let Pixels::Mosaic(mosaic) = &mut raw.pixels else { unreachable!("it is a mosaic") };
    (mosaic.white, mosaic.full) = ([512.0 + white * 10000.0; 4], [512.0 + full * 10000.0; 4]);
    for sample in &mut mosaic.samples {
        *sample = (*sample).min(mosaic.full[0] as u16);
    }
    raw
}

#[test]
fn light_is_kept_up_to_where_the_sensor_is_full_and_marked_from_there() {
    let Some(studio) = studio() else { return };
    // Full well above what the file calls white, and a little below it.
    for full in [1.35, 0.8] {
        let light = studio.stills.develop.light(&ramp(1.0, full)).unwrap();
        for x in (20..SIZE.0 - 20).step_by(7) {
            let [r, g, b, marked] = light[(200 * SIZE.0 + x) as usize].map(|v| v.to_f32());
            // As many times white as the sensor read there.
            let read = 1.5 * x as f32 / SIZE.0 as f32;
            let want = read.min(full);
            for have in [r, g, b] {
                assert!((have - want).abs() < 0.012, "{have} for {want} at {x}, full at {full}");
            }
            // The pixels beside it count too, and they differ by a hair.
            if read < 0.89 * full {
                assert_eq!(marked, 0.0, "at {x}, full at {full}");
            } else if read > full {
                assert_eq!(marked, 1.0, "at {x}, full at {full}");
            }
        }
    }
}
