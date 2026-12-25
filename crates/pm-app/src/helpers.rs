//! Trained models at work in the background, for the photos on screen: one thread
//! finds what masks are about and fills the place of removed things, and one takes
//! out noise, as that takes much longer.
//! Models are downloaded here too.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Result, ensure};
use pm_ai::{Assistant, Skill};
use pm_catalog::{ContentId, SmartPreviews, open_either};
use pm_edit::Find;
use pm_engine::{Clean, Develop, Fill, Map, Photo, Removal};

/// Models take a lot of memory, so they go after this long without work.
const REST: Duration = Duration::from_secs(45);

/// What is missing for a photo to look as its settings say.
#[derive(Clone, Debug, PartialEq)]
pub enum Need {
    Maps(Vec<Find>),
    Fills(Vec<Removal>),
    Clean,
}

impl Need {
    /// The thread that sees to it.
    pub fn side(&self) -> usize {
        usize::from(*self == Self::Clean)
    }
}

pub struct HelpJob {
    pub path: PathBuf,
    pub content: ContentId,
    pub photo: Photo,
    pub need: Need,
}

pub enum Found {
    Maps(Vec<(Find, Arc<Map>)>),
    Fills(Vec<(Removal, Arc<Fill>)>),
    Clean(Clean),
}

pub enum Helped {
    /// How far some work is, by its number, from 0 to 1.
    Share(u64, f32),
    Done(u64, Result<Found>),
    /// How far the photo is that is being exported.
    Export(f32),
    /// How much of a model has arrived.
    Model(Skill, f32),
    /// It is there, or why it is not.
    ModelDone(Skill, Option<String>),
}

type Send = Arc<dyn Fn(Helped) + std::marker::Send + Sync>;

#[derive(Default)]
struct Waiting {
    job: Option<HelpJob>,
    /// The number of the last request. Work for an earlier one stops.
    latest: u64,
}

#[derive(Default)]
struct Slot {
    waiting: Mutex<Waiting>,
    changed: Condvar,
}

impl Slot {
    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next(&self, idle: impl Fn()) -> (u64, HelpJob) {
        let mut waiting = self.waiting();
        let mut rested = false;
        loop {
            if let Some(job) = waiting.job.take() {
                return (waiting.latest, job);
            }
            waiting = if rested {
                self.changed.wait(waiting).unwrap_or_else(PoisonError::into_inner)
            } else {
                let (waiting, late) = self
                    .changed
                    .wait_timeout(waiting, REST)
                    .unwrap_or_else(PoisonError::into_inner);
                rested = late.timed_out() && waiting.job.is_none();
                drop(waiting);
                if rested {
                    idle();
                }
                self.waiting()
            };
        }
    }
}

/// What to get ready for the tool in hand. Something newer takes its place.
#[derive(Default)]
struct Ahead {
    next: Mutex<Option<(Skill, ContentId, Photo)>>,
    changed: Condvar,
}

impl Ahead {
    /// Waits for the next thing to get ready. If nothing comes for as long as
    /// what was got ready last is kept waiting, `idle` is called once.
    fn next(&self, idle: impl Fn()) -> (Skill, ContentId, Photo) {
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        let mut rested = false;
        loop {
            if let Some(job) = next.take() {
                return job;
            }
            next = if rested {
                self.changed.wait(next).unwrap_or_else(PoisonError::into_inner)
            } else {
                let patience = Assistant::PATIENCE + Duration::from_secs(1);
                let (next, late) = self
                    .changed
                    .wait_timeout(next, patience)
                    .unwrap_or_else(PoisonError::into_inner);
                rested = late.timed_out() && next.is_none();
                drop(next);
                if rested {
                    idle();
                }
                self.next.lock().unwrap_or_else(PoisonError::into_inner)
            };
        }
    }
}

pub struct Helpers {
    pub assistant: Arc<Assistant>,
    ahead: Arc<Ahead>,
    slots: [Arc<Slot>; 2],
    downloads: Vec<(Skill, Arc<AtomicBool>)>,
    send: Send,
}

