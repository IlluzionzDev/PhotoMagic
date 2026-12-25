//! Prepares healing, cloning and red-eye corrections for `repair.wgsl`, and
//! looks for good places to heal from.

use std::ops::Range;

use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use half::f16;
use pm_edit::{Path, Settings, Spot, SpotKind};
use wgpu::BindingResource as Res;
use wgpu::TextureUsages as Use;

use crate::fill::FILL_SIDE;
use crate::view::GeometryParams;
use crate::{Develop, Photo};

/// Cells of the lookup from side to side. The same in `repair.wgsl`.
const CELLS: usize = 64;
/// Places around a round spot where it is compared with its source.
const ROUND_EDGES: usize = 24;
/// The most for a line.
const MOST_EDGES: usize = 4096;
/// How far along a line edges matter, in radii.
const REACH: f32 = 5.0;
/// The longest piece of a line, in radii.
const PIECE: f32 = 8.0;
/// What is filled in fades out up to here, in radii. Beyond what was painted it is
/// the same as the photo, or nearly so.
const BEYOND: f32 = 1.2;
/// The same as `FLOOR` in `repair.wgsl`.
const FLOOR: f32 = 0.002;

type Place = [f32; 2];
/// Where a fill goes, and the first of its layers.
type Filling = (Area, u32);
/// Both ends of a piece of a line.
type Piece = [Place; 2];
/// Left, top, right, bottom.
pub(crate) type Area = [f32; 4];

/// The spots of one photo on the GPU. Kept until they change.
#[derive(Default)]
pub(crate) struct Repairs {
    spots: Vec<Spot>,
    made_from: Vec<u8>,
    buffers: Option<[wgpu::Buffer; 3]>,
    version: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Wave {
    first: u32,
    count: u32,
    pad: [u32; 2],
}

impl Repairs {
    /// Returns a number that changes whenever the spots do.
    pub fn update(
        &mut self,
        develop: &Develop,
        encoder: &mut wgpu::CommandEncoder,
        photo: &Photo,
        settings: &Settings,
        params: &GeometryParams,
        lens: &[[f32; 4]],
    ) -> u64 {
        if settings.spots.is_empty() {
            if self.buffers.is_some() {
                *self = Self { version: self.version + 1, ..Self::default() };
            }
            return self.version;
        }
        // The edges do not depend on which part of the photo is shown.
        let mut params = *params;
        params.matrix = Zeroable::zeroed();
        (params.level, params.sharp) = (0.0, 0);
        (params.offset, params.anchor) = ([0; 2], [0; 2]);
        params.extent = [0; 2];
        let fills = photo.fills.as_ref().map_or(0, |f| u64::from(f.id));
        let parts =
            [&photo.id.to_le_bytes(), &fills.to_le_bytes(), bytes_of(&params), cast_slice(lens)]
                .concat();
        if self.buffers.is_some() && self.made_from == parts && self.spots == settings.spots {
            return self.version;
        }
        let gpu = &develop.gpu;
        let fills: Vec<Option<Filling>> = photo
            .removals(settings)
            .iter()
            .map(|removal| {
                let layer = photo.fills.as_ref()?.place(removal)?;
                Some((removal.area_around_middle(), layer))
            })
            .collect();
        let layout = Layout::new(&settings.spots, &fills, half_of(photo), pixels(photo));
        let spots = gpu.storage(&layout.data);
        let lists = gpu.storage(&layout.lists);
        let edges = gpu.storage(&vec![[0.0f32; 4]; layout.edges.max(1)]);
        let (params, lens) = (gpu.uniform(&params), gpu.storage(lens));
        // Spots that depend on others have to wait for them.
        for wave in layout.waves {
            let size = (wave.len() as u32, 1);
            let wave = gpu.uniform(&Wave { first: wave.start, count: size.0, pad: [0; 2] });
            let entries = [
                (0, params.as_entire_binding()),
                (1, lens.as_entire_binding()),
                (2, Res::TextureView(&photo.half)),
                (5, Res::Sampler(&develop.sampler)),
                (9, spots.as_entire_binding()),
                (10, lists.as_entire_binding()),
                (11, edges.as_entire_binding()),
                (12, wave.as_entire_binding()),
                (13, Res::TextureView(&photo.half)),
                (14, Res::TextureView(self.fills(develop, photo))),
            ];
            develop.pass(encoder, &develop.stages.edges, &entries, size);
        }
        *self = Self {
            spots: settings.spots.clone(),
            made_from: parts,
            buffers: Some([spots, lists, edges]),
            version: self.version + 1,
        };
        self.version
    }

