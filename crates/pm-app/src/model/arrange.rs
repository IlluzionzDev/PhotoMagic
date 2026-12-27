//! Where small pictures go: the rows of the library, the survey and the filmstrip.
//! Every photo takes up as much room as its shape needs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use pm_catalog::Facts;
use pm_engine::{PhotoRows, Spacing};

use super::presets::Browse;
use super::{Model, Screen};

/// Around each thumbnail and below it, in interface units, when stars and flags
/// are shown.
pub const FRAME: f32 = 5.0;
pub const FOOTER: f32 = 16.0;
/// Around each thumbnail otherwise.
pub const THIN_FRAME: f32 = 4.0;

/// The height of the row of small pictures, and of each picture.
pub const STRIP: f32 = 76.0;
const STRIP_HEIGHT: f32 = 58.0;
const STRIP_GAP: f32 = 8.0;

/// The room that the bar over the selected photos takes up.
const SELECTION_BAR: f32 = 64.0;

/// Sizes that thumbnails can have: how wide an ordinary photo is.
const THUMB_SIZES: (f32, f32) = (90.0, 420.0);

/// What was worked out already, and the shapes of photos that differ from their
/// files because they were cropped or turned.
#[derive(Debug, Default)]
pub(super) struct Arrangement {
    /// By the key of the thumbnail.
    seen: HashMap<i64, f32>,
    /// Goes up whenever there are other photos, or a shape has changed.
    version: u64,
    shapes: RefCell<Kept<(u64, bool)>>,
    rows: RefCell<Option<(RowsFor, Rc<PhotoRows>)>>,
    /// The left edge of each photo in the filmstrip, and where the last one ends.
    edges: RefCell<Kept<(u64, u32)>>,
}

/// Numbers that were worked out, and what they were worked out from.
type Kept<From> = Option<(From, Rc<[f32]>)>;

/// What rows depend on: the shapes, the width and the spacing.
type RowsFor = ((u64, bool), u32, [u32; 3]);

pub fn shape_of(facts: Option<&Facts>) -> f32 {
    match facts.map(|f| (f.width, f.height)) {
        Some((w, h)) if w > 0 && h > 0 => w as f32 / h as f32,
        _ => 1.5,
    }
}

/// Shares photos and their shapes out to so many rows, in order: so that they can be as
/// high as possible, and then so that the rows are as equal as possible. The last one
/// is the shortest if they cannot be. `high` tells how high those in a row can be.
fn in_rows(
    photos: &[(usize, f32)],
    count: usize,
    high: impl Fn(&[(usize, f32)]) -> f32,
) -> (f32, Vec<&[(usize, f32)]>) {
    // The best way for the first so many photos: how high, how uneven, and where the
    // last row starts.
    let mut ways = vec![vec![None; photos.len() + 1]; count + 1];
    ways[0][0] = Some((f32::MAX, 0.0, 0));
    for row in 1..=count {
        for end in row..=photos.len() {
            for start in (row - 1..end).rev() {
                let Some((before, uneven, _)) = ways[row - 1][start] else { continue };
                let inside = &photos[start..end];
                let wide: f32 = inside.iter().map(|(_, s)| s).sum();
                let way = (high(inside).min(before), uneven + wide * wide, start);
                let is_better = ways[row][end].is_none_or(|best: (f32, f32, usize)| {
                    way.0 > best.0 + 0.01 || way.0 > best.0 - 0.01 && way.1 < best.1 - 0.001
                });
                if is_better {
                    ways[row][end] = Some(way);
                }
            }
        }
    }
    let (mut rows, mut end) = (Vec::new(), photos.len());
    let best = ways[count][end].map_or(1.0, |w| w.0);
    for row in (1..=count).rev() {
        let start = ways[row][end].map_or(0, |w| w.2);
        rows.insert(0, &photos[start..end]);
        end = start;
    }
    (best, rows)
}

impl Model {
    /// Other photos are listed, or something about them has changed.
    pub(super) fn rearrange(&mut self) {
        self.arrangement.version += 1;
    }

