// SPDX-License-Identifier: LGPL-2.1
// Copyright 2021 Daniel Vogelbacher <daniel@chaospixel.com>
//
// The Crx decoder crx.cpp was written by Alexey Danilchenko for LibRaw. Daniel
// Vogelbacher rewrote it in Rust for rawler, with the documentation by Laurent
// Clévy (https://github.com/lclevy/canon_cr3).
//
// Changed for PhotoMagic in December 2026: this file holds only the lossless
// part of rawler 0.8.0's decoder (`src/decompressors/crx`), written again to be
// quick. It reads the bits 64 at a time, decodes every plane straight into its
// own samples and puts the planes together on all processors.

//! Decodes the lossless photos in Canon CR3 files, and nothing else: everything
//! it is not sure of is left to rawler, which is slower and knows the rest.

use rayon::prelude::*;

/// How a photo is stored, from the `CMP1` box of its track.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub planes: u8,
    /// How often the picture was split into finer and coarser parts. Lossless
    /// photos are not.
    pub levels: u8,
    pub kind: u8,
    /// How many bits the samples have.
    pub bits: u8,
    /// How long the list of tiles is with which the data starts.
    pub header: u32,
}

/// One colour of one tile: every second sample of every second row.
#[derive(Clone, Copy)]
struct Plane<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
}

/// The planes of one tile, and the column of the sensor it starts at.
struct Tile<'a> {
    planes: [Plane<'a>; 4],
    left: usize,
}

/// A piece of a row of the result that one pair of planes fills.
struct Piece<'a> {
    /// The row of the planes that it comes from.
    line: usize,
    /// How many of that row's samples come before it.
    skip: usize,
    samples: &'a mut [u16],
}

/// The samples of a part of the sensor, row after row. `area` is that part's
/// left, top, width and height. `None` for everything that this decoder does not
/// read, and for data that is damaged: rawler then says what is wrong with it.
pub fn decode(data: &[u8], layout: &Layout, area: [usize; 4]) -> Option<Vec<u16>> {
    let [left, top, width, height] = area;
    let (right, bottom) = (left.checked_add(width)?, top.checked_add(height)?);
    if width == 0 || right > layout.width as usize || bottom > layout.height as usize {
        return None;
    }
    let tiles = tiles(data, layout)?;
    let mut sensor = vec![0u16; width.checked_mul(height)?];

    // Red and green share the even rows of the sensor, green and blue the odd
    // ones. So two planes fill every second row of their tile between them.
    let mut pieces: Vec<Vec<Piece>> = (0..tiles.len() * 2).map(|_| Vec::new()).collect();
    for (row, mut rest) in sensor.chunks_exact_mut(width).enumerate() {
        let row = top + row;
        let mut done = left;
        for (t, tile) in tiles.iter().enumerate() {
            let end = (tile.left + tile.planes[0].width * 2).min(right);
            let start = tile.left.max(left);
            if start >= end {
                continue;
            }
            let (samples, others) = after_split(rest, start - done, end - done);
            (rest, done) = (others, end);
            pieces[t * 2 + row % 2].push(Piece { line: row / 2, skip: start - tile.left, samples });
        }
    }

    // A tile that the part does not reach has nothing to fill.
    let pairs: Vec<(&[Plane; 2], Vec<Piece>)> = tiles
        .iter()
        .flat_map(|tile| tile.planes.as_chunks::<2>().0)
        .zip(pieces)
        .filter(|(_, pieces)| !pieces.is_empty())
        .collect();
    let fine = pairs
        .into_par_iter()
        .map(|(planes, pieces)| pair(planes, layout.bits, pieces))
        .all(|done| done.is_some());
    fine.then_some(sensor)
}

/// The samples from `start` to `end`, and those after them.
fn after_split(row: &mut [u16], start: usize, end: usize) -> (&mut [u16], &mut [u16]) {
    let (piece, others) = row.split_at_mut(end);
    (&mut piece[start..], others)
}

