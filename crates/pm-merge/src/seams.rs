//! Where one photo of a panorama ends and the next begins.
//!
//! Photos are added one at a time. Each time, the border between what is there
//! and what is new is the cheapest cut through the part that both show, as in
//! "Graphcut Textures" (Kwatra and others, 2003), so it runs where they agree.

use std::collections::VecDeque;

pub const NOBODY: u8 = u8::MAX;

/// One photo at its place in the panorama, in small.
pub struct Layer {
    pub left: usize,
    pub top: usize,
    pub width: usize,
    pub height: usize,
    /// The logarithm of light. The last number is 1 where the photo is, and 0
    /// elsewhere.
    pub data: Vec<[f32; 4]>,
}

impl Layer {
    pub fn get(&self, x: usize, y: usize) -> Option<[f32; 3]> {
        let (x, y) = (x.checked_sub(self.left)?, y.checked_sub(self.top)?);
        if x >= self.width || y >= self.height {
            return None;
        }
        let [r, g, b, there] = self.data[y * self.width + x];
        (there > 0.0).then_some([r, g, b])
    }

    pub fn places(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        (self.top..self.top + self.height)
            .flat_map(|y| (self.left..self.left + self.width).map(move |x| (x, y)))
    }
}

/// Which photo each place is taken from. `order` says which to begin with, and
/// `gains` is what to add to each to make them equally bright.
pub fn choose(
    layers: &[Layer],
    gains: &[f32],
    order: &[usize],
    (width, height): (usize, usize),
) -> Vec<u8> {
    let mut owner = vec![NOBODY; width * height];
    for &new in order {
        add(layers, gains, new, &mut owner, (width, height));
    }
    owner
}

fn add(
    layers: &[Layer],
    gains: &[f32],
    new: usize,
    owner: &mut [u8],
    (width, height): (usize, usize),
) {
    let layer = &layers[new];
    // The part around the new photo, one place wider to see what is next to it.
    let (left, top) = (layer.left.saturating_sub(1), layer.top.saturating_sub(1));
    let right = (layer.left + layer.width + 1).min(width);
    let bottom = (layer.top + layer.height + 1).min(height);
    let size = (right - left, bottom - top);
    let mut board = Board::new(size.0, size.1);
    for y in 0..size.1 {
        for x in 0..size.0 {
            let (px, py) = (left + x, top + y);
            let old = owner[py * width + px];
            let mine = layer.get(px, py);
            let theirs = (old != NOBODY).then(|| layers[old as usize].get(px, py)).flatten();
            let at = y * size.0 + x;
            board.state[at] = match (old != NOBODY, mine.is_some()) {
                (true, true) => State::Both,
                (true, false) => State::Old,
                (false, true) => State::New,
                (false, false) => State::Nothing,
            };
            if let Some((a, b)) = theirs.zip(mine) {
                let shift = gains[old as usize] - gains[new];
                let sum: f32 = (0..3).map(|c| (a[c] - b[c] + shift).abs()).sum();
                // Even where nothing differs, a short border is better than a
                // long one.
                board.cost[at] = (sum / 3.0).min(1.5) + 0.02;
            }
        }
    }
    // A photo that shows nothing new is not needed.
    if board.state.contains(&State::Both) && !board.state.contains(&State::New) {
        return;
    }
    let state = board.divide();
    for y in 0..size.1 {
        for x in 0..size.0 {
            if state[y * size.0 + x] == State::New {
                owner[(top + y) * width + left + x] = new as u8;
            }
        }
    }
}

/// Which photos show a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Nothing,
    Old,
    New,
    Both,
}

struct Board {
    width: usize,
    height: usize,
    state: Vec<State>,
    /// What it costs to have the border here.
    cost: Vec<f32>,
}

/// With more shared places than this, a rough border is found first.
const MANY: usize = 12_000;
const ROUGH: usize = 4;

impl Board {
    fn new(width: usize, height: usize) -> Self {
        let count = width * height;
        Self { width, height, state: vec![State::Nothing; count], cost: vec![1.0; count] }
    }

    /// Gives every shared place to one of the two.
    fn divide(mut self) -> Vec<State> {
        let shared = self.state.iter().filter(|s| **s == State::Both).count();
        if shared > MANY {
            // Only what is near the rough border is still open.
            let small = self.shrunk();
            let (width, height) = (small.width, small.height);
            let rough = &small.divide();
            for y in 0..self.height {
                for x in 0..self.width {
                    let here = &mut self.state[y * self.width + x];
                    if *here != State::Both {
                        continue;
                    }
                    let (u, v) = (x / ROUGH, y / ROUGH);
                    let across = u.saturating_sub(1)..(u + 2).min(width);
                    let mut around = (v.saturating_sub(1)..(v + 2).min(height))
                        .flat_map(|v| across.clone().map(move |u| rough[v * width + u]));
                    let first = rough[v * width + u];
                    if first != State::Nothing && around.all(|s| s == first || s == State::Nothing)
                    {
                        *here = first;
                    }
                }
            }
        }
        self.cut()
    }

