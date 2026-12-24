//! Small pictures of one number per place, for looking at rather than keeping.

use rayon::prelude::*;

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

    pub fn get(&self, x: usize, y: usize) -> f32 {
        self.data[y * self.width + x]
    }

    /// The nearest place that is inside.
    pub fn near(&self, x: isize, y: isize) -> f32 {
        let x = x.clamp(0, self.width as isize - 1) as usize;
        let y = y.clamp(0, self.height as isize - 1) as usize;
        self.get(x, y)
    }

    /// Between places, where whole numbers are the middles of pixels.
    pub fn between(&self, x: f32, y: f32) -> f32 {
        let (left, top) = (x.floor(), y.floor());
        let (fx, fy) = (x - left, y - top);
        let (left, top) = (left as isize, top as isize);
        let upper = self.near(left, top) * (1.0 - fx) + self.near(left + 1, top) * fx;
        let lower = self.near(left, top + 1) * (1.0 - fx) + self.near(left + 1, top + 1) * fx;
        upper * (1.0 - fy) + lower * fy
    }

    pub fn blurred(&self, sigma: f32) -> Self {
        let reach = (sigma * 3.0).ceil() as isize;
        let weights: Vec<f32> =
            (-reach..=reach).map(|i| (-0.5 * (i as f32 / sigma).powi(2)).exp()).collect();
        let whole: f32 = weights.iter().sum();
        let along = |i: isize| weights[(i + reach) as usize] / whole;
        let across = Self::new(self.width, self.height, |x, y| {
            let row = &self.data[y * self.width..][..self.width];
            let last = self.width as isize - 1;
            (-reach..=reach).map(|i| row[(x as isize + i).clamp(0, last) as usize] * along(i)).sum()
        });
        let mut data = vec![0.0; across.data.len()];
        data.par_chunks_mut(self.width.max(1)).enumerate().for_each(|(y, out)| {
            for i in -reach..=reach {
                let from = (y as isize + i).clamp(0, self.height as isize - 1) as usize;
                let row = &across.data[from * self.width..][..self.width];
                let weight = along(i);
                for (o, v) in out.iter_mut().zip(row) {
                    *o += v * weight;
                }
            }
        });
        Self { data, ..across }
    }

    /// Half the size, each place the mean of four.
    pub fn halved(&self) -> Self {
        let (width, height) = ((self.width / 2).max(1), (self.height / 2).max(1));
        Self::new(width, height, |x, y| {
            let (x, y) = (x as isize * 2, y as isize * 2);
            let sum = self.near(x, y) + self.near(x + 1, y) + self.near(x, y + 1);
            (sum + self.near(x + 1, y + 1)) / 4.0
        })
    }
}
