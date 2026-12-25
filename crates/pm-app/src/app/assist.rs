//! Brings the photos on screen to what their settings ask of trained models.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use pm_ai::{Skill, needed, skills};
use pm_catalog::{FileId, PhotoId};
use pm_edit::Find;
use pm_engine::{Removal, needs_detail};

use super::App;
use crate::helpers::{Found, HelpJob, Helped, Need};
use crate::model::{Compare, Model, Offer};

/// Something that a helper is at.
pub(super) struct Asked {
    number: u64,
    file: FileId,
    need: Need,
    share: f32,
}

#[derive(Default)]
pub(super) struct Assist {
    /// By thread, as in [`Need::side`].
    asked: [Option<Asked>; 2],
    /// The photo whose missing models were mentioned last, and which ones.
    told: Option<(PhotoId, Vec<Skill>)>,
    /// What was got ready last, for the tool in hand.
    ready: Option<(Skill, FileId)>,
    /// How far the photo is that is being exported.
    pub export: f32,
    /// The list of models is open.
    pub listed: bool,
    /// Goes up when exports are cancelled, so that work for them stops.
    pub exports: Arc<AtomicU64>,
}

/// What did not work for a photo, or was stopped, so that it is not tried again
/// right away.
#[derive(Default)]
pub(super) struct Refused {
    finds: Vec<Find>,
    fills: Vec<Removal>,
    clean: bool,
}

fn doing(need: &Need) -> &'static str {
    let finds = match need {
        Need::Maps(finds) => finds,
        Need::Fills(_) => return "Filling the place",
        Need::Clean => return "Removing noise",
    };
    match finds.last() {
        Some(Find::Subject) => "Finding the subject",
        Some(Find::Sky) => "Finding the sky",
        Some(Find::People(_)) => "Finding people",
        Some(Find::Object { .. }) => "Finding the object",
        _ => "Telling near from far",
    }
}

fn not_found(find: &Find) -> &'static str {
    match find {
        Find::Subject => "Nothing stands out as the subject. Try Object, and click what you mean.",
        Find::Sky => "There seems to be no sky in this photo.",
        Find::People(parts) if parts.is_empty() => "Nobody was found in this photo.",
        Find::People(_) => "Nothing of that was found in this photo.",
        _ => "Nothing was found there. Try a box around it.",
    }
}

fn quoted(skills: &[Skill]) -> String {
    let names: Vec<_> = skills.iter().map(|s| format!("“{}”", s.model().title)).collect();
    names.join(" and ")
}

/// The photos in view, the one being edited first.
fn in_view(model: &Model) -> Vec<(PhotoId, FileId)> {
    if !model.screen.shows_photo() {
        return Vec::new();
    }
    let other = match model.compare {
        Compare::Reference(other) => Some(other),
        _ => None,
    };
    let ids = [model.current(), other].into_iter().flatten();
    ids.filter_map(|id| Some((id, model.library.photo(id)?.file))).collect()
}