    /// The width of each photo in the library or to import, over its height.
    fn shapes(&self) -> Rc<[f32]> {
        let made = &self.arrangement;
        let importing = self.screen == Screen::Import;
        let key = (made.version, importing);
        if let Some((of, shapes)) = &*made.shapes.borrow()
            && *of == key
        {
            return shapes.clone();
        }
        let shapes: Rc<[f32]> = if importing {
            let seen = |i| made.seen.get(&self.import.key(i)).copied();
            let found = self.import.found.iter().enumerate();
            found.map(|(i, c)| seen(i).unwrap_or(c.shape)).collect()
        } else {
            let shape = |id: &pm_catalog::PhotoId| {
                let seen = made.seen.get(&id.0).copied();
                seen.unwrap_or_else(|| shape_of(self.library.file_of(*id).map(|f| &f.facts)))
            };
            self.photos.iter().map(shape).collect()
        };
        *made.shapes.borrow_mut() = Some((key, shapes.clone()));
        shapes
    }

    /// A thumbnail shows what shape a photo has with its edit.
    pub fn shape_seen(&mut self, key: i64, shape: f32) {
        let photo = pm_catalog::PhotoId(key);
        let file = || shape_of(self.library.file_of(photo).map(|f| &f.facts));
        let seen = self.arrangement.seen.get(&key).copied();
        let known = seen.or_else(|| self.import.shape(key)).unwrap_or_else(file);
        // Previews can be a pixel or two short.
        if !shape.is_finite() || (shape / known - 1.0).abs() < 0.015 {
            return;
        }
        self.keep_place(|m| {
            m.arrangement.seen.insert(key, shape);
            m.rearrange();
        });
    }

    /// Whether there is room for stars and flags below the pictures in the grid.
    pub fn has_captions(&self) -> bool {
        self.thumb_marks && self.screen != Screen::Import
    }

    fn spacing(&self) -> Spacing {
        let gap = if self.thumb_marks { 2.0 * FRAME + 2.0 } else { 2.0 * THIN_FRAME };
        // Photos to import have no marks yet.
        let caption = if self.has_captions() { FOOTER } else { 0.0 };
        Spacing { height: self.thumb_size / 1.5, gap, caption }.scaled(self.scale)
    }

    /// Where the photos are in the library, or those to import.
    pub fn grid_rows(&self) -> Rc<PhotoRows> {
        let made = &self.arrangement;
        let spacing = self.spacing();
        let key: RowsFor = (
            (made.version, self.screen == Screen::Import),
            self.area.0.to_bits(),
            [spacing.height, spacing.gap, spacing.caption].map(f32::to_bits),
        );
        if let Some((of, rows)) = &*made.rows.borrow()
            && *of == key
        {
            return rows.clone();
        }
        let shapes = self.shapes();
        let rows = Rc::new(PhotoRows::new(shapes.iter().copied(), self.area.0, spacing));
        *made.rows.borrow_mut() = Some((key, rows.clone()));
        rows
    }

    /// Where the choices of a preset or profile go. All show the same photo.
    pub fn browse_rows(&self) -> PhotoRows {
        let shape = self.photo_shape().clamp(0.4, 2.5);
        // Upright photos get as much room as others.
        let height = (210.0 * 140.0 / shape).sqrt();
        let spacing = Spacing { height, gap: 14.0, caption: 22.0 }.scaled(self.scale);
        let count = self.choices().len();
        PhotoRows::new(std::iter::repeat_n(shape, count), self.area.0, spacing)
    }

    pub(super) fn browse_scrolled(&mut self, dy: f32) {
        let end = (self.browse_rows().height() - self.area.1).max(0.0);
        if let Some(Browse { scroll, .. }) = &mut self.browse {
            *scroll = (*scroll - dy).clamp(0.0, end);
        }
        self.dirty = true;
    }

    pub(super) fn scroll_end(&self) -> f32 {
        // The last row can be moved out from under the bar with things to do.
        let bar = if self.has_selection_bar() { SELECTION_BAR * self.scale } else { 0.0 };
        (self.grid_rows().height() + bar - self.area.1).max(0.0)
    }

    fn scroll_mut(&mut self) -> &mut f32 {
        if self.screen == Screen::Import { &mut self.import.scroll } else { &mut self.scroll }
    }

