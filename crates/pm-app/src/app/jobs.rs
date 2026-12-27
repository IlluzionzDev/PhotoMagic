//! Work on many photos in the background, and the list of everything that goes
//! on. Two things happen side by side: working out settings, which needs a quick
//! look at each photo, and what trained models do, which takes much longer.

use std::borrow::Cow;
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use pm_ai::{Assistant, needed};
use pm_catalog::{ContentId, PhotoId, SmartPreviews, open_either};
use pm_edit::Settings;
use pm_engine::Develop;

use super::{App, Message};
use crate::crash;
use crate::flow::{Picture, State, Task, count, time_left};
use crate::model::{
    Again, Deed, ExportBatch, Model, Offer, Report, Run, Screen, Shot, Spared, StepKind, Then, Wish,
};

/// Photos whose settings are worked out at the same time. Reading a file and
/// preparing it take turns between the disk, the processor and the graphics chip.
const AT_ONCE: usize = 3;
/// What has ended is listed for as long as there is room.
const REMEMBERED: usize = 30;

// Numbers in the list of activities for whatever there is only one of.
pub(super) const EXPORTS: i32 = 1;
pub(super) const MERGE: i32 = 2;
pub(super) const CULLING: i32 = 3;
pub(super) const CLEANING: i32 = 4;
pub(super) const SMART: i32 = 5;
pub(super) const THUMBNAILS: i32 = 6;
/// Downloads and imports, which there can be several of.
pub(super) const DOWNLOADS: i32 = 100;
pub(super) const IMPORTS: i32 = 1000;
const JOBS: i32 = 1_000_000;

/// Seconds to find the sky or a subject in one photo, until that is known better.
const FINDING: f32 = 3.0;

struct Job {
    id: i32,
    run: Arc<Run>,
    began: Instant,
    to_edit: VecDeque<PhotoId>,
    /// Those that are being looked at.
    editing: Vec<PhotoId>,
    edited: usize,
    /// How bright the photo is that the others are to match.
    light: Option<f32>,
    /// Which photos need a model is only known once all have been changed.
    gathers: bool,
    to_prepare: VecDeque<PhotoId>,
    preparing: Option<f32>,
    /// The photo that a model is at.
    helped: Option<PhotoId>,
    prepared: usize,
    /// Those of them that it went well for.
    ready: usize,
    /// Seconds that one photo takes, once that is known.
    pace: [Option<f32>; 2],
    /// Whether noise is taken out of any, which takes by far the longest.
    is_noisy: bool,
    failures: Vec<String>,
    /// These are not as they should be, so no files are made of them.
    failed: HashSet<PhotoId>,
    /// These are, but a model could not do its part.
    unready: Vec<PhotoId>,
    /// These are fine, but there was no room to keep what a model made of them.
    no_room: usize,
    /// Rejected before they were edited or a model came to them. They are passed over,
    /// unless that is taken back in time.
    passed: [Vec<PhotoId>; 2],
    paused: bool,
    stop: Arc<AtomicBool>,
    export: Option<Arc<ExportBatch>>,
}

impl Job {
    fn is_over(&self) -> bool {
        self.to_edit.is_empty()
            && self.editing.is_empty()
            && !self.gathers
            && self.to_prepare.is_empty()
            && self.preparing.is_none()
    }

    fn is_going(&self) -> bool {
        !self.editing.is_empty() || self.preparing.is_some()
    }

    fn waits_for_light(&self) -> bool {
        self.run.matches_light() && self.light.is_none()
    }

    /// Seconds done and seconds left, as far as anyone can tell. `usual` is what
    /// it takes to remove the noise of one photo.
    fn work(&self, usual: f32) -> (f32, f32) {
        let usual = if self.is_noisy { usual } else { FINDING };
        let [edit, prepare] = [self.pace[0].unwrap_or(0.4), self.pace[1].unwrap_or(usual)];
        let edits_left = (self.to_edit.len() + self.editing.len()) as f32;
        // Any of those may need a model as well.
        let more = if self.run.prepare && self.export.is_none() && self.needs_models() {
            edits_left
        } else {
            0.0
        };
        let at = self.preparing.unwrap_or(0.0);
        let preparing = f32::from(u8::from(self.preparing.is_some()));
        let prepares_left = self.to_prepare.len() as f32 + preparing - at + more;
        (
            self.edited as f32 * edit + (self.prepared as f32 + at) * prepare,
            edits_left * edit + prepares_left * prepare,
        )
    }

    /// What would be lost if it ended here.
    fn left(&self) -> Vec<Again> {
        let run = &self.run;
        let goes_on = Some(run.batch).filter(|batch| *batch != 0);
        let wish = Wish { reference: run.reference, goes_on, ..run.wish.clone() };
        let to_edit: Vec<PhotoId> = self.editing.iter().chain(&self.to_edit).copied().collect();
        let mut left = Vec::new();
        if self.export.is_some() {
            // Those that are done with still wait for their files.
            let is_done = |id: &PhotoId| !to_edit.contains(id) && self.is_fine(*id);
            let done: Vec<PhotoId> = run.photos.iter().copied().filter(is_done).collect();
            let wish = wish.clone().only_files();
            left.push(Again { wish, photos: done, ..Again::default() });
        }
        let unready = match self.gathers {
            true => run.photos.clone(),
            false => self.helped.iter().chain(&self.to_prepare).copied().collect(),
        };
        left.push(Again { wish, photos: to_edit, unready, ..Again::default() });
        left.retain(|again| again.count() > 0);
        left
    }

    /// Whether nothing went wrong for a photo, nor was it left out.
    fn is_fine(&self, id: PhotoId) -> bool {
        !self.failed.contains(&id) && !self.passed[0].contains(&id)
    }