impl Helpers {
    pub fn new(
        assistant: Arc<Assistant>,
        develop: &Arc<Develop>,
        smart: &SmartPreviews,
        send: impl Fn(Helped) + std::marker::Send + Sync + 'static,
    ) -> Self {
        let send: Send = Arc::new(send);
        let slots: [Arc<Slot>; 2] = Default::default();
        for (slot, name) in slots.iter().zip(["finding", "denoising"]) {
            let (slot, assistant) = (slot.clone(), assistant.clone());
            let (develop, smart, send) = (develop.clone(), smart.clone(), send.clone());
            let work = move || {
                loop {
                    let (number, job) = slot.next(|| assistant.rest());
                    let is_wanted = || slot.waiting().latest == number;
                    let report = |share: f32| {
                        ensure!(is_wanted(), "nobody needs it any more");
                        send(Helped::Share(number, share));
                        Ok(())
                    };
                    let result =
                        crate::crash::guard(|| help(&assistant, &develop, &smart, job, &report));
                    if is_wanted() {
                        send(Helped::Done(number, result));
                    }
                }
            };
            let thread = std::thread::Builder::new().name(name.into());
            thread.spawn(work).expect("a thread could not be started");
        }
        let ahead = Arc::new(Ahead::default());
        let (waiting, helper, develop) = (ahead.clone(), assistant.clone(), develop.clone());
        let work = move || {
            loop {
                // If nobody came for what was got ready, its memory is given back.
                let (skill, content, photo) = waiting.next(|| helper.tidy());
                let ready = || helper.get_ready(&develop, &content.0, &photo, skill);
                // Nobody hears of it if this does not work: the tool itself
                // tries again and says why.
                let _ = crate::crash::guard(ready);
            }
        };
        let thread = std::thread::Builder::new().name("getting ready".into());
        thread.spawn(work).expect("a thread could not be started");
        Self { assistant, ahead, slots, downloads: Vec::new(), send }
    }

    /// Prepares what a tool is about to need of a photo, so that the first use
    /// of the tool does not have to wait for it.
    pub fn get_ready(&self, skill: Skill, content: ContentId, photo: Photo) {
        let mut next = self.ahead.next.lock().unwrap_or_else(PoisonError::into_inner);
        *next = Some((skill, content, photo));
        self.ahead.changed.notify_all();
    }

    /// Replaces whatever the same thread is at. Returns the number of the request.
    pub fn ask(&self, job: HelpJob) -> u64 {
        self.replace(job.need.side(), Some(job))
    }

    pub fn stop(&self, side: usize) {
        self.replace(side, None);
    }

    fn replace(&self, side: usize, job: Option<HelpJob>) -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut waiting = self.slots[side].waiting();
        waiting.latest = NEXT.fetch_add(1, Ordering::Relaxed);
        waiting.job = job;
        self.slots[side].changed.notify_all();
        waiting.latest
    }

    pub fn download(&mut self, skill: Skill) {
        let stop = Arc::new(AtomicBool::new(false));
        self.downloads.retain(|(s, _)| *s != skill);
        self.downloads.push((skill, stop.clone()));
        let (assistant, send) = (self.assistant.clone(), self.send.clone());
        let work = move || {
            let last = AtomicU32::new(0);
            let result = assistant.runtime.models().fetch(skill, &|share| {
                ensure!(!stop.load(Ordering::Relaxed), "it was stopped");
                // Often enough for a bar.
                let step = (share * 200.0) as u32;
                if last.swap(step, Ordering::Relaxed) != step {
                    send(Helped::Model(skill, share));
                }
                Ok(())
            });
            let stopped = stop.load(Ordering::Relaxed);
            let problem = result.err().filter(|_| !stopped).map(|e| format!("{e:#}"));
            send(Helped::ModelDone(skill, problem));
        };
        let thread = std::thread::Builder::new().name("download".into());
        thread.spawn(work).expect("a thread could not be started");
    }

    /// Stops one download, or all of them. What has arrived is kept for the next
    /// time.
    pub fn stop_download(&self, which: Option<Skill>) {
        for (skill, stop) in &self.downloads {
            if which.is_none_or(|w| w == *skill) {
                stop.store(true, Ordering::Relaxed);
            }
        }
    }
}

fn help(
    assistant: &Assistant,
    develop: &Develop,
    smart: &SmartPreviews,
    job: HelpJob,
    report: &(dyn Fn(f32) -> Result<()> + Sync),
) -> Result<Found> {
    let HelpJob { path, content, mut photo, need, .. } = job;
    Ok(match need {
        Need::Maps(finds) => {
            assistant.add_maps(develop, &content.0, &mut photo, &finds, report)?;
            Found::Maps(photo.maps())
        }
        Need::Fills(removals) => {
            assistant.add_fills(develop, &content.0, &mut photo, &removals, false, report)?;
            Found::Fills(photo.fills())
        }
        Need::Clean => {
            report(0.0)?;
            let (raw, _) = open_either(&path, content, smart)?;
            let samples = assistant.clean(&content.0, &raw, report)?;
            Found::Clean(develop.upload_clean(&photo, &samples, true)?)
        }
    })
}
