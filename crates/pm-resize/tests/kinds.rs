//! Beside the crate and not in it, as that would build all of it a second time.

use anyhow::Result;
use bytemuck::Pod;
use pm_resize::{Filter, How, Size, light, plane, rgb8, rgb16, rgbx8};

const FROM: Size = (40, 20);
const TO: Size = (10, 6);

/// Black on the left and white on the right, before and after.
#[track_caller]
fn check<T: Pod + Into<f64>>(
    each: usize,
    white: T,
    resized: impl Fn(&[T], Size, Size, How) -> Result<Vec<T>>,
) {
    let side = |i: u32| if i % FROM.0 < 20 { T::zeroed() } else { white };
    let photo: Vec<T> = (0..FROM.0 * FROM.1).flat_map(|i| vec![side(i); each]).collect();
    let level = |v: T| v.into() / white.into();
    for filter in [Filter::Bilinear, Filter::Lanczos] {
        let small = resized(&photo, FROM, TO, How::all(filter)).unwrap();
        assert_eq!(small.len(), 60 * each);
        for (i, v) in small.iter().enumerate() {
            let (column, level) = (i / each % 10, level(*v));
            assert!(column > 3 || level.abs() < 0.03, "{filter:?}, {column}: {level}");
            assert!(column < 6 || (level - 1.0).abs() < 0.03, "{filter:?}, {column}: {level}");
        }
        let right = resized(&photo, FROM, TO, How::part(filter, [28.0, 0.0, 12.0, 20.0]));
        assert!(right.unwrap().iter().all(|v| level(*v) > 0.99));
    }
    assert!(resized(&photo[1..], FROM, TO, How::all(Filter::Bilinear)).is_err());
}

#[test]
fn every_kind_of_pixel_keeps_its_place_and_its_level() {
    check(3, 255, rgb8);
    check(4, 255, rgbx8);
    check(3, 65535, rgb16);
    check(3, 2.5, light);
    check(1, 2.5, plane);
}