    /// Nobody wants to wait for what they have rejected since. If it was by mistake,
    /// the photo has its turn after the others.
    fn pass_over(&mut self, is_rejected: impl Fn(PhotoId) -> bool) {
        let [edits, prepares] = &mut self.passed;
        for (waiting, passed) in [(&mut self.to_edit, edits), (&mut self.to_prepare, prepares)] {
            let back = passed.extract_if(.., |id| !is_rejected(*id)).collect::<Vec<_>>();
            passed.extend(waiting.iter().copied().filter(|id| is_rejected(*id)));
            waiting.retain(|id| !is_rejected(*id));
            waiting.extend(back);
        }
    }

    /// How it went for the photos, if it was not stopped. Often only some of those that
    /// were changed need a model as well, and nobody has to know about them.
    fn outcome(&self, changed: usize) -> String {
        match changed {
            _ if self.ready > 0 && self.prepared >= self.edited => {
                format!("{} ready", count(self.ready, "photo"))
            }
            0 => "Nothing was changed".into(),
            n => format!("{} changed", count(n, "photo")),
        }
    }

    fn needs_models(&self) -> bool {
        let needs = |d: &Deed| matches!(d, Deed::Denoise(_) | Deed::Mask(_) | Deed::Blur(_));
        self.run.deeds.iter().any(needs)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Something that has ended, and how it went.
pub(super) struct Ended {
    id: i32,
    picture: Picture,
    name: String,
    about: String,
    is_problem: bool,
    offer: Option<Offer>,
    /// What can be taken back besides, if the offer is about something else.
    undo: Option<u64>,
}

impl Ended {
    /// What there still is to do of it.
    fn left(&self) -> Cow<'_, [Again]> {
        match &self.offer {
            Some(Offer::GoOn(left) | Offer::DoRest(left)) => left.into(),
            Some(Offer::Report(report)) if report.stopped => (&report.again).into(),
            // Nobody may have been there to see that it was not run.
            Some(Offer::TryAgain(again)) if again.wish.arrives => {
                Cow::Borrowed(std::slice::from_ref(again))
            }
            Some(Offer::Continue(Then::Carry(wish))) => {
                wish.for_later().into_iter().collect::<Vec<_>>().into()
            }
            _ => Cow::Borrowed(&[]),
        }
    }

    fn is_done(&self) -> bool {
        self.left().is_empty()
    }
}

#[derive(Default)]
pub(super) struct Jobs {
    /// What is left has to be noted again, in case the app does not get to it at the end.
    unnoted: bool,
    noted_at: Option<Instant>,
    all: Vec<Job>,
    ended: VecDeque<Ended>,
    made: i32,
    /// A model is at work for one of them.
    is_preparing: bool,
    /// The photo on screen comes first, so work for others has to wait.
    wait: Arc<AtomicBool>,
}

pub(super) enum JobEvent {
    Edited {
        photo: PhotoId,
        base: Box<Settings>,
        seconds: f32,
        result: Result<Seen>,
    },
    /// How far the photo is that a model is at.
    Share(f32),
    Prepared {
        photo: PhotoId,
        seconds: f32,
        result: Result<Help>,
    },
}

/// What came of having the models do their part for a photo.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Help {
    Quick,
    /// Noise was removed, which takes by far the longest.
    Cleaned,
    /// It would have pushed out what was made for others just before.
    NoRoom,
}

/// What came of looking at a photo.
pub(super) struct Seen {
    /// Nothing if it was only looked at for its light.
    settings: Option<Box<Settings>>,
    light: Option<f32>,
}

/// One photo to look at.
struct Look {
    photo: PhotoId,
    path: PathBuf,
    content: ContentId,
    base: Settings,
    shot: Shot,
    light: Option<f32>,
    /// Find out how bright it is, for the others.
    measures: bool,
    /// Change it as well.
    edits: bool,
}

fn look(look: &Look, run: &Run, develop: &Develop, smart: &SmartPreviews) -> Result<Seen> {
    let (raw, _) = open_either(&look.path, look.content, smart)?;
    let photo = develop.load_patiently(&raw);
    drop(raw);
    let mut light = look.light;
    if !look.edits {
        return Ok(Seen { settings: None, light: Some(photo.brightness(&look.base)) });
    }
    let mut now = look.base.clone();
    for deed in &run.deeds {
        if look.measures && *deed == Deed::MatchLight {
            // This is the one that the others follow.
            light = Some(photo.brightness(&now));
            continue;
        }
        now = deed.apply(&now, &look.shot, Some(&photo), light);
    }
    Ok(Seen { settings: Some(Box::new(now)), light: light.filter(|_| look.measures) })
}

/// Has the models do what the settings ask of them. What they find is kept on
/// the disk, where the photo is looked for when it is opened or exported.
fn prepare(
    assistant: &Assistant,
    develop: &Develop,
    smart: &SmartPreviews,
    (path, content, settings): (&PathBuf, ContentId, &Settings),
    report: &(dyn Fn(f32) -> Result<()> + Sync),
) -> Result<Help> {
    report(0.0)?;
    let (raw, _) = open_either(path, content, smart)?;
    let finds = settings.finds();
    if !finds.is_empty() {
        let mut photo = develop.load_patiently(&raw);
        assistant.add_maps(develop, &content.0, &mut photo, &finds, &|_| report(0.0))?;
    }
    let is_noisy = settings.denoise > 0.0 && raw.mosaic().is_some();
    if !is_noisy || assistant.has_clean(&content.0, &raw) {
        return Ok(Help::Quick);
    }
    if !assistant.has_room() {
        return Ok(Help::NoRoom);
    }
    assistant.clean(&content.0, &raw, report)?;
    Ok(Help::Cleaned)
}

fn source(model: &Model, id: PhotoId) -> Option<(PathBuf, ContentId)> {
    Some((model.library.path(id)?, model.library.file_of(id)?.facts.content))
}

/// Roughly how long that took, for the list.
fn took(began: Instant) -> String {
    match began.elapsed().as_secs() {
        0..15 => String::new(),
        s @ 15..90 => format!(" in {s} seconds"),
        s if s < 3600 => format!(" in {} minutes", (s + 30) / 60),
        s => format!(" in {} h {} min", s / 3600, s % 3600 / 60),
    }
}

