//! Lens and perspective correction as plain geometry.
//!
//! Coordinates are centred on the photo, y pointing down, with half its
//! diagonal as the unit, so the corners are at a distance of 1. Everything is
//! worked out backwards: from a place in the corrected picture to the place on
//! the sensor where its light landed.

use crate::Settings;

/// Steps in a [`LensCurve`], from the centre to [`LENS_REACH`].
pub const LENS_STEPS: usize = 256;
/// A little beyond the corners, for pictures that are stretched outwards.
pub const LENS_REACH: f32 = 1.5;

/// What a lens does at each distance from the centre: how much further out red,
/// green and blue land, and how much to brighten.
#[derive(Clone, Debug, PartialEq)]
pub struct LensCurve(pub Vec<[f32; 4]>);

impl LensCurve {
    pub fn from_fn(f: impl Fn(f32) -> [f32; 4]) -> Self {
        Self((0..LENS_STEPS).map(|i| f(i as f32 / (LENS_STEPS - 1) as f32 * LENS_REACH)).collect())
    }

    pub fn at(&self, radius: f32) -> [f32; 4] {
        let at = (radius / LENS_REACH).clamp(0.0, 1.0) * (LENS_STEPS - 1) as f32;
        let i = (at as usize).min(LENS_STEPS - 2);
        let f = at - i as f32;
        std::array::from_fn(|c| self.0[i][c] + (self.0[i + 1][c] - self.0[i][c]) * f)
    }

    /// How far from the centre light is shown that landed at a distance from it.
    pub fn shown_radius(&self, landed: f32) -> f32 {
        let mut before = [0.0, 0.0];
        for (i, [_, green, ..]) in self.0.iter().enumerate().skip(1) {
            let radius = i as f32 / (LENS_STEPS - 1) as f32 * LENS_REACH;
            let now = radius * green;
            if now >= landed {
                let along = (landed - before[1]) / (now - before[1]);
                return before[0] + (radius - before[0]) * along;
            }
            // A strong correction never shows the outermost parts.
            if now <= before[1] {
                break;
            }
            before = [radius, now];
        }
        landed * before[0] / before[1].max(1e-6)
    }

    /// Adds the manual sliders on top of a profile, if there is one.
    pub fn build(settings: &Settings, profile: Option<&LensCurve>) -> Option<Self> {
        let profile = profile.filter(|_| settings.lens_corrections || settings.remove_fringes);
        let manual = settings.distortion != 0.0 || settings.vignetting != 0.0;
        if profile.is_none() && !manual {
            return None;
        }
        let (bend, light) = if settings.lens_corrections {
            (settings.lens_distortion / 100.0, settings.lens_vignetting / 100.0)
        } else {
            (0.0, 0.0)
        };
        let by_hand = settings.distortion / 100.0 * 0.25;
        let start = settings.vignetting_midpoint / 100.0 * 0.8;
        Some(Self::from_fn(|r| {
            let [red, green, blue, gain] = profile.map_or([1.0; 4], |p| p.at(r));
            // Positive values straighten a barrel: outer parts come from closer in.
            let shape = (1.0 + (green - 1.0) * bend) * (1.0 - by_hand * r * r);
            let fringe = |c: f32| if settings.remove_fringes { c / green } else { 1.0 };
            let edge = ((r - start) / (1.0 - start)).clamp(0.0, 1.5);
            let by_hand_light = (settings.vignetting / 100.0 * 1.5 * edge * edge).exp2();
            [shape * fringe(red), shape, shape * fringe(blue), gain.powf(light) * by_hand_light]
        }))
    }
}

type Mat3 = [[f64; 3]; 3];

fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

