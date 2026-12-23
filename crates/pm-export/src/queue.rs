use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};

use anyhow::Result;
use pm_edit::Settings;
use pm_engine::{Gpu, StillRenderer, release_freed_memory};

use crate::{ColourSpace, ExportOptions, export};

pub struct Job {
    pub source: PathBuf,
    pub settings: Settings,
    pub options: ExportOptions,
}

pub struct Outcome {
    pub source: PathBuf,
    /// The new file, or why there is none.
    pub result: Result<PathBuf>,
}

/// Exports photos one after another in the background. A photo that fails is
/// reported and the rest carry on.
pub struct Exporter {
    jobs: Sender<(usize, Job)>,
    /// Jobs from before the last cancellation are skipped.
    round: Arc<AtomicUsize>,
}

impl Exporter {
    pub fn new(gpu: &Gpu, done: impl Fn(Outcome) + Send + 'static) -> Self {
        let (jobs, incoming) = channel::<(usize, Job)>();
        let round = Arc::new(AtomicUsize::new(0));
        let (gpu, current) = (gpu.clone(), round.clone());
        std::thread::spawn(move || {
            // Built when first needed, then kept for the next photo.
            let mut renderer: Option<(ColourSpace, StillRenderer)> = None;
            for (round, Job { source, settings, options }) in incoming {
                if round != current.load(Ordering::Relaxed) {
                    continue;
                }
                let (_, ready) =
                    renderer.take_if(|(space, _)| *space == options.space).unwrap_or_else(|| {
                        (options.space, StillRenderer::new(&gpu, options.space.into()))
                    });
                let result = export(&ready, &source, &settings, &options);
                renderer = Some((options.space, ready));
                release_freed_memory();
                done(Outcome { source, result });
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