/// Reads the list of tiles, planes and bands that the data starts with, and
/// finds where each plane's bits are.
fn tiles<'a>(data: &'a [u8], layout: &Layout) -> Option<Vec<Tile<'a>>> {
    let Layout { width, height, tile_width, tile_height, .. } = *layout;
    let lossless = layout.planes == 4 && layout.levels == 0 && layout.kind == 0;
    if !lossless || !(1..=16).contains(&layout.bits) || tile_width == 0 || tile_height == 0 {
        return None;
    }
    let across = width.div_ceil(tile_width) as usize;
    // Tiles below each other are rare, and rawler places them in its own way.
    if across == 0 || across > 255 || height.div_ceil(tile_height) != 1 {
        return None;
    }
    let (width, tile_width) = (width as usize, tile_width as usize);
    let mut header = Header(data.get(..layout.header as usize)?);
    let data = data.get(layout.header as usize..)?;

    let mut tiles = Vec::new();
    let mut tile_start = 0usize;
    let mut mark = header.short()?;
    while mark != 0 {
        // Newer cameras write other marks, with more after them.
        if mark != 0xff01 || header.short()? != 8 {
            return None;
        }
        let tile_size = header.long()? as usize;
        if header.long()? & 0xffff != 0 {
            return None;
        }
        let last = (tiles.len() + 1) % across == 0;
        let this_wide =
            if last { width.checked_sub(tile_width * (across - 1))? } else { tile_width };
        let (plane_width, plane_height) = (this_wide / 2, height as usize / 2);
        // With an odd size, a column or a row would belong to no plane.
        if plane_width == 0 || plane_height == 0 || this_wide % 2 != 0 || height % 2 != 0 {
            return None;
        }
        let mut planes = Vec::new();
        let mut plane_start = 0usize;
        mark = header.short()?;
        while mark == 0xff02 {
            let _size = header.short()?;
            let plane_size = header.long()? as usize;
            let flags = header.long()?;
            // It must be able to stop early, which all lossless photos can, and
            // must not round its samples.
            let fits =
                flags & 0x00ff_ffff == 0 && flags & 0x0800_0000 != 0 && (flags >> 25) & 3 == 0;
            if !fits || header.short()? != 0xff03 || header.short()? != 8 {
                return None;
            }
            let band_size = header.long()? as usize;
            let unused = (header.long()? & 0x7ffff) as usize;
            if band_size == 0 || !band_size.is_multiple_of(8) || band_size != plane_size {
                return None;
            }
            let start = tile_start.checked_add(plane_start)?;
            let end = start.checked_add(band_size.checked_sub(unused)?)?;
            let data = data.get(start..end)?;
            planes.push(Plane { data, width: plane_width, height: plane_height });
            plane_start = plane_start.checked_add(plane_size)?;
            // The list of several tiles ends without a mark.
            mark = header.short().unwrap_or(0);
        }
        if plane_start != tile_size {
            return None;
        }
        tiles.push(Tile { planes: planes.try_into().ok()?, left: tiles.len() * tile_width });
        tile_start = tile_start.checked_add(tile_size)?;
    }
    (tiles.len() == across).then_some(tiles)
}

/// Numbers with their highest byte first.
struct Header<'a>(&'a [u8]);

impl Header<'_> {
    fn short(&mut self) -> Option<u16> {
        let (number, rest) = self.0.split_first_chunk::<2>()?;
        self.0 = rest;
        Some(u16::from_be_bytes(*number))
    }

    fn long(&mut self) -> Option<u32> {
        let (number, rest) = self.0.split_first_chunk::<4>()?;
        self.0 = rest;
        Some(u32::from_be_bytes(*number))
    }
}

/// Bits from first to last, with the highest bit of each byte first.
///
/// Whoever reads them keeps a copy of this in a variable of its own while it
/// works, and nothing takes the address of that copy. Only then does the compiler
/// keep it in registers, without which decoding takes twice as long.
#[derive(Clone, Copy)]
struct Bits<'a> {
    data: &'a [u8],
    /// How many bits have been used. Beyond the end there are zeros.
    used: usize,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, used: 0 }
    }

    /// The bits to come, from the highest bit down. At least 57 of them: what
    /// follows them is zeros.
    #[inline(always)]
    fn ahead(&self) -> u64 {
        let byte = self.used / 8;
        match self.data.get(byte..).and_then(|rest| rest.first_chunk::<8>()) {
            Some(bytes) => u64::from_be_bytes(*bytes) << (self.used % 8),
            None => self.ahead_at_the_end(),
        }
    }

    #[cold]
    #[inline(never)]
    fn ahead_at_the_end(&self) -> u64 {
        let mut bytes = [0; 8];
        let rest = self.data.get(self.used / 8..).unwrap_or_default();
        let count = rest.len().min(8);
        bytes[..count].copy_from_slice(&rest[..count]);
        u64::from_be_bytes(bytes) << (self.used % 8)
    }

    /// The next bits as a number. At most 32 of them.
    #[inline(always)]
    fn take(&mut self, count: u32) -> u32 {
        // In two steps, as a shift by all 64 bits is not allowed.
        let bits = (self.ahead() >> 1) >> (63 - count);
        self.used += count as usize;
        bits as u32
    }

    /// How many zeros come before the next one, which is used up as well. Slow,
    /// and for any number of them.
    #[cold]
    #[inline(never)]
    fn many_zeros(mut self) -> (Self, u32) {
        let mut zeros = 0u32;
        while !self.is_spent() {
            let found = self.ahead().leading_zeros();
            if found < 57 {
                self.used += found as usize + 1;
                return (self, zeros + found);
            }
            zeros = zeros.saturating_add(57);
            self.used += 57;
        }
        (self, zeros)
    }

    /// Whether more bits were used than there are.
    fn is_spent(&self) -> bool {
        self.used > self.data.len() * 8
    }
}

