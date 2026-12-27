//! Draws everything made of small pictures: the grid, the survey, the photos to
//! import and the filmstrip.

use pm_catalog::{Flag, PhotoId};
use pm_engine::{Gpu, Histogram, Mark, ThumbnailGrid, Tile};

use super::App;
use crate::loader::{DrawJob, ThumbJob, Thumbnail};
use crate::model::{Compare, FOOTER, FRAME, Model, STRIP, Screen, THIN_FRAME};

/// The sides of the squares that pictures in the survey are kept in: usually, and
/// when only a few share a large screen. Cameras put pictures of that size into their
/// files, so more would be of no use.
const SURVEY_SIDES: [u32; 2] = [1024, 1620];

/// The same for a photo to import that is shown by itself.
const ALONE_SIDE: u32 = 2048;

/// More histograms than this are not kept.
const MOST_HISTOGRAMS: usize = 3000;

/// A square texture for each thumbnail of a certain size.
#[derive(Default)]
pub(super) struct Thumbs {
    /// For the grid, the photos to import and the filmstrip.
    pub grid: Option<ThumbnailGrid>,
    /// The grid with pictures of another size, shown until those of the right size
    /// are there, so that nothing turns grey while the size changes.
    pub stands_in: Option<ThumbnailGrid>,
    pub survey: Option<ThumbnailGrid>,
    /// What was last asked for: which pictures, with which look and how large.
    requested: Vec<(i64, u64, u32)>,
    pub histograms: std::collections::HashMap<i64, Box<Histogram>>,
    /// Whose histogram is shown: a photo's, or an empty one. Nothing if it is not known.
    pub shown: Option<Option<i64>>,
    pub strip: Option<wgpu::Texture>,
    /// What the filmstrip shows, on which grey and at which scale.
    strip_shows: (Vec<Tile>, [f32; 2]),
    /// Pictures have arrived since the filmstrip was drawn.
    pub changed: bool,
}

impl Thumbs {
    /// Another app has changed this photo.
    pub fn forget(&mut self, key: i64) {
        self.grid.iter_mut().chain(&mut self.survey).for_each(|g| g.forget(key));
        self.histograms.remove(&key);
    }

    /// Asks for everything again, after something about it has changed.
    pub fn ask_again(&mut self) {
        self.requested.clear();
    }

    /// Some may have been drawn without a model that they need. All stay on
    /// screen until they were looked at again.
    pub fn doubt(&mut self) {
        for grid in [self.grid.as_mut(), self.survey.as_mut()].into_iter().flatten() {
            grid.forget_all();
        }
        self.ask_again();
    }

    /// Finds room for so many pictures, of cells so many pixels wide.
    fn grid(&mut self, gpu: &Gpu, display: pm_engine::DisplaySpace, width: f32, count: usize) {
        let (side, most) = match width {
            ..=290.0 => (256, 1024),
            ..=470.0 => (384, 432),
            _ => (768, 96),
        };
        // In steps, so that resizing the window rarely starts it again.
        let needed = (count as u32).next_multiple_of(48).min(most);
        let suits = |g: &ThumbnailGrid| g.side() == side && g.capacity() >= needed;
        if self.grid.as_ref().is_some_and(suits) {
            return;
        }
        match self.grid.take() {
            // More is on screen than before, and what is there already stays.
            Some(small) if small.side() == side => self.grid = Some(small.larger(needed)),
            other => {
                self.stands_in = other;
                self.requested.clear();
                self.grid = Some(ThumbnailGrid::new(gpu, display, side, needed));
            }
        }
    }
}

