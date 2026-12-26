//! Exports photos in the background, and says how that went.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use anyhow::ensure;
use pm_ai::needed;
use pm_catalog::{Notes, PhotoId, open_either};
use pm_engine::{Develop, Photo};
use pm_export::{
    Afterwards, Complete, Existing, ExportOptions, Exporter, Job, Made, Outcome, Output, Sidecar,
};

use pm_raw::RawPhoto;

use super::actions::choose_folder;
use super::jobs::EXPORTS;
use super::{App, Message, Status};
use crate::flow::Picture;
use crate::folders;
use crate::helpers::Helped;
use crate::model::{ExportBatch, ExportFile, ExportScope, Offer, Report, Run, Spared};

/// How the current batch of exports is going. Counted in files, of which there
/// can be several from each photo.
#[derive(Default)]
pub(super) struct Exports {
    pub total: usize,
    pub done: usize,
    failures: Vec<String>,
    /// The photos that they are about.
    failed: Vec<PhotoId>,
    spared: Spared,
    skipped: usize,
    several: bool,
    /// Made from smart previews.
    reduced: usize,
    /// The user has stopped them.
    stopped: bool,
    /// What to do with new files once all are there.
    to_show: Option<PathBuf>,
    to_open: Vec<(PathBuf, Vec<PathBuf>)>,
    /// When the first of them was begun, put off by however long they waited.
    began: Option<Instant>,
    paused: Option<Instant>,
    /// Photos to mark once their files are there.
    sealing: Vec<Sealing>,
}

/// What is still to come of an export that a workflow asked for.
struct Sealing {
    run: Arc<Run>,
    batch: Arc<ExportBatch>,
    /// How many files each photo still waits for. One that failed is not here.
    left: HashMap<PhotoId, usize>,
}

impl Exports {
    /// It was undone, so nothing more is to come of it.
    pub fn forget_run(&mut self, batch: u64) {
        self.sealing.retain(|s| s.run.batch != batch);
    }

    /// A file is there, or cannot be made. Returns the photo's workflow once that
    /// was the last of its files.
    fn seal(&mut self, photo: PhotoId, outcome: &Outcome) -> Option<Arc<Run>> {
        let is_from =
            |s: &&mut Sealing| s.batch.outputs.iter().any(|o| Arc::ptr_eq(o, &outcome.options));
        let sealing = self.sealing.iter_mut().find(is_from)?;
        let left = sealing.left.get_mut(&photo)?;
        *left -= 1;
        let is_done = *left == 0 && outcome.result.is_ok();
        if *left == 0 || outcome.result.is_err() {
            sealing.left.remove(&photo);
        }
        is_done.then(|| sealing.run.clone())
    }
}

fn photos(n: usize) -> String {
    if n == 1 { "1 photo".into() } else { format!("{n} photos") }
}

fn files(n: usize) -> String {
    if n == 1 { "1 file".into() } else { format!("{n} files") }
}

/// Shows where the system keeps its apps.
fn apps(dialog: rfd::FileDialog) -> rfd::FileDialog {
    if cfg!(target_os = "macos") {
        dialog.set_directory("/Applications")
    } else if cfg!(windows) {
        dialog.add_filter("Programs", &["exe"])
    } else {
        dialog
    }
}

impl App {
    pub(super) fn choose_export_folder(&mut self) -> bool {
        let start = {
            let model = self.model.borrow();
            model.export.folder.clone().or_else(|| model.folder())
        };
        let chosen = choose_folder("Export to", start.as_deref());
        let ok = chosen.is_some();
        if ok {
            self.model.borrow_mut().export.folder = chosen;
        }
        ok
    }

    pub(super) fn choose_export_file(&mut self, which: ExportFile) {
        let dialog = rfd::FileDialog::new();
        let dialog = match which {
            ExportFile::Profile | ExportFile::ProofProfile => {
                dialog.set_title("Colour profile").add_filter("ICC profiles", &["icc", "icm"])
            }
            ExportFile::Logo => dialog
                .set_title("Picture for the watermark")
                .add_filter("Pictures", &["png", "jpg", "jpeg", "tif", "tiff"]),
            ExportFile::App => apps(dialog.set_title("Open exported photos in")),
            ExportFile::Editor => apps(dialog.set_title("App to edit photos in")),
        };
        let chosen = dialog.pick_file();
        self.model.borrow_mut().export_file_chosen(which, chosen);
    }