fn inverse(m: &Mat3) -> Option<Mat3> {
    let minor = |r: usize, c: usize| {
        let ([r1, r2], [c1, c2]) = ([(r + 1) % 3, (r + 2) % 3], [(c + 1) % 3, (c + 2) % 3]);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let whole: f64 = (0..3).map(|c| m[0][c] * minor(0, c)).sum();
    let turned = std::array::from_fn(|r| std::array::from_fn(|c| minor(c, r) / whole));
    (whole.abs() > 1e-9).then_some(turned)
}

fn project(m: &Mat3, [x, y]: [f64; 2]) -> Option<[f64; 2]> {
    let row = |r: usize| m[r][0] * x + m[r][1] * y + m[r][2];
    let w = row(2);
    (w > 0.05).then(|| [row(0) / w, row(1) / w])
}

/// How a camera pointing elsewhere would have seen the scene. Angles are tilt,
/// turn and roll in degrees, and `focal` is in half diagonals.
pub fn camera_turn([tilt, turn, roll]: [f64; 3], focal: f64) -> Mat3 {
    let (sx, cx) = tilt.to_radians().sin_cos();
    let (sy, cy) = turn.to_radians().sin_cos();
    let (sz, cz) = roll.to_radians().sin_cos();
    let about_x = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let about_y = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let about_z = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
    let turned = mul(&about_z, &mul(&about_x, &about_y));
    let into = [[1.0 / focal, 0.0, 0.0], [0.0, 1.0 / focal, 0.0], [0.0, 0.0, 1.0]];
    let out = [[focal, 0.0, 0.0], [0.0, focal, 0.0], [0.0, 0.0, 1.0]];
    mul(&out, &mul(&turned, &into))
}

/// From the corrected photo to the original, before any extra quarter turns.
#[derive(Clone, Debug, PartialEq)]
pub struct Warp {
    /// Corrected to source, apart from the lens.
    pub matrix: Mat3,
    pub lens: Option<LensCurve>,
    /// Half the photo's size, in half diagonals.
    half: [f64; 2],
    /// Half the diagonal in pixels.
    unit: f64,
}

/// Stands in when a photo does not say how long its lens was.
const USUAL_FOCAL: f32 = 1.4;

impl Warp {
    /// `focal` is in half diagonals of the sensor.
    pub fn new(
        settings: &Settings,
        size: (u32, u32),
        focal: Option<f32>,
        profile: Option<&LensCurve>,
    ) -> Self {
        let (w, h) = (f64::from(size.0) / 2.0, f64::from(size.1) / 2.0);
        let unit = w.hypot(h).max(1.0);
        let half = [w / unit, h / unit];
        let lens = LensCurve::build(settings, profile);
        let mut warp = Self { matrix: IDENTITY, lens, half, unit };

        let s = |v: f32| f64::from(v) / 100.0;
        let angles = settings.upright.angles.unwrap_or_default().map(f64::from);
        let measured = settings.upright.mode != crate::UprightMode::Off && angles != [0.0; 3];
        let sliders = [
            settings.perspective_vertical,
            settings.perspective_horizontal,
            settings.perspective_rotate,
            settings.perspective_aspect,
            settings.perspective_x,
            settings.perspective_y,
        ];
        let by_hand = sliders.iter().any(|v| *v != 0.0);
        if by_hand {
            let (sin, cos) = f64::from(-settings.perspective_rotate).to_radians().sin_cos();
            let rotate = [[cos, -sin, 0.0], [sin, cos, 0.0], [0.0, 0.0, 1.0]];
            let lean = [
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.5 * s(sliders[1]), -0.5 * s(sliders[0]), 1.0],
            ];
            // Half the change on each side, so the picture keeps its area.
            let stretch = (s(sliders[3]) * 0.5).exp2();
            let place = [
                [stretch, 0.0, -s(sliders[4]) * half[0]],
                [0.0, 1.0 / stretch, s(sliders[5]) * half[1]],
                [0.0, 0.0, 1.0],
            ];
            warp.matrix = mul(&rotate, &mul(&lean, &place));
        }
        if measured {
            let focal = f64::from(focal.unwrap_or(USUAL_FOCAL)).clamp(0.4, 30.0);
            warp.matrix = mul(&camera_turn(angles, focal), &warp.matrix);
        }
        if by_hand || measured || warp.lens.is_some() {
            warp.enlarge(1.0 / warp.fill());
        }
        if settings.perspective_scale != 100.0 {
            warp.enlarge(1.0 / s(settings.perspective_scale));
        }
        warp
    }

    fn enlarge(&mut self, by: f64) {
        let zoom = [[by, 0.0, 0.0], [0.0, by, 0.0], [0.0, 0.0, 1.0]];
        self.matrix = mul(&self.matrix, &zoom);
    }

    /// The least enlargement that leaves no empty corners.
    fn fill(&self) -> f64 {
        const STEPS: i32 = 16;
        let covered = |zoom: f64| {
            (-STEPS..=STEPS).map(|i| f64::from(i) / f64::from(STEPS)).all(|t| {
                let [w, h] = self.half.map(|v| v / zoom);
                [[t * w, -h], [t * w, h], [-w, t * h], [w, t * h]].into_iter().all(|p| {
                    project(&self.matrix, p).is_some_and(|p| {
                        let [x, y] = self.bend(p);
                        x.abs() <= self.half[0] + 1e-6 && y.abs() <= self.half[1] + 1e-6
                    })
                })
            })
        };
        let (mut short, mut long) = (0.6, 1.0);
        while !covered(long) {
            (short, long) = (long, long * 1.5);
            if long > 30.0 {
                return 1.0;
            }
        }
        for _ in 0..30 {
            let middle = (short + long) / 2.0;
            if covered(middle) { long = middle } else { short = middle }
        }
        long
    }

    fn bend(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        let Some(lens) = &self.lens else { return [x, y] };
        // Red and blue may land a little further out than green.
        let ratio = lens.at(x.hypot(y) as f32);
        let ratio = f64::from(ratio[0].max(ratio[1]).max(ratio[2]));
        [x * ratio, y * ratio]
    }

    /// Whether the corrected photo is simply the photo.
    pub fn changes_nothing(&self) -> bool {
        self.matrix == IDENTITY && self.lens.is_none()
    }

    /// From pixels of the corrected photo to pixels of the original.
    pub fn to_source(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let from =
            [f64::from(x) / self.unit - self.half[0], f64::from(y) / self.unit - self.half[1]];
        let Some([x, y]) = project(&self.matrix, from) else { return [-1.0, -1.0] };
        let ratio = self.lens.as_ref().map_or(1.0, |l| f64::from(l.at(x.hypot(y) as f32)[1]));
        [
            ((x * ratio + self.half[0]) * self.unit) as f32,
            ((y * ratio + self.half[1]) * self.unit) as f32,
        ]
    }

    /// From pixels of the original photo to pixels of the corrected one. Nothing
    /// if a strong perspective put the place behind the camera.
    pub fn shown_at(&self, [x, y]: [f32; 2]) -> Option<[f32; 2]> {
        let landed =
            [f64::from(x) / self.unit - self.half[0], f64::from(y) / self.unit - self.half[1]];
        let far = landed[0].hypot(landed[1]) as f32;
        let ratio = match &self.lens {
            Some(lens) if far > 1e-6 => f64::from(lens.shown_radius(far) / far),
            _ => 1.0,
        };
        let [x, y] = project(&inverse(&self.matrix)?, landed.map(|v| v * ratio))?;
        Some([((x + self.half[0]) * self.unit) as f32, ((y + self.half[1]) * self.unit) as f32])
    }

    /// From pixels of the corrected photo, before the lens, given an affine map
    /// from some output to those pixels.
    pub fn after(&self, output_to_photo: [[f64; 3]; 2]) -> Mat3 {
        let [x, y] = output_to_photo;
        let centre = |row: [f64; 3], half: f64| {
            [row[0] / self.unit, row[1] / self.unit, row[2] / self.unit - half]
        };
        mul(&self.matrix, &[centre(x, self.half[0]), centre(y, self.half[1]), [0.0, 0.0, 1.0]])
    }

    pub fn half(&self) -> [f64; 2] {
        self.half
    }
}

