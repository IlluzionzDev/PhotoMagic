//! Finds how the camera was tilted from straight lines in the photo, on the
//! assumption that most of them are upright or level in reality.

use pm_edit::{LensCurve, Settings, UprightMode, camera_turn};

use crate::color::invert;
use crate::measure::SmallGrey;
use crate::photo::Frame;

/// A straight edge in the photo.
#[derive(Clone, Copy, Debug)]
struct Line {
    ends: [[f64; 2]; 2],
    upright: bool,
    weight: f64,
}

/// Stands in when a photo does not say how long its lens was.
const USUAL_FOCAL: f32 = 1.4;

/// Tilt, turn and roll in degrees for [`pm_edit::Upright::angles`].
pub(crate) fn solve(
    grey: &SmallGrey,
    frame: Frame,
    settings: &Settings,
    focal: Option<f32>,
    lens: Option<&LensCurve>,
) -> [f32; 3] {
    let mode = settings.upright.mode;
    let (w, h) = frame.size();
    let unit = f64::from(w).hypot(f64::from(h)) / 2.0;
    let half = [f64::from(w) / 2.0 / unit, f64::from(h) / 2.0 / unit];
    let bend = LensCurve::build(settings, lens);
    // From fractions of the upright photo to centred places, without the lens.
    let place = |[x, y]: [f64; 2]| {
        let seen = [(x * 2.0 - 1.0) * half[0], (y * 2.0 - 1.0) * half[1]];
        let Some(bend) = &bend else { return seen };
        let far = seen[0].hypot(seen[1]);
        let mut real = far;
        for _ in 0..8 {
            real = far / f64::from(bend.at(real as f32)[1]).max(0.1);
        }
        seen.map(|v| v * if far > 1e-6 { real / far } else { 1.0 })
    };
    let line = |ends: [[f64; 2]; 2]| {
        let ends = ends.map(place);
        let (dx, dy) = (ends[1][0] - ends[0][0], ends[1][1] - ends[0][1]);
        Line { ends, upright: dy.abs() > dx.abs(), weight: dx.hypot(dy) }
    };

    let guided = mode == UprightMode::Guided;
    let mut lines: Vec<Line> = if guided {
        let ends = |g: &[f32; 4]| [[g[0], g[1]], [g[2], g[3]]].map(|p| p.map(f64::from));
        settings.upright.guides.iter().map(|g| line(ends(g))).collect()
    } else {
        edges(grey)
            .into_iter()
            .map(|ends| line(ends.map(|p| turned(p, frame.quarter_turns))))
            .collect()
    };
    // Lines at odd angles are roofs, branches and the like.
    let steepest: f64 = if guided { 45.0 } else { 28.0 };
    lines.retain(|l| lean(l.ends, l.upright).abs() < steepest.to_radians());
    let total: f64 = lines.iter().map(|l| l.weight).sum();
    if lines.is_empty() || (!guided && total < 0.4) {
        return [0.0; 3];
    }
    lines.iter_mut().for_each(|l| l.weight /= total);

    // How reluctant to be about tilt, turn and roll. A photo with few lines in
    // one direction should not be twisted to suit them.
    let never = 1e6;
    let hold = match mode {
        UprightMode::Level => [never, never, 0.002],
        UprightMode::Vertical => [0.002, never, 0.004],
        UprightMode::Full => [0.0005, 0.001, 0.0005],
        UprightMode::Guided => [1e-6; 3],
        _ => [0.008, 0.05, 0.004],
    };
    let focal = f64::from(focal.unwrap_or(USUAL_FOCAL)).clamp(0.4, 30.0);
    let mut angles = fit(&lines, hold, focal, guided);
    if mode == UprightMode::Auto {
        // Only correct for tilt if plenty of upright lines agree on it. Otherwise
        // a few branches could bend a whole photo.
        let after = leans(&lines, angles, focal);
        let agree = lines
            .iter()
            .zip(after)
            .filter(|(line, lean)| line.upright && lean.abs() < 1.5f64.to_radians());
        let uprights: f64 = lines.iter().filter(|l| l.upright).map(|l| l.weight).sum();
        let agree: f64 = agree.map(|(line, _)| line.weight).sum();
        let sure = agree * total >= 0.8 && agree >= 0.5 * uprights;
        let hold = if sure { [0.002, 0.02, 0.002] } else { [never, never, hold[2]] };
        angles = fit(&lines, hold, focal, false);
    }
    if angles.iter().any(|a| !a.is_finite() || a.abs() > 40.0) {
        return [0.0; 3];
    }
    angles.map(|a| (a * 100.0).round() as f32 / 100.0)
}