    /// Whether to go on, and what to do with files that are there already.
    fn ask_about_existing(&self, batch: &mut ExportBatch) -> bool {
        let there = self.model.borrow().in_the_way(batch);
        let mut answer = Existing::Rename;
        if there > 0 {
            const BOTH: &str = "Keep both";
            const REPLACE: &str = "Replace";
            const SKIP: &str = "Skip";
            let result = rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Warning)
                .set_title(format!("{} there already", files(there)))
                .set_description("Keep both, replace the old ones, or skip these photos?")
                .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
                    BOTH.into(),
                    REPLACE.into(),
                    SKIP.into(),
                ))
                .show();
            use rfd::MessageDialogResult as Answer;
            answer = match result {
                Answer::Yes => Existing::Rename,
                Answer::No => Existing::Overwrite,
                Answer::Custom(name) if name == BOTH => Existing::Rename,
                Answer::Custom(name) if name == REPLACE => Existing::Overwrite,
                Answer::Custom(name) if name == SKIP => Existing::Skip,
                Answer::Cancel => Existing::Skip,
                _ => return false,
            };
        }
        for options in &mut batch.outputs {
            if options.existing == Existing::Ask {
                Arc::make_mut(options).existing = answer;
            }
        }
        true
    }

    pub(super) fn export(&mut self, scope: ExportScope) {
        if self.model.borrow().export.folder.is_none() {
            let needed = self.model.borrow().export_outputs().iter().any(|o| o.folder.is_none());
            if needed && !self.choose_export_folder() {
                return;
            }
        }
        let (photos, mut batch, rejected) = {
            let model = self.model.borrow();
            if let Err(problem) = model.export_example() {
                drop(model);
                return self.say(problem, true);
            }
            let photos = model.photos_to_export(scope);
            let batch = model.export_batch(&photos, model.export_outputs());
            let rejected = model.photos_of(scope).len() - photos.len();
            (photos, batch, rejected)
        };
        if photos.is_empty() || !self.ask_about_existing(&mut batch) {
            return;
        }
        self.start_batch();
        self.exports.spared.rejected += rejected;
        {
            let mut model = self.model.borrow_mut();
            model.close_dialog();
            model.export_photos(&photos, Arc::new(batch));
        }
        self.save_session();
    }

    /// Names the files that a workflow makes, and asks what is still open. Nothing
    /// if the user would rather not.
    pub(super) fn plan_export(
        &mut self,
        photos: &[PhotoId],
        mut outputs: Vec<ExportOptions>,
    ) -> Option<Arc<ExportBatch>> {
        if outputs.iter().any(|o| o.folder.is_none()) {
            if self.model.borrow().export.folder.is_none() && !self.choose_export_folder() {
                return None;
            }
            for options in outputs.iter_mut().filter(|o| o.folder.is_none()) {
                options.folder.clone_from(&self.model.borrow().export.folder);
            }
        }
        let mut batch = self.model.borrow().export_batch(photos, outputs);
        self.ask_about_existing(&mut batch).then(|| Arc::new(batch))
    }

    pub(super) fn export_planned(
        &mut self,
        photos: &[PhotoId],
        batch: Arc<ExportBatch>,
        run: &Arc<Run>,
    ) {
        self.start_batch();
        self.exports.spared.rejected += run.spared.rejected;
        self.exports.spared.edited += run.spared.edited;
        if !run.seals.is_empty() {
            let left = photos.iter().map(|id| (*id, batch.outputs.len())).collect();
            self.exports.sealing.push(Sealing { run: run.clone(), batch: batch.clone(), left });
        }
        self.model.borrow_mut().export_photos(photos, batch);
    }

    /// Files that are done, all of them, and how many seconds are left if anyone
    /// can tell.
    pub(super) fn export_progress(&self) -> (usize, usize, Option<f32>) {
        let (done, total) = (self.exports.done, self.exports.total);
        let all = total + self.model.borrow().exports_pending();
        let spent = self.exports.began.map(|t| t.elapsed().as_secs_f32());
        let left = spent.filter(|_| done > 0).map(|s| s / done as f32 * (all - done) as f32);
        (done, all, left)
    }

    /// Starts counting afresh, unless there is still something to do.
    pub(super) fn start_batch(&mut self) {
        if !self.is_exporting() {
            self.exports = Exports::default();
        }
    }

    pub(super) fn export_photo(&mut self, photo: PhotoId, batch: &ExportBatch, first: bool) {
        let model = self.model.borrow();
        let Some(source) = model.library.path(photo) else { return };
        let Some(content) = model.library.file_of(photo).map(|f| f.facts.content) else { return };
        let Some(names) = batch.names.get(&photo) else { return };
        let outputs = batch.outputs.iter().zip(names);
        let outputs: Vec<_> = outputs
            .map(|(options, name)| Output { name: name.clone(), options: options.clone() })
            .collect();
        let about = model.about(photo);
        drop(model);
        let Some(settings) = self.model.borrow_mut().settings_for(photo) else { return };
        // Only copies of the photo itself have their edit next to them.
        let copied = outputs.iter().find(|o| !o.options.format.is_drawn());
        let sidecar = copied.and_then(|output| {
            let notes = self.notes(photo)?;
            let allowed = about.allowed(&output.options).unwrap_or_default();
            let words = pm_catalog::Words {
                title: allowed.title.into(),
                caption: allowed.caption.into(),
                creator: allowed.creator.into(),
                copyright: allowed.copyright.into(),
                copy_name: Default::default(),
            };
            let notes = Notes { words, keywords: allowed.keywords, ..notes };
            Some(Sidecar { text: notes.write_into(None).ok()?, name: pm_catalog::sidecar_of })
        });
        let (path, smart) = (source.clone(), self.smart.clone());
        let read = Box::new(move || Ok(open_either(&path, content, &smart)?.0));
        self.exports.total += outputs.len();
        self.exports.began.get_or_insert_with(Instant::now);
        self.exports.several |= outputs.len() > 1;
        let exporter = self.exporter.get_or_insert_with(|| {
            let send = self.send.clone();
            let done = move |outcome| send(Message::Exported(outcome));
            Exporter::new(&self.gpu, self.develop.clone(), done)
        });
        let complete = (!needed(&settings).is_empty()).then(|| {
            let (assistant, send) = (self.helpers.assistant.clone(), self.send.clone());
            let (stop, wanted) = (self.assist.exports.clone(), settings.clone());
            let now = stop.load(Ordering::Relaxed);
            Box::new(move |develop: &Develop, raw: &RawPhoto, photo: Photo| {
                let report = |share: f32| {
                    ensure!(stop.load(Ordering::Relaxed) == now, "it was stopped");
                    send(Message::Helped(Helped::Export(share)));
                    Ok(())
                };
                assistant.complete(develop, &content.0, raw, photo, &wanted, &report)
            }) as Complete
        });
        let tag = photo.0;
        let job = Job { tag, source, read, complete, settings, about, sidecar, outputs };
        if first { exporter.add_first(job) } else { exporter.add(job) }
    }

    pub(super) fn exported(&mut self, outcome: Outcome) {
        self.exports.done += 1;
        self.assist.export = 0.0;
        let photo = PhotoId(outcome.tag);
        if let Some(run) = self.exports.seal(photo, &outcome) {
            self.model.borrow_mut().mark_exported(&run, photo);
        }
        let handed = self.handed(&outcome.options);
        match outcome.result {
            Ok(Made::File(path)) => {
                self.exports.reduced += usize::from(outcome.reduced);
                match handed {
                    Some(photo) => self.add_made(&path, &[photo], None),
                    // So that it is not taken for a new photo in the library.
                    None => self.model.borrow_mut().library.note_export(&path),
                }
                match &outcome.options.afterwards {
                    Afterwards::Nothing => {}
                    Afterwards::Show => self.exports.to_show = Some(path.clone()),
                    Afterwards::OpenIn(app) => {
                        let open = &mut self.exports.to_open;
                        match open.iter_mut().find(|(a, _)| a == app) {
                            Some((_, files)) => files.push(path.clone()),
                            None => open.push((app.clone(), vec![path.clone()])),
                        }
                    }
                }
                self.last_export = Some(path);
            }
            Ok(Made::Skipped(_)) => self.exports.skipped += 1,
            // That is what was asked for, and no failure.
            Err(_) if self.exports.stopped => {
                self.exports.done -= 1;
                self.exports.total -= 1;
            }
            Err(e) => {
                self.exports.failures.push(format!("{}: {e:#}", folders::name(&outcome.source)));
                if self.exports.failed.last() != Some(&photo) {
                    self.exports.failed.push(photo);
                }
            }
        }
        self.finish_exports();
    }

    pub fn is_exporting(&self) -> bool {
        self.exports.done < self.exports.total || self.model.borrow().exports_pending() > 0
    }

    pub(super) fn is_export_paused(&self) -> bool {
        self.exporter.as_ref().is_some_and(Exporter::is_paused)
    }

    /// How many files are done, for the self-test.
    pub fn exported_files(&self) -> usize {
        self.exports.done
    }

    pub fn pause_exports(&mut self) {
        if let Some(exporter) = &self.exporter {
            exporter.pause(!exporter.is_paused());
            let exports = &mut self.exports;
            match exports.paused.take() {
                Some(since) => {
                    exports.began = exports.began.map(|began| began + since.elapsed());
                }
                None => exports.paused = Some(Instant::now()),
            }
        }
    }

    /// The photo in progress still finishes, and reports as usual.
    pub(super) fn cancel_exports(&mut self) {
        if !self.is_exporting() {
            return;
        }
        self.exports.stopped = true;
        self.model.borrow_mut().drop_pending_exports();
        if let Some(exporter) = &self.exporter {
            self.assist.exports.fetch_add(1, Ordering::Relaxed);
            self.exports.total -= exporter.cancel_waiting();
            exporter.pause(false);
        }
        self.finish_exports();
    }

    /// Says how it went, once nothing is left to do.
    fn finish_exports(&mut self) {
        if self.is_exporting() {
            return;
        }
        let Exports { done, failures, skipped, reduced, .. } = &self.exports;
        let (done, skipped, reduced) = (*done, *skipped, *reduced);
        let made = done - failures.len() - skipped;
        let mut there = match skipped {
            0 => String::new(),
            n => format!(", {n} skipped as they were there already"),
        };
        there += &self.exports.spared.text();
        let offer = (made > 0).then_some(Offer::ShowExported);
        // With several files from each photo, those are what was counted.
        let what = if self.exports.several { files } else { photos };
        if let Some(first) = failures.first() {
            let failed = failures.len();
            let about = format!("{} exported, {failed} failed{there}", what(made));
            let text = format!("{about}. {first}");
            let title = format!("{failed} of {} could not be exported", files(done));
            let photos = self.exports.failed.clone();
            let report = Report { photos, ..Report::new(title, failures.clone()) };
            let details = Some(Offer::Report(report.clone()));
            self.ended(EXPORTS, Picture::Export, "Export".into(), about, true, details);
            self.status = Some(Status { text, is_problem: true, until: None, offer });
            if failed > 1 {
                self.model.borrow_mut().report(report);
            }
        } else if done == 0 && self.exports.stopped {
            self.say("Stopped before anything was exported", false);
        } else if done > 0 {
            let smart = match reduced {
                0 => String::new(),
                1 if made == 1 => " from its smart preview, as the file is not there".into(),
                n if n == made => " from smart previews, as the files are not there".into(),
                n => format!(", {n} of them from smart previews, as those files are not there"),
            };
            let stopped = if self.exports.stopped { "Stopped. " } else { "" };
            let text = format!("{stopped}{} exported{smart}{there}", what(made));
            self.say(text.clone(), false);
            if let Some(status) = &mut self.status {
                status.offer.clone_from(&offer);
            }
            self.ended(EXPORTS, Picture::Export, "Export".into(), text, false, offer);
        }
        if self.self_test.is_some() {
            return;
        }
        let mut results = Vec::new();
        let to_show = self.exports.to_show.take();
        results.extend(to_show.as_deref().map(folders::reveal));
        let open = std::mem::take(&mut self.exports.to_open);
        results.extend(open.iter().map(|(app, files)| folders::open_in(app, files)));
        if let Some(Err(e)) = results.into_iter().find(Result::is_err) {
            self.say(format!("{e:#}"), true);
        }
    }
}
