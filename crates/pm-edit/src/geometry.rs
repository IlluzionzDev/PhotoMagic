//! Crop, straighten, zoom and pan as plain geometry.
//!
//! Three sets of coordinates are used. All have y pointing down.
//! - **Photo**: pixels of the upright, uncropped photo.
//! - **Canvas**: pixels of what is being shown, after cropping and straightening.
//! - **Output**: pixels of the window's photo area or of an exported file.

use serde::{Deserialize, Serialize};

/// A straightened rectangle within the photo. Positions and sizes are fractions
/// of the upright photo, so they do not depend on its resolution.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Crop {
    /// The centre.
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Degrees the picture is turned clockwise within the frame.
    pub angle: f32,
}

type Size = (u32, u32);

/// The smallest crop, as a fraction of each side.
const SMALLEST: f32 = 0.02;
/// Allowance for rounding, as a fraction of the photo.
const SLACK: f32 = 1e-4;

fn rotate([x, y]: [f32; 2], degrees: f32) -> [f32; 2] {
    let (sin, cos) = degrees.to_radians().sin_cos();
    [x * cos - y * sin, x * sin + y * cos]
}

impl Crop {
    pub const FULL: Self = Self { x: 0.5, y: 0.5, width: 1.0, height: 1.0, angle: 0.0 };
    pub const MAX_ANGLE: f32 = 45.0;

    pub fn is_full(&self) -> bool {
        *self == Self::FULL
    }

    /// Checks values read from a file. Nonsense becomes no crop.
    pub(crate) fn sanitised(self) -> Option<Self> {
        let Self { x, y, width, height, angle } = self;
        let good = [x, y, width, height, angle].iter().all(|v| v.is_finite())
            && (0.0..=1.0).contains(&x)
            && (0.0..=1.0).contains(&y)
            && (SMALLEST / 2.0..=1.5).contains(&width)
            && (SMALLEST / 2.0..=1.5).contains(&height)
            && angle.abs() <= Self::MAX_ANGLE;
        (good && !self.is_full()).then_some(self)
    }

    /// The same crop after the photo turns a quarter clockwise.
    pub fn turned(self) -> Self {
        Self { x: 1.0 - self.y, y: self.x, width: self.height, height: self.width, ..self }
    }

    /// Size in photo pixels.
    pub fn pixels(&self, photo: Size) -> [f32; 2] {
        [self.width * photo.0 as f32, self.height * photo.1 as f32]
    }

    /// Width over height, in pixels.
    pub fn ratio(&self, photo: Size) -> f32 {
        let [w, h] = self.pixels(photo);
        w / h
    }

    /// How much this crop could grow about its centre before leaving the photo.
    /// Below 1 means it already sticks out.
    fn room(&self, photo: Size) -> f32 {
        let [w, h] = self.pixels(photo);
        let size = [photo.0 as f32, photo.1 as f32];
        let centre = [self.x * size[0], self.y * size[1]];
        let mut room = f32::MAX;
        for corner in [[w, h], [-w, h]] {
            let offset = rotate([corner[0] / 2.0, corner[1] / 2.0], -self.angle);
            for axis in 0..2 {
                let reach = offset[axis].abs().max(1e-6);
                room = room.min(centre[axis].min(size[axis] - centre[axis]) / reach);
            }
        }
        room
    }

    pub fn fits(&self, photo: Size) -> bool {
        self.room(photo) >= 1.0 - SLACK
    }

    /// Made smaller, if it has to be, to have the photo behind all of it.
    pub fn inside(self, photo: Size) -> Self {
        let room = self.room(photo);
        if room < 1.0 { self.scaled(room.max(0.0)) } else { self }
    }

    fn scaled(self, by: f32) -> Self {
        Self { width: self.width * by, height: self.height * by, ..self }
    }

