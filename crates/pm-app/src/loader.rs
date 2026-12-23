//! Background loading. Photos are decoded and sent to the GPU off the UI
//! thread, and anything the user has already moved past is skipped.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

use anyhow::Result;
use pm_catalog::{Edit, EditStore, PhotoId};
use pm_engine::{Develop, Photo, PreviewImage, THUMB, release_freed_memory};
use pm_raw::{PhotoInfo, Preview, RawFile};

use crate::model::{SavedEdit, Shot};

pub enum Loaded {
    /// What is known about a photo's edit.
    Edit {
        index: usize,
        saved: Box<SavedEdit>,
    },
    /// The saved edit has a problem the user should know about.
    EditProblem {
        index: usize,
        reason: String,
    },
    Preview {
        index: usize,
        preview: PreviewImage,
        info: Box<PhotoInfo>,
    },
    Photo {
        index: usize,
        photo: Box<Photo>,
        millis: f32,
    },
    Thumbnail {
        index: usize,
        rgba: Vec<u8>,
        aspect: f32,
    },
    Failed {
        index: usize,
        reason: String,
    },
}

type Job = (usize, PathBuf);

/// Everything the background threads still have to do.
#[derive(Default)]
struct Work {
    photos: Vec<Job>,
    /// The photo being loaded right now.
    busy: Option<usize>,
    /// Photos worth finishing. Others are dropped half way.
    wanted: Vec<usize>,
    /// Photos that only need their edit read, because they are being changed
    /// along with others.
    edits: Vec<Job>,
    thumbnails: Vec<Job>,
}

enum Small {
    Edit(Job),
    Thumbnail(Job),
}

#[derive(Default)]
struct Shared {
    work: Mutex<Work>,
    changed: Condvar,
    /// Counts opened folders, so results for an earlier one can be ignored.
    round: AtomicUsize,
}

impl Shared {
    fn work(&self) -> MutexGuard<'_, Work> {
        self.work.lock().expect("queue lock")
    }

    fn round(&self) -> usize {
        self.round.load(Ordering::Acquire)
    }

    /// Waits for a job. The round is read while the queue is locked, so the two
    /// always belong together.
    fn next<T>(&self, take: impl Fn(&mut Work) -> Option<T>) -> (usize, T) {
        let mut work = self.work();
        loop {
            if let Some(job) = take(&mut work) {
                return (self.round(), job);
            }
            work = self.changed.wait(work).expect("queue lock");
        }
    }
}

pub struct Loader {
    shared: Arc<Shared>,
    store: EditStore,
    report: Arc<dyn Fn(usize, Loaded) + Send + Sync>,
}

impl Loader {
    /// `report` receives each result with the round it belongs to.
    pub fn new(
        develop: Arc<Develop>,
        store: EditStore,
        report: impl Fn(usize, Loaded) + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        let report: Arc<dyn Fn(usize, Loaded) + Send + Sync> = Arc::new(report);

        let (work, done, edits) = (shared.clone(), report.clone(), store.clone());
        std::thread::spawn(move || {
            loop {
                let (round, (index, path)) = work.next(|w| {
                    let job = (!w.photos.is_empty()).then(|| w.photos.remove(0))?;
                    w.busy = Some(job.0);
                    Some(job)
                });
                // Marking the photo as no longer busy has to come first: it may be
                // asked for again at any moment after that.
                let wanted = || {
                    let mut queue = work.work();
                    let wanted = work.round() == round && queue.wanted.contains(&index);
                    if !wanted {
                        queue.busy = None;
                    }
                    wanted
                };
                let report = |loaded| {
                    if matches!(loaded, Loaded::Photo { .. } | Loaded::Failed { .. }) {
                        work.work().busy = None;
                    }
                    done(round, loaded);
                };
                if let Err(e) = load(&develop, &edits, index, &path, &wanted, &report) {
                    report(Loaded::Failed { index, reason: format!("{e:#}") });
                }
                let mut queue = work.work();
                queue.busy = None;
                let resting = queue.photos.is_empty();
                drop(queue);
                if resting {
                    release_freed_memory();
                }
            }
        });

        // Two threads keep up with scrolling without starving the decoder.
        for _ in 0..2 {
            let (work, done, edits) = (shared.clone(), report.clone(), store.clone());
            std::thread::spawn(move || {
                loop {
                    let (round, job) = work.next(|w| {
                        let edit = w.edits.pop().map(Small::Edit);
                        edit.or_else(|| w.thumbnails.pop().map(Small::Thumbnail))
                    });
                    match job {
                        Small::Edit((index, path)) => done(
                            round,
                            match read_edit(&edits, &path) {
                                Ok(saved) => Loaded::Edit { index, saved: Box::new(saved) },
                                Err(e) => Loaded::EditProblem { index, reason: format!("{e:#}") },
                            },
                        ),
                        Small::Thumbnail((index, path)) => {
                            if let Ok((rgba, aspect)) = thumbnail(&path) {
                                done(round, Loaded::Thumbnail { index, rgba, aspect });
                            }
                        }
                    }
                    let resting = work.work().thumbnails.is_empty();
                    if resting {
                        release_freed_memory();
                    }
                }
            });
        }
        Self { shared, store, report }
    }