impl App {
    /// Asks for whatever is missing, and stops work that nobody needs any more.
    pub(super) fn assist(&mut self) {
        self.follow_denoise();
        let mut wanted: [Option<(FileId, Need)>; 2] = [None, None];
        let mut missing = Vec::new();
        let model = self.model.borrow();
        let in_view = in_view(&model);
        for (id, file) in &in_view {
            let Some(history) = model.documents.get(id).map(|d| &d.history) else { continue };
            let settings = &history.now;
            let Some(entry) = self.entries.get_mut(file) else { continue };
            let Some(photo) = &entry.photo else { continue };
            for skill in needed(settings) {
                let useless = skill == Skill::Denoise && !photo.is_mosaic();
                if !model.ai.has(skill) && !useless && !missing.contains(&skill) {
                    missing.push(skill);
                }
            }
            let mut finds = settings.finds();
            let has = |f: &pm_edit::Find| skills(f).iter().all(|s| model.ai.has(*s));
            finds.retain(|f| has(f) && !entry.refused.finds.contains(f));
            if wanted[0].is_none() && finds.iter().any(|f| !photo.has_map(f)) {
                wanted[0] = Some((*file, Need::Maps(finds)));
            }
            // Not while something is still being moved. One after the other, so that
            // each is seen as soon as it is there.
            let settled = history.steps()[history.position()].settings.spots == settings.spots;
            if wanted[0].is_none() && settled && model.ai.has(Skill::Remove) {
                let removals = photo.removals(settings);
                let is_missing =
                    |r: &Removal| !photo.has_fill(r) && !entry.refused.fills.contains(r);
                if let Some(first) = removals.iter().position(is_missing) {
                    let mut now = removals;
                    let mut at = 0..;
                    now.retain(|r| at.next().is_some_and(|i| i <= first) || photo.has_fill(r));
                    wanted[0] = Some((*file, Need::Fills(now)));
                }
            }
            if settings.denoise <= 0.0 {
                entry.refused.clean = false;
            } else if wanted[1].is_none()
                && photo.is_mosaic()
                && photo.clean().is_none()
                && !entry.refused.clean
                && model.ai.has(Skill::Denoise)
            {
                wanted[1] = Some((*file, Need::Clean));
            }
        }
        let current = in_view.first().map(|(id, _)| *id);
        let is_asking = model.dialog.is_some();
        let changed = model.ai.missing != missing;
        let at_hand = model.skill_at_hand().zip(in_view.first().map(|(_, file)| *file));
        drop(model);

        // Not for a photo that is still loading: the next look finds it.
        if self.assist.ready != at_hand {
            let ready = at_hand.filter(|(skill, file)| self.get_ready(*skill, *file).is_some());
            self.assist.ready = ready.or(self.assist.ready.filter(|_| at_hand.is_some()));
        }

        for (side, wanted) in wanted.into_iter().enumerate() {
            let same = match (&self.assist.asked[side], &wanted) {
                (Some(asked), Some((file, need))) => asked.file == *file && asked.need == *need,
                (None, None) => true,
                _ => false,
            };
            if same {
                continue;
            }
            self.helpers.stop(side);
            self.assist.asked[side] = wanted.and_then(|(file, need)| self.ask(file, need));
            self.model.borrow_mut().dirty = true;
        }
        let busy = self.assist.asked.iter().flatten().next();
        let busy = busy.map(|a| (doing(&a.need).to_owned(), a.share));
        let mut model = self.model.borrow_mut();
        model.ai.busy = busy;
        if changed {
            model.ai.missing.clone_from(&missing);
            model.dirty = true;
        }
        drop(model);
        let Some(current) = current.filter(|_| !missing.is_empty()) else { return };
        let told = (current, missing);
        if !is_asking && self.assist.told.as_ref() != Some(&told) {
            let text = format!("This photo needs {}, to be downloaded once.", quoted(&told.1));
            self.assist.told = Some(told);
            self.say(text, false);
            if let Some(status) = &mut self.status {
                (status.offer, status.until) = (Some(Offer::GetModel), None);
            }
        }
    }

    /// Has a helper prepare what a tool is about to need of a photo.
    fn get_ready(&self, skill: Skill, file: FileId) -> Option<()> {
        let content = self.model.borrow().library.file(file)?.facts.content;
        let photo = self.entries.get(&file)?.photo.as_ref()?.share();
        self.helpers.get_ready(skill, content, photo);
        Some(())
    }

    fn ask(&self, file: FileId, need: Need) -> Option<Asked> {
        let model = self.model.borrow();
        let path = model.library.file_path(file)?;
        let content = model.library.file(file)?.facts.content;
        let photo = self.entries.get(&file)?.photo.as_ref()?.share();
        let number = self.helpers.ask(HelpJob { path, content, photo, need: need.clone() });
        Some(Asked { number, file, need, share: 0.0 })
    }

    /// Shows as much of the noise as the settings say. Mixing it in again takes a
    /// moment on the graphics chip, so it can follow the slider.
    fn follow_denoise(&mut self) {
        let mut model = self.model.borrow_mut();
        let comparing = model.compare == Compare::Before;
        let zoomed = model.placement().is_some_and(|p| needs_detail(p.zoom));
        for (id, file) in in_view(&model) {
            let Some(settings) = model.documents.get(&id).map(|d| &d.history.now) else { continue };
            let amount = settings.denoise / 100.0;
            let Some(entry) = self.entries.get_mut(&file) else { continue };
            let Some(photo) = &mut entry.photo else { continue };
            let Some(clean) = photo.clean() else { continue };
            if (photo.denoised() - amount).abs() > 1e-4 {
                self.spare_detail = photo.take_detail().or(self.spare_detail.take());
                **photo = self.develop.denoised(photo, &clean, amount, false);
                model.dirty = true;
            }
            // The photo before any edit still has its noise.
            if !comparing || amount == 0.0 {
                entry.noisy = None;
                continue;
            }
            let noisy = entry.noisy.get_or_insert_with(|| {
                model.dirty = true;
                Box::new(self.develop.denoised(photo, &clean, 0.0, false))
            });
            if zoomed && !noisy.has_detail() {
                self.develop.add_detail(noisy, None);
                model.dirty = true;
            }
        }
    }