    fn buffer<'a>(&'a self, develop: &'a Develop, which: usize) -> &'a wgpu::Buffer {
        // All zeros also means that there are no spots.
        self.buffers.as_ref().map_or(&develop.stages.no_maps, |b| &b[which])
    }

    pub fn spots<'a>(&'a self, develop: &'a Develop) -> &'a wgpu::Buffer {
        self.buffer(develop, 0)
    }

    pub fn lists<'a>(&'a self, develop: &'a Develop) -> &'a wgpu::Buffer {
        self.buffer(develop, 1)
    }

    pub fn fills<'a>(&self, develop: &'a Develop, photo: &'a Photo) -> &'a wgpu::TextureView {
        photo.fills.as_ref().map_or(&develop.stages.nothing_found, |f| &f.texture)
    }

    pub fn edges<'a>(&'a self, develop: &'a Develop) -> &'a wgpu::Buffer {
        self.buffer(develop, 2)
    }
}

/// Half the photo's size, in halves of its diagonal.
pub(crate) fn half_of(photo: &Photo) -> [f32; 2] {
    let (w, h) = photo.size(0);
    let diagonal = (w as f32).hypot(h as f32);
    [w as f32 / diagonal, h as f32 / diagonal]
}

/// Pixels of the half-size image in half a diagonal.
fn pixels(photo: &Photo) -> f32 {
    let (w, h) = photo.size(0);
    (w as f32).hypot(h as f32) / 4.0
}

/// A line that was painted, in centred places.
pub(crate) struct Outline {
    pieces: Vec<Piece>,
    radius: f32,
}

/// A spot in centred places.
struct Shape {
    line: Outline,
    offset: Place,
}

impl std::ops::Deref for Shape {
    type Target = Outline;
    fn deref(&self) -> &Outline {
        &self.line
    }
}

impl Shape {
    fn new(spot: &Spot, half: [f32; 2]) -> Self {
        let offset = if spot.has_source() { spot.offset } else { [0.0; 2] };
        let radius = if spot.kind == SpotKind::Remove { spot.size * BEYOND } else { spot.size };
        Self {
            line: Outline { radius, ..Outline::of(&spot.path, spot.size, half) },
            offset: [0, 1].map(|i| 2.0 * offset[i] * half[i]),
        }
    }
}

impl Outline {
    pub fn of(path: &Path, radius: f32, half: [f32; 2]) -> Self {
        let dabs: Vec<Place> =
            path.dabs().iter().map(|d| [0, 1].map(|i| (2.0 * d.at()[i] - 1.0) * half[i])).collect();
        let pieces = match dabs.len() {
            1 => vec![[dabs[0]; 2]],
            _ => dabs.windows(2).flat_map(|p| cut([p[0], p[1]], PIECE * radius)).collect(),
        };
        Self { pieces, radius }
    }

    /// From the middle of the line.
    pub fn distance(&self, at: Place) -> f32 {
        self.pieces.iter().map(|p| distance(at, *p)).fold(f32::MAX, f32::min)
    }

    /// The box around it, `more` radii larger than needed.
    pub fn area(&self, more: f32) -> Area {
        let mut area = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for end in self.pieces.iter().flatten() {
            for i in 0..2 {
                area[i] = area[i].min(end[i] - self.radius * (1.0 + more));
                area[i + 2] = area[i + 2].max(end[i] + self.radius * (1.0 + more));
            }
        }
        area
    }

    fn is_round(&self) -> bool {
        matches!(self.pieces[..], [[a, b]] if a == b)
    }

