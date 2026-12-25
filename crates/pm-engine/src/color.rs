//! Colour space maths. Matrices are row-major and act on column vectors.

use pm_edit::WhiteBalance;

pub type Mat3 = [[f64; 3]; 3];

const D65: [f64; 3] = [0.95047, 1.0, 1.08883];
const D50: [f64; 3] = [0.96422, 1.0, 0.82521];

pub fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

pub fn apply(m: &Mat3, v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|r| (0..3).map(|c| m[r][c] * v[c]).sum())
}

pub fn invert(m: &Mat3) -> Mat3 {
    let cofactor = |r: usize, c: usize| {
        let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
        let (c1, c2) = ((c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let det: f64 = (0..3).map(|c| m[0][c] * cofactor(0, c)).sum();
    std::array::from_fn(|r| std::array::from_fn(|c| cofactor(c, r) / det))
}

/// RGB to XYZ for the given xy primaries and white point.
fn rgb_to_xyz(primaries: [[f64; 2]; 3], white: [f64; 3]) -> Mat3 {
    let column = |[x, y]: [f64; 2]| [x / y, 1.0, (1.0 - x - y) / y];
    let p = primaries.map(column);
    let m: Mat3 = std::array::from_fn(|r| std::array::from_fn(|c| p[c][r]));
    let s = apply(&invert(&m), white);
    std::array::from_fn(|r| std::array::from_fn(|c| m[r][c] * s[c]))
}

fn bradford(from: [f64; 3], to: [f64; 3]) -> Mat3 {
    const B: Mat3 =
        [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
    let (f, t) = (apply(&B, from), apply(&B, to));
    let scale: Mat3 =
        std::array::from_fn(|r| std::array::from_fn(|c| if r == c { t[r] / f[r] } else { 0.0 }));
    mul(&invert(&B), &mul(&scale, &B))
}

/// The xy coordinates of red, green and blue, and the white they add up to.
#[derive(Clone, Copy)]
pub(crate) struct Chromaticities([[f64; 2]; 3], [f64; 3]);

pub(crate) const SRGB: Chromaticities =
    Chromaticities([[0.64, 0.33], [0.30, 0.60], [0.15, 0.06]], D65);
pub(crate) const DISPLAY_P3: Chromaticities =
    Chromaticities([[0.680, 0.320], [0.265, 0.690], [0.150, 0.060]], D65);
pub(crate) const ADOBE_RGB: Chromaticities =
    Chromaticities([[0.64, 0.33], [0.21, 0.71], [0.15, 0.06]], D65);
pub(crate) const REC2020: Chromaticities =
    Chromaticities([[0.708, 0.292], [0.170, 0.797], [0.131, 0.046]], D65);
pub(crate) const PROPHOTO: Chromaticities =
    Chromaticities([[0.7347, 0.2653], [0.1596, 0.8404], [0.0366, 0.0001]], D50);

impl Chromaticities {
    fn to_xyz_d65(self) -> Mat3 {
        let m = rgb_to_xyz(self.0, self.1);
        if self.1 == D65 { m } else { mul(&bradford(self.1, D65), &m) }
    }
}

pub const IDENTITY: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Linear ProPhoto (the working space) to XYZ under D65.
fn work_to_xyz_d65() -> Mat3 {
    PROPHOTO.to_xyz_d65()
}

fn srgb_to_xyz() -> Mat3 {
    SRGB.to_xyz_d65()
}

fn p3_to_xyz() -> Mat3 {
    DISPLAY_P3.to_xyz_d65()
}

/// Linear Display P3 to another set of primaries.
pub(crate) fn p3_to(primaries: impl Into<Chromaticities>) -> Mat3 {
    mul(&invert(&primaries.into().to_xyz_d65()), &p3_to_xyz())
}

/// The cone responses that Oklab is built on (Ottosson, 2020).
pub(crate) fn work_to_lms() -> Mat3 {
    const XYZ_TO_LMS: Mat3 = [
        [0.8189330101, 0.3618667424, -0.1288597137],
        [0.0329845436, 0.9293118715, 0.0361456387],
        [0.0482003018, 0.2643662691, 0.6338517070],
    ];
    let m = mul(&XYZ_TO_LMS, &work_to_xyz_d65());
    // White should be exactly even, or greys would get a slight hue.
    m.map(|row| {
        let sum: f64 = row.iter().sum();
        row.map(|v| v / sum)
    })
}

/// A camera profile's forward matrix (balanced camera colour to XYZ under D50),
/// continued to the working space.
pub(crate) fn forward_to_work(forward: &[[f32; 3]; 3]) -> Mat3 {
    let m = mul(&invert(&rgb_to_xyz(PROPHOTO.0, D50)), &forward.map(|row| row.map(f64::from)));
    m.map(|row| {
        let sum: f64 = row.iter().sum();
        row.map(|v| v / sum)
    })
}

/// Moves the three primaries, as fractions: hue towards the next one (red to
/// green to blue to red) and saturation away from grey. White stays white.
pub(crate) fn calibration(primaries: [[f32; 2]; 3]) -> Mat3 {
    if primaries == [[0.0; 2]; 3] {
        return IDENTITY;
    }
    let luma = srgb_to_xyz()[1];
    let columns: [[f64; 3]; 3] = std::array::from_fn(|c| {
        let [hue, saturation] = primaries[c].map(f64::from);
        let mut column = [0.0; 3];
        column[c] = 1.0;
        let next = if hue > 0.0 { (c + 1) % 3 } else { (c + 2) % 3 };
        column[next] += hue.abs() * 0.35;
        let grey: f64 = (0..3).map(|i| column[i] * luma[i]).sum();
        column.map(|v| grey + (v - grey) * (1.0 + saturation * 0.6))
    });
    let moved: Mat3 = std::array::from_fn(|r| {
        let row: [f64; 3] = std::array::from_fn(|c| columns[c][r]);
        let sum: f64 = row.iter().sum();
        row.map(|v| v / sum.max(0.2))
    });
    let to_srgb = work_to_srgb();
    mul(&invert(&to_srgb), &mul(&moved, &to_srgb))
}

pub fn work_to_srgb() -> Mat3 {
    mul(&invert(&srgb_to_xyz()), &work_to_xyz_d65())
}

pub fn work_to_p3() -> Mat3 {
    mul(&invert(&p3_to_xyz()), &work_to_xyz_d65())
}

pub fn srgb_to_p3() -> Mat3 {
    mul(&invert(&p3_to_xyz()), &srgb_to_xyz())
}

/// White-balanced camera RGB to the working space. Rows are normalised so that
/// balanced white stays exactly white.
pub fn camera_to_work(xyz_to_cam: &[[f32; 3]; 3]) -> Mat3 {
    let xyz_to_cam: Mat3 = xyz_to_cam.map(|row| row.map(f64::from));
    let work_to_cam = mul(&xyz_to_cam, &work_to_xyz_d65());
    let normalised: Mat3 = work_to_cam.map(|row| {
        let sum: f64 = row.iter().sum();
        row.map(|v| v / sum)
    });
    invert(&normalised)
}

/// The colour of a perfect radiator in CIE 1960 (u, v), after Krystek (1985).
fn planckian(kelvin: f64) -> [f64; 2] {
    let (t, t2) = (kelvin, kelvin * kelvin);
    [
        (0.860117757 + 1.54118254e-4 * t + 1.28641212e-7 * t2)
            / (1.0 + 8.42420235e-4 * t + 7.08145163e-7 * t2),
        (0.317398726 + 4.22806245e-5 * t + 4.20481691e-8 * t2)
            / (1.0 - 2.89741816e-5 * t + 1.61456053e-7 * t2),
    ]
}

/// The direction away from the radiator curve, towards green.
fn towards_green(kelvin: f64) -> [f64; 2] {
    let (a, b) = (planckian(kelvin * 0.999), planckian(kelvin * 1.001));
    let (du, dv) = (b[0] - a[0], b[1] - a[1]);
    let length = du.hypot(dv);
    // Hotter is towards blue (smaller u), so this normal has v increasing.
    [dv / length, -du / length]
}

/// Tint units per step in (u, v). The scale most RAW editors use.
const TINT_SCALE: f64 = 3000.0;

/// The XYZ colour of a light, with a luminance of 1.
fn light_to_xyz(wb: WhiteBalance) -> [f64; 3] {
    let kelvin = f64::from(wb.kelvin).clamp(1000.0, 50000.0);
    let (base, green) = (planckian(kelvin), towards_green(kelvin));
    let offset = f64::from(wb.tint) / TINT_SCALE;
    let (u, v) = (base[0] + green[0] * offset, base[1] + green[1] * offset);
    [1.5 * u / v, 1.0, (4.0 - u - 10.0 * v) / (2.0 * v)]
}

fn xyz_to_light(xyz: [f64; 3]) -> WhiteBalance {
    let sum = xyz[0] + 15.0 * xyz[1] + 3.0 * xyz[2];
    let (u, v) = (4.0 * xyz[0] / sum, 6.0 * xyz[1] / sum);
    // The nearest point on the curve. Distance along it is smooth in mireds.
    let distance = |mired: f64| {
        let [a, b] = planckian(1e6 / mired);
        (a - u).hypot(b - v)
    };
    let (mut low, mut high) = (20.0, 1000.0);
    for _ in 0..80 {
        let (a, b) = (low + (high - low) * 0.382, low + (high - low) * 0.618);
        if distance(a) < distance(b) { high = b } else { low = a }
    }
    let kelvin = 1e6 / ((low + high) / 2.0);
    let (base, green) = (planckian(kelvin), towards_green(kelvin));
    let offset = (u - base[0]) * green[0] + (v - base[1]) * green[1];
    WhiteBalance { kelvin: kelvin as f32, tint: (offset * TINT_SCALE) as f32 }
}

/// The light a camera was balanced for, from its channel gains.
pub fn gains_to_light(xyz_to_cam: &[[f32; 3]; 3], gains: [f32; 3]) -> WhiteBalance {
    let neutral = gains.map(|g| 1.0 / f64::from(g).max(1e-3));
    xyz_to_light(apply(&invert(&xyz_to_cam.map(|row| row.map(f64::from))), neutral))
}

/// The channel gains that make a light look white, with green at 1.
pub fn light_to_gains(xyz_to_cam: &[[f32; 3]; 3], light: WhiteBalance) -> [f32; 3] {
    let neutral =
        apply(&xyz_to_cam.map(|row| row.map(f64::from)), light_to_xyz(light)).map(|v| v.max(1e-3));
    neutral.map(|v| (neutral[1] / v) as f32)
}

/// How far from grey a colour is before it is eased towards it: 1 is the edge
/// of what the primaries can show. As in `gamut.wgsl`.
pub(crate) const EASE_FROM: f64 = 0.9;

/// How far from grey the most saturated colours of one set of primaries lie in
/// another, for each of its channels. `m` takes the first to the second, both
/// linear. More than 1 is outside.
pub(crate) fn reach(m: &Mat3) -> [f64; 3] {
    let corners = [[1, 0, 0], [0, 1, 0], [0, 0, 1], [1, 1, 0], [0, 1, 1], [1, 0, 1]];
    let mut reach = [0.0f64; 3];
    for corner in corners {
        let there = apply(m, corner.map(f64::from));
        let top = there.iter().copied().fold(f64::MIN, f64::max);
        for c in 0..3 {
            reach[c] = reach[c].max((top - there[c]) / top);
        }
    }
    reach
}

/// How gently the curve of `gamut.wgsl` bends for a colour that is `limit`
/// from grey to land exactly on the edge. Where nothing is outside, so gently
/// that nothing moves.
pub(crate) fn ease_room(limit: f64) -> f32 {
    if limit < 1.0005 {
        return 1e6;
    }
    ((limit - EASE_FROM) * (1.0 - EASE_FROM) / (limit - 1.0)) as f32
}

/// What `gamut.wgsl` does, to check it against.
#[cfg(test)]
pub(crate) fn eased(rgb: [f64; 3], room: [f32; 3]) -> [f64; 3] {
    let top = rgb.iter().copied().fold(f64::MIN, f64::max);
    let low = rgb.iter().copied().fold(f64::MAX, f64::min);
    if low >= (1.0 - EASE_FROM) * top {
        return rgb;
    }
    if top <= 0.0 {
        return [0.0; 3];
    }
    let most = (top - low) / top;
    let share = rgb.map(|c| {
        let t = (((top - c) / top / most - 0.9) / 0.1).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    });
    let gently =
        (0..3).map(|c| share[c] * f64::from(room[c])).sum::<f64>() / share.iter().sum::<f64>();
    let over = most - EASE_FROM;
    let near = (EASE_FROM + over / (1.0 + over / gently)).min(1.0);
    rgb.map(|c| top - (top - c) * (near / most))
}

/// Contribution of each working-space channel to luminance.
pub fn work_luma() -> [f64; 3] {
    work_to_xyz_d65()[1]
}

/// The same for linear Display P3.
pub(crate) fn p3_luma() -> [f64; 3] {
    p3_to_xyz()[1]
}

/// WGSL stores matrices as columns padded to four floats.
pub(crate) fn to_gpu(m: &Mat3) -> [[f32; 4]; 3] {
    std::array::from_fn(|c| [m[0][c] as f32, m[1][c] as f32, m[2][c] as f32, 0.0])
}

pub(crate) fn vec4(v: [f64; 3]) -> [f32; 4] {
    [v[0] as f32, v[1] as f32, v[2] as f32, 0.0]
}

/// An sRGB colour, as shown in the interface, from OkLCh (Björn Ottosson, 2020).
/// The hue is in degrees.
pub fn oklch_to_srgb([lightness, chroma, hue]: [f32; 3]) -> [f32; 3] {
    let (sin, cos) = hue.to_radians().sin_cos();
    let (a, b) = (chroma * cos, chroma * sin);
    let lms = [
        lightness + 0.396_337_78 * a + 0.215_803_76 * b,
        lightness - 0.105_561_346 * a - 0.063_854_17 * b,
        lightness - 0.089_484_18 * a - 1.291_485_5 * b,
    ]
    .map(|v| v * v * v);
    [
        [4.076_741_7, -3.307_711_6, 0.230_969_94],
        [-1.268_438, 2.609_757_4, -0.341_319_4],
        [-0.004_196_086_3, -0.703_418_6, 1.707_614_7],
    ]
    .map(|row: [f32; 3]| {
        let v = row.iter().zip(lms).map(|(m, v)| m * v).sum::<f32>().clamp(0.0, 1.0);
        if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3], tolerance: f64) {
        for i in 0..3 {
            assert!((a[i] - b[i]).abs() < tolerance, "{a:?} != {b:?}");
        }
    }

    #[test]
    fn white_stays_white_everywhere() {
        for m in [work_to_srgb(), work_to_p3(), srgb_to_p3()] {
            close(apply(&m, [1.0; 3]), [1.0; 3], 1e-3);
        }
    }

    #[test]
    fn srgb_matches_the_published_matrix() {
        let m = srgb_to_xyz();
        close(m[0], [0.4124, 0.3576, 0.1805], 5e-4);
        close(m[1], [0.2126, 0.7152, 0.0722], 5e-4);
    }

    #[test]
    fn srgb_red_sits_inside_p3() {
        let red = apply(&srgb_to_p3(), [1.0, 0.0, 0.0]);
        close(red, [0.8225, 0.0332, 0.0171], 1e-3);
    }

    /// Matrix for a Canon APS-C sensor.
    const CANON: [[f32; 3]; 3] =
        [[0.8532, -0.0701, -0.1167], [-0.4095, 1.1879, 0.2508], [-0.0797, 0.2424, 0.7010]];

    #[test]
    fn known_lights_have_the_right_temperature() {
        // Standard illuminants: A (tungsten), D50 and D65 (daylight).
        for (xyz, kelvin) in [([1.0985, 1.0, 0.3558], 2856.0), (D50, 5003.0), (D65, 6504.0)] {
            let light = xyz_to_light(xyz);
            let error = (f64::from(light.kelvin) - kelvin).abs() / kelvin;
            assert!(error < 0.01, "{light:?} should be {kelvin}");
        }
        // Daylight is slightly greener than a radiator; tungsten is one.
        assert!((5.0..15.0).contains(&xyz_to_light(D65).tint));
        assert!(xyz_to_light([1.0985, 1.0, 0.3558]).tint.abs() < 1.0);
    }

    #[test]
    fn temperature_and_gains_are_inverses() {
        for (kelvin, tint) in [(2500.0, -20.0), (5200.0, 0.0), (6500.0, 12.0), (12000.0, 40.0)] {
            let light = WhiteBalance { kelvin, tint };
            let back = gains_to_light(&CANON, light_to_gains(&CANON, light));
            assert!((back.kelvin / kelvin - 1.0).abs() < 0.002, "{light:?} {back:?}");
            assert!((back.tint - tint).abs() < 0.2, "{light:?} {back:?}");
        }
    }

    #[test]
    fn a_higher_temperature_warms_the_picture() {
        let at = |kelvin| light_to_gains(&CANON, WhiteBalance { kelvin, tint: 0.0 });
        let (cool, warm) = (at(4000.0), at(8000.0));
        assert!(warm[0] > cool[0] && warm[2] < cool[2]);
        // More tint means more magenta, so less green next to red and blue.
        let magenta = light_to_gains(&CANON, WhiteBalance { kelvin: 5000.0, tint: 50.0 });
        assert!(magenta[0] > at(5000.0)[0]);
    }

    #[test]
    fn display_p3_reaches_past_srgb_where_it_should() {
        // Its green is far more vivid, its red a little, and its blue is the same.
        let [r, g, b] = reach(&mul(&work_to_srgb(), &invert(&work_to_p3())));
        assert!((r - 1.2157).abs() < 2e-3 && (g - 1.0343).abs() < 2e-3, "{r} {g}");
        assert!((b - 1.0983).abs() < 2e-3, "{b}");
        // Nothing of sRGB is outside Display P3. They share their blue.
        assert!(reach(&srgb_to_p3()).iter().all(|reach| *reach < 1.0 + 1e-9));
    }

    #[test]
    fn colours_are_eased_to_the_edge_and_no_further() {
        for limit in [1.03, 1.2, 1.5] {
            let room = [ease_room(limit); 3];
            // One channel as far below the brightest as `away` says.
            let low = |away: f64| eased([1.0, 0.5, 1.0 - away], room)[2];
            // Up to where it begins nothing moves, and there it has no kink.
            assert_eq!(low(0.5), 0.5);
            assert_eq!(low(EASE_FROM - 0.01), 1.0 - (EASE_FROM - 0.01));
            let slope = (low(EASE_FROM) - low(EASE_FROM + 1e-4)) / 1e-4;
            assert!((slope - 1.0).abs() < 0.01, "{slope} at {limit}");
            // The furthest there is lands on the edge, and all before it inside.
            assert!(low(limit).abs() < 1e-6, "{} at {limit}", low(limit));
            let mut before = 1.0;
            for step in 0..=100 {
                let now = low(limit * f64::from(step) / 100.0);
                assert!(now <= before && now >= -1e-9, "{now} after {before} at {limit}");
                before = now;
            }
        }
        // Where nothing can be outside, nothing moves.
        close(eased([1.0, 0.02, 0.3], [ease_room(0.98); 3]), [1.0, 0.02, 0.3], 1e-7);
    }

    #[test]
    fn a_colour_keeps_its_hue_on_the_way_in() {
        // How far the middle channel is on the way from the lowest to the highest.
        let hue = |[r, g, b]: [f64; 3]| (b - g) / (r - g);
        let room = [ease_room(1.2), ease_room(1.03), ease_room(1.1)];
        for colour in [[1.0, 0.03, 0.4], [1.0, -0.1, 0.2], [1.0, -0.9, 0.2], [0.5, -3.0, 0.1]] {
            let [r, g, b] = eased(colour, room);
            assert!(r == colour[0] && g >= -1e-12 && g < 0.1 * r, "{colour:?} to {r} {g} {b}");
            assert!((hue([r, g, b]) - hue(colour)).abs() < 1e-9, "{colour:?} to {r} {g} {b}");
        }
        // Black and less stay black.
        assert_eq!(eased([-0.1, -0.2, 0.0], room), [0.0; 3]);
    }

    #[test]
    fn two_channels_as_low_as_each_other_do_not_take_turns() {
        // Around the colours whose two lowest channels are equal, the room of
        // either would do: the result must not jump from one to the other.
        let room = [ease_room(1.2), ease_room(1.03), ease_room(1.1)];
        let at = |tilt: f64| eased([0.02 + tilt, 0.02 - tilt, 1.0], room);
        let (one, other) = (at(1e-5), at(-1e-5));
        assert!((0..3).all(|c| (one[c] - other[c]).abs() < 1e-4), "{one:?} {other:?}");
    }

    #[test]
    fn camera_white_maps_to_working_white() {
        let m = camera_to_work(&CANON);
        close(apply(&m, [1.0; 3]), [1.0; 3], 1e-9);
    }

    #[test]
    fn oklch_gives_the_published_colours() {
        for (lch, rgb) in [
            ([1.0, 0.0, 0.0], [1.0, 1.0, 1.0]),
            ([0.627_96, 0.257_68, 29.234], [1.0, 0.0, 0.0]),
            ([0.452_01, 0.313_21, 264.052], [0.0, 0.0, 1.0]),
        ] {
            let got = oklch_to_srgb(lch);
            assert!((0..3).all(|c| (got[c] - rgb[c]).abs() < 0.01), "{lch:?} gave {got:?}");
        }
    }
}
