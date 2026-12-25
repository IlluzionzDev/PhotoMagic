//! Background loading. Photos are decoded and sent to the GPU off the UI
//! thread, and anything the user has already moved past is skipped.
//!
//! One thread loads RAW files to work on. Two more find thumbnails, mostly in
//! the cache. The last one draws thumbnails of edited photos and makes smart
//! previews, as neither is urgent.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use anyhow::{Context, Result};
use image::codecs::jpeg::JpegEncoder;
use pm_ai::{Assistant, needed};
use pm_catalog::{ContentId, FileId, PhotoId, PreviewCache, Small, SmartPreviews, open_either};
use pm_edit::Settings;
use pm_engine::{
    Develop, DisplaySpace, Gpu, Histogram, Photo, PreviewImage, StillRenderer, release_freed_memory,
};
use pm_raw::{PhotoFile, Preview};

use crate::crash::guard;

/// The sides of the thumbnails kept in the cache, which are stretched to fill a
/// square.
const SMALL: u32 = 384;
/// The longest side of the pictures kept for filling the screen.
const LARGE: u32 = 1620;
/// More than this many edited photos waiting for their thumbnail are not worth
/// remembering. They are asked for again when they come into view.
const MOST_WAITING: usize = 300;

pub enum Loaded {
    Preview {
        file: FileId,
        preview: PreviewImage,
        /// The photo and look it shows, if it is one of our own.
        made: Option<(PhotoId, u64)>,
    },
    Photo {
        file: FileId,
        photo: Box<Photo>,
        /// Loaded from its smart preview, as the file is not there.
        smart: bool,
        millis: f32,
    },
    Failed {
        file: FileId,
        reason: String,
    },
    Thumbnail(Thumbnail),
    /// This photo has to be drawn with its edit first.
    NeedsDrawing {
        photo: PhotoId,
        look: u64,
        side: u32,
    },
    SmartPreviews {
        made: usize,
        left: usize,
    },
    /// So many thumbnails are still to be made ahead of time.
    Ahead(usize),
}

pub struct Thumbnail {
    pub key: i64,
    pub side: u32,
    /// The settings it shows, or nothing if it only stands in for now.
    pub look: Option<u64>,
    pub rgba: Vec<u8>,
    pub aspect: f32,
    pub histogram: Box<Histogram>,
}

/// A RAW file to load.
#[derive(Clone, Debug)]
pub struct RawJob {
    pub file: FileId,
    pub path: PathBuf,
    pub content: ContentId,
    /// Which photo is to be shown, and its look.
    pub shown: (PhotoId, u64),
    pub settings: Settings,
}

/// A thumbnail to find.
#[derive(Clone, Debug)]
pub struct ThumbJob {
    pub key: i64,
    pub side: u32,
    pub path: PathBuf,
    /// Not known for photos that are not in the library.
    pub photo: Option<(PhotoId, u64)>,
}

/// A thumbnail to draw with the photo's edit.
pub struct DrawJob {
    pub photo: PhotoId,
    pub look: u64,
    pub side: u32,
    pub path: PathBuf,
    pub content: ContentId,
    pub settings: Settings,
    /// Saves loading it if it is open already.
    pub open: Option<Photo>,
}

/// Everything the background threads still have to do.
#[derive(Default)]
struct Work {
    photos: Vec<RawJob>,
    /// The file being loaded right now.
    busy: Option<FileId>,
    /// Files worth finishing. Others are dropped half way.
    wanted: Vec<FileId>,
    thumbnails: Vec<ThumbJob>,
    /// Photos that nobody has looked at yet, to have a thumbnail ready when
    /// somebody does.
    ahead: VecDeque<(PhotoId, PathBuf)>,
    /// The last one is done first.
    drawings: Vec<DrawJob>,
    drawing: Option<(PhotoId, u64)>,
    smart: Vec<(PathBuf, ContentId)>,
    smart_made: usize,
}

#[derive(Default)]
struct Shared {
    work: Mutex<Work>,
    changed: Condvar,
}

