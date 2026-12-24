//! How one photo has to be moved to lie on top of another.

use crate::linear::{Dice, Mat3, inverse, mul, project, solve};

/// A place in one photo and the same place in another.
pub type Pair = ([f64; 2], [f64; 2]);

const TRIES: usize = 2000;

/// The plane-to-plane map that agrees best with the pairs, least squares with
/// weights. Needs four pairs that are not on a line.
fn fit(pairs: &[Pair], weights: impl Fn(usize) -> f64) -> Option<Mat3> {
    let mut sums = vec![vec![0.0; 9]; 8];
    for (i, ([x, y], [u, v])) in pairs.iter().enumerate() {
        let weight = weights(i);
        let rows = [
            [*x, *y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y, *u],
            [0.0, 0.0, 0.0, *x, *y, 1.0, -v * x, -v * y, *v],
        ];
        for row in rows {
            for (r, sum) in sums.iter_mut().enumerate() {
                for (s, v) in sum.iter_mut().zip(&row) {
                    *s += weight * row[r] * v;
                }
            }
        }
    }
    let h = solve(&mut sums)?;
    Some([[h[0], h[1], h[2]], [h[3], h[4], h[5]], [h[6], h[7], 1.0]])
}

pub fn miss(map: &Mat3, (a, b): &Pair) -> f64 {
    project(map, *a).map_or(f64::MAX, |p| (p[0] - b[0]).hypot(p[1] - b[1]))
}

/// The map from the first places to the second that most pairs agree on, and
/// which those are. Places should be around 0, no further than about 1 away.
pub fn agree(pairs: &[Pair], within: f64) -> Option<(Mat3, Vec<Pair>)> {
    if pairs.len() < 8 {
        return None;
    }
    let mut dice = Dice::new();
    let mut best: (usize, Option<Mat3>) = (0, None);
    for _ in 0..TRIES {
        let four = dice.pick::<4>(pairs.len()).map(|i| pairs[i]);
        let Some(map) = fit(&four, |_| 1.0).filter(is_plain) else { continue };
        let good = pairs.iter().filter(|p| miss(&map, p) < within).count();
        if good > best.0 {
            best = (good, Some(map));
        }
    }
    let mut map = best.1?;
    let mut good = Vec::new();
    for round in 0..10 {
        // Wider at first, because four pairs alone are not very exact.
        let within = if round < 3 { within * 1.5 } else { within };
        good = pairs.iter().filter(|p| miss(&map, p) < within).copied().collect::<Vec<_>>();
        if good.len() < 8 {
            return None;
        }
        // Pairs that are a little off count less.
        let near = within / 3.0;
        let last = map;
        map = fit(&good, |i| 1.0 / (1.0 + (miss(&last, &good[i]) / near).powi(2)))?;
    }
    is_plain(&map).then_some((map, good))
}

/// Whether this could come from a camera that moved a little, instead of folding
/// the picture up.
fn is_plain(map: &Mat3) -> bool {
    let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]].map(|c| project(map, c));
    let [Some(a), Some(b), Some(c), Some(d)] = corners else { return false };
    let area = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    [area(a, b, c), area(b, c, d), area(c, d, a), area(d, a, b)]
        .into_iter()
        .all(|v| (0.4..10.0).contains(&v))
}

/// The same map between pixels instead of places around 0.
pub fn in_pixels(map: &Mat3, centre: [f64; 2], unit: f64) -> Option<Mat3> {
    let out = [[unit, 0.0, centre[0]], [0.0, unit, centre[1]], [0.0, 0.0, 1.0]];
    Some(mul(&out, &mul(map, &inverse(&out)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_map_among_wrong_pairs() {
        let real = [[1.01, 0.03, 0.02], [-0.03, 0.99, -0.01], [0.01, -0.02, 1.0]];
        let mut dice = Dice::new();
        let mut any = || dice.below(20_000) as f64 / 10_000.0 - 1.0;
        let pairs: Vec<Pair> = (0..200)
            .map(|i| {
                let from = [any(), any()];
                let to = project(&real, from).unwrap();
                (from, if i % 3 == 0 { [any(), any()] } else { to })
            })
            .collect();
        let (map, good) = agree(&pairs, 0.002).unwrap();
        assert!((133..140).contains(&good.len()), "{}", good.len());
        for (a, b) in map.as_flattened().iter().zip(real.as_flattened()) {
            assert!((a - b).abs() < 1e-3, "{map:?}");
        }
    }

    #[test]
    fn unrelated_photos_do_not_agree() {
        let mut dice = Dice::new();
        let mut any = || dice.below(20_000) as f64 / 10_000.0 - 1.0;
        let pairs: Vec<Pair> = (0..60).map(|_| ([any(), any()], [any(), any()])).collect();
        assert!(agree(&pairs, 0.002).is_none());
    }
}