    /// Straightens the photo. A crop already as large as it can be stays as
    /// large as it can be; any other only shrinks if it has to.
    pub fn with_angle(self, angle: f32, photo: Size) -> Self {
        let was_largest = self.room(photo) < 1.0 + 1e-3;
        let turned = Self { angle: angle.clamp(-Self::MAX_ANGLE, Self::MAX_ANGLE), ..self };
        let room = turned.room(photo);
        let crop = if was_largest || room < 1.0 { turned.scaled(room) } else { turned };
        // Undo rounding, so returning to zero really is no crop.
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        if crop.angle == 0.0 && near(crop.width, 1.0) && near(crop.height, 1.0) {
            Self::FULL
        } else {
            crop
        }
    }

    /// Changes shape, keeping the centre and about the same area.
    pub fn with_ratio(self, ratio: f32, photo: Size) -> Self {
        let [w, h] = self.pixels(photo);
        let height = (w * h / ratio).sqrt();
        let crop = Self {
            width: height * ratio / photo.0 as f32,
            height: height / photo.1 as f32,
            ..self
        };
        // Whole-photo crops should stay as large as they can be.
        let room = crop.room(photo);
        if room < 1.0 || self.room(photo) < 1.0 + 1e-3 { crop.scaled(room) } else { crop }
    }

    /// Moves a handle by a distance in canvas pixels. `handle` is -1, 0 or 1 on
    /// each axis: (-1, -1) is the top left corner and (1, 0) the right edge.
    /// The opposite side stays put. `ratio` keeps the shape.
    pub fn resized(
        self,
        photo: Size,
        handle: (i8, i8),
        delta: [f32; 2],
        ratio: Option<f32>,
    ) -> Self {
        let attempt = |[dx, dy]: [f32; 2]| {
            let side = [f32::from(handle.0), f32::from(handle.1)];
            let [w, h] = self.pixels(photo);
            let smallest = SMALLEST * photo.0.min(photo.1) as f32;
            let mut width = (w + side[0] * dx).max(smallest);
            let mut height = (h + side[1] * dy).max(smallest);
            if let Some(ratio) = ratio {
                if handle.1 == 0 || (handle.0 != 0 && width / ratio > height) {
                    height = width / ratio;
                } else {
                    width = height * ratio;
                }
            }
            let shift =
                rotate([side[0] * (width - w) / 2.0, side[1] * (height - h) / 2.0], -self.angle);
            Self {
                x: self.x + shift[0] / photo.0 as f32,
                y: self.y + shift[1] / photo.1 as f32,
                width: width / photo.0 as f32,
                height: height / photo.1 as f32,
                ..self
            }
        };
        self.furthest(photo, delta, ratio.is_none(), attempt)
    }

    /// Slides the crop over the photo by a distance in canvas pixels.
    pub fn moved(self, photo: Size, delta: [f32; 2]) -> Self {
        self.furthest(photo, delta, true, |delta| {
            let shift = rotate(delta, -self.angle);
            Self {
                x: self.x + shift[0] / photo.0 as f32,
                y: self.y + shift[1] / photo.1 as f32,
                ..self
            }
        })
    }

    /// Goes as far towards `delta` as the photo's edges allow. With `separate`
    /// axes, being stopped in one direction does not stop the other.
    fn furthest(
        self,
        photo: Size,
        delta: [f32; 2],
        separate: bool,
        attempt: impl Fn([f32; 2]) -> Self,
    ) -> Self {
        let search = |at: &dyn Fn(f32) -> [f32; 2]| {
            if attempt(at(1.0)).fits(photo) {
                return at(1.0);
            }
            let (mut good, mut bad) = (0.0, 1.0);
            for _ in 0..24 {
                let middle = (good + bad) / 2.0;
                if attempt(at(middle)).fits(photo) {
                    good = middle;
                } else {
                    bad = middle;
                }
            }
            at(good)
        };
        if separate {
            let [x, _] = search(&|t| [delta[0] * t, 0.0]);
            attempt(search(&|t| [x, delta[1] * t]))
        } else {
            attempt(search(&|t| [delta[0] * t, delta[1] * t]))
        }
    }
}