/// What is carried from sample to sample. Rows work on a copy: see [`Bits`].
#[derive(Clone, Copy)]
struct State<'a> {
    bits: Bits<'a>,
    /// How many of a sample's bits are stored as they are. It follows how large
    /// the samples before were.
    plain: u32,
    /// How long the runs of equal samples have been lately.
    runs: u32,
}

/// A number is stored in another way when it starts with this many zeros.
const ESCAPE: u32 = 41;
const ESCAPED_BITS: u32 = 21;
const MOST_PLAIN: u32 = 15;

/// How many bits tell the length of a run, for each of the 32 steps of `runs`.
#[rustfmt::skip]
const RUN_BITS: [u32; 32] = [
    0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3,
    4, 4, 5, 5, 6, 6, 7, 7, 8, 9, 10, 11, 12, 13, 14, 15,
];

impl<'a> State<'a> {
    /// A number stored as a count of zeros and then some bits as they are.
    #[inline(always)]
    fn number(&mut self) -> u32 {
        let ahead = self.bits.ahead();
        let zeros = ahead.leading_zeros();
        if zeros >= ESCAPE {
            let number;
            (*self, number) = self.escaped_number();
            return number;
        }
        // The zeros, the one after them and the plain bits are 56 bits at most,
        // so all of them are in what was read.
        let plain = ((ahead << zeros << 1) >> 1) >> (63 - self.plain);
        self.bits.used += (zeros + 1 + self.plain) as usize;
        (zeros << self.plain) | plain as u32
    }

    /// A number that is too large to be stored in the usual way.
    #[cold]
    #[inline(never)]
    fn escaped_number(mut self) -> (Self, u32) {
        let zeros;
        (self.bits, zeros) = self.bits.many_zeros();
        let number = if zeros >= ESCAPE {
            self.bits.take(ESCAPED_BITS)
        } else {
            (zeros << self.plain) | self.bits.take(self.plain)
        };
        (self, number)
    }

    /// Larger numbers get more bits as they are, smaller ones fewer.
    #[inline(always)]
    fn learn(&mut self, number: u32) {
        let high = number >> self.plain;
        let mut plain = self.plain + u32::from(high > 2) + u32::from(high > 5);
        if number < (1 << self.plain) >> 1 {
            plain -= 1;
        }
        self.plain = plain.min(MOST_PLAIN);
    }

    #[inline(always)]
    fn learnt_number(&mut self) -> u32 {
        let number = self.number();
        self.learn(number);
        number
    }

    /// How many samples in a row are the same, of the `left` in this row. `None`
    /// if that is more than there are.
    fn run(&mut self, left: u32) -> Option<u32> {
        let mut run = 1u32;
        while run != left && self.bits.take(1) == 1 {
            run += 1 << RUN_BITS[self.runs as usize];
            if run > left {
                run = left;
                break;
            }
            self.runs = (self.runs + 1).min(31);
        }
        if run < left {
            run += self.bits.take(RUN_BITS[self.runs as usize]);
            self.runs = self.runs.saturating_sub(1);
            if run > left {
                return None;
            }
        }
        Some(run)
    }

    /// Where samples are as those before and above them, a bit tells whether a
    /// run of equal samples starts. This gives its length, or 0 without one, and
    /// `None` if it is longer than the `left` samples of the row.
    #[cold]
    #[inline(never)]
    fn run_here(mut self, left: u32) -> (Self, Option<u32>) {
        if self.bits.take(1) == 0 {
            return (self, Some(0));
        }
        let run = self.run(left);
        (self, run)
    }

    /// The first row has nothing above it, so every sample is told by the one
    /// before it.
    fn first_row(&mut self, row: &mut [i32]) -> Option<()> {
        let mut state = *self;
        let width = row.len() - 2;
        row[0] = 0;
        let mut at = 1;
        let mut left = width as u32;
        while left > 1 {
            if row[at - 1] != 0 {
                row[at] = row[at - 1];
            } else {
                if state.bits.take(1) == 1 {
                    let run = state.run(left)?;
                    left -= run;
                    let same = row[at - 1];
                    row[at..at + run as usize].fill(same);
                    at += run as usize;
                    if left == 0 {
                        break;
                    }
                }
                row[at] = 0;
            }
            let number = state.learnt_number();
            row[at] = row[at].wrapping_add(signed(number));
            at += 1;
            left -= 1;
        }
        if left == 1 {
            let number = state.learnt_number();
            row[at] = row[at - 1].wrapping_add(signed(number));
            at += 1;
        }
        row[at] = row[at - 1].wrapping_add(1);
        *self = state;
        Some(())
    }
}