fn mark_of(model: &Model, index: usize) -> Mark {
    let Some(id) = model.photos.get(index).copied() else { return Mark::default() };
    let (Some(photo), Some(file)) = (model.library.photo(id), model.library.file_of(id)) else {
        return Mark::default();
    };
    let (soft, closed_eyes) = model.flaws(id);
    let stack = model.stacks.get(&id).map_or((0, 0), |s| (s.place as u16, s.count as u16));
    Mark {
        current: index == model.index,
        selected: model.selection.contains(&index),
        edited: model.is_changed(id),
        stars: photo.rating,
        flag: match photo.flag {
            Flag::Picked => 1,
            Flag::None => 0,
            Flag::Rejected => -1,
        },
        label: photo.label as u8,
        copy: photo.copy > 0,
        missing: file.missing,
        // The one at hand has to be seen as it is.
        faded: photo.flag == Flag::Rejected && index != model.index,
        soft,
        closed_eyes,
        hovered: model.hover == Some(index),
        tick: None,
        known: false,
        stack,
    }
}

impl App {
    /// Asks for thumbnails that are not there yet, the most urgent first.
    /// `is_drawn` if the pictures that cameras make are not good enough.
    fn request(&mut self, model: &Model, side: u32, wanted: &[PhotoId], is_drawn: bool) {
        let wanted: Vec<(i64, u64, u32)> =
            wanted.iter().map(|id| (id.0, model.look(*id), side)).collect();
        if wanted == self.thumbs.requested {
            return;
        }
        let survey = self.thumbs.survey.as_ref();
        let grids = [self.thumbs.grid.as_ref(), survey];
        let Some(grid) = grids.into_iter().flatten().find(|g| g.side() == side) else { return };
        let missing = wanted.iter().filter(|(key, look, _)| !grid.has(*key, *look));
        let jobs = missing.filter_map(|(key, look, side)| {
            let id = PhotoId(*key);
            let path = model.library.path(id)?;
            Some(ThumbJob { key: *key, side: *side, path, photo: Some((id, *look)), is_drawn })
        });
        self.loader.thumbnails(jobs.collect());
        self.thumbs.requested = wanted;
    }

    pub(super) fn draw_grid(&mut self, encoder: &mut wgpu::CommandEncoder, model: &Model) {
        self.thumbs.survey = None;
        let importing = model.screen == Screen::Import;
        let layout = model.grid_rows();
        let scroll = if importing { model.import.scroll } else { model.scroll };
        let height = self.photo_target.height() as f32;
        let visible = layout.visible(scroll, height);
        // A screen either side as well, what is visible first.
        let mut wanted: Vec<usize> = visible.clone().collect();
        // Rows differ a little, so that there may be more photos elsewhere.
        let most = (visible.len() * 4).max(48);
        self.thumbs.grid(&self.gpu, self.display, model.thumb_size * model.scale, most);
        let room = self.thumbs.grid.as_ref().map_or(0, |g| g.capacity() as usize);
        wanted.extend(layout.visible(scroll + height, height));
        wanted.extend(layout.visible(scroll - height, height));
        wanted.truncate(room);
        let side = self.thumbs.grid.as_ref().map_or(0, ThumbnailGrid::side);
        if importing {
            let keys: Vec<_> = wanted.iter().map(|i| (model.import.key(*i), 0, side)).collect();
            if keys != self.thumbs.requested {
                let grid = self.thumbs.grid.as_ref();
                let missing = wanted
                    .iter()
                    .filter(|i| grid.is_some_and(|g| !g.has(model.import.key(**i), 0)));
                let jobs = missing.map(|i| ThumbJob {
                    key: model.import.key(*i),
                    side,
                    path: model.import.found[*i].path.clone(),
                    photo: None,
                    is_drawn: false,
                });
                self.loader.thumbnails(jobs.collect());
                self.thumbs.requested = keys;
            }
        } else {
            let photos: Vec<PhotoId> = wanted.iter().map(|i| model.photos[*i]).collect();
            self.request(model, side, &photos, false);
        }
        let marks = model.thumb_marks;
        let tiles: Vec<Tile> = visible
            .map(|i| {
                let [x, y, w, h] = layout.rect(i);
                let (key, mark) = if importing {
                    // Ticked photos stand out, and the others fade.
                    let on = model.import.ticked.contains(&i);
                    let current = model.import.at == Some(i);
                    let known = model.import.found[i].known;
                    let tick = Some(on);
                    let mark = Mark { tick, known, faded: !on, current, ..Mark::default() };
                    (model.import.key(i), mark)
                } else {
                    (model.photos[i].0, mark_of(model, i))
                };
                Tile {
                    key,
                    rect: [x, y - scroll, w, h],
                    frame: if marks { FRAME } else { THIN_FRAME } * model.scale,
                    footer: if model.has_captions() { FOOTER * model.scale } else { 0.0 },
                    mark,
                }
            })
            .collect();
        let Some(grid) = &mut self.thumbs.grid else { return };
        self.blank_cells = grid.missing(&tiles);
        let helps = |old: &ThumbnailGrid| self.blank_cells > 0 && old.missing(&tiles) == 0;
        if !self.thumbs.stands_in.as_ref().is_some_and(helps) {
            self.thumbs.stands_in = None;
        }
        let grid = self.thumbs.stands_in.as_mut().unwrap_or(grid);
        (grid.scale, grid.surround) = (model.scale, self.presenter.surround);
        grid.render(encoder, &tiles, &self.photo_target);
    }