    /// Places along its edge, and roughly how far apart they are.
    fn outline(&self) -> (Vec<Place>, f32) {
        let r = self.radius;
        let circle = |[x, y]: Place, count: usize| {
            (0..count).map(move |i| {
                let (sin, cos) = (i as f32 / count as f32 * std::f32::consts::TAU).sin_cos();
                [x + r * cos, y + r * sin]
            })
        };
        if self.is_round() {
            return (circle(self.pieces[0][0], ROUND_EDGES).collect(), 0.26 * r);
        }
        let length: f32 = self.pieces.iter().map(|[a, b]| (b[0] - a[0]).hypot(b[1] - a[1])).sum();
        let apart = (0.4 * r).max((2.0 * length + 6.3 * r) / (0.9 * MOST_EDGES as f32));
        let mut found: Vec<Place> = Vec::new();
        let mut add = |at: Place| {
            let near = |p: &Place| (p[0] - at[0]).hypot(p[1] - at[1]) < 0.6 * apart;
            if found.len() < MOST_EDGES && self.distance(at) > 0.98 * r && !found.iter().any(near) {
                found.push(at);
            }
        };
        for [a, b] in &self.pieces {
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let long = dx.hypot(dy).max(1e-9);
            let steps = (long / apart).ceil() as usize;
            for i in 0..=steps {
                let t = i as f32 / steps.max(1) as f32;
                let [x, y] = [a[0] + dx * t, a[1] + dy * t];
                let [nx, ny] = [-dy / long * r, dx / long * r];
                add([x + nx, y + ny]);
                add([x - nx, y - ny]);
            }
            circle(*a, 16).chain(circle(*b, 16)).for_each(&mut add);
        }
        (found, apart)
    }
}

/// Cuts a piece of a line into shorter ones.
fn cut([a, b]: Piece, longest: f32) -> Vec<Piece> {
    let count = ((b[0] - a[0]).hypot(b[1] - a[1]) / longest).ceil().clamp(1.0, 500.0);
    let at = |i: f32| [0, 1].map(|c| a[c] + (b[c] - a[c]) * i / count);
    (0..count as usize).map(|i| [at(i as f32), at(i as f32 + 1.0)]).collect()
}

fn distance([x, y]: Place, [a, b]: Piece) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (fx, fy) = (x - a[0], y - a[1]);
    let t = ((fx * dx + fy * dy) / (dx * dx + dy * dy).max(1e-12)).clamp(0.0, 1.0);
    (fx - dx * t).hypot(fy - dy * t)
}

/// Where a photo looks different once its spots have changed from `old` to
/// `new`: boxes in centred places. `None` if only drawing everything again can
/// tell.
pub(crate) fn changed_places(old: &[Spot], new: &[Spot], half: [f32; 2]) -> Option<Vec<Area>> {
    // What takes the place of something removed is made elsewhere, and later.
    if old.iter().chain(new).any(|s| s.kind == SpotKind::Remove) {
        return None;
    }
    // A little more than the spot itself, for the colours that a lens puts
    // elsewhere.
    let area = |shape: &Shape| {
        let more = 0.5f32.max(0.004 / shape.radius.max(1e-6));
        shape.area(more)
    };
    let mut changed: Vec<Area> = Vec::new();
    for i in 0..old.len().max(new.len()) {
        let same = old.get(i) == new.get(i);
        for spot in [old.get(i), new.get(i)].into_iter().flatten() {
            let shape = Shape::new(spot, half);
            // A spot that reads where something has changed changes with it.
            let reads = [area(&shape), moved(area(&shape), shape.offset)];
            let follows = reads.iter().any(|r| changed.iter().any(|c| overlap(*r, *c)));
            if !same || follows {
                changed.push(area(&shape));
            }
        }
    }
    Some(changed)
}

pub(crate) fn overlap(a: Area, b: Area) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

fn moved([l, t, r, b]: Area, [x, y]: Place) -> Area {
    [l + x, t + y, r + x, b + y]
}

fn inside([x, y]: Place, half: [f32; 2]) -> bool {
    x.abs() < half[0] && y.abs() < half[1]
}

/// Everything the shaders need to know about the spots. See `repair.wgsl`.
struct Layout {
    data: Vec<[f32; 4]>,
    lists: Vec<u32>,
    edges: usize,
    /// Edges that can be measured together.
    waves: Vec<Range<u32>>,
}

