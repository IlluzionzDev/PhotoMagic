//! Merges photos in the background, so that everything else can go on.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use anyhow::{Result, bail};
use pm_catalog::{Edit, PhotoId};
use pm_edit::Settings;
use pm_engine::{Still, release_freed_memory};
use pm_merge::{Kind, Merged, Panorama, Photos, Projection, merge_hdr};
use slint::{ComponentHandle, Rgb8Pixel, SharedPixelBuffer};

use super::jobs::MERGE;
use super::{App, Message};
use crate::crash;
use crate::flow::Picture;
use crate::model::{Dialog, MergeOptions};
use crate::ui;

/// A merge that is being chosen or made.
pub(super) struct Merging {
    number: u64,
    kind: Kind,
    photos: Vec<PhotoId>,
    orders: Sender<Order>,
    stop: Arc<AtomicBool>,
    /// Whether the dialog is done with it.
    is_making: bool,
    progress: f32,
}

impl Drop for Merging {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

enum Order {
    Show(MergeOptions),
    Make(MergeOptions),
}

pub(super) enum MergeEvent {
    Progress(f32),
    /// What it would look like, and something to say about it.
    Look(Still, String),
    /// Not with these choices.
    NotLikeThis(String),
    Failed(String),
    Done(Box<Made>),
}

pub(super) struct Made {
    path: PathBuf,
    settings: Settings,
    left_out: Vec<usize>,
}

/// Does all the work, on a thread of its own.
struct Worker<'a> {
    photos: Photos,
    kind: Kind,
    stop: &'a AtomicBool,
    report: &'a (dyn Fn(MergeEvent) + Sync),
}

impl Worker<'_> {
    fn go_on(&self, done: f32) -> Result<()> {
        if self.stop.load(Ordering::Relaxed) {
            bail!("stopped");
        }
        (self.report)(MergeEvent::Progress(done));
        Ok(())
    }

    /// Nothing if the dialog was closed before anything was to be made.
    fn work(&self, options: MergeOptions, orders: &Receiver<Order>) -> Result<Option<Made>> {
        match self.kind {
            Kind::Hdr => self.hdr(orders),
            Kind::Panorama => self.panorama(options, orders),
        }
    }

    fn hdr(&self, orders: &Receiver<Order>) -> Result<Option<Made>> {
        let options = orders.iter().find_map(|order| match order {
            Order::Make(options) => Some(options),
            Order::Show(_) => None,
        });
        let Some(options) = options else { return Ok(None) };
        let load = |i: usize| self.photos.load(i);
        let report = |done: f32| self.go_on(done * 0.8);
        let merged = merge_hdr(&self.photos.shots, &load, options.hdr, &report)?;
        self.save(merged, options).map(Some)
    }

    fn panorama(
        &self,
        mut options: MergeOptions,
        orders: &Receiver<Order>,
    ) -> Result<Option<Made>> {
        let load = |i: usize| self.photos.load(i);
        let panorama = Panorama::line_up(&self.photos.shots, &load, &|done| self.go_on(done))?;
        let mut is_making = false;
        loop {
            // Only the latest choice matters.
            for order in orders.try_iter() {
                match order {
                    Order::Show(now) => options = now,
                    Order::Make(now) => (options, is_making) = (now, true),
                }
            }
            match panorama.lay_out(options.panorama) {
                Ok(plan) if is_making => {
                    self.go_on(0.02)?;
                    let merged = plan.render(&load, &|done| self.go_on(done * 0.8))?;
                    return self.save(merged, options).map(Some);
                }
                Ok(plan) => {
                    let (small, like) = (plan.preview(), plan.reference());
                    let still = self.photos.look(small, like, self.kind, options.auto, 1400)?;
                    let layout = match plan.projection() {
                        Projection::Perspective => "perspective",
                        Projection::Cylindrical => "cylindrical",
                        _ => "spherical",
                    };
                    let (width, height) = plan.size();
                    let mut text = format!("{width} × {height}, {layout}");
                    match panorama.left_out().len() {
                        0 => {}
                        1 => text += ". 1 photo does not fit and is left out",
                        n => text += &format!(". {n} photos do not fit and are left out"),
                    }
                    (self.report)(MergeEvent::Look(still, text));
                }
                Err(e) if is_making => return Err(e),
                Err(e) => (self.report)(MergeEvent::NotLikeThis(format!("{e:#}"))),
            }
            match orders.recv() {
                Ok(Order::Show(now)) => options = now,
                Ok(Order::Make(now)) => (options, is_making) = (now, true),
                Err(_) => return Ok(None),
            }
        }
    }

    fn save(&self, mut merged: Merged, options: MergeOptions) -> Result<Made> {
        self.go_on(0.85)?;
        let left_out = std::mem::take(&mut merged.left_out);
        let path = self.photos.free_name(self.kind)?;
        let settings = self.photos.save(merged, self.kind, options.auto, &path)?;
        Ok(Made { path, settings, left_out })
    }
}