/// From fractions of the stored photo to fractions of the upright one.
fn turned([x, y]: [f64; 2], quarter_turns: u32) -> [f64; 2] {
    match quarter_turns % 4 {
        1 => [1.0 - y, x],
        2 => [1.0 - x, 1.0 - y],
        3 => [y, 1.0 - x],
        _ => [x, y],
    }
}

/// How far a line is from upright or level, in radians.
fn lean([a, b]: [[f64; 2]; 2], upright: bool) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (along, across) = if upright { (dy, dx) } else { (dx, dy) };
    (across * along.signum()).atan2(along.abs())
}

/// How far each line is from upright or level once the camera has been turned.
fn leans(lines: &[Line], angles: [f64; 3], focal: f64) -> Vec<f64> {
    let back = invert(&camera_turn(angles, focal));
    let through = |[x, y]: [f64; 2]| {
        let row = |r: usize| back[r][0] * x + back[r][1] * y + back[r][2];
        let depth = row(2).max(0.05);
        [row(0) / depth, row(1) / depth]
    };
    lines.iter().map(|l| lean(l.ends.map(through), l.upright)).collect()
}

/// Least squares that pays less and less attention to lines that do not agree.
fn fit(lines: &[Line], hold: [f64; 3], focal: f64, exact: bool) -> [f64; 3] {
    let mut angles = [0.0f64; 3];
    let widths: &[f64] = if exact { &[90.0] } else { &[14.0, 8.0, 4.0, 2.0] };
    for width in widths {
        let width = width.to_radians();
        for _ in 0..12 {
            let now = leans(lines, angles, focal);
            const STEP: f64 = 0.01;
            let slopes: [Vec<f64>; 3] = std::array::from_fn(|k| {
                let mut moved = angles;
                moved[k] += STEP;
                // Per radian, so everything is in the same unit.
                let scale = STEP.to_radians();
                leans(lines, moved, focal).iter().zip(&now).map(|(a, b)| (a - b) / scale).collect()
            });
            let mut normal = [[0.0f64; 3]; 3];
            let mut side = [0.0f64; 3];
            for (i, line) in lines.iter().enumerate() {
                let trust = (1.0 + (now[i] / width).powi(2)).powi(-2) * line.weight;
                for r in 0..3 {
                    side[r] -= trust * slopes[r][i] * now[i];
                    for c in 0..3 {
                        normal[r][c] += trust * slopes[r][i] * slopes[c][i];
                    }
                }
            }
            for k in 0..3 {
                normal[k][k] += hold[k] + 1e-9;
                side[k] -= hold[k] * angles[k].to_radians();
            }
            let solved = invert(&normal);
            let step: [f64; 3] =
                std::array::from_fn(|r| (0..3).map(|c| solved[r][c] * side[c]).sum());
            for k in 0..3 {
                angles[k] += step[k].to_degrees().clamp(-6.0, 6.0);
            }
            if step.iter().all(|s| s.abs() < 1e-6) {
                break;
            }
        }
    }
    angles
}