/// The lowest bit is the sign.
#[inline(always)]
fn signed(number: u32) -> i32 {
    -((number & 1) as i32) ^ (number >> 1) as i32
}

/// The guess for a sample: the one before it plus what changed above, but never
/// outside the two next to it.
#[inline(always)]
fn middle(a: i32, b: i32, c: i32) -> i32 {
    // Without "if": which way it goes is as good as random, and a processor that
    // guesses wrong loses more time than all the rest of a sample takes.
    let (a, b, c) = (i64::from(a), i64::from(b), i64::from(c));
    (a + b - c).clamp(a.min(b), a.max(b)) as i32
}

/// What comes next is likely to be as far off its guess as the row above changes
/// here.
#[inline(always)]
fn expected(number: u32, b: i32, d: i32) -> u32 {
    let change = d.wrapping_sub(b) << 1;
    number.wrapping_add(change.unsigned_abs()) >> 1
}

/// A sample in the row that is being decoded and in the one above it. Which of
/// the two is which changes from row to row: see [`UP`].
type Cell = [i32; 2];

/// Where the row above is in a cell: at 0 or, for every second row, at 1. The row
/// being decoded is at the other.
const UP: [usize; 2] = [0, 1];

/// A row of two planes that is not their first. Each has one more [`Cell`] at
/// each end, for the samples that the first and the last one look at.
///
/// A sample is guessed from the one before it and those above, and what is stored
/// is how far off the guess is:
///
/// ```text
/// c b d    the row above
/// a x      this row, with x the sample to find
/// ```
///
/// A sample can only be worked out once the one before it is known, so a
/// processor is waiting most of the time. With two planes in step it has two
/// samples to work on, and both planes take little longer than one. They stay in
/// step until one of them has a run of equal samples.
fn rows<const FLIP: usize>(
    (one, cells_1): (&mut State, &mut [Cell]),
    (two, cells_2): (&mut State, &mut [Cell]),
) -> Option<()> {
    let (up, down) = (UP[FLIP], UP[1 - FLIP]);
    let (mut first, mut second) = (*one, *two);
    let width = cells_1.len() - 2;
    let cells_2 = &mut cells_2[..width + 2];
    let (mut c1, mut c2) = (cells_1[0][up], cells_2[0][up]);
    let (mut b1, mut b2) = (cells_1[1][up], cells_2[1][up]);
    let (mut a1, mut a2) = (b1, b2);
    (cells_1[0][down], cells_2[0][down]) = (a1, a2);
    let mut at = 1;
    let mut runs = [None, None];
    while at < width {
        let (d1, d2) = (cells_1[at + 1][up], cells_2[at + 1][up]);
        let mut guess_1 = middle(a1, b1, c1);
        let mut guess_2 = middle(a2, b2, c2);
        let (same_1, same_2) = (a1 == b1 && a1 == d1, a2 == b2 && a2 == d2);
        if same_1 | same_2 {
            let left = (width + 1 - at) as u32;
            if same_1 {
                let run;
                (first, run) = first.run_here(left);
                (runs[0], guess_1) = (Some(run? as usize), b1);
            }
            if same_2 {
                let run;
                (second, run) = second.run_here(left);
                (runs[1], guess_2) = (Some(run? as usize), b2);
            }
            if runs[0].unwrap_or(0) + runs[1].unwrap_or(0) > 0 {
                break;
            }
            runs = [None, None];
        }
        let number_1 = first.number();
        a1 = guess_1.wrapping_add(signed(number_1));
        cells_1[at][down] = a1;
        first.learn(expected(number_1, b1, d1));
        let number_2 = second.number();
        a2 = guess_2.wrapping_add(signed(number_2));
        cells_2[at][down] = a2;
        second.learn(expected(number_2, b2, d2));
        at += 1;
        (c1, b1, c2, b2) = (b1, d1, b2, d2);
    }
    *one = first.rest_of_row::<FLIP>(cells_1, at, runs[0])?;
    *two = second.rest_of_row::<FLIP>(cells_2, at, runs[1])?;
    Some(())
}