/// Where work is noted that was cut short.
const LEFT: &str = "unfinished.json";
/// What it is called the next time.
const CUT_SHORT: &str = "Cut short last time";
/// How often that is written while something is going on.
const NOTED_EVERY: Duration = Duration::from_secs(3);

// Going on with it the next time.
impl App {
    /// What the background is still at, and what nobody has gone on with yet.
    pub fn left_over(&self) -> Vec<Again> {
        let going = self.jobs.all.iter().flat_map(Job::left);
        let waiting = self.jobs.ended.iter().flat_map(|e| {
            let stopped = !matches!(e.offer, Some(Offer::GoOn(_)));
            let left = e.left().into_owned().into_iter();
            left.map(move |again| Again { stopped, ..again })
        });
        let files = if self.is_exporting() { self.exports.rest() } else { Vec::new() };
        let model = self.model.borrow();
        let all = going.chain(files).chain(waiting).chain(model.waits_for_models());
        all.map(|again| model.with_before(again)).collect()
    }

    /// Something of it has begun, is done or was given up.
    pub(super) fn work_changed(&mut self) {
        self.jobs.unnoted = true;
    }

    /// Notes what is left now and then, as nobody gets to do it in a crash. Returns
    /// how long until the next time.
    pub(super) fn note_left_over(&mut self) -> Option<Duration> {
        if !self.jobs.unnoted {
            return None;
        }
        let since = self.jobs.noted_at.map_or(NOTED_EVERY, |at| at.elapsed());
        if since < NOTED_EVERY {
            return Some(NOTED_EVERY - since);
        }
        (self.jobs.unnoted, self.jobs.noted_at) = (false, Some(Instant::now()));
        self.keep_left_over();
        None
    }

    pub fn keep_left_over(&self) {
        let (path, left) = (self.data.join(LEFT), self.left_over());
        if left.is_empty() {
            let _ = std::fs::remove_file(&path);
        } else if let Ok(text) = serde_json::to_vec(&left) {
            let _ = pm_catalog::write_whole(&path, &text);
        }
    }

    /// Offers to go on with what was cut short last time. It does not start by itself,
    /// as whoever quit may have had enough of it.
    pub fn offer_left_over(&mut self) {
        let path = self.data.join(LEFT);
        let Ok(text) = std::fs::read(&path) else { return };
        let left: Vec<Again> = serde_json::from_slice(&text).unwrap_or_default();
        if left.is_empty() {
            let _ = std::fs::remove_file(&path);
            return;
        }
        let take_up = |again| self.model.borrow_mut().take_up(again);
        let (stopped, left): (Vec<_>, Vec<_>) =
            left.into_iter().map(take_up).partition(|again| again.stopped);
        // What was stopped is in the list, for whoever thinks of it.
        for parts in stopped.chunk_by(|a, b| a.wish.name == b.wish.name) {
            let count = count(parts.iter().map(Again::count).sum(), "photo");
            let (name, about) = (parts[0].wish.name.clone(), format!("Stopped, {count} left"));
            let offer = Some(Offer::DoRest(parts.to_vec()));
            self.ended(JOBS, Picture::Workflow, name, about, false, offer);
        }
        if left.is_empty() {
            return;
        }
        let about = |a: &Again| format!("{}, {} left", a.wish.name, count(a.count(), "photo"));
        let about = left.iter().map(about).collect::<Vec<_>>().join("; ");
        let (name, offer) = (CUT_SHORT.to_owned(), Offer::GoOn(left));
        let text = format!("{name}: {about}");
        self.ended(JOBS, Picture::Workflow, name, about, false, Some(offer.clone()));
        self.offer(text, offer);
    }

    /// The app ended by itself the last time. What was going on then matters more than
    /// why, which stays in the list.
    pub(super) fn cut_off(&mut self, report: String) {
        let text = "PhotoMagic did not close properly last time. Your work is saved.";
        let (name, about) = ("PhotoMagic did not close properly", "Your work is saved");
        let offer = Offer::ShowProblem(report);
        let left = self.status.take_if(|s| matches!(s.offer, Some(Offer::GoOn(_))));
        self.ended(JOBS, Picture::Workflow, name.into(), about.into(), true, Some(offer.clone()));
        match left {
            Some(left) => {
                let rest = left.text.strip_prefix(CUT_SHORT).unwrap_or(&left.text).to_owned();
                self.say(format!("{text} This was cut short{rest}"), false);
                if let Some(status) = &mut self.status {
                    (status.offer, status.until) = (left.offer, None);
                }
            }
            None => {
                self.offer(text, offer);
                if let Some(status) = &mut self.status {
                    status.until = None;
                }
            }
        }
    }

    /// The same offer can be in the list and next to the message, but nobody wants
    /// it twice. What there is more to come of has a new line in the list.
    pub(super) fn withdraw(&mut self, offer: &Offer) {
        let goes_on = matches!(offer, Offer::GoOn(_) | Offer::DoRest(_) | Offer::Continue(_));
        self.jobs.ended.retain(|e| !goes_on || e.offer.as_ref() != Some(offer));
        for ended in &mut self.jobs.ended {
            ended.offer.take_if(|o| o == offer);
        }
        self.work_changed();
        self.status.take_if(|s| s.offer.as_ref() == Some(offer));
    }

    /// What a report offers to try again is under way. It can still be read.
    pub(super) fn use_up(&mut self, used: &Report) {
        let ended = self.jobs.ended.iter_mut().map(|e| &mut e.offer);
        for offer in ended.chain(self.status.as_mut().map(|s| &mut s.offer)) {
            if let Some(Offer::Report(report)) = offer
                && report == used
            {
                (report.again, report.stopped) = (Vec::new(), false);
            }
        }
        self.work_changed();
    }
}

