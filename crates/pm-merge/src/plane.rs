//! Small pictures of one number per place, for looking at rather than keeping.

use rayon::prelude::*;

/// A place between four others of a plane: which they are, and how far it is
/// from the first of them. Planes of one size share it, which is most of the work.
#[derive(Clone, Copy)]
pub struct Between {
    /// Above and below, each left and right.
    places: [usize; 4],
    fx: f32,
    fy: f32,
}

impl Between {
    #[inline]
    pub fn new(x: f32, y: f32, width: usize, height: usize) -> Self {
        let (left, top) = (x.floor(), y.floor());
        let (fx, fy) = (x - left, y - top);
        let (left, top) = (left as isize, top as isize);
        // The nearest place that is inside.
        let across = |x: isize| x.clamp(0, width as isize - 1) as usize;
        let down = |y: isize| y.clamp(0, height as isize - 1) as usize * width;
        let (left, right, top, bottom) = (across(left), across(left + 1), down(top), down(top + 1));
        Self { places: [top + left, top + right, bottom + left, bottom + right], fx, fy }
    }

    /// What a plane of that size has there.
    #[inline]
    pub fn of(&self, plane: &Plane) -> f32 {
        let Self { places, fx, fy } = *self;
        let at = |i: usize| plane.data[places[i]];
        let upper = at(0) * (1.0 - fx) + at(1) * fx;
        let lower = at(2) * (1.0 - fx) + at(3) * fx;
        upper * (1.0 - fy) + lower * fy
    }
}

/// Blurs that reach no further than this many places are done a few rows at a
/// time.
const NARROW: usize = 8;

/// The weights of a blur with the bell curve, which add up to one.
fn bell(sigma: f32) -> Vec<f32> {
    let reach = (sigma * 3.0).ceil() as usize;
    let bell = |i: usize| (-0.5 * ((i as f32 - reach as f32) / sigma).powi(2)).exp();
    let weights: Vec<f32> = (0..=2 * reach).map(bell).collect();
    let whole: f32 = weights.iter().sum();
    weights.iter().map(|weight| weight / whole).collect()
}

/// Blurs one row along itself.
fn blur_across(row: &[f32], weights: &[f32], out: &mut [f32]) {
    let (width, reach) = (row.len(), weights.len() / 2);
    // Away from the ends nothing reaches past them, and the whole row takes in
    // one neighbour after another. That is many places at once, and each still
    // adds up its neighbours in the same order as at the ends.
    let inner = if width > 2 * reach { reach..width - reach } else { 0..0 };
    out[inner.clone()].fill(0.0);
    for (i, weight) in weights.iter().enumerate().filter(|_| !inner.is_empty()) {
        for (o, v) in out[inner.clone()].iter_mut().zip(&row[i..]) {
            *o += v * weight;
        }
    }
    let near = |x: usize, i: usize| row[(x + i).saturating_sub(reach).min(width - 1)];
    for x in (0..inner.start).chain(inner.end..width) {
        out[x] = weights.iter().enumerate().map(|(i, weight)| near(x, i) * weight).sum();
    }
}

#[derive(Clone)]
pub struct Plane {
    pub width: usize,
    pub height: usize,
    pub data: Vec<f32>,
}

impl Plane {
    pub fn new(width: usize, height: usize, at: impl Fn(usize, usize) -> f32 + Sync) -> Self {
        let mut data = vec![0.0; width * height];
        data.par_chunks_mut(width.max(1)).enumerate().for_each(|(y, row)| {
            for (x, out) in row.iter_mut().enumerate() {
                *out = at(x, y);
            }
        });
        Self { width, height, data }
    }

    #[inline]
    pub fn get(&self, x: usize, y: usize) -> f32 {
        self.data[y * self.width + x]
    }

    /// The nearest place that is inside.
    #[inline]
    pub fn near(&self, x: isize, y: isize) -> f32 {
        let x = x.clamp(0, self.width as isize - 1) as usize;
        let y = y.clamp(0, self.height as isize - 1) as usize;
        self.get(x, y)
    }

    /// Between places, where whole numbers are the middles of pixels.
    #[inline]
    pub fn between(&self, x: f32, y: f32) -> f32 {
        Between::new(x, y, self.width, self.height).of(self)
    }