    /// Changes something that moves the photos about, so that what is on screen
    /// stays where it is.
    pub(super) fn keep_place(&mut self, change: impl FnOnce(&mut Self)) {
        if !matches!(self.screen, Screen::Grid | Screen::Import) {
            return change(self);
        }
        let rows = self.grid_rows();
        let scroll = *self.scroll_mut();
        let on_screen = |i: usize| {
            let [_, top, _, height] = rows.rect(i);
            top + height > scroll && top < scroll + self.area.1
        };
        let anchor = match self.index {
            index if self.screen == Screen::Grid && on_screen(index) => Some(index),
            _ => rows.near(0.0, scroll + self.area.1 / 4.0),
        };
        let before = anchor.map(|i| rows.rect(i)[1] - scroll);
        change(self);
        let after = self.grid_rows();
        let end = match self.screen {
            Screen::Import => (after.height() - self.area.1).max(0.0),
            _ => self.scroll_end(),
        };
        let at_top = scroll <= 0.0;
        let place = anchor.zip(before).map(|(i, offset)| after.rect(i)[1] - offset);
        let scroll = if at_top { 0.0 } else { place.unwrap_or(scroll) };
        *self.scroll_mut() = scroll.round().clamp(0.0, end);
        self.dirty = true;
    }

    /// The same for a change of size, after which the current photo can still be
    /// seen as a whole.
    fn change_size(&mut self, change: impl FnOnce(&mut Self)) {
        let shown = self.grid_rows().visible(self.scroll, self.area.1).contains(&self.index);
        self.keep_place(change);
        if shown && self.screen == Screen::Grid {
            self.reveal_current();
        }
    }

    /// The photo area has another size.
    pub fn resize_area(&mut self, area: (f32, f32)) {
        if self.area == area {
            return;
        }
        self.change_size(|m| m.area = area);
        self.keep_in_view();
        self.dirty = true;
    }

    /// Scrolls the grid just enough to show the current photo.
    pub(super) fn reveal_current(&mut self) {
        self.reveal(self.index);
    }

    pub(super) fn reveal(&mut self, index: usize) {
        let (top, bottom) = self.grid_rows().row_span(index);
        let bar = if self.has_selection_bar() { SELECTION_BAR * self.scale } else { 0.0 };
        if top < self.scroll {
            self.scroll = top;
        } else if bottom > self.scroll + self.area.1 - bar {
            self.scroll = bottom - self.area.1 + bar;
        }
        self.scroll = self.scroll.clamp(0.0, self.scroll_end());
        self.dirty = true;
    }

    /// The size of thumbnails from 0 to 1. Each step feels equally large.
    pub fn thumb_share(&self) -> f32 {
        let (small, large) = THUMB_SIZES;
        (self.thumb_size / small).ln() / (large / small).ln()
    }

    pub fn set_thumb_share(&mut self, share: f32) {
        let (small, large) = THUMB_SIZES;
        let wanted = small * (large / small).powf(share.clamp(0.0, 1.0));
        self.resize_thumbs(wanted / self.thumb_size);
    }

    pub fn resize_thumbs(&mut self, factor: f32) {
        self.change_size(|m| {
            m.thumb_size = (m.thumb_size * factor).clamp(THUMB_SIZES.0, THUMB_SIZES.1);
        });
    }

    /// Where the selected photos go when they are all shown at once: as large as
    /// possible, and all equally high. In pixels of the photo area.
    pub fn survey_rects(&self) -> Vec<(usize, [f32; 4])> {
        let shapes = self.shapes();
        let shape = |i: usize| shapes.get(i).copied().unwrap_or(1.5).clamp(0.3, 4.0);
        // Those that there is no room for come once the current photo is one of them.
        let at = self.selection.iter().position(|i| *i == self.index).unwrap_or(0);
        let before = at / super::MOST_SURVEYED * super::MOST_SURVEYED;
        let shown = self.selection.iter().copied().skip(before).take(super::MOST_SURVEYED);
        let shown: Vec<(usize, f32)> = shown.map(|i| (i, shape(i))).collect();
        let gap = 16.0 * self.scale;
        // The bar with the actions stays clear of them.
        let bar = if self.has_selection_bar() { SELECTION_BAR * self.scale } else { 0.0 };
        let (width, height) = (self.area.0, (self.area.1 - bar).max(1.0));
        let arranged = (1..=shown.len()).map(|count| {
            let down = (height - gap * (count + 1) as f32) / count as f32;
            let (high, rows) = in_rows(&shown, count, |row| {
                let sum: f32 = row.iter().map(|(_, s)| s).sum();
                ((width - gap * (row.len() + 1) as f32) / sum).min(down)
            });
            (high.max(1.0), rows)
        });
        let Some((high, rows)) = arranged.max_by(|a, b| a.0.total_cmp(&b.0)) else {
            return Vec::new();
        };
        let top = (height - rows.len() as f32 * (high + gap) + gap) / 2.0;
        let mut rects = Vec::new();
        for (row, photos) in rows.iter().enumerate() {
            let wide: f32 = photos.iter().map(|(_, s)| s * high + gap).sum::<f32>() - gap;
            let mut x = (width - wide) / 2.0;
            for (index, shape) in *photos {
                let y = top + row as f32 * (high + gap);
                rects.push((*index, [x.round(), y.round(), (shape * high).round(), high.round()]));
                x += shape * high + gap;
            }
        }
        rects
    }

