//! The little linear algebra that lining up photos needs.

pub type Mat3 = [[f64; 3]; 3];
pub type Vec3 = [f64; 3];

pub const IDENTITY: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

pub fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub fn unit(a: Vec3) -> Vec3 {
    let length = dot(a, a).sqrt().max(1e-12);
    a.map(|v| v / length)
}

pub fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

pub fn apply(m: &Mat3, v: Vec3) -> Vec3 {
    std::array::from_fn(|r| dot(m[r], v))
}

pub fn transposed(m: &Mat3) -> Mat3 {
    std::array::from_fn(|r| std::array::from_fn(|c| m[c][r]))
}

pub fn inverse(m: &Mat3) -> Option<Mat3> {
    let across: Mat3 = [cross(m[1], m[2]), cross(m[2], m[0]), cross(m[0], m[1])];
    let whole = dot(m[0], across[0]);
    (whole.abs() > 1e-12).then(|| transposed(&across).map(|row| row.map(|v| v / whole)))
}

/// Where a point of the plane goes, unless that is behind the viewer.
pub fn project(m: &Mat3, [x, y]: [f64; 2]) -> Option<[f64; 2]> {
    let [a, b, w] = apply(m, [x, y, 1.0]);
    (w > 1e-6).then_some([a / w, b / w])
}

/// Solves a square system. `rows` holds the numbers row by row, each followed by
/// its right-hand side.
pub fn solve(rows: &mut [Vec<f64>]) -> Option<Vec<f64>> {
    let n = rows.len();
    for i in 0..n {
        let best = (i..n).max_by(|a, b| rows[*a][i].abs().total_cmp(&rows[*b][i].abs()))?;
        rows.swap(i, best);
        let lead = rows[i][i];
        if lead.abs() < 1e-14 {
            return None;
        }
        let (above, below) = rows.split_at_mut(i + 1);
        let row = &above[i];
        for other in below {
            let share = other[i] / lead;
            if share != 0.0 {
                for (o, r) in other[i..].iter_mut().zip(&row[i..]) {
                    *o -= share * r;
                }
            }
        }
    }
    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        let known: f64 = (i + 1..n).map(|k| rows[i][k] * x[k]).sum();
        x[i] = (rows[i][n] - known) / rows[i][i];
    }
    Some(x)
}

/// Eigenvalues of a symmetric matrix with their vectors, largest first.
pub fn eigen<const N: usize>(mut m: [[f64; N]; N]) -> [(f64, [f64; N]); N] {
    let mut turns: [[f64; N]; N] =
        std::array::from_fn(|r| std::array::from_fn(|c| f64::from(u8::from(r == c))));
    for _ in 0..50 {
        let mut left = 0.0;
        for p in 0..N {
            for q in p + 1..N {
                left += m[p][q].abs();
                if m[p][q].abs() < 1e-300 {
                    continue;
                }
                let theta = (m[q][q] - m[p][p]) / (2.0 * m[p][q]);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let t = if theta == 0.0 { 1.0 } else { t };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for row in &mut m {
                    (row[p], row[q]) = (c * row[p] - s * row[q], s * row[p] + c * row[q]);
                }
                for k in 0..N {
                    (m[p][k], m[q][k]) = (c * m[p][k] - s * m[q][k], s * m[p][k] + c * m[q][k]);
                }
                for row in &mut turns {
                    (row[p], row[q]) = (c * row[p] - s * row[q], s * row[p] + c * row[q]);
                }
            }
        }
        if left < 1e-14 {
            break;
        }
    }
    let mut found = std::array::from_fn(|i| (m[i][i], std::array::from_fn(|r| turns[r][i])));
    found.sort_by(|a: &(f64, _), b| b.0.total_cmp(&a.0));
    found
}