    pub fn blurred(&self, sigma: f32) -> Self {
        let (width, height) = (self.width.max(1), self.height);
        let weights = bell(sigma);
        let reach = weights.len() / 2;
        if reach <= NARROW {
            let size = (self.width, self.height);
            let row = |y: usize, [row]: &mut [Vec<f32>; 1]| {
                row.copy_from_slice(&self.data[y * width..][..width]);
            };
            return Self::of_blurred(size, sigma, row, |[row], out| out.copy_from_slice(row));
        }
        // A wide blur reaches across much of a plane, and is done in two goes
        // over all of it.
        let mut across = vec![0.0; self.data.len()];
        let rows = across.par_chunks_mut(width).zip(self.data.par_chunks(width));
        rows.for_each(|(out, row)| blur_across(row, &weights, out));
        let mut data = vec![0.0; across.len()];
        data.par_chunks_mut(width).enumerate().for_each(|(y, out)| {
            for (i, weight) in weights.iter().enumerate() {
                let from = (y + i).saturating_sub(reach).min(height - 1);
                for (o, v) in out.iter_mut().zip(&across[from * width..][..width]) {
                    *o += v * weight;
                }
            }
        });
        Self { width: self.width, height, data }
    }

    /// Blurs some planes of one size and makes a single one of them: each row of
    /// the result is what `then` makes of the blurred row of each.
    ///
    /// The planes are never there as a whole. `row` makes one row of each when it
    /// is needed, and only the few rows that a blur reaches are kept, so all of
    /// the work stays in the processor's fast memory. Large planes take a third
    /// of the time that way.
    pub fn of_blurred<const N: usize>(
        (width, height): (usize, usize),
        sigma: f32,
        row: impl Fn(usize, &mut [Vec<f32>; N]) + Sync,
        then: impl Fn(&[Vec<f32>; N], &mut [f32]) + Sync,
    ) -> Self {
        let weights = bell(sigma);
        let (reach, kept) = (weights.len() / 2, weights.len());
        let rows = || std::array::from_fn::<_, N, _>(|_| vec![0.0f32; width]);
        let mut data = vec![0.0; width * height];
        // Each part of the plane is done by one processor core, which first needs
        // the rows that the blur reaches from above.
        let part = (4 * kept).max(48);
        data.par_chunks_mut(width.max(1) * part).enumerate().for_each(|(i, out)| {
            let (mut plain, mut done) = (rows(), rows());
            // Rows blurred across, each at its number modulo how many are kept.
            let mut ring = std::array::from_fn::<_, N, _>(|_| vec![0.0f32; width * kept]);
            let mut next = (i * part).saturating_sub(reach);
            for (y, out) in out.chunks_mut(width.max(1)).enumerate() {
                let y = i * part + y;
                while next <= (y + reach).min(height - 1) {
                    row(next, &mut plain);
                    for (plain, ring) in plain.iter().zip(&mut ring) {
                        blur_across(plain, &weights, &mut ring[next % kept * width..][..width]);
                    }
                    next += 1;
                }
                for (done, ring) in done.iter_mut().zip(&ring) {
                    done.fill(0.0);
                    for (i, weight) in weights.iter().enumerate() {
                        let from = (y + i).saturating_sub(reach).min(height - 1);
                        let from = &ring[from % kept * width..][..width];
                        for (o, v) in done.iter_mut().zip(from) {
                            *o += v * weight;
                        }
                    }
                }
                then(&done, out);
            }
        });
        Self { width, height, data }
    }

