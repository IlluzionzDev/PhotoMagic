use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Result, anyhow};
use pm_edit::Settings;
use pm_engine::{Develop, Gpu, Photo, StillRenderer, release_freed_memory};
use pm_raw::{PhotoInfo, RawPhoto};

use crate::formats::Pixels;
use crate::write::{copy, draw, encode, store};
use crate::{About, ExportOptions, Made, Sidecar};

/// One file to make of a photo.
#[derive(Clone)]
pub struct Output {
    /// The new file's name, without its extension.
    pub name: String,
    pub options: Arc<ExportOptions>,
}

/// Adds to a photo what its settings ask for and the engine cannot do itself.
pub type Complete = Box<dyn FnOnce(&Develop, &RawPhoto, Photo) -> Result<Photo> + Send>;

pub struct Job {
    /// Comes back with every file that was made of it.
    pub tag: i64,
    pub source: PathBuf,
    /// Reads the photo when its turn comes.
    pub read: Box<dyn FnOnce() -> Result<RawPhoto> + Send>,
    pub complete: Option<Complete>,
    pub settings: Settings,
    pub about: About,
    /// For files that are copied rather than drawn.
    pub sidecar: Option<Sidecar>,
    pub outputs: Vec<Output>,
}

/// What came of one file.
pub struct Outcome {
    pub tag: i64,
    pub source: PathBuf,
    pub options: Arc<ExportOptions>,
    pub result: Result<Made>,
    /// Made from a smart preview, so it may be smaller than the original.
    pub reduced: bool,
}

#[derive(Default)]
struct Waiting {
    jobs: VecDeque<Job>,
    paused: bool,
    closed: bool,
    /// Counts how often everything that was waiting has been dropped.
    round: u64,
    /// How many files are wanted of the photo that is read ahead: one that is
    /// not waiting any more, and is not being drawn yet.
    ahead: usize,
}

/// What to do with a photo that was read ahead.
enum Turn {
    Draw,
    /// It was dropped while it waited for its turn.
    Skip,
    /// Nobody wants any more photos.
    End,
}

#[derive(Default)]
struct Shared {
    waiting: Mutex<Waiting>,
    changed: Condvar,
}

