//! Colour space maths. Matrices are row-major and act on column vectors.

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
    const B: Mat3 = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    let (f, t) = (apply(&B, from), apply(&B, to));
    let scale: Mat3 =
        std::array::from_fn(|r| std::array::from_fn(|c| if r == c { t[r] / f[r] } else { 0.0 }));
    mul(&invert(&B), &mul(&scale, &B))
}

/// Linear ProPhoto (the working space) to XYZ under D65.
fn work_to_xyz_d65() -> Mat3 {
    let prophoto = rgb_to_xyz([[0.7347, 0.2653], [0.1596, 0.8404], [0.0366, 0.0001]], D50);
    mul(&bradford(D50, D65), &prophoto)
}

fn srgb_to_xyz() -> Mat3 {
    rgb_to_xyz([[0.64, 0.33], [0.30, 0.60], [0.15, 0.06]], D65)
}

fn p3_to_xyz() -> Mat3 {
    rgb_to_xyz([[0.680, 0.320], [0.265, 0.690], [0.150, 0.060]], D65)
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

/// Contribution of each working-space channel to luminance.
pub fn work_luma() -> [f64; 3] {
    work_to_xyz_d65()[1]
}

/// WGSL stores matrices as columns padded to four floats.
pub(crate) fn to_gpu(m: &Mat3) -> [[f32; 4]; 3] {
    std::array::from_fn(|c| [m[0][c] as f32, m[1][c] as f32, m[2][c] as f32, 0.0])
}

pub(crate) fn vec4(v: [f64; 3]) -> [f32; 4] {
    [v[0] as f32, v[1] as f32, v[2] as f32, 0.0]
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

    #[test]
    fn camera_white_maps_to_working_white() {
        // Matrix for a Canon APS-C sensor.
        let m = camera_to_work(&[
            [0.8532, -0.0701, -0.1167],
            [-0.4095, 1.1879, 0.2508],
            [-0.0797, 0.2424, 0.7010],
        ]);
        close(apply(&m, [1.0; 3]), [1.0; 3], 1e-9);
    }
}