    /// Half the size, each place the mean of four.
    pub fn halved(&self) -> Self {
        let (width, height) = ((self.width / 2).max(1), (self.height / 2).max(1));
        if self.width < 2 || self.height < 2 {
            return Self::new(width, height, |x, y| {
                let (x, y) = (x as isize * 2, y as isize * 2);
                let sum = self.near(x, y) + self.near(x + 1, y) + self.near(x, y + 1);
                (sum + self.near(x + 1, y + 1)) / 4.0
            });
        }
        let mut data = vec![0.0; width * height];
        data.par_chunks_mut(width).enumerate().for_each(|(y, out)| {
            let (upper, lower) = self.data[2 * y * self.width..].split_at(self.width);
            let pairs = upper.as_chunks::<2>().0.iter().zip(lower.as_chunks::<2>().0);
            for (out, (upper, lower)) in out.iter_mut().zip(pairs) {
                let sum = upper[0] + upper[1] + lower[0];
                *out = (sum + lower[1]) / 4.0;
            }
        });
        Self { width, height, data }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(width: usize, height: usize) -> Plane {
        let value = |x: usize, y: usize| {
            let v = (x as u32 * 7919 + y as u32 * 104_729).wrapping_mul(2_654_435_761);
            (v >> 8) as f32 / (1 << 24) as f32 - 0.3
        };
        Plane::new(width, height, value)
    }

    /// A blur reckoned place by place, with nothing clever about it.
    fn plainly(plane: &Plane, sigma: f32) -> Plane {
        let reach = (sigma * 3.0).ceil() as isize;
        let weights: Vec<f32> =
            (-reach..=reach).map(|i| (-0.5 * (i as f32 / sigma).powi(2)).exp()).collect();
        let whole: f32 = weights.iter().sum();
        let along = |i: isize| weights[(i + reach) as usize] / whole;
        let (width, height) = (plane.width, plane.height);
        let across = Plane::new(width, height, |x, y| {
            (-reach..=reach).map(|i| plane.near(x as isize + i, y as isize) * along(i)).sum()
        });
        Plane::new(width, height, |x, y| {
            let column =
                (-reach..=reach).map(|i| across.near(x as isize, y as isize + i) * along(i));
            column.fold(0.0, |sum, v| sum + v)
        })
    }

    #[test]
    fn a_blur_is_the_same_however_it_is_reckoned() {
        // Larger and smaller than a blur reaches, and more rows than one
        // processor core takes.
        for (width, height) in [(40, 30), (7, 200), (150, 3), (1, 1), (3, 500)] {
            let plane = noise(width, height);
            // Narrow ones are done a few rows at a time, and wide ones in two goes.
            for sigma in [0.7, 1.0, 1.5, 1.8, 4.0] {
                let (quick, plain) = (plane.blurred(sigma), plainly(&plane, sigma));
                let same =
                    quick.data.iter().zip(&plain.data).all(|(a, b)| a.to_bits() == b.to_bits());
                assert!(same, "{width} × {height} blurred by {sigma}");
            }
        }
    }

    #[test]
    fn several_planes_are_blurred_as_each_would_be_alone() {
        let (a, b) = (noise(60, 130), noise(60, 130).blurred(0.7));
        let rows = |y: usize, [first, second]: &mut [Vec<f32>; 2]| {
            first.copy_from_slice(&a.data[y * 60..][..60]);
            second.copy_from_slice(&b.data[y * 60..][..60]);
        };
        let both = Plane::of_blurred((60, 130), 1.5, rows, |[first, second], out| {
            for ((out, first), second) in out.iter_mut().zip(first).zip(second) {
                *out = first - second;
            }
        });
        let (first, second) = (plainly(&a, 1.5), plainly(&b, 1.5));
        let apart = Plane::new(60, 130, |x, y| first.get(x, y) - second.get(x, y));
        assert!(both.data == apart.data);
    }

    #[test]
    fn a_place_between_four_is_a_mix_of_them() {
        let plane = noise(5, 4);
        // Also outside, where the nearest place inside counts.
        for (x, y) in [(1.25, 2.5), (0.0, 0.0), (-0.75, 1.5), (4.5, 3.9), (3.99, -2.0), (7.0, 9.0)]
        {
            let (left, top) = (f32::floor(x), f32::floor(y));
            let (fx, fy) = (x - left, y - top);
            let at = |i: isize, j: isize| plane.near(left as isize + i, top as isize + j);
            let upper = at(0, 0) * (1.0 - fx) + at(1, 0) * fx;
            let lower = at(0, 1) * (1.0 - fx) + at(1, 1) * fx;
            assert_eq!(plane.between(x, y), upper * (1.0 - fy) + lower * fy, "at {x}, {y}");
        }
    }
}