    fn shrunk(&self) -> Self {
        let mut small = Self::new(self.width.div_ceil(ROUGH), self.height.div_ceil(ROUGH));
        for v in 0..small.height {
            for u in 0..small.width {
                let (mut old, mut new, mut both, mut cost) = (false, false, 0, 0.0);
                for y in v * ROUGH..((v + 1) * ROUGH).min(self.height) {
                    for x in u * ROUGH..((u + 1) * ROUGH).min(self.width) {
                        let at = y * self.width + x;
                        match self.state[at] {
                            State::Old => old = true,
                            State::New => new = true,
                            State::Both => {
                                both += 1;
                                cost += self.cost[at];
                            }
                            State::Nothing => {}
                        }
                    }
                }
                let at = v * small.width + u;
                small.cost[at] = cost / both.max(1) as f32;
                small.state[at] = match (old, new) {
                    (true, false) => State::Old,
                    (false, true) => State::New,
                    (true, true) => State::Both,
                    (false, false) if both > 0 => State::Both,
                    (false, false) => State::Nothing,
                };
            }
        }
        small
    }

    fn cut(mut self) -> Vec<State> {
        // Numbers of the shared places.
        let mut number = vec![NONE; self.state.len()];
        let mut shared = Vec::new();
        for (at, _) in self.state.iter().enumerate().filter(|(_, s)| **s == State::Both) {
            number[at] = shared.len() as u32;
            shared.push(at);
        }
        let mut flow = Flow::new(shared.len());
        for (i, at) in shared.iter().copied().enumerate() {
            let (x, y) = (at % self.width, at / self.width);
            let neighbours = [
                (x > 0).then(|| at - 1),
                (y > 0).then(|| at - self.width),
                (x + 1 < self.width).then_some(at + 1),
                (y + 1 < self.height).then_some(at + self.width),
            ];
            for (side, to) in neighbours.into_iter().enumerate() {
                let Some(to) = to else { continue };
                match self.state[to] {
                    State::Both if side >= 2 => {
                        let cost = self.cost[at] + self.cost[to];
                        flow.join(i, number[to] as usize, side == 3, cost);
                    }
                    State::Old => flow.source(i),
                    State::New => flow.sink(i),
                    _ => {}
                }
            }
        }
        for (at, is_old) in shared.into_iter().zip(flow.cut()) {
            self.state[at] = if is_old { State::Old } else { State::New };
        }
        self.state
    }
}

const NONE: u32 = u32::MAX;
/// More than any border can cost.
const ENDLESS: i32 = i32::MAX / 4;

/// The largest flow from the old picture to the new one, by Dinic's method. Every
/// place has up to four neighbours: right, below, left and above.
struct Flow {
    next: Vec<[u32; 4]>,
    room: Vec<[i32; 4]>,
    from_source: Vec<bool>,
    to_sink: Vec<bool>,
}

impl Flow {
    fn new(count: usize) -> Self {
        Self {
            next: vec![[NONE; 4]; count],
            room: vec![[0; 4]; count],
            from_source: vec![false; count],
            to_sink: vec![false; count],
        }
    }

    fn join(&mut self, a: usize, b: usize, below: bool, cost: f32) {
        let side = usize::from(below);
        let cost = (cost * 1000.0) as i32;
        (self.next[a][side], self.next[b][side + 2]) = (b as u32, a as u32);
        (self.room[a][side], self.room[b][side + 2]) = (cost, cost);
    }

    fn source(&mut self, a: usize) {
        self.from_source[a] = true;
    }

    fn sink(&mut self, a: usize) {
        self.to_sink[a] = true;
    }

    /// Steps from the source to each place where there is still room, and
    /// whether the sink can be reached.
    fn levels(&self) -> (Vec<u32>, bool) {
        let mut level = vec![NONE; self.next.len()];
        let mut queue: VecDeque<usize> =
            (0..self.next.len()).filter(|i| self.from_source[*i]).collect();
        for at in &queue {
            level[*at] = 0;
        }
        let mut reached = false;
        while let Some(at) = queue.pop_front() {
            reached |= self.to_sink[at];
            for side in 0..4 {
                let to = self.next[at][side];
                if to != NONE && self.room[at][side] > 0 && level[to as usize] == NONE {
                    level[to as usize] = level[at] + 1;
                    queue.push_back(to as usize);
                }
            }
        }
        (level, reached)
    }

    /// Fills everything up, and returns which places stay with the source.
    fn cut(mut self) -> Vec<bool> {
        // A place at both ends can never be cut.
        for (sink, source) in self.to_sink.iter_mut().zip(&self.from_source) {
            *sink &= !source;
        }
        loop {
            let (level, reached) = self.levels();
            if !reached {
                return level.into_iter().map(|l| l != NONE).collect();
            }
            let mut tried = vec![0u8; self.next.len()];
            for start in 0..self.next.len() {
                if self.from_source[start] {
                    while self.push(start, &level, &mut tried) {}
                }
            }
        }
    }