    /// One of the photos to import, as large as there is room. Those next to it
    /// are made ready.
    pub(super) fn draw_alone(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        model: &Model,
        at: usize,
    ) {
        if !self.thumbs.survey.as_ref().is_some_and(|g| g.side() == ALONE_SIDE) {
            self.thumbs.survey = None;
            self.thumbs.ask_again();
            self.thumbs.survey = Some(ThumbnailGrid::new(&self.gpu, self.display, ALONE_SIDE, 4));
        }
        let import = &model.import;
        let near = [Some(at), at.checked_add(1), at.checked_sub(1)].into_iter().flatten();
        let near: Vec<usize> = near.filter(|i| *i < import.found.len()).collect();
        let keys: Vec<_> = near.iter().map(|i| (import.key(*i), 0, ALONE_SIDE)).collect();
        if keys != self.thumbs.requested {
            let grid = self.thumbs.survey.as_ref();
            let missing = near.iter().filter(|i| grid.is_some_and(|g| !g.has(import.key(**i), 0)));
            let jobs = missing.map(|i| ThumbJob {
                key: import.key(*i),
                side: ALONE_SIDE,
                path: import.found[*i].path.clone(),
                photo: None,
                is_drawn: false,
            });
            self.loader.thumbnails(jobs.collect());
            self.thumbs.requested = keys;
        }
        let gap = 16.0 * model.scale;
        let rect = [gap, gap, model.area.0 - 2.0 * gap, model.area.1 - 2.0 * gap];
        let (tick, known) = (Some(import.ticked.contains(&at)), import.found[at].known);
        let mark = Mark { tick, known, ..Mark::default() };
        let tile = Tile { key: import.key(at), rect, frame: 0.0, footer: 0.0, mark };
        self.draw_large(encoder, model, &[tile]);
    }

    /// Draws pictures of the size of the survey. The small one from the grid stands in
    /// for any that is not there yet.
    fn draw_large(&mut self, encoder: &mut wgpu::CommandEncoder, model: &Model, tiles: &[Tile]) {
        let Some(large) = &mut self.thumbs.survey else { return };
        let look = (model.scale * 1.2, self.presenter.surround);
        (large.scale, large.surround) = look;
        self.blank_cells = large.render(encoder, tiles, &self.photo_target);
        let Some(small) = self.thumbs.grid.as_mut().filter(|_| self.blank_cells > 0) else {
            return;
        };
        let stand_in = |t: &&Tile| !large.holds(t.key) && small.holds(t.key);
        let tiles: Vec<Tile> = tiles.iter().filter(stand_in).copied().collect();
        if !tiles.is_empty() {
            (small.scale, small.surround) = look;
            small.render_over(encoder, &tiles, &self.photo_target);
        }
    }