impl App {
    /// Starts something that the model has found the photos for.
    pub(super) fn start_run(&mut self, mut run: Run) {
        let mut export = None;
        if !run.exports.is_empty() {
            // Nothing has been done so far, in case the user thinks better of it.
            let batch = match &run.wish.planned {
                Some(planned) => Some(Arc::new(planned.batch())),
                None => self.plan_export(&run.photos, run.exports.clone()),
            };
            let Some(batch) = batch else {
                // After an import nobody may have been there to see why.
                let photos = run.photos.clone();
                let again = Again { wish: run.wish, photos, ..Again::default() };
                let offer = Offer::TryAgain(Box::new(again));
                return self.put_off(&run.name, "was not run, as its export was cancelled", offer);
            };
            export = Some(batch);
            run = self.model.borrow_mut().begin(run);
        }
        self.edit_at_once(&mut run);
        // The photo on screen gets all of its help already.
        let on_screen = {
            let model = self.model.borrow();
            model.screen.shows_photo()
                && run.photos[..] == model.current().into_iter().collect::<Vec<_>>()
        };
        let gathers = run.prepare && export.is_none() && run.deeds.is_empty() && !on_screen;
        let is_noisy = run.deeds.iter().any(|d| matches!(d, Deed::Denoise(_)));
        let to_edit: VecDeque<_> = match run.deeds.is_empty() {
            true => VecDeque::new(),
            false => run.photos.iter().copied().collect(),
        };
        if to_edit.is_empty() && !gathers {
            if let Some(batch) = export {
                self.export_planned(&run.photos.clone(), batch, &Arc::new(run));
            }
            return;
        }
        self.jobs.made += 1;
        self.jobs.all.push(Job {
            id: JOBS + self.jobs.made,
            run: Arc::new(run),
            began: Instant::now(),
            to_edit,
            editing: Vec::new(),
            edited: 0,
            light: None,
            gathers,
            to_prepare: VecDeque::new(),
            preparing: None,
            helped: None,
            prepared: 0,
            ready: 0,
            pace: [None; 2],
            is_noisy,
            failures: Vec::new(),
            failed: HashSet::new(),
            unready: Vec::new(),
            no_room: 0,
            passed: Default::default(),
            paused: false,
            stop: Arc::default(),
            export,
        });
        self.work_changed();
        self.work_on_jobs();
    }

    /// The photo on screen has been looked at already, so nobody has to wait.
    fn edit_at_once(&mut self, run: &mut Run) {
        let mut model = self.model.borrow_mut();
        let [only] = run.photos[..] else { return };
        if run.deeds.is_empty() || run.matches_light() || model.current() != Some(only) {
            return;
        }
        let Some(photo) = self.open_photo(&model) else { return };
        let Some(base) = model.open_document().map(|d| d.history.now.clone()) else { return };
        let shot = model.open_document().map(|d| d.shot.clone()).unwrap_or_default();
        let edit = |now: Settings, deed: &Deed| deed.apply(&now, &shot, Some(photo), None);
        let new = run.deeds.iter().fold(base.clone(), edit);
        if model.worked_out(run.batch, &run.name, only, &base, new, run.together()) {
            model.mark_worked(run, only);
        }
        let changed = model.close_batch(run.batch);
        let in_develop = model.screen == Screen::Develop;
        drop(model);
        run.deeds.clear();
        if changed == 0 {
            self.say(format!("{}: there is nothing to change", run.name), false);
        } else if !in_develop {
            self.offer(run.name.clone(), Offer::UndoBatch(run.batch));
        }
    }

    /// Gives the threads something to do, as long as there is anything.
    pub(super) fn work_on_jobs(&mut self) {
        let undone = std::mem::take(&mut self.model.borrow_mut().taken_back);
        for batch in undone {
            // Nothing more is to come of what was undone.
            self.jobs.all.retain(|job| job.run.batch != batch);
            self.exports.forget_run(batch);
            for ended in &mut self.jobs.ended {
                let is_offered = ended.offer == Some(Offer::UndoBatch(batch));
                if !is_offered && ended.undo != Some(batch) {
                    continue;
                }
                ended.undo = None;
                match &mut ended.offer {
                    // Nobody does the rest of what was not wanted.
                    Some(Offer::Report(report)) => {
                        *report = Report {
                            undo: None,
                            again: Vec::new(),
                            stopped: false,
                            ..std::mem::take(report)
                        };
                    }
                    offer => *offer = None,
                }
                ended.about += ", undone";
            }
            self.jobs.unnoted = true;
        }
        let mut lost = Vec::new();
        {
            let mut model = self.model.borrow_mut();
            for job in self.jobs.all.iter_mut().filter(|j| j.gathers) {
                if model.has_pending() {
                    continue;
                }
                job.gathers = false;
                for id in &job.run.photos {
                    let Some(settings) = model.settings_for(*id) else { continue };
                    if !needed(&settings).is_empty() {
                        job.to_prepare.push_back(*id);
                        job.is_noisy |= settings.denoise > 0.0;
                    }
                }
            }
            for job in self.jobs.all.iter_mut().filter(|j| j.run.wish.skip_rejected) {
                job.pass_over(|id| model.is_rejected(id));
            }
            let going: usize = self.jobs.all.iter().map(|j| j.editing.len()).sum();
            for _ in going..AT_ONCE {
                let ready = |j: &&mut Job| {
                    // One photo has to be looked at before all the others.
                    let first = !j.waits_for_light() || j.editing.is_empty();
                    !j.paused && first && !j.to_edit.is_empty()
                };
                let Some(job) = self.jobs.all.iter_mut().find(ready) else { break };
                let measures = job.waits_for_light();
                let mut edits = true;
                let id = match job.run.reference.filter(|_| measures) {
                    Some(reference) => {
                        let at = job.to_edit.iter().position(|id| *id == reference);
                        edits = at.is_some();
                        at.map(|at| job.to_edit.remove(at));
                        Some(reference)
                    }
                    None => job.to_edit.pop_front(),
                };
                let Some(id) = id else { break };
                let base = model.settings_for(id);
                let (Some(base), Some((path, content))) = (base, source(&model, id)) else {
                    lost.push((job.id, id));
                    job.edited += usize::from(edits);
                    continue;
                };
                job.editing.push(id);
                let shot = model.documents.get(&id).map(|d| d.shot.clone()).unwrap_or_default();
                let light = job.light;
                let task = Look { photo: id, path, content, base, shot, light, measures, edits };
                let (run, number) = (job.run.clone(), job.id);
                let (develop, smart, send) =
                    (self.develop.clone(), self.smart.clone(), self.send.clone());
                let work = move || {
                    let start = Instant::now();
                    let result = crash::guard(|| look(&task, &run, &develop, &smart));
                    let seconds = start.elapsed().as_secs_f32();
                    let base = Box::new(task.base);
                    let event = JobEvent::Edited { photo: task.photo, base, seconds, result };
                    send(Message::Job(number, event));
                };
                let thread = std::thread::Builder::new().name("editing".into());
                thread.spawn(work).expect("a thread could not be started");
            }
        }
        self.prepare_next();
        for (job, photo) in lost {
            let name = self.model.borrow().name_of(photo);
            if let Some(job) = self.jobs.all.iter_mut().find(|j| j.id == job) {
                job.failures.push(format!("{name}: its edit or its file cannot be read"));
                job.failed.insert(photo);
            }
        }
        while let Some(at) = self.jobs.all.iter().position(Job::is_over) {
            self.end_job(at, false);
        }
    }