    pub fn round(&self) -> usize {
        self.shared.round()
    }

    /// Forgets the last folder, and looks for saved edits in the new one.
    pub fn open(&self, files: Vec<PathBuf>) {
        let round = {
            let mut work = self.shared.work();
            *work = Work::default();
            self.shared.round.fetch_add(1, Ordering::AcqRel) + 1
        };
        let (shared, store, report) =
            (self.shared.clone(), self.store.clone(), self.report.clone());
        std::thread::spawn(move || {
            find_edits(&files, &store, || shared.round() == round, |found| report(round, found));
        });
    }

    /// Replaces the list of photos to load, most urgent first. `wanted` also
    /// covers photos that are already loading.
    pub fn photos(&self, wanted: &[usize], mut jobs: Vec<Job>) {
        let mut work = self.shared.work();
        jobs.retain(|(index, _)| work.busy != Some(*index));
        work.photos = jobs;
        work.wanted = wanted.to_vec();
        self.shared.changed.notify_all();
    }

    /// Reads the edits of photos that are about to be changed.
    pub fn edits(&self, jobs: Vec<Job>) {
        self.shared.work().edits.extend(jobs);
        self.shared.changed.notify_all();
    }

    /// Replaces the thumbnail queue: only what is on screen now matters.
    pub fn thumbnails(&self, mut wanted: Vec<Job>) {
        wanted.reverse();
        self.shared.work().thumbnails = wanted;
        self.shared.changed.notify_all();
    }
}

/// Reports every photo with a saved edit, so the library can mark them.
fn find_edits(
    files: &[PathBuf],
    store: &EditStore,
    carry_on: impl Fn() -> bool,
    report: impl Fn(Loaded),
) {
    let known = store.known();
    if known.is_empty() {
        return;
    }
    for (index, path) in files.iter().enumerate() {
        if !carry_on() {
            return;
        }
        let Some(id) = PhotoId::of(path).ok().filter(|id| known.contains(id)) else { continue };
        let info = || RawFile::open(path).and_then(|f| f.info()).unwrap_or_default();
        match store.load(&id) {
            Ok(Some(edit)) => {
                let saved = Box::new(with_history(store, id, Some(edit), &info()));
                report(Loaded::Edit { index, saved });
            }
            Ok(None) => {}
            Err(e) => report(Loaded::EditProblem { index, reason: format!("{e:#}") }),
        }
    }
}

fn read_edit(store: &EditStore, path: &Path) -> Result<SavedEdit> {
    let id = PhotoId::of(path)?;
    let edit = store.load(&id)?;
    Ok(with_history(store, id, edit, &RawFile::open(path)?.info()?))
}

fn with_history(store: &EditStore, id: PhotoId, edit: Option<Edit>, info: &PhotoInfo) -> SavedEdit {
    let history = edit.as_ref().and_then(|e| store.load_history(&id, &e.settings));
    SavedEdit { id, edit, history, shot: Shot { camera: info.camera.clone(), iso: info.iso } }
}

fn load(
    develop: &Develop,
    store: &EditStore,
    index: usize,
    path: &Path,
    wanted: &impl Fn() -> bool,
    report: &impl Fn(Loaded),
) -> Result<()> {
    let start = Instant::now();
    let trace = |step: &str| {
        if crate::tracing() {
            eprintln!("photo {index}: {step} at {:.0} ms", start.elapsed().as_secs_f32() * 1000.0);
        }
    };
    // The edit goes first, so the preview is already cropped when it appears.
    let id = PhotoId::of(path)?;
    let saved = store.load(&id).or_else(|e| {
        report(Loaded::EditProblem { index, reason: format!("{e:#}") });
        // A damaged edit has now been set aside, so this starts afresh. One from
        // a newer version fails again, and the photo stays locked.
        store.load(&id)
    });
    let file = RawFile::open(path)?;
    let info = Box::new(file.info().unwrap_or_default());
    if let Ok(edit) = saved {
        let saved = Box::new(with_history(store, id, edit, &info));
        report(Loaded::Edit { index, saved });
    }
    trace("opened");
    if let Ok(Some(preview)) = file.preview() {
        let preview = develop.load_preview(&preview, file.quarter_turns());
        report(Loaded::Preview { index, preview, info });
    }
    trace("preview sent");
    if !wanted() {
        return Ok(());
    }
    let raw = file.decode()?;
    trace("decoded");
    if !wanted() {
        return Ok(());
    }
    let photo = Box::new(develop.load(&raw));
    trace("sent to GPU");
    let millis = start.elapsed().as_secs_f32() * 1000.0;
    report(Loaded::Photo { index, photo, millis });
    Ok(())
}

