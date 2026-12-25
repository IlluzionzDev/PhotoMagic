//! Writes ratings, keywords, edits and so on into XMP files next to the photos,
//! where other apps can read them.

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;

use anyhow::Result;
use pm_catalog::{Notes, write_whole, xmp};

pub struct Batch {
    /// Each photo, with what to write about it.
    pub photos: Vec<(PathBuf, Notes)>,
    /// Asked for by the user, who wants to hear how it went.
    pub tell: bool,
}

/// How a batch went.
pub struct Written {
    pub count: usize,
    /// The first thing that went wrong, and how many did.
    pub problem: Option<(String, usize)>,
    pub tell: bool,
}

/// Dropping it waits until everything has been written.
pub struct Sidecars {
    send: Option<Sender<Batch>>,
    thread: Option<JoinHandle<()>>,
}

impl Sidecars {
    pub fn new(report: impl Fn(Written) + Send + 'static) -> Self {
        let (send, batches) = channel::<Batch>();
        let thread = std::thread::spawn(move || {
            for Batch { photos, tell } in batches {
                let mut written = Written { count: 0, problem: None, tell };
                for (photo, notes) in photos {
                    match crate::crash::guard(|| write(&photo, &notes)) {
                        Ok(()) => written.count += 1,
                        Err(e) => {
                            let name = crate::folders::name(&photo);
                            let first = || (format!("{name}: {e:#}"), 0);
                            written.problem.get_or_insert_with(first).1 += 1;
                        }
                    }
                }
                report(written);
            }
        });
        Self { send: Some(send), thread: Some(thread) }
    }

    pub fn write(&self, batch: Batch) {
        if let Some(send) = &self.send {
            let _ = send.send(batch);
        }
    }
}

impl Drop for Sidecars {
    fn drop(&mut self) {
        self.send = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn write(photo: &std::path::Path, notes: &Notes) -> Result<()> {
    anyhow::ensure!(photo.exists(), "the photo is not there");
    let sidecar = xmp::sidecar_of(photo);
    let existing = match std::fs::read_to_string(&sidecar) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        // Something is there that cannot be read, so it must not be replaced.
        Err(e) => return Err(e.into()),
    };
    let text = notes.write_into(existing.as_deref())?;
    if existing.as_deref() != Some(&text) {
        write_whole(&sidecar, text.as_bytes())?;
    }
    Ok(())
}