/// The picture being shown, laid out in its own pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Canvas {
    pub width: f32,
    pub height: f32,
    /// The photo pixel at the middle of the canvas.
    centre: [f32; 2],
    angle: f32,
}

impl Canvas {
    /// The finished picture. Its size is a whole number of pixels, and without
    /// straightening its pixels line up exactly with the photo's.
    pub fn cropped(photo: Size, crop: Option<Crop>) -> Self {
        let crop = crop.unwrap_or(Crop::FULL);
        let [w, h] = crop.pixels(photo);
        let whole = |v: f32, limit: u32| (v + 0.01).floor().clamp(1.0, limit.max(1) as f32);
        // A straightened crop can be longer than the photo's side.
        let longest = photo.0.max(photo.1).saturating_mul(2);
        let (width, height) = if crop.angle == 0.0 {
            (whole(w, photo.0), whole(h, photo.1))
        } else {
            (whole(w, longest), whole(h, longest))
        };
        let mut centre = [crop.x * photo.0 as f32, crop.y * photo.1 as f32];
        if crop.angle == 0.0 {
            let align = |c: f32, size: f32, limit: u32| {
                (c - size / 2.0).round().clamp(0.0, limit as f32 - size) + size / 2.0
            };
            centre = [align(centre[0], width, photo.0), align(centre[1], height, photo.1)];
        }
        Self { width, height, centre, angle: crop.angle }
    }

    /// The whole photo at an angle, for choosing a crop.
    pub fn whole(photo: Size, angle: f32) -> Self {
        let (w, h) = (photo.0 as f32, photo.1 as f32);
        let (sin, cos) = angle.to_radians().sin_cos();
        Self {
            width: w * cos.abs() + h * sin.abs(),
            height: w * sin.abs() + h * cos.abs(),
            centre: [w / 2.0, h / 2.0],
            angle,
        }
    }

    pub fn to_photo(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let [dx, dy] = rotate([x - self.width / 2.0, y - self.height / 2.0], -self.angle);
        [self.centre[0] + dx, self.centre[1] + dy]
    }

    pub fn photo_to_canvas(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let [dx, dy] = rotate([x - self.centre[0], y - self.centre[1]], self.angle);
        [self.width / 2.0 + dx, self.height / 2.0 + dy]
    }

    pub fn is_straight(&self) -> bool {
        self.angle == 0.0
    }
}

/// A canvas positioned in an output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub canvas: Canvas,
    /// Output pixels per canvas pixel.
    pub zoom: f32,
    /// Where the canvas's top left corner lands.
    pub origin: [f32; 2],
}

impl Placement {
    /// Centred, as large as fits with `margin` pixels to spare on every side.
    pub fn fitted(canvas: Canvas, area: [f32; 2], margin: f32) -> Self {
        let room = [(area[0] - 2.0 * margin).max(1.0), (area[1] - 2.0 * margin).max(1.0)];
        let zoom = (room[0] / canvas.width).min(room[1] / canvas.height);
        let origin =
            [(area[0] - canvas.width * zoom) / 2.0, (area[1] - canvas.height * zoom) / 2.0];
        Self { canvas, zoom, origin }
    }

    /// At a fixed zoom, with `centre` (a fraction of the canvas) in the middle.
    pub fn zoomed(canvas: Canvas, area: [f32; 2], zoom: f32, centre: [f32; 2]) -> Self {
        let place = |area: f32, size: f32, centre: f32| {
            let shown = size * zoom;
            if shown <= area { (area - shown) / 2.0 } else { area / 2.0 - centre * shown }
        };
        // Whole pixels keep a 100% view exactly as sharp as the photo.
        let origin = [
            place(area[0], canvas.width, centre[0]).round(),
            place(area[1], canvas.height, centre[1]).round(),
        ];
        Self { canvas, zoom, origin }
    }

    /// Part of a full-size picture, starting at a canvas pixel.
    pub fn tile(canvas: Canvas, x: u32, y: u32) -> Self {
        Self { canvas, zoom: 1.0, origin: [-(x as f32), -(y as f32)] }
    }