    /// Returns whether it has to be drawn again right away.
    pub(super) fn draw_survey(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        model: &Model,
    ) -> bool {
        let rects = model.survey_rects();
        // Some more for those that fade away.
        let needed = (rects.len() as u32).next_multiple_of(4) + 4;
        let largest = rects.iter().map(|(_, r)| r[2].max(r[3])).fold(0.0, f32::max);
        let side = SURVEY_SIDES[usize::from(largest > SURVEY_SIDES[0] as f32)];
        let suits = |g: &ThumbnailGrid| g.side() == side && g.capacity() >= needed;
        if !self.thumbs.survey.as_ref().is_some_and(suits) {
            self.thumbs.survey = None;
            self.thumbs.ask_again();
            let mut survey = ThumbnailGrid::new(&self.gpu, self.display, side, needed);
            // What the camera made of it first stands in for the photo.
            survey.fades = true;
            self.thumbs.survey = Some(survey);
        }
        let photos: Vec<PhotoId> = rects.iter().map(|(i, _)| model.photos[*i]).collect();
        // Next to each other, each has to look like it does everywhere else.
        self.request(model, side, &photos, true);
        let tiles: Vec<Tile> = rects
            .into_iter()
            .map(|(i, rect)| {
                // All of them are selected, so only the current one stands out. This
                // is for judging photos, so none is faded.
                let mark = Mark { selected: false, faded: false, ..mark_of(model, i) };
                let frame = FRAME * model.scale;
                Tile { key: model.photos[i].0, rect, frame, footer: 0.0, mark }
            })
            .collect();
        self.draw_large(encoder, model, &tiles);
        self.thumbs.survey.as_ref().is_some_and(ThumbnailGrid::is_fading)
    }

    /// Whether all photos next to each other are shown as they are edited.
    pub fn survey_is_drawn(&self) -> bool {
        let model = self.model.borrow();
        let Some(survey) = &self.thumbs.survey else { return false };
        let shown = model.survey_rects().into_iter().map(|(i, _)| model.photos[i]);
        shown.into_iter().all(|id| survey.has(id.0, model.look(id))) && !survey.is_fading()
    }

    /// Draws the filmstrip if anything in it has changed.
    pub(super) fn draw_strip(&mut self, encoder: &mut wgpu::CommandEncoder, model: &Model) {
        let [_, _, width, height] = self.strip_rect();
        let (width, height) = (width.max(1.0) as u32, height.max(1.0) as u32);
        if !model.has_strip() || height < (STRIP * model.scale) as u32 / 2 {
            self.thumbs.strip = None;
            self.thumbs.strip_shows.0.clear();
            return;
        }
        let rects = model.strip_rects(width as f32);
        let near: Vec<PhotoId> = rects.iter().map(|(i, _)| model.photos[*i]).collect();
        let cell = rects.first().map_or(180.0, |(_, r)| r[3] * 1.5);
        // Whatever the grid left behind will do.
        if !self.thumbs.grid.as_ref().is_some_and(|g| g.capacity() as usize >= near.len()) {
            self.thumbs.grid(&self.gpu, self.display, cell, near.len() + 8);
        }
        let side = self.thumbs.grid.as_ref().map_or(0, ThumbnailGrid::side);
        self.request(model, side, &near, false);
        let best = match model.compare {
            Compare::Reference(id) if model.screen == Screen::Compare => Some(id),
            _ => None,
        };
        let tiles: Vec<Tile> = rects
            .into_iter()
            .map(|(i, rect)| {
                let mut mark = mark_of(model, i);
                // The other one of the two that are compared.
                if best == Some(model.photos[i]) {
                    (mark.selected, mark.faded) = (true, false);
                }
                let frame = THIN_FRAME * model.scale;
                Tile { key: model.photos[i].0, rect, frame, footer: 0.0, mark }
            })
            .collect();
        let size = |t: &wgpu::Texture| (t.width(), t.height());
        let fits = self.thumbs.strip.as_ref().is_some_and(|t| size(t) == (width, height));
        let shows = (tiles, [self.presenter.surround, model.scale]);
        if fits && !self.thumbs.changed && shows == self.thumbs.strip_shows {
            return;
        }
        if !fits {
            self.thumbs.strip = Some(self.gpu.photo_target((width, height)));
        }
        self.thumbs.changed = false;
        if let (Some(grid), Some(target)) = (&mut self.thumbs.grid, &self.thumbs.strip) {
            (grid.scale, grid.surround) = (model.scale, self.presenter.surround);
            grid.render(encoder, &shows.0, target);
        }
        self.thumbs.strip_shows = shows;
    }