impl<'a> State<'a> {
    /// The same for one plane, from one place of the row to its end. `run` is
    /// what [`Self::run_here`] gave there, if it was asked already.
    #[inline(never)]
    fn rest_of_row<const FLIP: usize>(
        mut self,
        cells: &mut [Cell],
        mut at: usize,
        mut run: Option<usize>,
    ) -> Option<Self> {
        let (up, down) = (UP[FLIP], UP[1 - FLIP]);
        let width = cells.len() - 2;
        let mut a = cells[at - 1][down];
        while at < width {
            let (c, mut b, mut d) = (cells[at - 1][up], cells[at][up], cells[at + 1][up]);
            let guess = if run.is_some() || (a == b && a == d) {
                let run = match run.take() {
                    Some(run) => run,
                    None => {
                        let run;
                        (self, run) = self.run_here((width + 1 - at) as u32);
                        run? as usize
                    }
                };
                if run > 0 {
                    for cell in &mut cells[at..at + run] {
                        cell[down] = a;
                    }
                    at += run;
                    if at > width {
                        break;
                    }
                    (b, d) = (cells[at][up], cells[at + 1][up]);
                }
                b
            } else {
                middle(a, b, c)
            };
            let mut number = self.number();
            a = guess.wrapping_add(signed(number));
            cells[at][down] = a;
            if at < width {
                number = expected(number, b, d);
            }
            self.learn(number);
            at += 1;
        }
        if at == width {
            let guess = middle(a, cells[at][up], cells[at - 1][up]);
            let number = self.learnt_number();
            a = guess.wrapping_add(signed(number));
            cells[at][down] = a;
            at += 1;
        }
        cells[at][down] = a.wrapping_add(1);
        Some(self)
    }
}