    /// Sends as much as fits along one more way to the sink.
    fn push(&mut self, start: usize, level: &[u32], tried: &mut [u8]) -> bool {
        let mut path: Vec<(usize, usize)> = Vec::new();
        let mut at = start;
        loop {
            if self.to_sink[at] {
                let least =
                    path.iter().map(|(p, side)| self.room[*p][*side]).min().unwrap_or(ENDLESS);
                for (p, side) in path {
                    self.room[p][side] -= least;
                    let to = self.next[p][side] as usize;
                    self.room[to][(side + 2) % 4] += least;
                }
                return true;
            }
            let side = tried[at] as usize;
            if side == 4 {
                // A dead end.
                let Some((before, _)) = path.pop() else { return false };
                tried[before] += 1;
                at = before;
                continue;
            }
            let to = self.next[at][side];
            if to != NONE && self.room[at][side] > 0 && level[to as usize] == level[at] + 1 {
                path.push((at, side));
                at = to as usize;
            } else {
                tried[at] += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(left: usize, width: usize, height: usize, at: impl Fn(usize, usize) -> f32) -> Layer {
        let data = (0..width * height)
            .map(|i| {
                let v = at(left + i % width, i / width);
                [v, v, v, 1.0]
            })
            .collect();
        Layer { left, top: 0, width, height, data }
    }

    #[test]
    fn the_border_goes_where_photos_agree() {
        // They share columns 20 to 39, and only agree along a bent path.
        let path = |y: usize| 25 + y / 3;
        let a = layer(0, 40, 30, |_, _| 0.0);
        let b = layer(20, 40, 30, |x, y| if x.abs_diff(path(y)) <= 1 { 0.0 } else { 1.0 });
        let owner = choose(&[a, b], &[0.0, 0.0], &[0, 1], (60, 30));
        for y in 0..30 {
            let row = &owner[y * 60..][..60];
            let border = row.iter().position(|o| *o == 1).unwrap();
            assert!(row[border..].iter().all(|o| *o == 1) && row[..border].iter().all(|o| *o == 0));
            assert!(border.abs_diff(path(y)) <= 2, "row {y}: {border}");
        }
    }

    #[test]
    fn a_large_border_is_found_in_steps() {
        // Too large to be done at once.
        let path = |y: usize| 200 + (40.0 * (y as f32 / 50.0).sin()) as usize;
        let (w, h) = (400, 200);
        let mut board = Board::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let at = y * w + x;
                board.state[at] = match x {
                    0..100 => State::Old,
                    300.. => State::New,
                    _ => State::Both,
                };
                board.cost[at] = if x.abs_diff(path(y)) <= 2 { 0.02 } else { 1.0 };
            }
        }
        let cost = |state: &[State]| -> f32 {
            let is_cut = |a: usize, b: usize| state[a] != state[b];
            let each = |at: usize| {
                let across = (at % w + 1 < w && is_cut(at, at + 1))
                    .then(|| board.cost[at] + board.cost[at + 1]);
                let down = (at + w < w * h && is_cut(at, at + w))
                    .then(|| board.cost[at] + board.cost[at + w]);
                across.unwrap_or(0.0) + down.unwrap_or(0.0)
            };
            (0..w * h).map(each).sum()
        };
        let copy =
            || Board { width: w, height: h, state: board.state.clone(), cost: board.cost.clone() };
        let (steps, exact) = (cost(&copy().divide()), cost(&copy().cut()));
        println!("{steps} instead of {exact}");
        assert!(steps <= exact * 1.02, "{steps} instead of {exact}");
    }

    #[test]
    fn brightness_is_not_a_difference() {
        let a = layer(0, 40, 10, |x, _| x as f32 * 0.1);
        let b = layer(20, 40, 10, |x, _| x as f32 * 0.1 + 0.7);
        let owner = choose(&[a, b], &[0.7, 0.0], &[0, 1], (60, 10));
        assert!(owner.contains(&0) && owner.contains(&1) && !owner.contains(&NOBODY));
        // Straight down, which is the shortest.
        let borders: Vec<_> =
            (0..10).map(|y| owner[y * 60..][..60].iter().position(|o| *o == 1).unwrap()).collect();
        assert!(borders.iter().all(|b| *b == borders[0]), "{borders:?}");
    }

    #[test]
    fn a_photo_with_nothing_new_is_not_used() {
        let a = layer(0, 40, 10, |_, _| 0.0);
        let b = layer(10, 10, 10, |_, _| 0.0);
        let owner = choose(&[a, b], &[0.0, 0.0], &[0, 1], (40, 10));
        assert!(owner.iter().all(|o| *o == 0));
    }
}
