use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};

use anyhow::Result;
use pm_edit::Settings;
use pm_engine::{Develop, Gpu, StillRenderer, release_freed_memory};
use pm_raw::RawPhoto;

use crate::{ExportOptions, export_raw};

pub struct Job {
    /// The new file is named after this one.
    pub source: PathBuf,
    /// Reads the photo when its turn comes.
    pub read: Box<dyn FnOnce() -> Result<RawPhoto> + Send>,
    pub settings: Settings,
    pub options: ExportOptions,
}

pub struct Outcome {
    pub source: PathBuf,
    /// The new file, or why there is none.
    pub result: Result<PathBuf>,
    /// Made from a smart preview, so it may be smaller than the original.
    pub reduced: bool,
}

/// Exports photos one after another in the background. A photo that fails is
/// reported and the rest carry on.
pub struct Exporter {
    jobs: Sender<(usize, Job)>,
    /// Jobs from before the last cancellation are skipped.
    round: Arc<AtomicUsize>,
}

impl Exporter {
    pub fn new(gpu: &Gpu, develop: Arc<Develop>, done: impl Fn(Outcome) + Send + 'static) -> Self {
        let (jobs, incoming) = channel::<(usize, Job)>();
        let round = Arc::new(AtomicUsize::new(0));
        let (gpu, current) = (gpu.clone(), round.clone());
        std::thread::spawn(move || {
            let renderer = StillRenderer::new(&gpu, develop);
            for (round, Job { source, read, settings, options }) in incoming {
                if round != current.load(Ordering::Relaxed) {
                    continue;
                }
                let mut reduced = false;
                let result = read().and_then(|raw| {
                    reduced = raw.reduced > 1.0;
                    export_raw(&renderer, raw, &source, &settings, &options)
                });
                release_freed_memory();
                done(Outcome { source, result, reduced });
            }
        });
        Self { jobs, round }
    }

    pub fn add(&self, job: Job) {
        let _ = self.jobs.send((self.round.load(Ordering::Relaxed), job));
    }

    /// Drops everything still waiting. The photo in progress is finished.
    pub fn cancel_waiting(&self) {
        self.round.fetch_add(1, Ordering::Relaxed);
    }
}
