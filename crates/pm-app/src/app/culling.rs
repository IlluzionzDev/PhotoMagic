//! Looks at photos in the background, to help with choosing between them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use pm_ai::{ASSESSMENT, Assistant, assess};
use pm_catalog::{ContentId, FileId, Looked};
use pm_raw::PhotoFile;

use super::jobs::CULLING;
use super::{App, Message};
use crate::crash;
use crate::flow::{Picture, count};
use crate::model::{Dialog, Offer};

/// Photos that are being looked at.
pub(super) struct Culling {
    number: u64,
    total: usize,
    done: usize,
    /// Not in the library yet, as every change there lists all photos again.
    found: Vec<(FileId, Looked)>,
    kept: Instant,
    stop: Arc<AtomicBool>,
}

impl Drop for Culling {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub(super) enum CullEvent {
    /// Nothing if the photo is not there right now.
    Photo(FileId, ContentId, Option<Looked>),
    /// The model does not work.
    Failed(String),
    Done,
}

/// The file cannot be read or has no picture in it. That is something to keep as
/// well, or it would be tried every time.
fn look_at(assistant: &Assistant, path: &Path) -> Result<Looked> {
    let blank = Looked { version: ASSESSMENT, ..Looked::default() };
    let read = || -> Result<_> {
        let file = PhotoFile::open(path)?;
        let (width, height) = file.size()?;
        Ok(file.largest_preview()?.map(|p| (p, file.quarter_turns(), width.max(height))))
    };
    let Ok(Some((picture, turns, long_side))) = read() else { return Ok(blank) };
    let found = assess(&assistant.runtime, &picture, turns, long_side, &|_| Ok(()))?;
    let few = |n: usize| n.min(255) as u8;
    let (faces, closed) = (few(found.faces.len()), few(found.closed()));
    Ok(Looked { sharp: found.sharp, faces, closed, look: found.look.into(), ..blank })
}

impl App {
    pub(super) fn look_at(&mut self, files: &[FileId]) {
        let jobs: Vec<(FileId, ContentId, PathBuf)> = {
            let model = self.model.borrow();
            let job = |id: &FileId| {
                let file = model.library.file(*id)?;
                Some((*id, file.facts.content, model.library.file_path(*id)?))
            };
            files.iter().filter_map(job).collect()
        };
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let number = NEXT.fetch_add(1, Ordering::Relaxed) as u64;
        let stop = Arc::new(AtomicBool::new(false));
        self.culling = Some(Culling {
            number,
            total: jobs.len(),
            done: 0,
            found: Vec::new(),
            kept: Instant::now(),
            stop: stop.clone(),
        });
        let (assistant, send) = (self.helpers.assistant.clone(), self.send.clone());
        let work = move || {
            let next = AtomicUsize::new(0);
            let one_after_the_other = || {
                while let Some((id, content, path)) = jobs.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let look = || path.is_file().then(|| look_at(&assistant, path)).transpose();
                    // A crash costs one photo, and an error, such as a model that is
                    // missing, would be the same for all.
                    let looked = crash::guard(|| Ok(look())).unwrap_or(Ok(None));
                    match looked {
                        Ok(looked) => {
                            let event = CullEvent::Photo(*id, *content, looked);
                            send(Message::Cull(number, event));
                        }
                        Err(e) => {
                            stop.store(true, Ordering::Relaxed);
                            let event = CullEvent::Failed(format!("{e:#}"));
                            return send(Message::Cull(number, event));
                        }
                    }
                }
            };
            // The rest of the processor is for whoever keeps on editing. Each
            // photo needs about 200 MB for a moment.
            let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
            // Several photos at a time are spread over the cores already. Each of
            // them spread over all the cores once more would only be in the way
            // of the others, so here its work stays on one.
            let alone = || match rayon::ThreadPoolBuilder::new().num_threads(1).build() {
                Ok(one) => one.install(one_after_the_other),
                Err(_) => one_after_the_other(),
            };
            std::thread::scope(|scope| {
                for _ in 0..(cores / 2).clamp(1, 6) {
                    scope.spawn(alone);
                }
            });
            pm_engine::release_freed_memory();
            send(Message::Cull(number, CullEvent::Done));
        };
        let thread = std::thread::Builder::new().name("culling".into());
        thread.spawn(work).expect("a thread could not be started");
    }

    pub(super) fn cull_event(&mut self, number: u64, event: CullEvent) {
        match event {
            CullEvent::Photo(id, content, looked) => {
                // The file may have changed in the meantime.
                let is_same = |f: &pm_catalog::File| f.facts.content == content;
                let is_same = self.model.borrow().library.file(id).is_some_and(is_same);
                let looked = looked.filter(|_| is_same).map(|l| (id, l));
                let Some(culling) = self.culling.as_mut().filter(|c| c.number == number) else {
                    // What was finished while stopping is still true.
                    return self.keep_looked(looked.into_iter().collect());
                };
                culling.done += 1;
                culling.found.extend(looked);
                self.model.borrow_mut().cull_form.going = Some((culling.done, culling.total));
                if culling.kept.elapsed() > Duration::from_millis(400) {
                    culling.kept = Instant::now();
                    let found = std::mem::take(&mut culling.found);
                    self.keep_looked(found);
                }
            }
            _ if self.culling.as_ref().is_none_or(|c| c.number != number) => {}
            CullEvent::Failed(text) => {
                self.stop_culling();
                let name = "Assisted culling".into();
                self.ended(CULLING, Picture::Cull, name, text.clone(), true, None);
                self.say(format!("Looking at the photos did not work: {text}"), true);
            }
            CullEvent::Done => {
                let total = self.culling.as_ref().map_or(0, |c| c.total);
                self.stop_culling();
                let about = format!("{} looked at", count(total, "photo"));
                let (name, offer) = ("Assisted culling".into(), Some(Offer::Culling));
                self.ended(CULLING, Picture::Cull, name, about, false, offer);
                if self.model.borrow().dialog != Some(Dialog::Culling) {
                    let photos = if total == 1 { "photo was" } else { "photos were" };
                    self.say(format!("{total} {photos} looked at"), false);
                    if let Some(status) = &mut self.status {
                        (status.offer, status.until) = (Some(Offer::Culling), None);
                    }
                }
            }
        }
        self.model.borrow_mut().dirty = true;
    }

    fn keep_looked(&mut self, found: Vec<(FileId, Looked)>) {
        let mut model = self.model.borrow_mut();
        for (id, looked) in found {
            model.library.set_looked(id, looked);
        }
        model.dirty = true;
    }

    /// Whatever was found up to now stays.
    pub(super) fn stop_culling(&mut self) {
        if let Some(mut culling) = self.culling.take() {
            let found = std::mem::take(&mut culling.found);
            self.keep_looked(found);
            self.model.borrow_mut().cull_form.going = None;
        }
    }

    pub fn is_culling(&self) -> bool {
        self.culling.is_some()
    }
}