    /// The models are busy enough with one photo at a time.
    fn prepare_next(&mut self) {
        let wait = self.is_cleaning();
        self.jobs.wait.store(wait, Ordering::Relaxed);
        if self.jobs.is_preparing {
            return;
        }
        let mut model = self.model.borrow_mut();
        let ready = |j: &&mut Job| !j.paused && !j.to_prepare.is_empty();
        let (job, id, settings, path, content) = loop {
            let Some(job) = self.jobs.all.iter_mut().find(ready) else { return };
            let Some(id) = job.to_prepare.pop_front() else { return };
            let settings = model.settings_for(id);
            let (Some(settings), Some((path, content))) = (settings, source(&model, id)) else {
                job.failures.push(format!("{}: its file cannot be read", model.name_of(id)));
                job.unready.push(id);
                job.prepared += 1;
                continue;
            };
            break (job, id, settings, path, content);
        };
        (job.preparing, job.helped) = (Some(0.0), Some(id));
        self.jobs.is_preparing = true;
        let number = job.id;
        let (stop, wait) = (job.stop.clone(), self.jobs.wait.clone());
        let (develop, smart) = (self.develop.clone(), self.smart.clone());
        let (assistant, send) = (self.helpers.assistant.clone(), self.send.clone());
        let work = move || {
            let start = Instant::now();
            let report = |share: f32| {
                while wait.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(40));
                }
                ensure!(!stop.load(Ordering::Relaxed), "it was stopped");
                send(Message::Job(number, JobEvent::Share(share)));
                Ok(())
            };
            let photo = (&path, content, &settings);
            let result = crash::guard(|| prepare(&assistant, &develop, &smart, photo, &report));
            pm_engine::release_freed_memory();
            let seconds = start.elapsed().as_secs_f32();
            let event = JobEvent::Prepared { photo: id, seconds, result };
            send(Message::Job(number, event));
        };
        let thread = std::thread::Builder::new().name("preparing".into());
        thread.spawn(work).expect("a thread could not be started");
    }

    pub(super) fn job_event(&mut self, number: i32, event: JobEvent) {
        if matches!(event, JobEvent::Prepared { .. }) {
            self.jobs.is_preparing = false;
        }
        let Some(job) = self.jobs.all.iter_mut().find(|j| j.id == number) else {
            // It was stopped or undone in the meantime.
            return self.rest_models();
        };
        self.jobs.unnoted |= !matches!(event, JobEvent::Share(_));
        let average = |pace: &mut Option<f32>, new: f32| {
            *pace = Some(pace.map_or(new, |old| old * 0.7 + new * 0.3));
        };
        let mut full = false;
        match event {
            JobEvent::Share(share) => job.preparing = Some(share),
            JobEvent::Edited { photo, base, seconds, result } => {
                job.editing.retain(|id| *id != photo);
                average(&mut job.pace[0], seconds / AT_ONCE as f32);
                let mut model = self.model.borrow_mut();
                match result {
                    Ok(Seen { settings, light }) => {
                        job.light = job.light.or(light);
                        if let Some(new) = settings {
                            let prepares = job.run.prepare && job.export.is_none();
                            let prepares = prepares && !needed(&new).is_empty();
                            let is_noisy = prepares && new.denoise > 0.0;
                            let (batch, name) = (job.run.batch, &job.run.name);
                            if model.worked_out(batch, name, photo, &base, *new, job.run.together())
                            {
                                model.mark_worked(&job.run, photo);
                                job.edited += 1;
                                job.to_prepare.extend(prepares.then_some(photo));
                                job.is_noisy |= is_noisy;
                            } else {
                                // Somebody is at it. It has its turn after the others.
                                job.to_edit.push_back(photo);
                            }
                        }
                    }
                    Err(e) => {
                        job.failures.push(format!("{}: {e:#}", model.name_of(photo)));
                        job.failed.insert(photo);
                        if job.run.reference == Some(photo) && job.light.is_none() {
                            // Without its light there is nothing to go by.
                            job.failed.extend(job.to_edit.drain(..));
                        }
                        job.edited += 1;
                    }
                }
            }
            JobEvent::Prepared { photo, seconds, result } => {
                (job.preparing, job.helped) = (None, None);
                job.prepared += 1;
                let mut model = self.model.borrow_mut();
                match result {
                    Ok(Help::NoRoom) => {
                        job.no_room += 1;
                        full = job.no_room == 1;
                    }
                    Ok(help) => {
                        job.ready += 1;
                        if help == Help::Cleaned {
                            model.noise_took(seconds);
                        }
                        // What was there already says nothing about the others.
                        if help == Help::Cleaned || !job.is_noisy {
                            average(&mut job.pace[1], seconds);
                        }
                    }
                    Err(e) => {
                        job.failures.push(format!("{}: {e:#}", model.name_of(photo)));
                        job.unready.push(photo);
                    }
                }
            }
        }
        if full {
            // Nobody should find that out by a slow export.
            let text = "No room to keep more photos without noise. \
                        The others have it done once they are opened or exported.";
            self.say(text, false);
        }
        self.work_on_jobs();
        self.rest_models();
    }

    /// Models take a lot of memory, so they go once nobody needs them.
    fn rest_models(&self) {
        let is_needed = self.jobs.is_preparing || !self.is_assisted() || self.is_exporting();
        if !is_needed && self.jobs.all.iter().all(|j| j.to_prepare.is_empty()) {
            self.helpers.assistant.rest();
        }
    }

    /// Says how it went, and does what comes after it.
    fn end_job(&mut self, at: usize, stopped: bool) {
        let job = self.jobs.all.remove(at);
        self.work_changed();
        let rest = if stopped { job.left() } else { Vec::new() };
        let run = job.run.clone();
        // None of the photos waited for a change, only for a model.
        let is_changed = job.to_edit.is_empty() && job.editing.is_empty();
        let changed = {
            let mut model = self.model.borrow_mut();
            let mut waits = rest.iter().flat_map(|a| &a.photos).copied().peekable();
            if waits.peek().is_some() {
                model.put_off(run.batch, &waits.collect::<Vec<_>>());
            }
            // Another part of it still has to know what was done by hand.
            let goes_on = self.jobs.all.iter().any(|j| j.run.batch == run.batch);
            if goes_on { model.count_batch(run.batch) } else { model.close_batch(run.batch) }
        };
        let failed = job.failures.len();
        let mut about = job.outcome(changed);
        let took = took(job.began);
        if stopped {
            let done = match changed {
                0 if job.ready == 0 => "Stopped before anything was changed".to_owned(),
                _ if is_changed && job.ready == 0 => "Stopped before any was ready".to_owned(),
                n if n == 0 || is_changed => {
                    format!("Stopped. {} ready", count(job.ready, "photo"))
                }
                n => format!("Stopped. {} changed", count(n, "photo")),
            };
            let waits: HashSet<PhotoId> =
                rest.iter().flat_map(|a| a.photos.iter().chain(&a.unready)).copied().collect();
            let exports = if job.export.is_some() { ", none exported" } else { "" };
            about = match waits.len() {
                0 => done,
                left => format!("{done}{exports}, {left} left"),
            };
        } else if job.ready > 0 || changed > 0 {
            about += &took;
        }
        let export = job.export.clone().filter(|_| !stopped);
        if job.no_room > 0 {
            // They look right all the same, only not at once.
            about += &format!(", no room to keep {} more", job.no_room);
        }
        if failed > 0 {
            let left_out = if export.is_some() { " and not exported" } else { "" };
            about += &format!(", {failed} failed{left_out}");
        }
        let mut photos: Vec<PhotoId> =
            run.photos.iter().copied().filter(|id| job.is_fine(*id)).collect();
        let mut rejected = run.spared.rejected + job.passed.iter().map(Vec::len).sum::<usize>();
        if export.is_some() && run.wish.skip_rejected {
            let all = photos.len();
            photos.retain(|id| !self.model.borrow().is_rejected(*id));
            rejected += all - photos.len();
        }
        let spared = Spared { rejected, ..run.spared };
        about += &spared.text();
        let undo = (changed > 0).then_some(Offer::UndoBatch(run.batch));
        let offer = match failed {
            0 if !rest.is_empty() => Some(Offer::DoRest(rest)),
            0 => undo.clone(),
            _ => {
                let title = format!("{}: {} went wrong", run.name, count(failed, "photo"));
                let lines = job.failures.clone();
                let undo = (changed > 0).then_some(run.batch);
                let failed: Vec<PhotoId> =
                    run.photos.iter().copied().filter(|id| job.failed.contains(id)).collect();
                let photos = failed.iter().chain(&job.unready).copied().collect();
                let goes_on = undo;
                let again = Again {
                    wish: Wish { reference: run.reference, goes_on, ..run.wish.clone() },
                    photos: failed,
                    unready: job.unready.clone(),
                    ..Again::default()
                };
                let stopped = !rest.is_empty();
                let again = std::iter::once(again).chain(rest).collect();
                Some(Offer::Report(Report { title, lines, undo, photos, again, stopped }))
            }
        };
        let picture = run.kind.map_or(Picture::Workflow, Picture::Step);
        self.ended(job.id, picture, run.name.clone(), about.clone(), failed > 0, offer.clone());
        if undo != offer
            && let Some(ended) = self.jobs.ended.front_mut()
        {
            ended.undo = (changed > 0).then_some(run.batch);
        }
        // What took no time was said when it was done.
        // The open list says the same.
        let is_told = self.model.borrow().show_activity && failed == 0;
        if (job.edited > 0 || job.prepared > 0 || stopped) && !is_told {
            self.say(format!("{}: {}", run.name, lower(&about)), failed > 0);
            if let Some(status) = &mut self.status {
                status.offer = offer;
            }
        }
        drop(job);
        if let Some(batch) = export.filter(|_| !photos.is_empty()) {
            self.export_planned(&photos, batch, &Arc::new(Run { spared, ..(*run).clone() }));
        }
    }

    /// Tells why something was not done, and keeps the offer to do it in the list.
    pub(super) fn put_off(&mut self, name: &str, why: &str, offer: Offer) {
        let mut letters = why.chars();
        let first = letters.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
        let about = first + letters.as_str();
        self.ended(JOBS, Picture::Workflow, name.into(), about, false, Some(offer.clone()));
        self.offer(format!("“{name}” {why}"), offer);
    }

    /// Puts something that is over into the list of activities.
    pub(super) fn ended(
        &mut self,
        id: i32,
        picture: Picture,
        name: String,
        about: String,
        is_problem: bool,
        offer: Option<Offer>,
    ) {
        self.jobs.made += 1;
        // Those that there is only one of need a number of their own from here on.
        let id = if id < JOBS { JOBS + self.jobs.made } else { id };
        self.jobs.ended.push_front(Ended {
            id,
            picture,
            name,
            about,
            is_problem,
            offer,
            undo: None,
        });
        // Whatever there still is something to do of stays.
        let ended = &mut self.jobs.ended;
        if ended.len() > REMEMBERED
            && let Some(at) = ended.iter().rposition(Ended::is_done).filter(|at| *at > 0)
        {
            ended.remove(at);
        }
    }

    pub fn is_working(&self) -> bool {
        !self.jobs.all.is_empty()
    }

    pub(super) fn works_for_long(&self) -> bool {
        self.jobs.all.iter().any(Job::is_going)
    }

    pub(super) fn stop_jobs(&mut self) {
        while !self.jobs.all.is_empty() {
            self.end_job(0, true);
        }
    }

    pub(super) fn pause_task(&mut self, id: i32) {
        if id == EXPORTS {
            return self.pause_exports();
        }
        if let Some(job) = self.jobs.all.iter_mut().find(|j| j.id == id) {
            job.paused = !job.paused;
        }
        self.work_on_jobs();
    }

    pub(super) fn stop_task(&mut self, id: i32) {
        match id {
            EXPORTS => self.cancel_exports(),
            MERGE => self.stop_merge(),
            CULLING => self.stop_culling(),
            CLEANING => self.stop_assist(),
            SMART | THUMBNAILS => self.stop_loader(),
            DOWNLOADS..IMPORTS => {
                let all = pm_ai::Models::all();
                if let Some(known) = all.get((id - DOWNLOADS) as usize) {
                    self.helpers.stop_download(Some(known.skill));
                }
            }
            IMPORTS..JOBS => self.stop_import((id - IMPORTS) as usize),
            _ => {
                if let Some(at) = self.jobs.all.iter().position(|j| j.id == id) {
                    self.end_job(at, true);
                }
            }
        }
    }

    pub(super) fn take_task_offer(&mut self, id: i32) {
        let ended = self.jobs.ended.iter_mut().find(|e| e.id == id);
        // A report can be read again and again.
        let offer = ended.and_then(|e| match e.offer {
            Some(
                Offer::Report(..) | Offer::ShowExported | Offer::Culling | Offer::ShowProblem(_),
            ) => e.offer.clone(),
            _ => e.offer.take(),
        });
        if let Some(offer) = offer {
            self.model.borrow_mut().show_activity = false;
            self.take(offer);
        }
    }

    pub(super) fn undo_task(&mut self, id: i32) {
        let ended = self.jobs.ended.iter().find(|e| e.id == id);
        if let Some(batch) = ended.and_then(|e| e.undo) {
            self.take(Offer::UndoBatch(batch));
        }
    }

    pub(super) fn forget_tasks(&mut self) {
        // What there still is to do is easily lost by mistake, so it goes last.
        let ended = &mut self.jobs.ended;
        if ended.iter().any(Ended::is_done) {
            ended.retain(|e| !e.is_done());
        } else {
            let mut model = self.model.borrow_mut();
            ended.drain(..).for_each(|e| e.left().iter().for_each(|again| model.give_up(again)));
        }
        self.work_changed();
    }

    /// Everything that goes on, then everything that has ended, the latest first.
    pub(super) fn tasks(&self) -> Vec<Task> {
        let usual = self.model.borrow().noise_seconds;
        let mut tasks: Vec<Task> = self.other_tasks();
        for job in &self.jobs.all {
            let (done, left) = job.work(usual);
            let edits_left = job.to_edit.len() + job.editing.len();
            let what = if edits_left > 0 {
                format!("{} of {} photos", job.edited, job.edited + edits_left)
            } else if job.gathers {
                "Getting started".into()
            } else {
                let all =
                    job.prepared + job.to_prepare.len() + usize::from(job.preparing.is_some());
                let doing = match job.run.kind {
                    Some(StepKind::Denoise) => "Removing noise",
                    _ => "Getting ready",
                };
                format!("{doing}: {} of {}", (job.prepared + 1).min(all), count(all, "photo"))
            };
            let going = job.is_going();
            let state = match (job.paused, going) {
                (true, _) => State::Paused,
                (_, true) => State::Going,
                _ => State::Waiting,
            };
            let about = match state {
                State::Paused => format!("Paused, {}", lower(&what)),
                State::Waiting => "Waiting for its turn".into(),
                _ => format!("{what}, {}", time_left(left)),
            };
            tasks.push(Task {
                id: job.id,
                picture: job.run.kind.map_or(Picture::Workflow, Picture::Step),
                name: job.run.name.clone(),
                about,
                share: done / (done + left).max(0.01),
                state,
                can_pause: true,
                can_stop: true,
                is_quiet: false,
                offer: None,
                can_undo: false,
            });
        }
        tasks.extend(self.jobs.ended.iter().map(|e| Task {
            id: e.id,
            picture: e.picture,
            name: e.name.clone(),
            about: e.about.clone(),
            share: 1.0,
            state: if e.is_problem { State::Problem } else { State::Done },
            can_pause: false,
            can_stop: false,
            is_quiet: false,
            offer: e.offer.clone(),
            can_undo: e.undo.is_some(),
        }));
        tasks
    }

    /// What goes on apart from work on many photos.
    fn other_tasks(&self) -> Vec<Task> {
        let model = self.model.borrow();
        let task = |id: i32, picture: Picture, name: String, about: String, share: f32| Task {
            id,
            picture,
            name,
            about,
            share,
            state: State::Going,
            can_pause: false,
            can_stop: true,
            is_quiet: false,
            offer: None,
            can_undo: false,
        };
        let percent = |share: f32| format!("{:.0}%", share * 100.0);
        let mut tasks = Vec::new();
        for (i, (quiet, done, total)) in self.importing().into_iter().enumerate() {
            let name = if quiet { "Reading the folder" } else { "Importing" };
            let about = format!("{done} of {}", count(total, "photo"));
            let share = done as f32 / total.max(1) as f32;
            let reading = task(IMPORTS + i as i32, Picture::Import, name.into(), about, share);
            tasks.push(Task { is_quiet: quiet, ..reading });
        }
        if self.is_exporting() {
            let (done, all, left) = self.export_progress();
            let share = (done as f32 + self.assist.export) / all.max(1) as f32;
            let paused = self.is_export_paused();
            let mut about = format!("{} of {}", (done + 1).min(all), count(all, "file"));
            if paused {
                about = format!("Paused after {done} of {}", count(all, "file"));
            } else if let Some(left) = left {
                about += &format!(", {}", time_left(left));
            }
            let state = if paused { State::Paused } else { State::Going };
            let export = task(EXPORTS, Picture::Export, "Exporting".into(), about, share);
            tasks.push(Task { state, can_pause: true, ..export });
        }
        if let Some((name, share)) = self.merge_activity() {
            tasks.push(task(MERGE, Picture::Merge, name.into(), percent(share), share));
        }
        if let Some((done, total)) = model.cull_form.going {
            let about = format!("{done} of {}", count(total, "photo"));
            let share = done as f32 / total.max(1) as f32;
            tasks.push(task(CULLING, Picture::Cull, "Looking at photos".into(), about, share));
        }
        if let Some(share) = self.cleaning_share() {
            let (name, about) =
                ("Removing noise", format!("The photo on screen, {}", percent(share)));
            let picture = Picture::Step(StepKind::Denoise);
            tasks.push(task(CLEANING, picture, name.into(), about, share));
        }
        for (i, known) in pm_ai::Models::all().iter().enumerate() {
            if let Some(share) = model.ai.coming(known.skill).share {
                let name = format!("Downloading “{}”", known.title);
                let id = DOWNLOADS + i as i32;
                tasks.push(task(id, Picture::Download, name, percent(share), share));
            }
        }
        if self.smart_left > 0 {
            let about = format!("{} left", count(self.smart_left, "photo"));
            tasks.push(task(SMART, Picture::Photos, "Smart previews".into(), about, 0.0));
        }
        // A few are ready before anyone has read this.
        if self.ahead_left > 100 {
            let about = format!("{} left", count(self.ahead_left, "photo"));
            let ahead = task(THUMBNAILS, Picture::Photos, "Thumbnails".into(), about, 0.0);
            tasks.push(Task { is_quiet: true, ..ahead });
        }
        tasks
    }
}