impl Shared {
    fn work(&self) -> MutexGuard<'_, Work> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next<T>(&self, take: impl Fn(&mut Work) -> Option<T>) -> T {
        let mut work = self.work();
        loop {
            if let Some(job) = take(&mut work) {
                return job;
            }
            work = self.changed.wait(work).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// What photos are found and drawn with.
#[derive(Clone)]
pub struct Known {
    pub develop: Arc<Develop>,
    pub cache: Arc<PreviewCache>,
    pub smart: SmartPreviews,
    pub assistant: Arc<Assistant>,
}

/// What the threads have in common.
#[derive(Clone)]
struct Tools {
    shared: Arc<Shared>,
    develop: Arc<Develop>,
    cache: Arc<PreviewCache>,
    smart: SmartPreviews,
    assistant: Arc<Assistant>,
    report: Arc<dyn Fn(Loaded) + Send + Sync>,
}

pub struct Loader {
    shared: Arc<Shared>,
}

impl Loader {
    pub fn new(gpu: &Gpu, known: Known, report: impl Fn(Loaded) + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        let Known { develop, cache, smart, assistant } = known;
        let report = Arc::new(report);
        let tools = Tools { shared: shared.clone(), develop, cache, smart, assistant, report };
        let start = |name: &str, work: Box<dyn FnOnce(Tools) + Send>| {
            let tools = tools.clone();
            let thread = std::thread::Builder::new().name(name.into());
            thread.spawn(move || work(tools)).expect("a thread could not be started");
        };
        start("photos", Box::new(|tools| tools.load_photos()));
        // Two threads keep up with scrolling without starving the decoder.
        for _ in 0..2 {
            start("thumbnails", Box::new(|tools| tools.find_thumbnails()));
        }
        let gpu = gpu.clone();
        start("drawings", Box::new(move |tools| tools.draw(&gpu)));
        Self { shared }
    }

    /// Replaces the list of files to load, most urgent first. `wanted` also
    /// covers files that are already loading.
    pub fn photos(&self, wanted: Vec<FileId>, mut jobs: Vec<RawJob>) {
        let mut work = self.shared.work();
        jobs.retain(|job| work.busy != Some(job.file));
        work.photos = jobs;
        work.wanted = wanted;
        self.shared.changed.notify_all();
    }

    /// Replaces the thumbnail queue: only what is on screen now matters.
    pub fn thumbnails(&self, mut wanted: Vec<ThumbJob>) {
        wanted.reverse();
        self.shared.work().thumbnails = wanted;
        self.shared.changed.notify_all();
    }

    /// Whether drawing this would be doing it twice.
    pub fn is_drawing(&self, photo: PhotoId, look: u64) -> bool {
        let work = self.shared.work();
        work.drawing == Some((photo, look))
            || work.drawings.iter().any(|j| (j.photo, j.look) == (photo, look))
    }

    pub fn draw(&self, job: DrawJob) {
        let mut work = self.shared.work();
        // An older look of the same photo is no longer needed.
        work.drawings.retain(|j| j.photo != job.photo);
        work.drawings.push(job);
        if work.drawings.len() > MOST_WAITING {
            work.drawings.remove(0);
        }
        self.shared.changed.notify_all();
    }

    /// Makes thumbnails while there is nothing more urgent to do.
    pub fn prepare(&self, photos: impl IntoIterator<Item = (PhotoId, PathBuf)>) {
        self.shared.work().ahead.extend(photos);
        self.shared.changed.notify_all();
    }

    /// Drops everything that nobody is waiting for.
    pub fn stop(&self) {
        let mut work = self.shared.work();
        work.ahead.clear();
        work.smart.clear();
    }

    pub fn make_smart(&self, photos: Vec<(PathBuf, ContentId)>) {
        self.shared.work().smart.extend(photos);
        self.shared.changed.notify_all();
    }
}

impl Tools {
    fn load_photos(self) {
        loop {
            let job = self.shared.next(|w| {
                let job = (!w.photos.is_empty()).then(|| w.photos.remove(0))?;
                w.busy = Some(job.file);
                Some(job)
            });
            // Marking the photo as no longer busy has to come first: it may be
            // asked for again at any moment after that.
            let wanted = || {
                let mut work = self.shared.work();
                let wanted = work.wanted.contains(&job.file);
                if !wanted {
                    work.busy = None;
                }
                wanted
            };
            let result = guard(|| self.load(&job, &wanted));
            let mut work = self.shared.work();
            work.busy = None;
            let resting = work.photos.is_empty();
            drop(work);
            match result {
                Ok(Some(loaded)) => (self.report)(loaded),
                Ok(None) => {}
                Err(e) => {
                    (self.report)(Loaded::Failed { file: job.file, reason: format!("{e:#}") });
                }
            }
            if resting {
                release_freed_memory();
            }
        }
    }

    fn load(&self, job: &RawJob, wanted: &impl Fn() -> bool) -> Result<Option<Loaded>> {
        let start = Instant::now();
        let trace = |step: &str| {
            if crate::tracing() {
                let millis = start.elapsed().as_secs_f32() * 1000.0;
                eprintln!("file {}: {step} at {millis:.0} ms", job.file.0);
            }
        };
        let file = job.file;
        let (photo, look) = job.shown;
        // An edited photo looks right at once if it was drawn before.
        let ours = (look != 0).then(|| self.cache.large(photo, look)).flatten();
        let ours = ours.and_then(|jpeg| unpack(&jpeg).ok());
        if let Some(preview) = &ours {
            let preview = self.develop.load_preview(preview, 0);
            (self.report)(Loaded::Preview { file, preview, made: Some(job.shown) });
        }
        let opened = PhotoFile::open(&job.path);
        trace("opened");
        let raw = match opened {
            Ok(opened) => {
                // A finished picture is as quick to open as its preview.
                if ours.is_none()
                    && !opened.is_finished()
                    && let Ok(Some(preview)) = opened.preview()
                {
                    let preview = self.develop.load_preview(&preview, opened.quarter_turns());
                    (self.report)(Loaded::Preview { file, preview, made: None });
                }
                trace("preview sent");
                if !wanted() {
                    return Ok(None);
                }
                opened.decode().map(|raw| (raw, false))
            }
            Err(e) => match self.smart.has(job.content) && !job.path.exists() {
                true => self.smart.load(job.content).map(|raw| (raw, true)),
                false if job.path.exists() => Err(e),
                false => Err(anyhow::anyhow!("the file is not there")),
            },
        };
        let (raw, smart) = raw?;
        trace("decoded");
        if !wanted() {
            return Ok(None);
        }
        let mut photo = self.develop.load_patiently(&raw);
        trace("sent to GPU");
        if !needed(&job.settings).is_empty() {
            let (assistant, content) = (&self.assistant, &job.content.0);
            photo = assistant.add_saved(&self.develop, content, &raw, photo, &job.settings);
            trace("masks and noise seen to");
        }
        let photo = Box::new(photo);
        let millis = start.elapsed().as_secs_f32() * 1000.0;
        Ok(Some(Loaded::Photo { file, photo, smart, millis }))
    }

    fn find_thumbnails(self) {
        enum Job {
            Find(ThumbJob),
            Prepare(PhotoId, PathBuf, usize),
        }
        loop {
            let job = self.shared.next(|w| {
                if let Some(job) = w.thumbnails.pop() {
                    return Some(Job::Find(job));
                }
                let (id, path) = w.ahead.pop_front()?;
                Some(Job::Prepare(id, path, w.ahead.len()))
            });
            // A photo without a thumbnail stays grey. Opening it says why.
            match job {
                Job::Find(job) => _ = guard(|| self.thumbnail(&job)),
                Job::Prepare(id, path, left) => {
                    if self.cache.small(id).is_none()
                        && let Ok((picture, aspect)) = guard(|| camera_preview(&path))
                    {
                        self.keep_small(id, 0, aspect, &picture);
                    }
                    if left.is_multiple_of(20) {
                        (self.report)(Loaded::Ahead(left));
                    }
                }
            }
            let work = self.shared.work();
            let resting = work.thumbnails.is_empty() && work.ahead.is_empty();
            drop(work);
            if resting {
                release_freed_memory();
            }
        }
    }

    fn thumbnail(&self, job: &ThumbJob) -> Result<()> {
        let send = |picture: &Preview, aspect: f32, look: Option<u64>| {
            let rgba = shrink(picture, job.side as usize);
            self.send(job.key, job.side, look, rgba, aspect);
        };
        let Some((id, look)) = job.photo else {
            let (picture, aspect) = camera_preview(&job.path)?;
            send(&picture, aspect, Some(0));
            return Ok(());
        };
        let known = self.cache.small(id);
        let fits = known.as_ref().is_some_and(|s| s.look == look);
        let mut stands_in = false;
        if let Some(small) = &known
            && let Ok(picture) = unpack(&small.jpeg)
        {
            let done = fits && job.side <= SMALL;
            send(&picture, small.aspect, done.then_some(look));
            if done {
                return Ok(());
            }
            stands_in = true;
        }
        if look != 0 {
            if let Some(picture) = self.cache.large(id, look).and_then(|j| unpack(&j).ok()) {
                let aspect = picture.width as f32 / picture.height as f32;
                send(&picture, aspect, Some(look));
                if !fits {
                    self.keep_small(id, look, aspect, &picture);
                }
                return Ok(());
            }
            (self.report)(Loaded::NeedsDrawing { photo: id, look, side: job.side });
            if stands_in {
                return Ok(());
            }
        }
        // The camera's own picture is quick to get.
        let (picture, aspect) = match camera_preview(&job.path) {
            Ok(found) => found,
            Err(_) if job.path.exists() => {
                (self.report)(Loaded::NeedsDrawing { photo: id, look, side: job.side });
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        send(&picture, aspect, (look == 0).then_some(0));
        if look == 0 && !fits {
            self.keep_small(id, 0, aspect, &picture);
        }
        Ok(())
    }

    fn keep_small(&self, id: PhotoId, look: u64, aspect: f32, picture: &Preview) {
        let rgba = shrink(picture, SMALL as usize);
        let rgb: Vec<u8> =
            rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        if let Ok(jpeg) = pack(&rgb, (SMALL, SMALL), 82) {
            self.cache.keep(id, &Small { look, aspect, jpeg }, false);
        }
    }

    fn send(&self, key: i64, side: u32, look: Option<u64>, rgba: Vec<u8>, aspect: f32) {
        let histogram = Box::new(count(&rgba));
        (self.report)(Loaded::Thumbnail(Thumbnail { key, side, look, rgba, aspect, histogram }));
    }

    fn draw(self, gpu: &Gpu) {
        enum Job {
            Draw(Box<DrawJob>),
            Smart(PathBuf, ContentId),
        }
        let mut renderer = None;
        loop {
            let job = self.shared.next(|w| {
                if let Some(job) = w.drawings.pop() {
                    w.drawing = Some((job.photo, job.look));
                    return Some(Job::Draw(Box::new(job)));
                }
                let (path, content) = w.smart.pop()?;
                Some(Job::Smart(path, content))
            });
            match job {
                Job::Draw(job) => {
                    let renderer = renderer
                        .get_or_insert_with(|| StillRenderer::new(gpu, self.develop.clone()));
                    let result = guard(|| self.draw_one(renderer, *job));
                    if let (Err(e), true) = (result, crate::tracing()) {
                        eprintln!("no thumbnail: {e:#}");
                    }
                    self.shared.work().drawing = None;
                }
                Job::Smart(path, content) => {
                    let make = || {
                        let raw = PhotoFile::open(&path)?.decode()?;
                        self.smart.make(content, &raw)
                    };
                    let made = self.smart.has(content) || guard(make).is_ok();
                    let mut work = self.shared.work();
                    work.smart_made += usize::from(made);
                    let (made, left) = (work.smart_made, work.smart.len());
                    if left == 0 {
                        work.smart_made = 0;
                    }
                    drop(work);
                    (self.report)(Loaded::SmartPreviews { made, left });
                }
            }
            if self.shared.work().drawings.is_empty() {
                release_freed_memory();
            }
        }
    }

    fn draw_one(&self, renderer: &StillRenderer, job: DrawJob) -> Result<()> {
        let mut photo = match job.open {
            Some(photo) => photo,
            None => {
                let (raw, _) = open_either(&job.path, job.content, &self.smart)?;
                self.develop.load_patiently(&raw)
            }
        };
        // Noise can hardly be seen at this size, so it is not worth the wait.
        let finds = job.settings.finds();
        let (develop, content) = (&self.develop, &job.content.0);
        let (assistant, go_on) = (&self.assistant, &|_: f32| Ok(()));
        let removals = photo.removals(&job.settings);
        let found = assistant
            .add_maps(develop, content, &mut photo, &finds, go_on)
            .and_then(|()| {
                assistant.add_fills(develop, content, &mut photo, &removals, true, go_on)
            })
            .is_ok();
        let still = renderer.small(&photo, &job.settings, LARGE, DisplaySpace::Srgb)?;
        drop(photo);
        let (width, height) = (still.width, still.height);
        let aspect = width as f32 / height as f32;
        let jpeg = pack(&still.rgb, (width, height), 88)?;
        let rgba = still.rgb.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]);
        let picture = Preview { width, height, rgba: rgba.collect() };
        let rgba = shrink(&picture, job.side as usize);
        self.send(job.photo.0, job.side, Some(job.look), rgba, aspect);
        // Without a model that it needs, it does not look right yet.
        if found {
            self.keep_small(job.photo, job.look, aspect, &picture);
            self.cache.keep(job.photo, &Small { look: job.look, aspect, jpeg }, true);
        }
        Ok(())
    }
}

fn pack(rgb: &[u8], (width, height): (u32, u32), quality: u8) -> Result<Vec<u8>> {
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, quality).encode(
        rgb,
        width,
        height,
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(jpeg)
}

fn unpack(jpeg: &[u8]) -> Result<Preview> {
    let picture = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg)?;
    let rgba = picture.into_rgba8();
    Ok(Preview { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() })
}

/// The picture inside a RAW file, turned upright, and its width over height.
fn camera_preview(path: &Path) -> Result<(Preview, f32)> {
    let file = PhotoFile::open(path)?;
    let preview = file.preview()?.context("there is no picture inside")?;
    let preview = turned(preview, file.quarter_turns());
    let aspect = preview.width as f32 / preview.height as f32;
    Ok((preview, aspect))
}

/// Turns a picture clockwise by quarter turns.
fn turned(picture: Preview, turns: u32) -> Preview {
    let (w, h) = (picture.width as usize, picture.height as usize);
    if turns.is_multiple_of(4) {
        return picture;
    }
    let (width, height) = if turns % 2 == 1 { (h, w) } else { (w, h) };
    let mut rgba = Vec::with_capacity(picture.rgba.len());
    for y in 0..height {
        for x in 0..width {
            let (from_x, from_y) = match turns % 4 {
                1 => (y, h - 1 - x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (w - 1 - y, x),
            };
            let at = (from_y * w + from_x) * 4;
            rgba.extend_from_slice(&picture.rgba[at..at + 4]);
        }
    }
    Preview { width: width as u32, height: height as u32, rgba }
}

/// Scales a picture to fill a square, which the grid stretches back.
fn shrink(picture: &Preview, size: usize) -> Vec<u8> {
    let (w, h) = (picture.width as usize, picture.height as usize);
    if (w, h) == (size, size) {
        return picture.rgba.clone();
    }
    let mut out = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        let rows = y * h / size..((y + 1) * h / size).max(y * h / size + 1);
        for x in 0..size {
            let columns = x * w / size..((x + 1) * w / size).max(x * w / size + 1);
            let mut sum = [0u32; 3];
            for row in rows.clone() {
                let line =
                    &picture.rgba[(row * w + columns.start) * 4..(row * w + columns.end) * 4];
                for pixel in line.as_chunks::<4>().0 {
                    for c in 0..3 {
                        sum[c] += u32::from(pixel[c]);
                    }
                }
            }
            let count = (rows.len() * columns.len()) as u32;
            out.extend(sum.map(|s| (s / count) as u8));
            out.push(255);
        }
    }
    out
}

fn count(rgba: &[u8]) -> Histogram {
    let mut counts = Histogram { red: [0; 256], green: [0; 256], blue: [0; 256] };
    for pixel in rgba.as_chunks::<4>().0 {
        counts.red[pixel[0] as usize] += 1;
        counts.green[pixel[1] as usize] += 1;
        counts.blue[pixel[2] as usize] += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: u32, height: u32, values: &[u8]) -> Preview {
        Preview { width, height, rgba: values.iter().flat_map(|v| [*v; 4]).collect() }
    }

    #[test]
    fn turning_is_clockwise() {
        let turn = |turns| {
            let turned = turned(picture(3, 2, &[1, 2, 3, 4, 5, 6]), turns);
            let values: Vec<u8> = turned.rgba.into_iter().step_by(4).collect();
            (turned.width, turned.height, values)
        };
        assert_eq!(turn(0), (3, 2, vec![1, 2, 3, 4, 5, 6]));
        assert_eq!(turn(1), (2, 3, vec![4, 1, 5, 2, 6, 3]));
        assert_eq!(turn(2), (3, 2, vec![6, 5, 4, 3, 2, 1]));
        assert_eq!(turn(3), (2, 3, vec![3, 6, 2, 5, 1, 4]));
    }

    #[test]
    fn shrinking_keeps_the_average_colour() {
        let preview =
            Preview { width: 1620, height: 1080, rgba: [10, 20, 30, 255].repeat(1620 * 1080) };
        let out = shrink(&preview, 256);
        assert_eq!(out.len(), 256 * 256 * 4);
        assert!(out.as_chunks::<4>().0.iter().all(|p| *p == [10, 20, 30, 255]));
        assert_eq!(count(&out).green[20], 256 * 256);
    }

    #[test]
    fn a_picture_survives_being_packed() {
        let rgb = [120, 130, 140].repeat(64 * 32);
        let back = unpack(&pack(&rgb, (64, 32), 90).unwrap()).unwrap();
        assert_eq!((back.width, back.height), (64, 32));
        assert!(back.rgba[0].abs_diff(120) < 4 && back.rgba[2].abs_diff(140) < 4);
        assert!(unpack(b"not a picture").is_err());
    }
}