    pub fn to_canvas(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        [(x - self.origin[0]) / self.zoom, (y - self.origin[1]) / self.zoom]
    }

    pub fn canvas_to_output(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        [self.origin[0] + x * self.zoom, self.origin[1] + y * self.zoom]
    }

    pub fn to_photo(&self, at: [f32; 2]) -> [f32; 2] {
        self.canvas.to_photo(self.to_canvas(at))
    }

    /// Photo pixels from output pixels, as two rows of an affine matrix. Worked
    /// out directly rather than from sampled points, which would lose the
    /// precision that whole-pixel alignment needs.
    pub fn output_to_photo(&self) -> [[f64; 3]; 2] {
        let zoom = f64::from(self.zoom);
        let (sin, cos) = f64::from(-self.canvas.angle).to_radians().sin_cos();
        let half = [f64::from(self.canvas.width) / 2.0, f64::from(self.canvas.height) / 2.0];
        let start = [
            -f64::from(self.origin[0]) / zoom - half[0],
            -f64::from(self.origin[1]) / zoom - half[1],
        ];
        let centre = self.canvas.centre.map(f64::from);
        [
            [cos / zoom, -sin / zoom, centre[0] + start[0] * cos - start[1] * sin],
            [sin / zoom, cos / zoom, centre[1] + start[0] * sin + start[1] * cos],
        ]
    }