const IDENTITY: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Upright, UprightMode};

    const SIZE: (u32, u32) = (6000, 4000);

    fn inside(warp: &Warp) -> bool {
        let mut all = true;
        for i in 0..=40 {
            let t = i as f32 / 40.0;
            for p in
                [[t * 6000.0, 0.0], [t * 6000.0, 4000.0], [0.0, t * 4000.0], [6000.0, t * 4000.0]]
            {
                let [x, y] = warp.to_source(p);
                all &= (-1.0..=6001.0).contains(&x) && (-1.0..=4001.0).contains(&y);
            }
        }
        all
    }

    /// Bends inwards by 5% at the corners, like a wide zoom.
    fn barrel() -> LensCurve {
        LensCurve::from_fn(|r| {
            [1.0 - 0.05 * r * r, 1.0 - 0.0502 * r * r, 1.0 - 0.0504 * r * r, 1.0 + 0.5 * r * r]
        })
    }

    #[test]
    fn default_settings_leave_every_pixel_where_it_is() {
        let warp = Warp::new(&Settings::default(), SIZE, Some(1.0), None);
        assert!(warp.changes_nothing());
        let [x, y] = warp.to_source([1234.0, 567.0]);
        assert!((x - 1234.0).abs() < 1e-2 && (y - 567.0).abs() < 1e-2);
    }

    #[test]
    fn corrections_fill_the_frame_and_no_more() {
        let upright = Upright {
            mode: UprightMode::Full,
            angles: Some([12.0, -8.0, 3.0]),
            guides: Vec::new(),
        };
        for settings in [
            Settings::default(),
            Settings { upright, ..Default::default() },
            Settings { perspective_vertical: -70.0, perspective_rotate: 4.0, ..Default::default() },
            Settings { perspective_x: 20.0, perspective_aspect: -50.0, ..Default::default() },
            Settings { distortion: 60.0, ..Default::default() },
            Settings { distortion: -60.0, ..Default::default() },
        ] {
            let mut warp = Warp::new(&settings, SIZE, Some(1.2), Some(&barrel()));
            assert!(inside(&warp), "{settings:?}");
            warp.enlarge(1.03);
            assert!(!inside(&warp), "enlarged more than needed: {settings:?}");
        }
    }

    #[test]
    fn the_shader_matrix_agrees_with_the_step_by_step_conversion() {
        let settings = Settings { perspective_vertical: 40.0, ..Default::default() };
        let warp = Warp::new(&settings, SIZE, None, None);
        // An output twice as small as the photo, shifted by 100 pixels.
        let matrix = warp.after([[2.0, 0.0, -200.0], [0.0, 2.0, -200.0]]);
        let [x, y] = project(&matrix, [700.0, 900.0]).unwrap();
        let want = warp.to_source([1200.0, 1600.0]);
        let got = [(x + warp.half[0]) * warp.unit, (y + warp.half[1]) * warp.unit];
        assert!((0..2).all(|i| (got[i] as f32 - want[i]).abs() < 0.02), "{got:?} {want:?}");
    }

    #[test]
    fn fringes_can_be_removed_without_bending_the_picture() {
        let settings = Settings { lens_corrections: false, ..Default::default() };
        let curve = LensCurve::build(&settings, Some(&barrel())).unwrap().at(1.0);
        assert!(
            curve[1] == 1.0 && curve[3] == 1.0 && curve[0] > 1.0 && curve[2] < 1.0,
            "{curve:?}"
        );
        assert_eq!(LensCurve::build(&Settings::untouched(), Some(&barrel())), None);
    }

    #[test]
    fn positive_vertical_widens_the_top() {
        // To straighten a building that narrows upwards, the top of the result
        // has to come from a narrower strip of the original.
        let settings = Settings { perspective_vertical: 50.0, ..Default::default() };
        let warp = Warp::new(&settings, SIZE, None, None);
        let width = |y: f32| warp.to_source([5000.0, y])[0] - warp.to_source([1000.0, y])[0];
        assert!(width(100.0) < width(3900.0) * 0.8, "{} {}", width(100.0), width(3900.0));
    }

    #[test]
    fn corrections_can_be_followed_backwards() {
        let measured = Upright {
            mode: UprightMode::Full,
            angles: Some([14.0, -9.0, 3.0]),
            guides: Vec::new(),
        };
        for settings in [
            Settings { distortion: 30.0, ..Settings::untouched() },
            Settings { perspective_vertical: -70.0, perspective_x: 20.0, ..Default::default() },
            Settings { upright: measured, distortion: -40.0, ..Default::default() },
        ] {
            let warp = Warp::new(&settings, SIZE, None, Some(&barrel()));
            for source in [[3000.0, 2000.0], [700.0, 3500.0], [5000.0, 600.0]] {
                let back = warp.to_source(warp.shown_at(source).unwrap());
                assert!((0..2).all(|i| (back[i] - source[i]).abs() < 0.2), "{source:?} {back:?}");
            }
        }
        // Places outside the photo still have somewhere to go.
        let warp =
            Warp::new(&Settings { distortion: 100.0, ..Default::default() }, SIZE, None, None);
        let [x, y] = warp.shown_at([-1500.0, 2000.0]).unwrap();
        assert!(x < -100.0 && (y - 2000.0).abs() < 1.0, "{x} {y}");
    }
}