impl Shared {
    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next photo to read, once there is one and nobody has asked to wait,
    /// and the round it belongs to.
    fn next(&self) -> Option<(Job, u64)> {
        let mut waiting = self.waiting();
        loop {
            if waiting.closed {
                return None;
            }
            if !waiting.paused
                && let Some(job) = waiting.jobs.pop_front()
            {
                waiting.ahead = job.outputs.len();
                return Some((job, waiting.round));
            }
            waiting = self.changed.wait(waiting).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Whether a photo that was read ahead in `round` is to be drawn now. Waits
    /// for as long as the queue is paused.
    fn turn(&self, round: u64) -> Turn {
        let mut waiting = self.waiting();
        loop {
            if waiting.closed {
                return Turn::End;
            }
            if waiting.round != round {
                return Turn::Skip;
            }
            if !waiting.paused {
                waiting.ahead = 0;
                return Turn::Draw;
            }
            waiting = self.changed.wait(waiting).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Exports photos in the background, three at a time: while one is drawn, the
/// one before it is compressed and the one after it is read. A photo that fails
/// is reported and the rest carry on.
pub struct Exporter {
    shared: Arc<Shared>,
}

/// A photo on its way from its file to being drawn.
struct Opened {
    tag: i64,
    source: PathBuf,
    /// `None` if none of its files is drawn.
    raw: Result<Option<RawPhoto>>,
    complete: Option<Complete>,
    settings: Settings,
    about: About,
    sidecar: Option<Sidecar>,
    outputs: Vec<Output>,
    round: u64,
}

/// How long the graphics card keeps what the next photo could use again, when
/// no photo comes: see [`StillRenderer::recycle`].
const KEPT_FOR: Duration = Duration::from_secs(2);

/// A photo on its way from drawing to its file.
struct Drawn {
    tag: i64,
    source: PathBuf,
    info: Arc<PhotoInfo>,
    about: Arc<About>,
    sidecar: Option<Sidecar>,
    output: Output,
    /// `None` for files that are copied.
    pixels: Result<Option<Pixels>>,
    reduced: bool,
}

/// The threads that exports share.
#[derive(Clone)]
struct Pool(Option<Arc<rayon::ThreadPool>>);

impl Pool {
    /// A mistake in one photo must not end the batch.
    ///
    /// The work must never wait for the other step. A thread that has started one
    /// step may be lent to the other, which would then wait for itself.
    fn run<T: Send>(&self, work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
        let work = || match &self.0 {
            Some(pool) => pool.install(work),
            None => work(),
        };
        catch_unwind(AssertUnwindSafe(work))
            .unwrap_or_else(|_| Err(anyhow!("something went wrong with this photo")))
    }
}

impl Exporter {
    pub fn new(gpu: &Gpu, develop: Arc<Develop>, done: impl Fn(Outcome) + Send + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        // Some of the processor is left for whoever keeps on editing.
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        let threads = (cores * 5 / 8).max(1);
        let pool = |threads: usize| {
            Pool(rayon::ThreadPoolBuilder::new().num_threads(threads).build().ok().map(Arc::new))
        };
        // Drawing mostly waits for the graphics card. It has threads of its own, or
        // it would also wait for a turn among those that read and compress, which
        // are busy all the time.
        let (pool, drawing) = (pool((threads - 1).max(1)), pool(2));
        // Nothing waits between the steps but the one photo that is handed over:
        // each holds a lot of memory.
        let (opened, open) = sync_channel::<Opened>(0);
        let (send, receive) = sync_channel::<Drawn>(1);
        let (gpu, waiting, reading) = (gpu.clone(), shared.clone(), pool.clone());
        let spawn = |name: &str, work: Box<dyn FnOnce() + Send>| {
            std::thread::Builder::new().name(name.into()).spawn(work).expect("a new thread");
        };
        let queue = shared.clone();
        spawn(
            "export-read",
            Box::new(move || {
                while let Some((job, round)) = queue.next() {
                    if opened.send(read(job, round, &reading)).is_err() {
                        break;
                    }
                }
            }),
        );
        spawn(
            "export-draw",
            Box::new(move || {
                let renderer = StillRenderer::new(&gpu, develop);
                loop {
                    let job = match open.recv_timeout(KEPT_FOR) {
                        Ok(job) => job,
                        Err(RecvTimeoutError::Timeout) => {
                            renderer.rest();
                            let Ok(job) = open.recv() else { break };
                            job
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    };
                    match waiting.turn(job.round) {
                        Turn::Draw => {}
                        Turn::Skip => continue,
                        Turn::End => break,
                    }
                    if !draw_all(&renderer, job, &drawing, &send) {
                        break;
                    }
                    release_freed_memory();
                }
            }),
        );
        spawn("export-write", Box::new(move || write_all(&receive, &pool, &done)));
        Self { shared }
    }

    /// Ahead of everything that is waiting.
    pub fn add_first(&self, job: Job) {
        self.shared.waiting().jobs.push_front(job);
        self.shared.changed.notify_all();
    }

    pub fn add(&self, job: Job) {
        self.shared.waiting().jobs.push_back(job);
        self.shared.changed.notify_all();
    }

    /// Drops everything still waiting, and says how many files that were. The
    /// photo in progress is finished.
    pub fn cancel_waiting(&self) -> usize {
        let mut waiting = self.shared.waiting();
        // The photo that was read ahead has not begun either.
        waiting.round += 1;
        let ahead = std::mem::take(&mut waiting.ahead);
        let dropped = ahead + waiting.jobs.drain(..).map(|j| j.outputs.len()).sum::<usize>();
        drop(waiting);
        self.shared.changed.notify_all();
        dropped
    }

    /// Stops after the photo in progress, or carries on.
    pub fn pause(&self, paused: bool) {
        self.shared.waiting().paused = paused;
        self.shared.changed.notify_all();
    }

    pub fn is_paused(&self) -> bool {
        self.shared.waiting().paused
    }
}

impl Drop for Exporter {
    fn drop(&mut self) {
        self.shared.waiting().closed = true;
        self.shared.changed.notify_all();
    }
}

/// Reads a photo, if any of its files is drawn.
fn read(job: Job, round: u64, pool: &Pool) -> Opened {
    let Job { tag, source, read, complete, settings, about, sidecar, outputs } = job;
    let drawn = outputs.iter().any(|o| o.options.format.is_drawn());
    let raw = if drawn { pool.run(|| read().map(Some)) } else { Ok(None) };
    Opened { tag, source, raw, complete, settings, about, sidecar, outputs, round }
}

/// Draws every file that is wanted of a photo. False once nobody is listening.
fn draw_all(renderer: &StillRenderer, job: Opened, pool: &Pool, send: &SyncSender<Drawn>) -> bool {
    let Opened { tag, source, raw, complete, settings, about, sidecar, outputs, .. } = job;
    let about = Arc::new(about);
    let (mut info, mut reduced) = (Arc::new(PhotoInfo::default()), false);
    let photo = raw.and_then(|raw| {
        let Some(raw) = raw else { return Ok(None) };
        pool.run(|| {
            let mut photo = renderer.develop.load_patiently(&raw);
            if let Some(complete) = complete {
                photo = complete(&renderer.develop, &raw, photo)?;
            }
            renderer.add_detail(&mut photo);
            (info, reduced) = (Arc::new(raw.info), raw.reduced > 1.0);
            Ok(Some(photo))
        })
    });
    for output in outputs {
        let is_drawn = output.options.format.is_drawn();
        let pixels = match &photo {
            _ if !is_drawn => Ok(None),
            Ok(photo) => pool.run(|| {
                let photo = photo.as_ref().expect("it was read just now");
                draw(renderer, photo, &settings, &output.options).map(Some)
            }),
            // Each file says why, as each counts as one.
            Err(e) => Err(anyhow!("{e:#}")),
        };
        let drawn = Drawn {
            tag,
            source: source.clone(),
            info: info.clone(),
            about: about.clone(),
            sidecar: sidecar.clone(),
            output,
            pixels,
            reduced: reduced && is_drawn,
        };
        if send.send(drawn).is_err() {
            return false;
        }
    }
    if let Ok(Some(photo)) = photo {
        renderer.recycle(photo);
    }
    true
}

fn write_all(receive: &Receiver<Drawn>, pool: &Pool, done: &dyn Fn(Outcome)) {
    for drawn in receive {
        let Drawn { tag, source, info, about, sidecar, output, pixels, reduced } = drawn;
        let Output { name, options } = output;
        let result = pool.run(|| match pixels? {
            None => copy(&source, &name, sidecar.as_ref(), &options),
            Some(pixels) => {
                let file = encode(pixels, &info, &about, &options)?;
                store(&source, &name, &options, |out| Ok(std::io::Write::write_all(out, &file)?))
            }
        });
        release_freed_memory();
        done(Outcome { tag, source, options, result, reduced });
    }
}