/// Finds straight edges by growing areas whose brightness changes in the same
/// direction (the idea behind LSD; von Gioi and others, 2010). The ends are
/// fractions of the picture's size.
fn edges(grey: &SmallGrey) -> Vec<[[f64; 2]; 2]> {
    let (w, h) = (grey.width, grey.height);
    if w < 16 || h < 16 {
        return Vec::new();
    }
    let at = |x: usize, y: usize| f32::from(grey.pixels[y * w + x]);
    let mut slope = vec![[0.0f32; 2]; w * h];
    let mut order = Vec::new();
    const FAINTEST: f32 = 7.0;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let gx = 2.0 * (at(x + 1, y) - at(x - 1, y)) + at(x + 1, y - 1) - at(x - 1, y - 1)
                + at(x + 1, y + 1)
                - at(x - 1, y + 1);
            let gy = 2.0 * (at(x, y + 1) - at(x, y - 1)) + at(x - 1, y + 1) - at(x - 1, y - 1)
                + at(x + 1, y + 1)
                - at(x + 1, y - 1);
            let (gx, gy) = (gx / 4.0, gy / 4.0);
            let size = gx.hypot(gy);
            if size > FAINTEST {
                slope[y * w + x] = [gx, gy];
                order.push((size, y * w + x));
            }
        }
    }
    order.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));

    let shortest = (w.max(h) as f64 * 0.045).max(12.0);
    let mut lines = Vec::new();
    let mut taken = vec![false; w * h];
    let mut area = Vec::new();
    // Cosine of the widest angle between a pixel and the area it joins.
    let alike = 14f32.to_radians().cos();
    for (_, start) in order {
        if taken[start] {
            continue;
        }
        area.clear();
        area.push(start);
        taken[start] = true;
        let mut sum = slope[start];
        let mut next = 0;
        while next < area.len() {
            let here = area[next];
            next += 1;
            for dy in [-1isize, 0, 1] {
                for dx in [-1isize, 0, 1] {
                    // The border has no slope, so this never leaves the picture.
                    let there = (here as isize + dy * w as isize + dx) as usize;
                    let [gx, gy] = slope[there];
                    if taken[there] || (gx == 0.0 && gy == 0.0) {
                        continue;
                    }
                    let along = (gx * sum[0] + gy * sum[1]) / (gx.hypot(gy) * sum[0].hypot(sum[1]));
                    if along > alike {
                        taken[there] = true;
                        area.push(there);
                        sum = [sum[0] + gx, sum[1] + gy];
                    }
                }
            }
        }
        if (area.len() as f64) < shortest {
            continue;
        }
        if let Some(line) = straight(&area, &slope, w, shortest) {
            lines.push(line.map(|[x, y]| [x / w as f64, y / h as f64]));
        }
    }
    lines
}