    /// Where the filmstrip is, in physical window pixels.
    pub(super) fn strip_rect(&self) -> [f32; 4] {
        let scale = self.ui_window.scale();
        let ui = &self.ui;
        [ui.get_strip_x(), ui.get_strip_y(), ui.get_strip_width(), ui.get_strip_height()]
            .map(|v| (v * scale).round())
    }

    pub(super) fn thumbnail_ready(&mut self, thumbnail: Thumbnail) {
        let Thumbnail { key, side, look, rgba, aspect, histogram } = thumbnail;
        let grids = [self.thumbs.grid.as_mut(), self.thumbs.survey.as_mut()];
        for grid in grids.into_iter().flatten().filter(|g| g.side() == side) {
            grid.insert(key, look, &rgba, aspect);
        }
        if self.thumbs.histograms.len() > MOST_HISTOGRAMS {
            self.thumbs.histograms.clear();
        }
        self.thumbs.histograms.insert(key, histogram);
        if self.thumbs.shown == Some(Some(key)) {
            self.thumbs.shown = None;
        }
        self.thumbs.changed = true;
        let mut model = self.model.borrow_mut();
        if look.is_some() {
            model.shape_seen(key, aspect);
        }
        // The photo itself stays as it is while only the filmstrip changes.
        if model.screen.shows_photo() {
            self.strip_due |= model.has_strip();
        } else {
            model.dirty = true;
        }
    }

    /// Has a thumbnail drawn with the photo's edit.
    pub(super) fn draw_thumbnail(&mut self, photo: PhotoId, look: u64, side: u32) {
        let job = {
            let mut model = self.model.borrow_mut();
            // It may have changed again since it was asked for.
            if model.look(photo) != look || self.loader.is_drawing(photo, look) {
                return;
            }
            let Some(settings) = model.settings_for(photo) else { return };
            let Some(file) = model.library.file_of(photo) else { return };
            let Some(path) = model.library.file_path(file.id) else { return };
            let open = self.entries.get(&file.id).and_then(|e| e.photo.as_ref());
            let open = open.map(|p| p.share());
            DrawJob { photo, look, side, path, content: file.facts.content, settings, open }
        };
        self.loader.draw(job);
    }

    /// Shows the histogram of the current photo's thumbnail, while there is no
    /// RAW on screen to measure.
    pub(super) fn show_small_histogram(&mut self) {
        let model = self.model.borrow();
        if model.screen.shows_photo() {
            self.thumbs.shown = None;
            return;
        }
        let current = model.current().filter(|_| model.screen != Screen::Import).map(|id| id.0);
        drop(model);
        // An empty one if there is no photo, or if its own is not there yet.
        let wanted = current.filter(|key| self.thumbs.histograms.contains_key(key));
        if self.thumbs.shown == Some(wanted) {
            return;
        }
        let known = wanted.and_then(|key| self.thumbs.histograms.get(&key));
        let nothing = Histogram { red: [0; 256], green: [0; 256], blue: [0; 256] };
        self.show_histogram(&known.map_or(nothing, |h| (**h).clone()));
        self.thumbs.shown = Some(wanted);
    }
}