    pub fn helped(&mut self, helped: Helped) {
        match helped {
            Helped::Share(number, share) => {
                let asked = self.assist.asked.iter_mut().flatten();
                if let Some(asked) = asked.into_iter().find(|a| a.number == number) {
                    asked.share = share;
                }
            }
            Helped::Export(share) => self.assist.export = share,
            Helped::Done(number, result) => {
                let mut asked = self.assist.asked.iter_mut();
                if let Some(asked) = asked.find_map(|a| a.take_if(|a| a.number == number)) {
                    self.helped_with(asked, result);
                }
            }
            Helped::Model(skill, share) => self.model.borrow_mut().model_progress(skill, share),
            Helped::ModelDone(skill, problem) => {
                self.look_for_models();
                self.model.borrow_mut().model_arrived(skill, problem);
                for entry in self.entries.values_mut() {
                    entry.refused = Refused::default();
                }
                self.thumbs.doubt();
                self.model.borrow_mut().dirty = true;
            }
        }
    }

    fn helped_with(&mut self, asked: Asked, result: anyhow::Result<Found>) {
        let Some(entry) = self.entries.get_mut(&asked.file) else { return };
        let Some(photo) = &mut entry.photo else { return };
        let result = match result {
            Ok(Found::Clean(clean)) => {
                // `follow_denoise` sets the right amount.
                let detail = photo.take_detail();
                **photo = self.develop.denoised(photo, &clean, 1.0, false);
                self.spare_detail = detail.or(self.spare_detail.take());
                Ok(())
            }
            Ok(Found::Maps(maps)) => {
                let new = maps.iter().filter(|(what, _)| !photo.has_map(what));
                let blank = new.into_iter().find(|(_, map)| map.is_blank());
                let blank = blank.map(|(what, _)| not_found(what));
                let result = self.develop.set_maps(photo, maps);
                if let Some(text) = blank.filter(|_| self.model.borrow().mask_tool().is_some()) {
                    self.say(text, false);
                }
                result
            }
            Ok(Found::Fills(fills)) => self.develop.set_fills(photo, fills),
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            self.refuse(&asked);
            self.say(format!("{} did not work: {e:#}", doing(&asked.need)), true);
        }
        self.model.borrow_mut().dirty = true;
    }

    fn refuse(&mut self, asked: &Asked) {
        let Some(entry) = self.entries.get_mut(&asked.file) else { return };
        match &asked.need {
            Need::Clean => entry.refused.clean = true,
            Need::Fills(removals) => entry.refused.fills.extend(removals.iter().cloned()),
            Need::Maps(finds) => {
                let photo = entry.photo.as_ref();
                let lost = finds.iter().filter(|f| photo.is_none_or(|p| !p.has_map(f)));
                entry.refused.finds.extend(lost.cloned());
            }
        }
    }

    /// Stops what models are doing for the photos on screen and for exports.
    pub(super) fn stop_assist(&mut self) {
        for side in 0..2 {
            if let Some(asked) = self.assist.asked[side].take() {
                self.helpers.stop(side);
                self.refuse(&asked);
            }
        }
        self.helpers.stop_download(None);
        self.assist.exports.fetch_add(1, Ordering::Relaxed);
    }

    /// Sees which models are there.
    pub fn look_for_models(&mut self) {
        let models = self.helpers.assistant.runtime.models();
        let all = pm_ai::Models::all().iter().map(|m| m.skill);
        self.model.borrow_mut().ai.ready = all.filter(|s| models.has(*s)).collect();
    }

    /// Lets go of all models and says where they are, for the self-test.
    pub fn put_models_away(&self) -> PathBuf {
        self.helpers.assistant.rest();
        self.helpers.assistant.runtime.models().folder().to_owned()
    }

    pub(super) fn delete_model(&mut self, skill: Skill) {
        self.helpers.assistant.rest();
        let result = self.helpers.assistant.runtime.models().delete(skill);
        self.look_for_models();
        if let Err(e) = result {
            self.say(format!("{e:#}"), true);
        }
    }

    /// What the models are doing, and how far it is.
    pub(super) fn assist_activity(&self) -> Vec<(String, f32)> {
        let model = self.model.borrow();
        let with = |text: &str, share: f32| (format!("{text} {:.0}%", share * 100.0), share);
        let mut all: Vec<_> = self
            .assist
            .asked
            .iter()
            .flatten()
            .map(|a| match a.need {
                // These are quick, and nobody can tell how long they take.
                Need::Maps(_) | Need::Fills(_) => (doing(&a.need).to_owned(), a.share),
                Need::Clean => with(doing(&a.need), a.share),
            })
            .collect();
        for known in pm_ai::Models::all() {
            if let Some(share) = model.ai.coming(known.skill).share {
                all.push(with(&format!("Downloading “{}”", known.title), share));
            }
        }
        all
    }

    /// Whether the photos in view look as their settings say, for the self-test.
    pub fn is_assisted(&self) -> bool {
        self.assist.asked.iter().all(Option::is_none)
    }
}