/// The turn about an axis, whose length is the angle.
pub fn turn(axis: Vec3) -> Mat3 {
    let angle = dot(axis, axis).sqrt();
    if angle < 1e-12 {
        return [[1.0, -axis[2], axis[1]], [axis[2], 1.0, -axis[0]], [-axis[1], axis[0], 1.0]];
    }
    let [x, y, z] = unit(axis);
    let (s, c) = angle.sin_cos();
    let k = 1.0 - c;
    [
        [c + x * x * k, x * y * k - z * s, x * z * k + y * s],
        [y * x * k + z * s, c + y * y * k, y * z * k - x * s],
        [z * x * k - y * s, z * y * k + x * s, c + z * z * k],
    ]
}

/// The turn that brings the first of each pair closest to the second.
pub fn turn_between(pairs: impl Iterator<Item = (Vec3, Vec3)>) -> Mat3 {
    let mut s = [[0.0; 3]; 3];
    for (a, b) in pairs {
        for r in 0..3 {
            for c in 0..3 {
                s[r][c] += a[r] * b[c];
            }
        }
    }
    // Horn's method: the best quaternion is an eigenvector.
    let [[xx, xy, xz], [yx, yy, yz], [zx, zy, zz]] = s;
    let table = [
        [xx + yy + zz, yz - zy, zx - xz, xy - yx],
        [yz - zy, xx - yy - zz, xy + yx, zx + xz],
        [zx - xz, xy + yx, yy - xx - zz, yz + zy],
        [xy - yx, zx + xz, yz + zy, zz - xx - yy],
    ];
    let [w, x, y, z] = eigen(table)[0].1;
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ]
}

/// Random enough for picking samples, and the same every time.
pub struct Dice(u64);

impl Dice {
    pub fn new() -> Self {
        Self(0x9E37_79B9_7F4A_7C15)
    }

    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 32) as usize * n) >> 32
    }

    /// Different numbers below `n`, which must be at least as many.
    pub fn pick<const N: usize>(&mut self, n: usize) -> [usize; N] {
        let mut picked = [usize::MAX; N];
        for i in 0..N {
            picked[i] = loop {
                let one = self.below(n);
                if !picked[..i].contains(&one) {
                    break one;
                }
            };
        }
        picked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_turn_between_directions() {
        let real = turn([0.2, -0.5, 0.1]);
        let from = [[0.0, 0.0, 1.0], [0.3, 0.1, 1.0], [-0.2, 0.4, 1.0]].map(unit);
        let found = turn_between(from.iter().map(|a| (*a, apply(&real, *a))));
        for (a, b) in real.as_flattened().iter().zip(found.as_flattened()) {
            assert!((a - b).abs() < 1e-9, "{real:?} {found:?}");
        }
        let back = mul(&found, &transposed(&real));
        assert!((back[0][0] + back[1][1] + back[2][2] - 3.0).abs() < 1e-9);
    }

    #[test]
    fn solves_and_inverts() {
        let mut rows =
            vec![vec![0.0, 2.0, 1.0, 7.0], vec![1.0, 1.0, 0.0, 3.0], vec![3.0, 0.0, 1.0, 6.0]];
        let x = solve(&mut rows).unwrap();
        assert!((x[0] - 1.0).abs() < 1e-12 && (x[1] - 2.0).abs() < 1e-12, "{x:?}");
        let m = [[2.0, 0.5, 1.0], [0.0, 3.0, -1.0], [0.1, 0.0, 1.0]];
        let one = mul(&m, &inverse(&m).unwrap());
        for (a, b) in one.as_flattened().iter().zip(IDENTITY.as_flattened()) {
            assert!((a - b).abs() < 1e-12);
        }
        assert!(inverse(&[[1.0, 2.0, 3.0], [2.0, 4.0, 6.0], [0.0, 1.0, 0.0]]).is_none());
    }

    #[test]
    fn picks_different_numbers() {
        let mut dice = Dice::new();
        for _ in 0..1000 {
            let [a, b, c] = dice.pick(4);
            assert!(a < 4 && b < 4 && c < 4 && a != b && b != c && a != c);
        }
    }
}