    /// Whether the row of small pictures is there.
    pub fn has_strip(&self) -> bool {
        self.filmstrip && self.bars && self.screen.shows_photo() && self.photos.len() > 1
    }

    fn strip_edges(&self) -> Rc<[f32]> {
        let made = &self.arrangement;
        let key = (made.version, self.scale.to_bits());
        if let Some((of, edges)) = &*made.edges.borrow()
            && *of == key
        {
            return edges.clone();
        }
        let mut x = STRIP_GAP * self.scale;
        let mut edges = vec![x];
        for shape in self.shapes().iter() {
            x += (STRIP_HEIGHT * shape.clamp(0.5, 2.2) + STRIP_GAP) * self.scale;
            edges.push(x);
        }
        let edges: Rc<[f32]> = edges.into();
        *made.edges.borrow_mut() = Some((key, edges.clone()));
        edges
    }

    /// Where the filmstrip begins with the current photo in the middle, and how
    /// wide it is.
    fn strip_centred(&self, edges: &[f32], width: f32) -> (f32, f32) {
        let whole = edges.last().copied().unwrap_or(0.0);
        let at = |i: usize| edges.get(i).copied().unwrap_or(whole);
        let middle = (at(self.index) + at(self.index + 1) - STRIP_GAP * self.scale) / 2.0;
        (width / 2.0 - middle, whole)
    }

    /// The small pictures along the bottom. `width` is in pixels.
    pub fn strip_rects(&self, width: f32) -> Vec<(usize, [f32; 4])> {
        let edges = self.strip_edges();
        let offset = match self.strip_centred(&edges, width) {
            (_, whole) if whole <= width => (width - whole) / 2.0,
            (centred, whole) => (centred + self.strip_scroll).clamp(width - whole, 0.0),
        };
        let gap = STRIP_GAP * self.scale;
        let first = edges.partition_point(|x| x + offset <= 0.0).saturating_sub(1);
        let last = edges.partition_point(|x| x + offset < width).min(self.photos.len());
        let y = ((STRIP - STRIP_HEIGHT) / 2.0 * self.scale).round();
        let height = (STRIP_HEIGHT * self.scale).round();
        let place = |i: usize| {
            let left = (edges[i] + offset).round();
            (i, [left, y, (edges[i + 1] - gap + offset).round() - left, height])
        };
        (first..last).map(place).collect()
    }

    pub fn strip_clicked(&mut self, x: f32, width: f32) {
        let x = x * self.scale;
        let rects = self.strip_rects(width * self.scale);
        if let Some((index, _)) = rects.into_iter().find(|(_, r)| x >= r[0] && x < r[0] + r[2]) {
            self.select_photo(index);
        }
    }

    /// The photo at a place in the filmstrip, in interface units.
    pub(super) fn strip_photo_at(&self, x: f32, width: f32) -> Option<usize> {
        let x = x * self.scale;
        let mut rects = self.strip_rects(width * self.scale).into_iter();
        rects.find(|(_, r)| x >= r[0] && x < r[0] + r[2]).map(|(index, _)| index)
    }

    pub fn strip_scrolled(&mut self, by: f32, width: f32) {
        let width = width * self.scale;
        let (centred, whole) = self.strip_centred(&self.strip_edges(), width);
        if whole > width {
            // Scrolling on at the end is not saved up.
            let wanted = centred + self.strip_scroll + by * self.scale;
            self.strip_scroll = wanted.clamp(width - whole, 0.0) - centred;
            self.dirty = true;
        }
    }
}
