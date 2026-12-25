//! Paints brush strokes into maps that are fixed to the photo. Panning, zooming
//! and exporting then only have to read them, however many strokes there are.

use bytemuck::{Pod, Zeroable};
use pm_edit::Stroke;
use rayon::prelude::*;

use crate::{Develop, Gpu};

/// Texels along the side of a cell. The same in `brush.wgsl`.
const CELL: u32 = 32;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    origin: [u32; 2],
    across: u32,
    width: u32,
    start: u32,
    height: u32,
    pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct Piece {
    a: [f32; 4],
    b: [f32; 4],
    c: [f32; 4],
}

/// The maps of all brushes in one edit, in a single buffer.
#[derive(Default)]
pub(crate) struct BrushMaps {
    pub size: (u32, u32),
    pub buffer: Option<wgpu::Buffer>,
    /// The strokes that each map holds at the moment.
    held: Vec<Vec<Stroke>>,
    /// Goes up whenever something is painted.
    paints: u32,
    /// What it was when each map was last painted in.
    painted: Vec<u32>,
}

/// A range of cells: left, top, right, bottom.
type Region = [u32; 4];

fn joined(a: Option<Region>, b: Option<Region>) -> Option<Region> {
    match (a, b) {
        (Some(a), Some(b)) => {
            Some([a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
        }
        (a, b) => a.or(b),
    }
}

/// The size of the maps. Small brushes need finer ones.
pub(crate) fn map_size(brushes: &[&[Stroke]], half: [f64; 2]) -> (u32, u32) {
    let smallest = brushes.iter().flat_map(|b| b.iter()).map(|s| s.size).fold(1.0, f32::min);
    let long = if smallest < 0.006 { 4096.0 } else { 2048.0 };
    let [w, h] = half.map(|v| v / half[0].max(half[1]) * long);
    let whole = |v: f64| (v / 2.0).round().max(1.0) as u32 * 2;
    (whole(w), whole(h))
}

impl BrushMaps {
    pub fn bytes(&self) -> u64 {
        self.buffer.as_ref().map_or(0, wgpu::Buffer::size)
    }

    /// Words from one map to the next.
    pub fn words(&self) -> u32 {
        self.size.0 * self.size.1 / 2
    }

    /// Makes sure there is a map for each brush. Returns which one that is, and
    /// a number that changes whenever the map does.
    pub fn update(
        &mut self,
        develop: &Develop,
        encoder: &mut wgpu::CommandEncoder,
        brushes: &[&[Stroke]],
        half: [f64; 2],
    ) -> Vec<[u32; 2]> {
        if brushes.is_empty() {
            *self = Self { paints: self.paints, ..Self::default() };
            return Vec::new();
        }
        let size = map_size(brushes, half);
        if self.size != size {
            *self = Self { size, paints: self.paints, ..Self::default() };
        }
        let places = self.assign(brushes);
        self.make_room(&develop.gpu, encoder, places.iter().max().map_or(0, |p| p + 1));
        // Texels per half diagonal.
        let scale = size.0 as f32 / (2.0 * half[0] as f32);
        for (brush, place) in brushes.iter().zip(&places) {
            if self.held[*place][..] != **brush {
                let old = std::mem::take(&mut self.held[*place]);
                let region = changed_region(&old, brush, size, scale);
                self.held[*place] = brush.to_vec();
                if let Some(region) = region {
                    self.paint(develop, encoder, *place, region, scale);
                    self.paints += 1;
                    self.painted[*place] = self.paints;
                }
            }
        }
        places.into_iter().map(|p| [p as u32, self.painted[p]]).collect()
    }

    /// Gives every brush the map that already looks most like it.
    fn assign(&self, brushes: &[&[Stroke]]) -> Vec<usize> {
        let mut free: Vec<usize> = (0..self.held.len()).collect();
        let mut places = vec![usize::MAX; brushes.len()];
        for exact in [true, false] {
            for (brush, place) in brushes.iter().zip(&mut places) {
                if *place != usize::MAX {
                    continue;
                }
                let alike = |i: &usize| same_start(&self.held[*i], brush);
                let found = if exact {
                    free.iter().position(|i| self.held[*i][..] == **brush)
                } else {
                    (0..free.len()).max_by_key(|i| alike(&free[*i]))
                };
                if let Some(found) = found {
                    *place = free.swap_remove(found);
                }
            }
        }
        let left = places.iter_mut().filter(|p| **p == usize::MAX);
        for (new, place) in (self.held.len()..).zip(left) {
            *place = new;
        }
        places
    }

    fn make_room(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, count: usize) {
        let needed = u64::from(self.words()) * 4 * count as u64;
        if self.bytes() < needed {
            // New memory starts out as zeros: nothing painted.
            let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("brush maps"),
                size: needed,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            if let Some(old) = &self.buffer {
                encoder.copy_buffer_to_buffer(old, 0, &buffer, 0, old.size());
            }
            self.buffer = Some(buffer);
        }
        if self.held.len() < count {
            self.held.resize(count, Vec::new());
            self.painted.resize(count, self.paints);
        }
    }

    fn paint(
        &self,
        develop: &Develop,
        encoder: &mut wgpu::CommandEncoder,
        place: usize,
        [left, top, right, bottom]: Region,
        scale: f32,
    ) {
        let Some(buffer) = &self.buffer else { return };
        let gpu = &develop.gpu;
        let strokes = &self.held[place];
        let mut pieces = Vec::new();
        // For each stroke: its pieces, whether its pressure never changes, and
        // the box around it.
        let mut whole = Vec::new();
        for (i, stroke) in strokes.iter().enumerate() {
            let first = pieces.len();
            pieces.extend(pieces_of(stroke, i, self.size, scale));
            let steady = pieces[first..].iter().all(|p| p.a[2] == p.b[2]);
            whole.push((first..pieces.len(), steady, reach_of(&pieces[first..])));
        }

        let rows: Vec<Vec<Vec<u32>>> = (top..bottom)
            .into_par_iter()
            .map(|y| (left..right).map(|x| cell_items(&pieces, &whole, x, y)).collect())
            .collect();
        let mut cells = Vec::new();
        let mut items: Vec<u32> = Vec::new();
        for cell in rows.into_iter().flatten() {
            cells.push([items.len() as u32, cell.len() as u32]);
            items.extend(cell);
        }
        if items.is_empty() {
            items.push(0);
        }
        if pieces.is_empty() {
            pieces.push(Piece::zeroed());
        }
        let params = gpu.uniform(&Params {
            origin: [left * CELL, top * CELL],
            across: right - left,
            width: self.size.0,
            start: place as u32 * self.words(),
            height: self.size.1,
            pad: [0; 2],
        });
        let (pieces, cells, items) =
            (gpu.storage(&pieces), gpu.storage(&cells), gpu.storage(&items));
        // The map ends in the middle of the last cells.
        let texels = |from: u32, to: u32, size: u32| (to * CELL).min(size) - from * CELL;
        develop.pass(
            encoder,
            &develop.stages.paint,
            &[
                (0, params.as_entire_binding()),
                (1, pieces.as_entire_binding()),
                (2, cells.as_entire_binding()),
                (3, items.as_entire_binding()),
                (4, buffer.as_entire_binding()),
            ],
            (texels(left, right, self.size.0), texels(top, bottom, self.size.1)),
        );
    }
}

/// Where a photo looks different once brushes have changed what they painted,
/// each from one list of strokes to another: boxes in centred places. `half` is
/// half the photo's size there.
pub(crate) fn changed_places(
    brushes: &[(Vec<Stroke>, &[Stroke])],
    half: [f64; 2],
) -> Vec<[f32; 4]> {
    // Any size of map will do to measure in. The coarser one reaches further.
    let size = map_size(&[], half);
    let scale = size.0 as f32 / (2.0 * half[0] as f32);
    let boxes = brushes.iter().filter_map(|(old, new)| {
        let [left, top, right, bottom] = changed_region(old, new, size, scale)?;
        // Reading between texels spreads what was painted a little further.
        let place = |cell: u32, more: f32, side: u32, half: f64| {
            (((cell * CELL) as f32 + more) / side as f32 * 2.0 - 1.0) * half as f32
        };
        Some([
            place(left, -2.0, size.0, half[0]),
            place(top, -2.0, size.1, half[1]),
            place(right, 2.0, size.0, half[0]),
            place(bottom, 2.0, size.1, half[1]),
        ])
    });
    boxes.collect()
}

fn same_start(a: &[Stroke], b: &[Stroke]) -> usize {
    a.iter().zip(b).take_while(|(a, b)| a == b).count()
}

fn pieces_of(stroke: &Stroke, number: usize, size: (u32, u32), scale: f32) -> Vec<Piece> {
    let radius = stroke.size * scale;
    // Even a hard edge takes a texel or so to fade.
    let full = (radius * (1.0 - stroke.feather / 100.0)).min(radius - 1.5);
    let dabs = stroke.path.dabs();
    let point = |i: usize, last: f32| {
        let [x, y] = dabs[i].at();
        [x * size.0 as f32, y * size.1 as f32, dabs[i].pressure(), last]
    };
    let erase = f32::from(u8::from(stroke.erase));
    let c = [stroke.flow / 100.0, stroke.density / 100.0, erase, number as f32];
    let piece = |a: usize, b: usize| Piece { a: point(a, radius), b: point(b, full), c };
    match dabs.len() {
        0 => Vec::new(),
        1 => vec![piece(0, 0)],
        n => (1..n).map(|i| piece(i - 1, i)).collect(),
    }
}

/// The box around some pieces, in texels.
fn reach_of(pieces: &[Piece]) -> [f32; 4] {
    let mut reach = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for p in pieces {
        for end in [p.a, p.b] {
            for i in 0..2 {
                reach[i] = reach[i].min(end[i] - p.a[3]);
                reach[i + 2] = reach[i + 2].max(end[i] + p.a[3]);
            }
        }
    }
    reach
}

/// The pieces that can make a difference in one cell, in order.
fn cell_items(
    pieces: &[Piece],
    strokes: &[(std::ops::Range<usize>, bool, [f32; 4])],
    x: u32,
    y: u32,
) -> Vec<u32> {
    let side = CELL as f32;
    let corner = [x as f32 * side, y as f32 * side];
    let centre = corner.map(|v| v + side / 2.0);
    let half_diagonal = side * std::f32::consts::FRAC_1_SQRT_2;
    let mut items = Vec::new();
    let mut near = Vec::new();
    for (range, steady, [left, top, right, bottom]) in strokes {
        let apart = corner[0] > *right
            || corner[1] > *bottom
            || corner[0] + side < *left
            || corner[1] + side < *top;
        if apart {
            continue;
        }
        near.clear();
        // Whatever is further away than this everywhere in the cell loses to a
        // nearer piece of the same stroke.
        let mut enough = f32::MAX;
        for i in range.clone() {
            let far = distance(centre, &pieces[i]);
            if far - half_diagonal <= pieces[i].a[3] {
                enough = enough.min(far + half_diagonal);
                near.push((i as u32, far - half_diagonal));
            }
        }
        items.extend(near.iter().filter(|(_, d)| !steady || *d <= enough).map(|(i, _)| *i));
    }
    items
}

fn distance([x, y]: [f32; 2], piece: &Piece) -> f32 {
    let (dx, dy) = (piece.b[0] - piece.a[0], piece.b[1] - piece.a[1]);
    let (fx, fy) = (x - piece.a[0], y - piece.a[1]);
    let t = ((fx * dx + fy * dy) / (dx * dx + dy * dy).max(1e-9)).clamp(0.0, 1.0);
    (fx - dx * t).hypot(fy - dy * t)
}

/// The cells that look different once `old` has become `new`.
fn changed_region(old: &[Stroke], new: &[Stroke], size: (u32, u32), scale: f32) -> Option<Region> {
    let start = same_start(old, new);
    let (old, new) = (&old[start..], &new[start..]);
    let region = |strokes: &[Stroke], skip: usize| {
        let all = strokes.iter().map(|stroke| {
            let pieces = pieces_of(stroke, 0, size, scale);
            cells_in(reach_of(&pieces[skip.min(pieces.len().saturating_sub(1))..]), size)
        });
        all.fold(None, joined)
    };
    // While a stroke is being drawn it only gets longer.
    if let ([before], [after]) = (old, new) {
        let (from, to) = (before.path.dabs(), after.path.dabs());
        let same_brush = Stroke { path: after.path.clone(), ..before.clone() } == *after;
        if same_brush && !from.is_empty() && to.starts_with(from) {
            return region(new, from.len() - 1);
        }
    }
    joined(region(old, 0), region(new, 0))
}

fn cells_in([left, top, right, bottom]: [f32; 4], size: (u32, u32)) -> Option<Region> {
    let first = |v: f32| (v / CELL as f32).floor().max(0.0) as u32;
    let last =
        |v: f32, size: u32| ((v / CELL as f32).ceil().max(0.0) as u32).min(size.div_ceil(CELL));
    let region = [first(left), first(top), last(right, size.0), last(bottom, size.1)];
    (region[0] < region[2] && region[1] < region[3]).then_some(region)
}