impl App {
    /// Starts looking at the photos while the dialog is open.
    pub(super) fn prepare_merge(&mut self, kind: Kind) {
        if self.merging.as_ref().is_some_and(|m| m.is_making) {
            self.model.borrow_mut().close_dialog();
            return self.say("One merge at a time. Try again when this one is done.", true);
        }
        let (photos, options) = {
            let model = self.model.borrow();
            (model.merge_form.photos.clone(), model.merge)
        };
        let files: Option<Vec<PathBuf>> = {
            let model = self.model.borrow();
            photos.iter().map(|id| model.library.path(*id).filter(|p| p.is_file())).collect()
        };
        let Some(files) = files else {
            self.model.borrow_mut().close_dialog();
            return self.say("Photos whose files are not there cannot be merged", true);
        };
        self.merges_made += 1;
        let number = self.merges_made;
        let (orders, waiting) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (gpu, develop, send) = (self.gpu.clone(), self.develop.clone(), self.send.clone());
        let stopped = stop.clone();
        std::thread::spawn(move || {
            let report = |event| send(Message::Merge(number, event));
            let result = crash::guard(|| {
                let photos = Photos::open(&gpu, develop, files)?;
                let (stop, report) = (&*stopped, &report);
                Worker { photos, kind, stop, report }.work(options, &waiting)
            });
            release_freed_memory();
            match result {
                Ok(Some(made)) => report(MergeEvent::Done(Box::new(made))),
                Ok(None) => {}
                Err(_) if stopped.load(Ordering::Relaxed) => {}
                Err(e) => report(MergeEvent::Failed(format!("{e:#}"))),
            }
        });
        self.ui.global::<ui::Merging>().set_has_picture(false);
        if kind == Kind::Panorama {
            self.model.borrow_mut().merge_form.note = "Lining up the photos…".into();
        }
        self.merging =
            Some(Merging { number, kind, photos, orders, stop, is_making: false, progress: 0.0 });
    }

    pub(super) fn change_merge(&mut self) {
        if let Some(merging) = self.merging.as_ref().filter(|m| !m.is_making) {
            let _ = merging.orders.send(Order::Show(self.model.borrow().merge));
        }
    }

    pub(super) fn merge(&mut self) {
        if let Some(merging) = self.merging.as_mut().filter(|m| !m.is_making) {
            let mut model = self.model.borrow_mut();
            let _ = merging.orders.send(Order::Make(model.merge));
            (merging.is_making, merging.progress) = (true, 0.0);
            model.close_dialog();
        }
    }

    /// Closing the dialog means that nothing is wanted.
    pub(super) fn check_merge(&mut self) {
        let is_open = matches!(self.model.borrow().dialog, Some(Dialog::Merge(_)));
        if self.merging.as_ref().is_some_and(|m| !m.is_making && !is_open) {
            self.merging = None;
        }
    }

    pub(super) fn stop_merge(&mut self) {
        self.merging = None;
    }

    pub fn is_merging(&self) -> bool {
        self.merging.is_some()
    }

    /// What is being made, and how far it is.
    pub(super) fn merge_activity(&self) -> Option<(&'static str, f32)> {
        let merging = self.merging.as_ref().filter(|m| m.is_making)?;
        let verb = match merging.kind {
            Kind::Hdr => "Merging to HDR",
            Kind::Panorama => "Merging to a panorama",
        };
        Some((verb, merging.progress))
    }

    pub(super) fn merge_event(&mut self, number: u64, event: MergeEvent) {
        // Something that was given up may still have had something to say.
        let Some(merging) = self.merging.as_mut().filter(|m| m.number == number) else { return };
        let mut model = self.model.borrow_mut();
        model.dirty = true;
        match event {
            MergeEvent::Progress(done) => {
                merging.progress = done;
                model.merge_form.progress = done;
            }
            MergeEvent::Look(still, text) => {
                let picture = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(
                    &still.rgb,
                    still.width,
                    still.height,
                );
                let shown = self.ui.global::<ui::Merging>();
                shown.set_picture(slint::Image::from_rgb8(picture));
                shown.set_has_picture(true);
                (model.merge_form.note, model.merge_form.is_problem) = (text, false);
            }
            MergeEvent::NotLikeThis(text) => {
                (model.merge_form.note, model.merge_form.is_problem) = (text, true);
            }
            MergeEvent::Failed(text) if merging.is_making => {
                drop(model);
                self.merging = None;
                self.ended(MERGE, Picture::Merge, "Merge".into(), text.clone(), true, None);
                self.say(text, true);
            }
            MergeEvent::Failed(text) => {
                (model.merge_form.note, model.merge_form.is_problem) = (text, true);
            }
            MergeEvent::Done(made) => {
                drop(model);
                let photos = std::mem::take(&mut merging.photos);
                self.merging = None;
                let Made { path, settings, left_out } = *made;
                let used: Vec<PhotoId> = photos
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !left_out.contains(i))
                    .map(|(_, id)| *id)
                    .collect();
                let is_changed = settings != Settings::default();
                let edit = is_changed.then(|| Edit { settings, ..Edit::default() });
                self.add_made(&path, &used, edit);
                let name = crate::folders::name(&path);
                let text = match left_out.len() {
                    0 => format!("{name} is ready"),
                    1 => format!("{name} is ready. 1 photo did not fit and was left out."),
                    n => format!("{name} is ready. {n} photos did not fit and were left out."),
                };
                self.ended(MERGE, Picture::Merge, "Merge".into(), text.clone(), false, None);
                self.say(text, false);
            }
        }
    }
}