/// Decodes two planes of a tile, and puts their samples in turn into the rows
/// that they fill together.
fn pair(planes: &[Plane; 2], bits: u8, pieces: Vec<Piece>) -> Option<()> {
    let Plane { width, height, .. } = planes[0];
    let [mut one, mut two] =
        planes.map(|plane| State { bits: Bits::new(plane.data), plain: 0, runs: 0 });
    let mut cells = [vec![Cell::default(); width + 2], vec![Cell::default(); width + 2]];
    let middle = 1i32 << (bits - 1);
    let most = (1i32 << bits) - 1;
    let sample = |stored: i32| middle.wrapping_add(stored).clamp(0, most) as u16;
    let mut pieces = pieces.into_iter().peekable();
    for line in 0..height {
        // The rows below the last one that is asked for are not needed.
        if pieces.peek().is_none() {
            break;
        }
        let down = UP[1 - line % 2];
        let [even, odd] = &mut cells;
        if line == 0 {
            let mut row = vec![0i32; width + 2];
            for (state, cells) in [(&mut one, &mut *even), (&mut two, &mut *odd)] {
                row.fill(0);
                state.first_row(&mut row)?;
                for (cell, sample) in cells.iter_mut().zip(&row) {
                    cell[down] = *sample;
                }
            }
        } else if line % 2 == 0 {
            rows::<0>((&mut one, even), (&mut two, odd))?;
        } else {
            rows::<1>((&mut one, even), (&mut two, odd))?;
        }
        // Past the end of damaged data there are only zeros, which decode to
        // something, and quickly: but there is no use in going on.
        if one.bits.is_spent() || two.bits.is_spent() {
            return None;
        }
        let Some(piece) = pieces.next_if(|piece| piece.line == line) else { continue };
        let Piece { skip, mut samples, .. } = piece;
        let (even, odd) = (&even[1..=width], &odd[1..=width]);
        if skip % 2 == 1 {
            let (first, rest) = samples.split_first_mut()?;
            *first = sample(odd[skip / 2][down]);
            samples = rest;
        }
        let from = skip.div_ceil(2);
        let (twos, last) = samples.as_chunks_mut::<2>();
        let both = even[from..].iter().zip(&odd[from..]);
        for (out, (even, odd)) in twos.iter_mut().zip(both) {
            *out = [sample(even[down]), sample(odd[down])];
        }
        if let [last] = last {
            *last = sample(even[from + twos.len()][down]);
        }
    }
    // Every piece has its row, unless the planes are shorter than was said.
    pieces.next().is_none().then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes bits the way [`Bits`] reads them.
    #[derive(Default)]
    struct Written {
        bytes: Vec<u8>,
        count: usize,
    }

    impl Written {
        fn put(&mut self, bits: u32, count: u32) {
            for at in (0..count).rev() {
                if self.count.is_multiple_of(8) {
                    self.bytes.push(0);
                }
                let bit = ((u64::from(bits) >> at) & 1) as u8;
                *self.bytes.last_mut().unwrap() |= bit << (7 - self.count % 8);
                self.count += 1;
            }
        }
    }

    /// The other way round of [`State`]: it stores what that reads.
    #[derive(Default)]
    struct Encoder {
        written: Written,
        plain: u32,
        runs: u32,
    }

    impl Encoder {
        fn number(&mut self, number: u32) {
            let zeros = number >> self.plain;
            if zeros >= ESCAPE {
                self.written.put(0, ESCAPE);
                self.written.put(1, 1);
                self.written.put(number, ESCAPED_BITS);
            } else {
                // Not all the zeros at once: there may be more than 32 of them.
                (0..zeros).for_each(|_| self.written.put(0, 1));
                self.written.put(1, 1);
                self.written.put(number & ((1 << self.plain) - 1), self.plain);
            }
        }

        fn learn(&mut self, number: u32) {
            let mut state = State { bits: Bits::new(&[]), plain: self.plain, runs: 0 };
            state.learn(number);
            self.plain = state.plain;
        }

        fn learnt_number(&mut self, number: u32) {
            self.number(number);
            self.learn(number);
        }

        /// A run of `run` equal samples, of the `left` in the row.
        fn run(&mut self, run: u32, left: u32) {
            let mut done = 1;
            while done != left {
                let step = 1 << RUN_BITS[self.runs as usize];
                if done + step > run {
                    self.written.put(0, 1);
                    break;
                }
                self.written.put(1, 1);
                done += step;
                self.runs = (self.runs + 1).min(31);
            }
            if done < left {
                self.written.put(run - done, RUN_BITS[self.runs as usize]);
                self.runs = self.runs.saturating_sub(1);
            }
        }

        /// How many samples from `at` on are `same`.
        fn same(samples: &[i32], at: usize, same: i32) -> u32 {
            samples[at..].iter().take_while(|sample| **sample == same).count() as u32
        }

        /// `row` has one more sample at each end, as in the decoder.
        fn first_row(&mut self, row: &mut [i32], samples: &[i32]) {
            let width = samples.len();
            row[0] = 0;
            let mut at = 1;
            while at <= width {
                let before = row[at - 1];
                // The last sample of a row is stored without asking for a run.
                if before == 0 && at < width {
                    let run = Self::same(samples, at - 1, 0);
                    self.written.put(u32::from(run > 0), 1);
                    if run > 0 {
                        self.run(run, (width + 1 - at) as u32);
                        row[at..at + run as usize].fill(0);
                        at += run as usize;
                        if at > width {
                            break;
                        }
                    }
                }
                row[at] = samples[at - 1];
                self.learnt_number(unsigned(row[at].wrapping_sub(row[at - 1])));
                at += 1;
            }
            row[width + 1] = row[width].wrapping_add(1);
        }

        fn row(&mut self, above: &[i32], row: &mut [i32], samples: &[i32]) {
            let width = samples.len();
            row[0] = above[1];
            let mut at = 1;
            while at <= width {
                let (a, c, mut b, mut d) = (row[at - 1], above[at - 1], above[at], above[at + 1]);
                let mut guess = middle(a, b, c);
                if at < width && a == b && a == d {
                    let run = Self::same(samples, at - 1, a);
                    self.written.put(u32::from(run > 0), 1);
                    if run > 0 {
                        self.run(run, (width + 1 - at) as u32);
                        row[at..at + run as usize].fill(a);
                        at += run as usize;
                        if at > width {
                            break;
                        }
                        (b, d) = (above[at], above[at + 1]);
                    }
                    guess = b;
                }
                row[at] = samples[at - 1];
                let number = unsigned(row[at].wrapping_sub(guess));
                self.number(number);
                self.learn(if at == width { number } else { expected(number, b, d) });
                at += 1;
            }
            row[width + 1] = row[width].wrapping_add(1);
        }
    }

    /// The other way round of [`signed`].
    fn unsigned(number: i32) -> u32 {
        ((number << 1) ^ (number >> 31)) as u32
    }

    /// One plane, with its rows one after the other.
    fn plane(samples: &[i32], width: usize) -> Vec<u8> {
        let mut encoder = Encoder::default();
        let (mut above, mut row) = (vec![0; width + 2], vec![0; width + 2]);
        for (line, samples) in samples.chunks_exact(width).enumerate() {
            if line == 0 {
                encoder.first_row(&mut row, samples);
            } else {
                encoder.row(&above, &mut row, samples);
            }
            std::mem::swap(&mut above, &mut row);
        }
        encoder.written.bytes
    }

    /// A photo as a camera would store it: the list of its tiles, and the data.
    fn stored(sensor: &[u16], layout: &mut Layout) -> Vec<u8> {
        let (width, height) = (layout.width as usize, layout.height as usize);
        let middle = 1i32 << (layout.bits - 1);
        let (mut header, mut data) = (Vec::new(), Vec::new());
        let short = |to: &mut Vec<u8>, number: u16| to.extend_from_slice(&number.to_be_bytes());
        let long = |to: &mut Vec<u8>, number: u32| to.extend_from_slice(&number.to_be_bytes());
        for left in (0..width).step_by(layout.tile_width as usize) {
            let tile_width = (layout.tile_width as usize).min(width - left);
            let (mut list, mut tile) = (Vec::new(), Vec::new());
            for colour in 0..4 {
                let (x, y) = (left + colour % 2, colour / 2);
                let rows = (y..height).step_by(2);
                let columns = |row: usize| (x..left + tile_width).step_by(2).map(move |x| (x, row));
                let samples: Vec<i32> = rows
                    .flat_map(columns)
                    .map(|(x, y)| i32::from(sensor[y * width + x]) - middle)
                    .collect();
                let mut bytes = plane(&samples, tile_width / 2);
                let unused = bytes.len().next_multiple_of(8) - bytes.len();
                bytes.resize(bytes.len() + unused, 0);
                short(&mut list, 0xff02);
                short(&mut list, 8);
                long(&mut list, bytes.len() as u32);
                long(&mut list, (colour as u32) << 28 | 0x0800_0000);
                short(&mut list, 0xff03);
                short(&mut list, 8);
                long(&mut list, bytes.len() as u32);
                long(&mut list, unused as u32);
                tile.extend_from_slice(&bytes);
            }
            short(&mut header, 0xff01);
            short(&mut header, 8);
            long(&mut header, tile.len() as u32);
            long(&mut header, 0);
            header.extend_from_slice(&list);
            data.extend_from_slice(&tile);
        }
        layout.header = header.len() as u32;
        header.extend_from_slice(&data);
        header
    }

    fn layout(width: u32, height: u32, tile_width: u32) -> Layout {
        let (planes, levels, kind, bits) = (4, 0, 0, 14);
        Layout {
            width,
            height,
            tile_width,
            tile_height: height,
            planes,
            levels,
            kind,
            bits,
            header: 0,
        }
    }

    /// Numbers that look random and are the same every time.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, below: u32) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            ((self.0 >> 32) as u32) % below
        }
    }

    /// A picture with all that the decoder has a way for: smooth parts with a
    /// little noise, flat ones, hard edges and single bright samples.
    fn picture(width: usize, height: usize, seed: u64) -> Vec<u16> {
        let mut dice = Dice(seed | 1);
        let mut sensor = vec![0u16; width * height];
        for y in 0..height {
            for x in 0..width {
                let smooth = 2000 + (x * 7 + y * 3) as u32 + dice.roll(40);
                let value = match (x * 5 / width, y * 4 / height) {
                    // Black, which is stored as the lowest number there is.
                    (0, 0) => 0,
                    (1, _) => 512,
                    (2, 1) => 16383,
                    (3, 2) => 8192,
                    (4, 3) => dice.roll(16384),
                    _ if dice.roll(97) == 0 => 16383,
                    _ => smooth.min(16383),
                };
                sensor[y * width + x] = value as u16;
            }
        }
        sensor
    }

    fn part(sensor: &[u16], width: usize, [left, top, wide, high]: [usize; 4]) -> Vec<u16> {
        let rows = sensor.chunks_exact(width).skip(top).take(high);
        rows.flat_map(|row| row[left..left + wide].iter().copied()).collect()
    }

    #[test]
    fn what_is_stored_comes_back() {
        for (width, height, tile, seed) in
            [(64, 32, 64, 1), (120, 48, 64, 2), (2, 2, 2, 3), (4, 6, 2, 4), (250, 90, 100, 5)]
        {
            let sensor = picture(width, height, seed);
            let mut layout = layout(width as u32, height as u32, tile as u32);
            let data = stored(&sensor, &mut layout);
            let all = decode(&data, &layout, [0, 0, width, height]);
            assert!(all.as_deref() == Some(&sensor[..]), "{width}×{height} in tiles of {tile}");
        }
    }

    #[test]
    fn a_part_is_the_same_as_in_the_whole() {
        let (width, height) = (250, 90);
        let sensor = picture(width, height, 6);
        let mut layout = layout(width as u32, height as u32, 100);
        let data = stored(&sensor, &mut layout);
        let mut dice = Dice(7);
        let mut areas = vec![[0, 0, 1, 1], [249, 89, 1, 1], [99, 1, 2, 3], [100, 0, 100, 90]];
        for _ in 0..200 {
            let (left, top) = (dice.roll(250) as usize, dice.roll(90) as usize);
            let wide = 1 + dice.roll((width - left) as u32) as usize;
            let high = 1 + dice.roll((height - top) as u32) as usize;
            areas.push([left, top, wide, high]);
        }
        for area in areas {
            let found = decode(&data, &layout, area);
            assert!(found == Some(part(&sensor, width, area)), "{area:?}");
        }
        for outside in [[0, 0, 251, 90], [0, 0, 250, 91], [250, 0, 1, 1], [0, 0, 0, 5]] {
            assert!(decode(&data, &layout, outside).is_none(), "{outside:?}");
        }
        assert!(decode(&data, &layout, [usize::MAX, 0, 2, 2]).is_none());
    }

    #[test]
    fn other_ways_of_storing_are_left_to_rawler() {
        let sensor = picture(64, 32, 8);
        let mut fine = layout(64, 32, 32);
        let data = stored(&sensor, &mut fine);
        assert!(decode(&data, &fine, [0, 0, 64, 32]).is_some());
        let others = [
            Layout { planes: 3, ..fine },
            Layout { levels: 3, ..fine },
            Layout { kind: 3, ..fine },
            Layout { bits: 0, ..fine },
            Layout { bits: 17, ..fine },
            Layout { tile_width: 0, ..fine },
            Layout { tile_height: 16, ..fine },
            Layout { width: 63, ..fine },
            Layout { width: 128, ..fine },
            Layout { height: 31, ..fine },
            Layout { header: fine.header - 1, ..fine },
            Layout { header: u32::MAX, ..fine },
        ];
        for other in others {
            assert!(decode(&data, &other, [0, 0, 16, 16]).is_none(), "{other:?}");
        }
        // The marks of newer cameras, and a plane that rounds its samples.
        for (at, byte) in [(1, 0x11), (13, 0x12), (20, 0x02), (25, 0x13)] {
            let mut data = data.clone();
            data[at] = byte;
            assert!(decode(&data, &fine, [0, 0, 64, 32]).is_none(), "{at}");
        }
    }

    #[test]
    fn damaged_data_is_refused_and_nothing_worse() {
        let sensor = picture(120, 48, 9);
        let mut layout = layout(120, 48, 64);
        let data = stored(&sensor, &mut layout);
        let all = [0, 0, 120, 48];
        // Cut short anywhere, it is not a photo any more. Only the last few
        // bytes are not missed: they fill the last plane up to a round size.
        for end in (0..data.len() - 8).step_by(7) {
            assert!(decode(&data[..end], &layout, all).is_none(), "{end}");
        }
        // With bytes changed it may still be one, but not the same, and reading
        // it must come to an end.
        let mut dice = Dice(10);
        for _ in 0..3000 {
            let mut data = data.clone();
            for _ in 0..1 + dice.roll(4) {
                let at = dice.roll(data.len() as u32) as usize;
                data[at] = dice.roll(256) as u8;
            }
            if let Some(found) = decode(&data, &layout, all) {
                assert_eq!(found.len(), sensor.len());
                assert!(found.iter().all(|sample| *sample < 1 << 14));
            }
        }
        // Planes that say they are larger than the data that is there.
        let mut large = layout;
        (large.width, large.height, large.tile_width, large.tile_height) =
            (60000, 60000, 30000, 60000);
        assert!(decode(&data, &large, [0, 0, 16, 16]).is_none());
    }

    #[test]
    fn bits_are_read_in_order() {
        let mut written = Written::default();
        let numbers = [(1, 1), (0, 1), (5, 3), (0, 0), (0x1f_ffff, 21), (0, 13), (0xdead_beef, 32)];
        for _ in 0..3 {
            numbers.iter().for_each(|(number, count)| written.put(*number, *count));
        }
        let mut bits = Bits::new(&written.bytes);
        for _ in 0..3 {
            for (number, count) in numbers {
                assert_eq!(bits.take(count), number);
            }
        }
        assert!(!bits.is_spent());
        // After the end there are zeros, and it is known that they are not real.
        assert_eq!(bits.take(32), 0);
        assert!(bits.is_spent());
        let (bits, zeros) = Bits::new(&[0; 20]).many_zeros();
        assert!(zeros >= 160 && bits.is_spent());
        let (bits, zeros) = Bits::new(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0x80]).many_zeros();
        assert_eq!((zeros, bits.used), (79, 80));
    }

    #[test]
    fn large_numbers_are_stored_the_other_way() {
        for plain in 0..=MOST_PLAIN {
            for number in [0, 1, 40 << plain, (41 << plain) - 1, 41 << plain, 70000, 0x1f_ffff] {
                let mut encoder = Encoder { plain, ..Default::default() };
                encoder.number(number);
                encoder.number(3);
                let bits = Bits::new(&encoder.written.bytes);
                let mut state = State { bits, plain, runs: 0 };
                assert_eq!((state.number(), state.number()), (number, 3), "{number} with {plain}");
                assert_eq!(state.bits.used, encoder.written.count);
            }
        }
    }

    #[test]
    fn guesses_stay_between_the_neighbours() {
        let mut dice = Dice(11);
        let slow = |a: i32, b: i32, c: i32| {
            if c >= a.max(b) {
                a.min(b)
            } else if c <= a.min(b) {
                a.max(b)
            } else {
                a + b - c
            }
        };
        for _ in 0..100_000 {
            let mut one = || dice.roll(70000) as i32 - 35000;
            let (a, b, c) = (one(), one(), one());
            assert_eq!(middle(a, b, c), slow(a, b, c), "{a} {b} {c}");
        }
        assert_eq!(middle(i32::MAX, i32::MAX, i32::MIN), i32::MAX);
        for number in [0, 1, 2, 3, 77, u32::MAX] {
            assert_eq!(unsigned(signed(number)), number);
        }
    }
}