/// An upright thumbnail, and the photo's true width over height.
fn thumbnail(path: &Path) -> Result<(Vec<u8>, f32)> {
    let file = RawFile::open(path)?;
    let Some(preview) = file.preview()? else { anyhow::bail!("no preview") };
    let turns = file.quarter_turns();
    let aspect = preview.width as f32 / preview.height as f32;
    let aspect = if turns % 2 == 1 { 1.0 / aspect } else { aspect };
    Ok((turned(&shrink(&preview), THUMB as usize, turns), aspect))
}

/// Turns a square image clockwise by quarter turns.
fn turned(rgba: &[u8], size: usize, turns: u32) -> Vec<u8> {
    let last = size - 1;
    (0..size * size)
        .flat_map(|i| {
            let (x, y) = (i % size, i / size);
            let (x, y) = match turns {
                1 => (y, last - x),
                2 => (last - x, last - y),
                3 => (last - y, x),
                _ => (x, y),
            };
            let at = (y * size + x) * 4;
            [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
        })
        .collect()
}

/// Scales a preview to fill a square atlas layer. The grid stretches it back.
fn shrink(preview: &Preview) -> Vec<u8> {
    let (w, h, size) = (preview.width as usize, preview.height as usize, THUMB as usize);
    let mut out = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        let rows = y * h / size..((y + 1) * h / size).max(y * h / size + 1);
        for x in 0..size {
            let columns = x * w / size..((x + 1) * w / size).max(x * w / size + 1);
            let mut sum = [0u32; 3];
            for row in rows.clone() {
                for column in columns.clone() {
                    let at = (row * w + column) * 4;
                    for c in 0..3 {
                        sum[c] += u32::from(preview.rgba[at + c]);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_is_clockwise() {
        // Top left, top right, bottom left, bottom right.
        let image: Vec<u8> = [1, 2, 3, 4].iter().flat_map(|v| [*v; 4]).collect();
        let corners = |turns| turned(&image, 2, turns).into_iter().step_by(4).collect::<Vec<_>>();
        assert_eq!(corners(0), [1, 2, 3, 4]);
        assert_eq!(corners(1), [3, 1, 4, 2]);
        assert_eq!(corners(2), [4, 3, 2, 1]);
        assert_eq!(corners(3), [2, 4, 1, 3]);
    }

    #[test]
    fn saved_edits_are_found_and_damaged_ones_are_reported() {
        let root = std::env::temp_dir().join(format!("pm-loader-{}", std::process::id()));
        let store = EditStore::open(root.join("edits")).unwrap();
        let photos: Vec<PathBuf> = (0..3).map(|i| root.join(format!("{i}.cr3"))).collect();
        for (i, photo) in photos.iter().enumerate() {
            std::fs::write(photo, [i as u8; 50]).unwrap();
        }
        let settings = pm_edit::Settings { contrast: 20.0, ..Default::default() };
        let edit = Edit { settings, snapshots: Vec::new() };
        store.save(&PhotoId::of(&photos[2]).unwrap(), &photos[2], &edit).unwrap();
        let good = std::fs::read_dir(root.join("edits")).unwrap().next().unwrap().unwrap().path();
        store.save(&PhotoId::of(&photos[1]).unwrap(), &photos[1], &edit).unwrap();
        for file in std::fs::read_dir(root.join("edits")).unwrap().flatten() {
            if file.path() != good {
                std::fs::write(file.path(), "{ half").unwrap();
            }
        }
        let found = std::cell::RefCell::new(Vec::new());
        find_edits(
            &photos,
            &store,
            || true,
            |loaded| {
                found.borrow_mut().push(match loaded {
                    Loaded::Edit { index, saved } => (index, saved.edit.as_ref() == Some(&edit)),
                    Loaded::EditProblem { index, .. } => (index, false),
                    _ => panic!("unexpected result"),
                });
            },
        );
        assert_eq!(found.into_inner(), [(1, false), (2, true)]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shrinking_keeps_the_average_colour() {
        let preview =
            Preview { width: 1620, height: 1080, rgba: [10, 20, 30, 255].repeat(1620 * 1080) };
        let out = shrink(&preview);
        assert_eq!(out.len(), (THUMB * THUMB * 4) as usize);
        assert!(out.as_chunks::<4>().0.iter().all(|p| *p == [10, 20, 30, 255]));
    }
}