    /// The canvas in output pixels: left, top, right, bottom.
    pub fn bounds(&self) -> [f32; 4] {
        let [left, top] = self.origin;
        let [right, bottom] = self.canvas_to_output([self.canvas.width, self.canvas.height]);
        [left, top, right, bottom]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHOTO: Size = (6000, 4000);

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn straightening_stays_inside_the_photo_and_comes_back() {
        for angle in [-45.0, -10.0, 0.5, 3.0, 45.0] {
            let crop = Crop::FULL.with_angle(angle, PHOTO);
            assert!(crop.fits(PHOTO), "{angle}: {crop:?}");
            assert!(close(crop.ratio(PHOTO), 1.5));
            assert!(crop.with_angle(0.0, PHOTO).is_full(), "{angle}");
        }
    }

    #[test]
    fn a_small_crop_keeps_its_size_when_straightened() {
        let crop = Crop { width: 0.2, height: 0.2, ..Crop::FULL };
        let turned = crop.with_angle(10.0, PHOTO);
        assert_eq!((turned.width, turned.height), (0.2, 0.2));
    }

    #[test]
    fn dragging_a_corner_keeps_the_opposite_corner() {
        let crop = Crop { x: 0.5, y: 0.5, width: 0.5, height: 0.5, angle: 7.0 };
        let corner = |c: &Crop, sx: f32, sy: f32| {
            let [w, h] = c.pixels(PHOTO);
            let [dx, dy] = rotate([sx * w / 2.0, sy * h / 2.0], -c.angle);
            [c.x * 6000.0 + dx, c.y * 4000.0 + dy]
        };
        for ratio in [None, Some(1.5)] {
            let after = crop.resized(PHOTO, (1, 1), [-300.0, -500.0], ratio);
            let (a, b) = (corner(&crop, -1.0, -1.0), corner(&after, -1.0, -1.0));
            assert!((a[0] - b[0]).abs() < 0.1 && (a[1] - b[1]).abs() < 0.1);
            assert!(ratio.is_none_or(|r| close(after.ratio(PHOTO), r)));
        }
    }

    #[test]
    fn dragging_past_the_edge_stops_at_the_edge() {
        let crop = Crop { x: 0.5, y: 0.5, width: 0.5, height: 0.5, angle: 0.0 };
        let wide = crop.resized(PHOTO, (1, 1), [99999.0, 100.0], None);
        assert!((wide.x + wide.width / 2.0 - 1.0).abs() < 1e-3);
        // The other direction still follows the hand.
        assert!((wide.height * 4000.0 - 2100.0).abs() < 1.0);
        let moved = crop.moved(PHOTO, [-99999.0, 200.0]);
        assert!((moved.x - 0.25).abs() < 1e-3 && (moved.y - 0.55).abs() < 1e-3);
        assert_eq!((moved.width, moved.height), (0.5, 0.5));
    }

    #[test]
    fn a_crop_cannot_be_turned_inside_out() {
        let crop = Crop::FULL.resized(PHOTO, (-1, -1), [99999.0, 99999.0], None);
        assert!(crop.width > 0.0 && crop.height > 0.0 && crop.fits(PHOTO));
    }

    #[test]
    fn changing_shape_uses_the_whole_photo() {
        let square = Crop::FULL.with_ratio(1.0, PHOTO);
        assert!(close(square.ratio(PHOTO), 1.0) && close(square.height, 1.0));
        let wide = square.with_ratio(16.0 / 9.0, PHOTO);
        assert!(close(wide.width, 1.0));
    }

    #[test]
    fn canvas_and_photo_coordinates_are_inverses() {
        let crop = Crop { x: 0.4, y: 0.55, width: 0.3, height: 0.4, angle: -12.0 };
        for canvas in [Canvas::cropped(PHOTO, Some(crop)), Canvas::whole(PHOTO, 20.0)] {
            let at = [123.0, 456.0];
            let back = canvas.photo_to_canvas(canvas.to_photo(at));
            assert!((back[0] - at[0]).abs() < 0.01 && (back[1] - at[1]).abs() < 0.01);
        }
    }

    #[test]
    fn an_unrotated_crop_lines_up_with_the_photos_pixels() {
        let crop = Crop { x: 0.4321, y: 0.5678, width: 0.3333, height: 0.2777, angle: 0.0 };
        let canvas = Canvas::cropped(PHOTO, Some(crop));
        assert_eq!((canvas.width.fract(), canvas.height.fract()), (0.0, 0.0));
        let [x, y] = canvas.to_photo([0.0, 0.0]);
        assert!(x.fract() == 0.0 && y.fract() == 0.0, "{x} {y}");
        let full = Canvas::cropped(PHOTO, None);
        assert_eq!(
            (full.width, full.height, full.to_photo([0.0, 0.0])),
            (6000.0, 4000.0, [0.0; 2])
        );
    }

    #[test]
    fn a_fitted_canvas_is_centred_with_its_margin() {
        let placed = Placement::fitted(Canvas::cropped(PHOTO, None), [1000.0, 1000.0], 50.0);
        for (got, want) in placed.bounds().into_iter().zip([50.0, 200.0, 950.0, 800.0]) {
            assert!(close(got, want), "{got} {want}");
        }
        let [x, y] = placed.to_photo([500.0, 500.0]);
        assert!(close(x, 3000.0) && close(y, 2000.0));
    }

    #[test]
    fn the_matrix_agrees_with_the_step_by_step_conversion() {
        let crop = Crop { x: 0.4, y: 0.55, width: 0.3, height: 0.4, angle: 12.0 };
        let canvas = Canvas::cropped(PHOTO, Some(crop));
        for placed in [
            Placement::fitted(canvas, [1500.0, 900.0], 20.0),
            Placement::zoomed(canvas, [1500.0, 900.0], 2.0, [0.3, 0.6]),
            Placement::tile(canvas, 1024, 512),
        ] {
            let rows = placed.output_to_photo();
            let want = placed.to_photo([700.0, 300.0]);
            for axis in 0..2 {
                let got = rows[axis][0] * 700.0 + rows[axis][1] * 300.0 + rows[axis][2];
                assert!((got - f64::from(want[axis])).abs() < 0.02, "{got} {want:?}");
            }
        }
    }

    #[test]
    fn a_turned_crop_covers_the_same_part_of_the_photo() {
        let crop = Crop { x: 0.25, y: 0.1, width: 0.3, height: 0.2, angle: 0.0 };
        // Turning clockwise takes the top left to the top right.
        let turned = crop.turned();
        assert_eq!((turned.x, turned.y), (0.9, 0.25));
        assert_eq!((turned.width, turned.height), (0.2, 0.3));
    }
}
