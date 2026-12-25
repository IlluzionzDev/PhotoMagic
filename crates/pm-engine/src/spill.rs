//! Gives blown-out parts of a photo a believable colour.
//!
//! Once a channel is full, the sensor no longer says what colour something was.
//! The best guess is the colour of the brightest places nearby that still have
//! one, so that a sunset pulled back down stays yellow up to the sun. The
//! further away that is, the less it counts, and white takes over.
//!
//! Here those colours are gathered. `geometry.wgsl` puts them to use: only for
//! the channels of a pixel that were full, and no further than what the others
//! measured allows.

use half::f16;

/// White-balanced camera colour, and how full the fullest pixel was (0 to 1).
pub(crate) type Block = [f32; 4];

/// Colours to borrow, spread over the whole photo. Each has a largest channel
/// of 1, followed by how much it can be trusted.
pub(crate) struct Spill {
    pub width: usize,
    pub height: usize,
    pub texels: Vec<[f16; 4]>,
}

/// From here on, a pixel's colour is no longer used. The demosaic shaders start
/// to mark pixels as clipped at the same point.
const FULL: f32 = 0.9;

/// Blocks along each side of one cell of the result.
const CELL: usize = 8;

/// How much trust is left each time the distance doubles.
const FADE: f32 = 0.9;

/// Colours multiplied by their weight, then the weight.
struct Level {
    width: usize,
    height: usize,
    cells: Vec<[f32; 4]>,
}

impl Level {
    fn new(width: usize, height: usize) -> Self {
        Self { width, height, cells: vec![[0.0; 4]; width * height] }
    }

    fn add(&mut self, x: usize, y: usize, value: [f32; 4]) {
        let cell = &mut self.cells[y * self.width + x];
        (0..4).for_each(|i| cell[i] += value[i]);
    }

    /// Where many add up, a cell still counts as one.
    fn settle(mut self, enough: f32) -> Self {
        for cell in &mut self.cells {
            let scale = 1.0 / cell[3].max(enough);
            *cell = cell.map(|v| v * scale);
        }
        self
    }

    fn halved(&self) -> Self {
        let mut half = Self::new(self.width.div_ceil(2), self.height.div_ceil(2));
        for (i, cell) in self.cells.iter().enumerate() {
            half.add(i % self.width / 2, i / self.width / 2, *cell);
        }
        half.settle(1.0)
    }

    /// The value at a place given as a fraction of the size, blended smoothly.
    fn at(&self, u: f32, v: f32) -> [f32; 4] {
        let along = |t: f32, size: usize| {
            let t = (t * size as f32 - 0.5).clamp(0.0, (size - 1) as f32);
            (t as usize, (t as usize + 1).min(size - 1), t.fract())
        };
        let ((x0, x1, fx), (y0, y1, fy)) = (along(u, self.width), along(v, self.height));
        let cell = |x: usize, y: usize| self.cells[y * self.width + x];
        let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
        std::array::from_fn(|i| {
            let row = |y| mix(cell(x0, y)[i], cell(x1, y)[i], fx);
            mix(row(y0), row(y1), fy)
        })
    }
}

/// `blocks` is a small copy of the photo.
pub(crate) fn spill(blocks: &[Block], width: usize, height: usize) -> Spill {
    let nothing =
        Spill { width: 1, height: 1, texels: vec![[f16::ONE, f16::ONE, f16::ONE, f16::ZERO]] };
    if !blocks.iter().any(|b| b[3] >= FULL) {
        return nothing;
    }
    let mut finest = Level::new(width.div_ceil(CELL), height.div_ceil(CELL));
    for (i, [r, g, b, full]) in blocks.iter().enumerate() {
        let peak = r.max(*g).max(*b);
        if *full >= FULL || peak <= 0.0 {
            continue;
        }
        // Only what is nearly as bright says anything about what is brighter: a
        // white cloud should not take its colour from the hill below.
        let near = ((full - 0.35) / 0.5).clamp(0.0, 1.0);
        let weight = near.powi(4);
        let value = [r, g, b].map(|c| c.max(0.0) / peak * weight);
        finest.add(i % width / CELL, i / width / CELL, [value[0], value[1], value[2], weight]);
    }
    let mut levels = vec![finest.settle((CELL * CELL) as f32 / 4.0)];
    while let Some(last) = levels.last().filter(|l| l.width * l.height > 1) {
        levels.push(last.halved());
    }

    // Back down again, filling every gap from the coarser level above it.
    let mut above = levels.pop().expect("there is at least one level");
    while let Some(mut level) = levels.pop() {
        let (w, h) = (level.width, level.height);
        for (i, cell) in level.cells.iter_mut().enumerate() {
            let (u, v) = ((i % w) as f32 + 0.5, (i / w) as f32 + 0.5);
            let from = above.at(u / w as f32, v / h as f32);
            let left = (1.0 - cell[3]) * FADE;
            (0..4).for_each(|k| cell[k] += from[k] * left);
        }
        above = level;
    }

    let texel = |cell: &[f32; 4]| {
        let peak = cell[0].max(cell[1]).max(cell[2]);
        if peak <= 1e-6 {
            return nothing.texels[0];
        }
        [cell[0] / peak, cell[1] / peak, cell[2] / peak, cell[3].min(1.0)].map(f16::from_f32)
    };
    let texels = above.cells.iter().map(texel).collect();
    Spill { width: above.width, height: above.height, texels }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A photo of 320 by 160 blocks, given each block's place.
    fn photo(colour: impl Fn(usize, usize) -> Block) -> Spill {
        let blocks: Vec<_> = (0..320 * 160).map(|i| colour(i % 320, i / 320)).collect();
        spill(&blocks, 320, 160)
    }

    fn at(spill: &Spill, x: usize, y: usize) -> [f32; 4] {
        spill.texels[y / CELL * spill.width + x / CELL].map(f16::to_f32)
    }

    const YELLOW: Block = [0.8, 0.6, 0.2, 0.8];
    const BLOWN: Block = [2.0, 1.0, 1.5, 1.0];

    #[test]
    fn a_blown_sun_takes_the_colour_of_the_sky_around_it() {
        let sun = |x: usize, y: usize| x.abs_diff(160).pow(2) + y.abs_diff(80).pow(2) < 40 * 40;
        let found = photo(|x, y| if sun(x, y) { BLOWN } else { YELLOW });
        let (edge, middle) = (at(&found, 124, 80), at(&found, 160, 80));
        for colour in [edge, middle] {
            assert!(
                (colour[1] - 0.75).abs() < 0.02 && (colour[2] - 0.25).abs() < 0.02,
                "{colour:?}"
            );
        }
        // Less sure of it further in.
        assert!(edge[3] > 0.8 && (0.4..edge[3]).contains(&middle[3]), "{edge:?} {middle:?}");
    }

    #[test]
    fn dark_things_do_not_colour_what_is_blown() {
        let cloud = |x, y| match (x, y) {
            (100..220, 40..120) => BLOWN,
            (95..225, 35..125) => [0.85, 0.85, 0.85, 0.85],
            _ => [0.05, 0.2, 0.05, 0.2],
        };
        let [r, g, b, trust] = at(&photo(cloud), 104, 80);
        assert!(r > 0.98 && g > 0.98 && b > 0.98 && trust > 0.6);
    }

    #[test]
    fn nothing_is_made_up_without_anything_to_go_by() {
        assert_eq!(photo(|_, _| BLOWN).texels[0][3], f16::ZERO);
        assert_eq!(photo(|_, _| YELLOW).texels.len(), 1);
    }
}