/// With a small letter, to go on after a colon.
fn lower(text: &str) -> String {
    let mut letters = text.chars();
    letters
        .next()
        .map_or(String::new(), |c| c.to_lowercase().collect::<String>() + letters.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(photos: &[i64]) -> Job {
        let photos: Vec<PhotoId> = photos.iter().copied().map(PhotoId).collect();
        let run = Run { photos: photos.clone(), ..Run::default() };
        Job {
            id: 1,
            run: Arc::new(run),
            began: Instant::now(),
            to_edit: photos.into(),
            editing: Vec::new(),
            edited: 0,
            light: None,
            gathers: false,
            to_prepare: VecDeque::new(),
            preparing: None,
            helped: None,
            prepared: 0,
            ready: 0,
            pace: [None; 2],
            is_noisy: false,
            failures: Vec::new(),
            failed: HashSet::new(),
            unready: Vec::new(),
            no_room: 0,
            passed: Default::default(),
            paused: false,
            stop: Arc::default(),
            export: Some(Arc::default()),
        }
    }

    #[test]
    fn only_noise_takes_as_long_as_noise() {
        let mut job = job(&[]);
        job.to_prepare = [1, 2].map(PhotoId).into();
        assert_eq!(job.work(30.0).1, 2.0 * FINDING);
        job.is_noisy = true;
        assert_eq!(job.work(30.0).1, 60.0);
        job.pace[1] = Some(20.0);
        assert_eq!(job.work(30.0).1, 40.0);
    }

    #[test]
    fn the_end_tells_of_all_photos_that_were_changed() {
        let mut job = job(&[]);
        assert_eq!(job.outcome(0), "Nothing was changed");
        (job.edited, job.prepared, job.ready) = (32, 3, 3);
        assert_eq!(job.outcome(32), "32 photos changed");
        // With noise to remove, all of them had to wait for the model.
        (job.edited, job.prepared, job.ready) = (2, 2, 1);
        assert_eq!(job.outcome(2), "1 photo ready");
        // They were changed at once, and only the model was left to do.
        (job.edited, job.prepared, job.ready) = (0, 4, 4);
        assert_eq!(job.outcome(4), "4 photos ready");
    }

    #[test]
    fn a_photo_rejected_by_mistake_still_has_its_turn() {
        let mut job = job(&[1, 2, 3]);
        job.pass_over(|id| id.0 == 1);
        assert_eq!(job.to_edit, [2, 3].map(PhotoId));
        assert!(!job.is_fine(PhotoId(1)));
        // Without being edited it must not become a file, even if it is stopped here.
        assert_eq!(job.left().iter().map(Again::count).collect::<Vec<_>>(), [2]);
        job.pass_over(|_| false);
        assert_eq!(job.to_edit, [2, 3, 1].map(PhotoId));
        assert!(job.passed[0].is_empty() && job.is_fine(PhotoId(1)));
    }
}
