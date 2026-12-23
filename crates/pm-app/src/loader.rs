//! Background loading. Photos are decoded and sent to the GPU off the UI
//! thread, and requests the user has already moved past are skipped.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::Result;
use pm_engine::{Develop, Photo, PreviewImage, THUMB};
use pm_raw::{PhotoInfo, Preview, RawFile};

pub enum Loaded {
    Preview { index: usize, preview: PreviewImage, info: PhotoInfo },
    Photo { index: usize, photo: Box<Photo>, millis: f32 },
    Thumbnail { index: usize, rgba: Vec<u8>, aspect: f32 },
    Failed { index: usize, reason: String },
}

pub struct Loader {
    photos: Sender<(usize, PathBuf)>,
    thumbnails: Arc<Mutex<Vec<(usize, PathBuf)>>>,
    wake: Vec<Sender<()>>,
    current: Arc<AtomicUsize>,
}

/// How far either side of the current photo is worth decoding ahead.
pub const REACH: usize = 1;

impl Loader {
    pub fn new(develop: Arc<Develop>, done: impl Fn(Loaded) + Send + Clone + 'static) -> Self {
        let current = Arc::new(AtomicUsize::new(0));
        let (photos, requests) = channel::<(usize, PathBuf)>();
        let (report, watched) = (done.clone(), current.clone());
        std::thread::spawn(move || {
            for (index, path) in requests {
                if index.abs_diff(watched.load(Ordering::Relaxed)) > REACH {
                    continue;
                }
                if let Err(e) = load(&develop, index, &path, &report) {
                    report(Loaded::Failed { index, reason: format!("{e:#}") });
                }
            }
        });

        // Two threads keep up with scrolling without starving the decoder.
        let thumbnails = Arc::new(Mutex::new(Vec::<(usize, PathBuf)>::new()));
        let wake = (0..2)
            .map(|_| {
                let (wake, woken) = channel::<()>();
                let (queue, done) = (thumbnails.clone(), done.clone());
                std::thread::spawn(move || {
                    while woken.recv().is_ok() {
                        loop {
                            let next = queue.lock().expect("queue lock").pop();
                            let Some((index, path)) = next else { break };
                            if let Ok((rgba, aspect)) = thumbnail(&path) {
                                done(Loaded::Thumbnail { index, rgba, aspect });
                            }
                        }
                    }
                });
                wake
            })
            .collect();
        Self { photos, thumbnails, wake, current }
    }

    pub fn focus(&self, index: usize) {
        self.current.store(index, Ordering::Relaxed);
    }

    pub fn photo(&self, index: usize, path: &Path) {
        let _ = self.photos.send((index, path.to_owned()));
    }

    /// Replaces the thumbnail queue: only what is on screen now matters.
    pub fn thumbnails(&self, mut wanted: Vec<(usize, PathBuf)>) {
        wanted.reverse();
        *self.thumbnails.lock().expect("queue lock") = wanted;
        for wake in &self.wake {
            let _ = wake.send(());
        }
    }
}

fn load(develop: &Develop, index: usize, path: &Path, report: &impl Fn(Loaded)) -> Result<()> {
    let start = Instant::now();
    let trace = |step: &str| {
        if std::env::var_os("PM_TRACE").is_some() {
            eprintln!("photo {index}: {step} at {:.0} ms", start.elapsed().as_secs_f32() * 1000.0);
        }
    };
    let file = RawFile::open(path)?;
    let info = file.info().unwrap_or_default();
    trace("opened");
    if let Ok(Some(preview)) = file.preview() {
        let preview = develop.load_preview(&preview, file.quarter_turns());
        report(Loaded::Preview { index, preview, info });
    }
    trace("preview sent");
    let raw = file.decode()?;
    trace("decoded");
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
    fn shrinking_keeps_the_average_colour() {
        let preview =
            Preview { width: 1620, height: 1080, rgba: [10, 20, 30, 255].repeat(1620 * 1080) };
        let out = shrink(&preview);
        assert_eq!(out.len(), (THUMB * THUMB * 4) as usize);
        assert!(out.as_chunks::<4>().0.iter().all(|p| *p == [10, 20, 30, 255]));
    }
}