impl Layout {
    /// `fills` are for the spots that remove something, in the same order.
    fn new(spots: &[Spot], fills: &[Option<Filling>], half: [f32; 2], pixels: f32) -> Self {
        let mut fills = fills.iter().copied();
        let fills: Vec<Option<Filling>> = spots
            .iter()
            .map(|s| if s.kind == SpotKind::Remove { fills.next().flatten() } else { None })
            .collect();
        let shapes: Vec<Shape> = spots.iter().map(|s| Shape::new(s, half)).collect();
        let areas: Vec<Area> = shapes.iter().map(|s| s.area(0.5)).collect();
        // Whatever a spot reads has to be finished first.
        let mut waves = vec![0usize; spots.len()];
        for i in 0..spots.len() {
            let reads = [areas[i], moved(areas[i], shapes[i].offset)];
            let needs = |j: &usize| reads.iter().any(|r| overlap(*r, areas[*j]));
            waves[i] = (0..i).filter(needs).map(|j| waves[j] + 1).max().unwrap_or(0);
        }

        let mut data = vec![[0.0; 4]; 1 + 3 * spots.len()];
        let mut edges: Vec<[f32; 4]> = Vec::new();
        let mut ranges = Vec::new();
        for wave in 0..=waves.iter().copied().max().unwrap_or(0) {
            let start = edges.len();
            for i in (0..spots.len()).filter(|i| waves[*i] == wave) {
                let (spot, shape) = (&spots[i], &shapes[i]);
                let first = edges.len();
                let mut soft = 1.0;
                if spot.kind == SpotKind::Heal {
                    let (outline, apart) = shape.outline();
                    soft = (0.5 * apart) * (0.5 * apart);
                    // A little blur, but not so much that the spot itself counts.
                    let level = (0.25 * shape.radius * pixels).log2().max(0.0);
                    let [x, y] = shape.offset;
                    let good = |p: &&Place| inside(**p, half) && inside([p[0] + x, p[1] + y], half);
                    let place = |p: &Place| [p[0], p[1], i as f32, level];
                    edges.extend(outline.iter().filter(good).map(place));
                }
                // Even a hard edge fades over a pixel or so.
                let full = shape.radius * (1.0 - spot.feather / 100.0);
                let full = full.min(shape.radius - 0.75 / pixels).max(0.0);
                let kind = match spot.kind {
                    SpotKind::Heal => 0.0,
                    SpotKind::Clone => 1.0,
                    SpotKind::RedEye => 2.0,
                    SpotKind::Remove => 3.0,
                };
                let [x, y] = shape.offset;
                data[1 + 3 * i] = [shape.radius, full, spot.opacity / 100.0, kind];
                data[2 + 3 * i] = [x, y, spot.darken / 100.0, soft];
                // A round spot is small enough for all of its edge to matter.
                let reach = REACH * shape.radius;
                let fade = if shape.is_round() { 0.0 } else { 1.0 / (reach * reach) };
                data[3 + 3 * i] = [data.len() as f32, shape.pieces.len() as f32, fade, 0.0];
                if spot.kind == SpotKind::Remove {
                    // Until there is something to fill it with, nothing happens.
                    let opacity = if fills[i].is_some() { spot.opacity / 100.0 } else { 0.0 };
                    data[1 + 3 * i] = [shape.radius, spot.size, opacity, kind];
                    let (area, layer) = fills[i].unwrap_or(([0.0, 0.0, 1.0, 1.0], 0));
                    let texel = (area[2] - area[0]) * pixels / FILL_SIDE as f32;
                    data[2 + 3 * i] = area;
                    data[3 + 3 * i][2..].copy_from_slice(&[layer as f32, texel.log2().max(0.0)]);
                }
                for piece in &shape.pieces {
                    let near = |e: &[f32; 4]| {
                        fade == 0.0 || distance([e[0], e[1]], *piece) < reach + shape.radius
                    };
                    let from = edges[first..].iter().position(near).unwrap_or(0);
                    let to = edges[first..].iter().rposition(near).map_or(0, |last| last + 1);
                    let [a, b] = piece;
                    data.push([a[0], a[1], b[0], b[1]]);
                    data.push([(first + from) as f32, to.saturating_sub(from) as f32, 0.0, 0.0]);
                }
            }
            if edges.len() > start {
                ranges.push(start as u32..edges.len() as u32);
            }
        }
        data[0] = [half[0], half[1], spots.len() as f32, data.len() as f32];
        let count = edges.len();
        data.extend(edges);
        Self { data, lists: lists(&shapes, half), edges: count, waves: ranges }
    }
}

