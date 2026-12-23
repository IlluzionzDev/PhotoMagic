use serde::{Deserialize, Serialize};

use crate::Settings;

/// A point on the tone curve. Both axes run from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "[f32; 2]", into = "[f32; 2]")]
pub struct CurvePoint {
    pub x: f32,
    pub y: f32,
}

impl From<[f32; 2]> for CurvePoint {
    fn from([x, y]: [f32; 2]) -> Self {
        Self { x, y }
    }
}

impl From<CurvePoint> for [f32; 2] {
    fn from(p: CurvePoint) -> Self {
        [p.x, p.y]
    }
}

/// The curve that changes nothing.
pub const STRAIGHT: [CurvePoint; 2] =
    [CurvePoint { x: 0.0, y: 0.0 }, CurvePoint { x: 1.0, y: 1.0 }];

/// Samples a smooth curve through the points. It is monotone between points
/// (Fritsch and Carlson, 1980), so it never overshoots what the user drew.
pub fn curve_table(points: &[CurvePoint]) -> [f32; 256] {
    let mut p: Vec<CurvePoint> = points.to_vec();
    p.sort_by(|a, b| a.x.total_cmp(&b.x));
    p.dedup_by(|a, b| (a.x - b.x).abs() < 1e-4);
    if p.len() < 2 {
        p = STRAIGHT.to_vec();
    }

    let slope: Vec<f32> = p.windows(2).map(|w| (w[1].y - w[0].y) / (w[1].x - w[0].x)).collect();
    let n = p.len();
    let mut tangent = vec![0.0f32; n];
    tangent[0] = slope[0];
    tangent[n - 1] = slope[n - 2];
    for i in 1..n - 1 {
        let (before, after) = (slope[i - 1], slope[i]);
        tangent[i] =
            if before * after <= 0.0 { 0.0 } else { 2.0 * before * after / (before + after) };
    }

    std::array::from_fn(|i| {
        let x = i as f32 / 255.0;
        if x <= p[0].x {
            return p[0].y.clamp(0.0, 1.0);
        }
        if x >= p[n - 1].x {
            return p[n - 1].y.clamp(0.0, 1.0);
        }
        let k = p.partition_point(|q| q.x <= x) - 1;
        let h = p[k + 1].x - p[k].x;
        let t = (x - p[k].x) / h;
        let (t2, t3) = (t * t, t * t * t);
        let y = (2.0 * t3 - 3.0 * t2 + 1.0) * p[k].y
            + (t3 - 2.0 * t2 + t) * h * tangent[k]
            + (3.0 * t2 - 2.0 * t3) * p[k + 1].y
            + (t3 - t2) * h * tangent[k + 1];
        y.clamp(0.0, 1.0)
    })
}

/// Reads a table between its entries.
pub fn look_up(table: &[f32; 256], x: f32) -> f32 {
    let at = x.clamp(0.0, 1.0) * 255.0;
    let i = at as usize;
    let next = table[(i + 1).min(255)];
    table[i] + (next - table[i]) * at.fract()
}

/// The curve made by the four region sliders. Each moves the middle of its
/// region less than half way to the next, so the curve can never fold back.
pub fn region_points(settings: &Settings) -> Vec<CurvePoint> {
    let amounts = [
        settings.curve_shadows,
        settings.curve_darks,
        settings.curve_lights,
        settings.curve_highlights,
    ];
    if amounts == [0.0; 4] {
        return Vec::new();
    }
    let [a, b, c] = settings.curve_splits.map(|v| v / 100.0);
    let x = [0.0, a / 2.0, (a + b) / 2.0, (b + c) / 2.0, (c + 1.0) / 2.0, 1.0];
    let mut points = STRAIGHT.to_vec();
    for (i, amount) in amounts.into_iter().enumerate() {
        let at = x[i + 1];
        let room = if amount > 0.0 { x[i + 2] - at } else { at - x[i] };
        let y = at + amount / 100.0 * 0.45 * room;
        points.insert(points.len() - 1, CurvePoint { x: at, y });
    }
    points
}

/// Everything the curves do to red, green and blue, as one table for each.
pub fn curve_tables(settings: &Settings) -> [[f32; 256]; 3] {
    let regions = curve_table(&region_points(settings));
    let all = curve_table(&settings.curve);
    [&settings.curve_red, &settings.curve_green, &settings.curve_blue].map(|channel| {
        let channel = curve_table(channel);
        regions.map(|y| look_up(&channel, look_up(&all, y)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn at(x: f32, y: f32) -> CurvePoint {
        CurvePoint { x, y }
    }

    #[test]
    fn a_straight_curve_changes_nothing() {
        let table = curve_table(&[at(0.0, 0.0), at(0.3, 0.3), at(1.0, 1.0)]);
        for (i, y) in table.iter().enumerate() {
            assert!((y - i as f32 / 255.0).abs() < 1e-3);
        }
    }

    #[test]
    fn rising_points_never_produce_a_dip() {
        let table = curve_table(&[at(0.0, 0.0), at(0.4, 0.05), at(0.5, 0.9), at(1.0, 1.0)]);
        assert!(table.windows(2).all(|w| w[1] >= w[0] - 1e-6));
    }

    #[test]
    fn region_sliders_never_fold_the_curve() {
        for amounts in [[100.0, -100.0, 100.0, -100.0], [-100.0, 100.0, -100.0, 100.0]] {
            for curve_splits in [[25.0, 50.0, 75.0], [5.0, 10.0, 15.0], [85.0, 90.0, 95.0]] {
                let s = Settings {
                    curve_shadows: amounts[0],
                    curve_darks: amounts[1],
                    curve_lights: amounts[2],
                    curve_highlights: amounts[3],
                    curve_splits,
                    ..Default::default()
                };
                let [red, ..] = curve_tables(&s);
                assert!(
                    red.windows(2).all(|w| w[1] >= w[0] - 1e-6),
                    "{amounts:?} {curve_splits:?}"
                );
                assert_eq!((red[0], red[255]), (0.0, 1.0));
            }
        }
    }

    #[test]
    fn channels_are_applied_after_the_overall_curve() {
        let invert = vec![at(0.0, 1.0), at(1.0, 0.0)];
        let s = Settings {
            curve: vec![at(0.0, 0.0), at(1.0, 0.5)],
            curve_blue: invert,
            ..Default::default()
        };
        let [red, _, blue] = curve_tables(&s);
        assert!((red[255] - 0.5).abs() < 1e-3 && (blue[255] - 0.5).abs() < 1e-3);
        assert!(blue[0] == 1.0 && red[0] == 0.0);
    }
}