/// The line through an area, if the area is long and narrow enough to be one.
fn straight(area: &[usize], slope: &[[f32; 2]], w: usize, shortest: f64) -> Option<[[f64; 2]; 2]> {
    let place = |i: usize| [(i % w) as f64 + 0.5, (i / w) as f64 + 0.5];
    let weight = |i: usize| f64::from(slope[i][0].hypot(slope[i][1]));
    let total: f64 = area.iter().map(|i| weight(*i)).sum();
    let mut middle = [0.0; 2];
    for i in area {
        let p = place(*i);
        (0..2).for_each(|k| middle[k] += p[k] * weight(*i) / total);
    }
    let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
    for i in area {
        let [x, y] = place(*i);
        let (x, y, m) = (x - middle[0], y - middle[1], weight(*i) / total);
        xx += m * x * x;
        xy += m * x * y;
        yy += m * y * y;
    }
    let angle = 0.5 * (2.0 * xy).atan2(xx - yy);
    let (sin, cos) = angle.sin_cos();
    let (mut low, mut high, mut spread) = (f64::MAX, f64::MIN, 0.0);
    for i in area {
        let [x, y] = place(*i);
        let (x, y) = (x - middle[0], y - middle[1]);
        let along = x * cos + y * sin;
        low = low.min(along);
        high = high.max(along);
        spread += weight(*i) / total * (y * cos - x * sin).powi(2);
    }
    let long = high - low;
    let end = |t: f64| [middle[0] + cos * t, middle[1] + sin * t];
    (long >= shortest && spread.sqrt() < 1.6 && spread.sqrt() < long / 25.0)
        .then(|| [end(low), end(high)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_edit::Upright;

    const FRAME: Frame = Frame { width: 6000, height: 4000, quarter_turns: 0 };

    /// A facade of windows, seen by a camera pointing somewhere else.
    fn facade(angles: [f64; 3], focal: f64, quarter_turns: u32) -> SmallGrey {
        let (width, height) = (1000, 667);
        let back = invert(&camera_turn(angles, focal));
        let (w, h) = if quarter_turns % 2 == 1 { (667.0, 1000.0) } else { (1000.0, 667.0) };
        let unit = f64::hypot(w, h) / 2.0;
        let shade = |x: f64, y: f64| {
            let [x, y] = turned([x / 1000.0, y / 667.0], quarter_turns);
            let (x, y) = ((x - 0.5) * w / unit, (y - 0.5) * h / unit);
            let row = |r: usize| back[r][0] * x + back[r][1] * y + back[r][2];
            let (x, y) = (row(0) / row(2), row(1) / row(2));
            let window = |v: f64| (v * 4.0).rem_euclid(1.0) < 0.55;
            if window(x) && window(y + 0.07) { 60.0 } else { 180.0 }
        };
        let pixels = (0..width * height)
            .map(|i| {
                let (x, y) = ((i % width) as f64, (i / width) as f64);
                let sum: f64 = [0.17, 0.5, 0.83]
                    .iter()
                    .flat_map(|a| [0.17, 0.5, 0.83].map(|b| shade(x + a, y + b)))
                    .sum();
                (sum / 9.0) as u8
            })
            .collect();
        SmallGrey { width, height, pixels }
    }

    fn asking(mode: UprightMode) -> Settings {
        let upright = Upright { mode, ..Default::default() };
        Settings { upright, ..Settings::untouched() }
    }

    #[test]
    fn the_angle_of_the_camera_is_recovered() {
        for (angles, turns) in
            [([10.0, 0.0, 1.5], 0), ([-6.0, 8.0, -2.0], 0), ([12.0, -5.0, 1.0], 1), ([0.0; 3], 3)]
        {
            let grey = facade(angles, 1.3, turns);
            let frame = Frame { quarter_turns: turns, ..FRAME };
            let found = solve(&grey, frame, &asking(UprightMode::Full), Some(1.3), None);
            for k in 0..3 {
                let off = (f64::from(found[k]) - angles[k]).abs();
                assert!(off < 0.8, "{angles:?} came out as {found:?}");
            }
            let auto = solve(&grey, frame, &asking(UprightMode::Auto), Some(1.3), None);
            assert!((f64::from(auto[0]) - angles[0]).abs() < 2.0, "{angles:?} gave {auto:?}");
            let level = solve(&grey, frame, &asking(UprightMode::Level), Some(1.3), None);
            assert!(level[0].abs() < 0.01 && level[1].abs() < 0.01, "{level:?}");
        }
    }

    #[test]
    fn a_photo_without_lines_is_left_alone() {
        let pixels = (0..600 * 400).map(|i| (i % 600 / 4) as u8).collect();
        let grey = SmallGrey { width: 600, height: 400, pixels };
        for mode in [UprightMode::Auto, UprightMode::Full, UprightMode::Guided] {
            assert_eq!(solve(&grey, FRAME, &asking(mode), None, None), [0.0; 3]);
        }
    }

    #[test]
    fn two_drawn_lines_become_upright() {
        let mut settings = asking(UprightMode::Guided);
        settings.upright.guides = vec![[0.30, 0.1, 0.22, 0.9], [0.70, 0.1, 0.78, 0.9]];
        let grey = SmallGrey { width: 0, height: 0, pixels: Vec::new() };
        settings.upright.angles = Some(solve(&grey, FRAME, &settings, Some(1.5), None));
        let warp = pm_edit::Warp::new(&settings, FRAME.size(), Some(1.5), None);
        // Going up one side of the result follows the first line in the photo.
        let slant = |x: f32| {
            let (a, b) = (warp.to_source([x, 1000.0]), warp.to_source([x, 3000.0]));
            (a[0] - b[0]) / (b[1] - a[1])
        };
        // The column of the result whose middle lies on that line.
        let off = |x: f32| {
            let [x, y] = warp.to_source([x, 2000.0]);
            (x / 6000.0 - (0.31 - 0.1 * y / 4000.0)).abs()
        };
        let find = (0..600).map(|i| i as f32 * 10.0).min_by(|a, b| off(*a).total_cmp(&off(*b)));
        let wanted = 0.08 * 6000.0 / (0.8 * 4000.0);
        assert!((slant(find.unwrap()) - wanted).abs() < 0.01, "{}", slant(find.unwrap()));
    }
}