/// Which spots can be found in each part of the photo.
fn lists(shapes: &[Shape], half: [f32; 2]) -> Vec<u32> {
    let mut cells = vec![Vec::new(); CELLS * CELLS];
    let side = half.map(|h| 2.0 * h / CELLS as f32);
    // Red and blue are read from slightly different places than green.
    let margin = side[0].hypot(side[1]) / 2.0 + 0.004;
    for (i, shape) in shapes.iter().enumerate() {
        let [left, top, right, bottom] = shape.area(0.0);
        let cell = |v: f32, axis: usize| {
            (((v + half[axis]) / side[axis]) as isize).clamp(0, CELLS as isize - 1) as usize
        };
        for y in cell(top - margin, 1)..=cell(bottom + margin, 1) {
            for x in cell(left - margin, 0)..=cell(right + margin, 0) {
                let middle =
                    [(x as f32 + 0.5) * side[0] - half[0], (y as f32 + 0.5) * side[1] - half[1]];
                if shape.distance(middle) <= shape.radius + margin {
                    cells[y * CELLS + x].push(i as u32);
                }
            }
        }
    }
    let mut lists = Vec::with_capacity(cells.len() + 1);
    let mut start = cells.len() as u32 + 1;
    for cell in &cells {
        lists.push(start);
        start += cell.len() as u32;
    }
    lists.push(start);
    lists.extend(cells.into_iter().flatten());
    lists
}

/// A small, blurred part of the photo in memory, as logarithms.
struct Patch {
    texels: Vec<[f32; 3]>,
    size: [u32; 2],
    origin: [f32; 2],
    level: [f32; 2],
    stored: [[f32; 3]; 2],
}

impl Patch {
    fn at(&self, place: Place) -> [f32; 3] {
        let [x, y] = [0, 1].map(|i| {
            let row = self.stored[i];
            let uv = row[0] * place[0] + row[1] * place[1] + row[2];
            (uv * self.level[i] - self.origin[i]).clamp(0.0, self.size[i] as f32 - 1.0) as usize
        });
        self.texels[y * self.size[0] as usize + x]
    }
}

impl Develop {
    /// Finds a good place to repair a spot from: one that looks like the spot's
    /// surroundings and has nothing in it. Returns the offset. The `skip` best
    /// places are passed over. Waits for the GPU, so use it for clicks only.
    pub fn find_source(
        &self,
        photo: &Photo,
        others: &[Spot],
        spot: &Spot,
        skip: usize,
    ) -> anyhow::Result<[f32; 2]> {
        const RINGS: [f32; 5] = [2.2, 3.0, 4.2, 6.0, 8.5];
        const ANGLES: usize = 16;
        let half = half_of(photo);
        let shape = Shape::new(spot, half);
        let others: Vec<Shape> = others.iter().map(|s| Shape::new(s, half)).collect();
        let patch = self.patch(photo, shape.area(RINGS[RINGS.len() - 1]), shape.radius / 5.0)?;

        let r = shape.radius;
        let (outline, _) = shape.outline();
        // Some places inside, to see what a source holds.
        let within: Vec<Place> = shape
            .pieces
            .iter()
            .flat_map(|[a, b]| {
                let ends = [*a, *b, [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]];
                let around = [[0.0, 0.0], [0.5, 0.0], [-0.5, 0.0], [0.0, 0.5], [0.0, -0.5]];
                ends.into_iter()
                    .flat_map(move |[x, y]| around.map(|[dx, dy]| [x + dx * r, y + dy * r]))
            })
            .collect();
        let mut found: Vec<(f32, Place)> = Vec::new();
        for (n, ring) in RINGS.iter().enumerate() {
            for i in 0..ANGLES {
                let turn = (i as f32 + 0.5 * (n % 2) as f32) / ANGLES as f32;
                let (sin, cos) = (turn * std::f32::consts::TAU).sin_cos();
                let [x, y] = [ring * r * cos, ring * r * sin];
                let there = |p: &Place| [p[0] + x, p[1] + y];
                let fits = shape.pieces.iter().flatten().all(|p| {
                    let [x, y] = there(p);
                    x.abs() + r <= half[0]
                        && y.abs() + r <= half[1]
                        && shape.distance([x, y]) >= 1.9 * r
                });
                if !fits {
                    continue;
                }
                let differences = outline.iter().filter(|p| inside(**p, half)).map(|p| {
                    let (here, there) = (patch.at(*p), patch.at(there(p)));
                    std::array::from_fn(|c| here[c] - there[c])
                });
                let content = within.iter().map(|p| patch.at(there(p)));
                let repaired = others.iter().any(|other| {
                    within.iter().any(|p| other.distance(there(p)) < other.radius + 0.5 * r)
                });
                let score = spread(differences)
                    + 0.5 * spread(content)
                    + 0.0002 * ring
                    + if repaired { 1.0 } else { 0.0 };
                found.push((score, [x, y]));
            }
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        // The second best should be somewhere else, not right next to the best.
        let mut chosen: Vec<Place> = Vec::new();
        for (_, [x, y]) in found {
            if chosen.iter().all(|c| (c[0] - x).hypot(c[1] - y) > 1.5 * r) {
                chosen.push([x, y]);
            }
        }
        let [x, y] = match chosen.len() {
            // Nothing fits, so towards the middle it is.
            0 => {
                let towards = |v: f32| if v > 0.0 { -2.2 * r } else { 2.2 * r };
                [towards(shape.pieces[0][0][0]), 0.0]
            }
            n => chosen[skip % n],
        };
        Ok([x / (2.0 * half[0]), y / (2.0 * half[1])])
    }

    /// Reads a part of the photo, at about `fine` to a texel.
    fn patch(&self, photo: &Photo, area: Area, fine: f32) -> anyhow::Result<Patch> {
        let half = half_of(photo);
        let texture = photo.half.texture();
        // Never more than a few thousand texels.
        let long = (area[2] - area[0]).max(area[3] - area[1]);
        let texel = fine.max(long / 160.0) * pixels(photo);
        let mip = (texel.log2().round().max(0.0) as u32).min(texture.mip_level_count() - 1);
        let level = [texture.width(), texture.height()].map(|v| (v >> mip).max(1));
        let stored = photo.stored(half.map(f64::from)).map(|row| row.map(|v| v as f32));
        let corner = |x: f32, y: f32| {
            [0, 1].map(|i| {
                let uv = stored[i][0] * x + stored[i][1] * y + stored[i][2];
                (uv * level[i] as f32).clamp(0.0, level[i] as f32)
            })
        };
        let (a, b) = (corner(area[0], area[1]), corner(area[2], area[3]));
        let from = [0, 1].map(|i| (a[i].min(b[i]) as u32).min(level[i] - 1));
        let to = [0, 1].map(|i| (a[i].max(b[i]).ceil() as u32).clamp(from[i] + 1, level[i]));
        let size = [to[0] - from[0], to[1] - from[1]];
        let copy = self.gpu.texture(
            "patch",
            (size[0], size[1]),
            1,
            texture.format(),
            Use::COPY_DST | Use::COPY_SRC,
        );
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                mip_level: mip,
                origin: wgpu::Origin3d { x: from[0], y: from[1], z: 0 },
                ..texture.as_image_copy()
            },
            copy.as_image_copy(),
            copy.size(),
        );
        self.gpu.queue.submit([encoder.finish()]);
        let bytes = self.gpu.read_texture(&copy)?;
        let light = |p: &[u8; 8]| {
            [0, 2, 4]
                .map(|i| (f16::from_le_bytes([p[i], p[i + 1]]).to_f32() + FLOOR).max(1e-5).log2())
        };
        Ok(Patch {
            texels: bytes.as_chunks::<8>().0.iter().map(light).collect(),
            size,
            origin: from.map(|v| v as f32),
            level: level.map(|v| v as f32),
            stored,
        })
    }
}

/// The variance of some colours.
fn spread(colours: impl Iterator<Item = [f32; 3]>) -> f32 {
    let (mut sum, mut squares, mut count) = ([0.0f32; 3], [0.0f32; 3], 0.0f32);
    for colour in colours {
        for c in 0..3 {
            sum[c] += colour[c];
            squares[c] += colour[c] * colour[c];
        }
        count += 1.0;
    }
    let count = count.max(1.0);
    (0..3).map(|c| squares[c] / count - (sum[c] / count).powi(2)).sum::<f32>() / 3.0
}
