//! Assisted culling: what to look for in which photos, and what was found. It
//! only ever makes suggestions. Nothing happens to a photo until the user says so.

use std::collections::HashMap;

use pm_ai::{ASSESSMENT, Skill, likeness};
use pm_catalog::{FileId, Flag, Looked, PhotoId};
use serde::{Deserialize, Serialize};

use super::ai::Then;
use super::{Action, Dialog, ExportScope, Model};

/// How much two photos have to look alike: loosely, normally or strictly.
pub const ALIKE: [f32; 3] = [0.75, 0.85, 0.93];

/// Photos further apart than this many seconds are not the same shot, however
/// much they look alike.
const SCENE: i64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CullOptions {
    pub soft: bool,
    /// Photos less sharp than this are out of focus, from 0 to 100.
    pub soft_below: u8,
    pub closed: bool,
    pub repeats: bool,
    /// A place in [`ALIKE`].
    pub alike: usize,
}

impl Default for CullOptions {
    fn default() -> Self {
        Self { soft: true, soft_below: 40, closed: true, repeats: false, alike: 1 }
    }
}

/// What the dialog shows.
#[derive(Clone, Debug, Default)]
pub struct CullForm {
    pub photos: Vec<PhotoId>,
    pub is_selection: bool,
    /// Those that a filter for flaws has nothing to say about.
    pub are_unseen: bool,
    /// Photos of the same place that the filter or a closed stack hides.
    pub hidden: usize,
    /// How many photos were looked at and how many there are, while that goes on.
    pub going: Option<(usize, usize)>,
    pub found: CullFound,
    found_from: Option<(u64, CullOptions)>,
    /// Comparing takes a while with thousands of photos.
    likeness: HashMap<(FileId, FileId), f32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CullFound {
    /// Files that nobody has looked at yet.
    pub unseen: Vec<FileId>,
    pub soft: Vec<PhotoId>,
    pub closed: Vec<PhotoId>,
    /// Shots of the same thing, each group with the best one first.
    pub groups: Vec<Vec<PhotoId>>,
    /// Everything that is ticked, without photos that someone has decided about.
    pub chosen: Vec<PhotoId>,
    /// How many were left out because they are picked, rated or edited, or are
    /// rejected already.
    pub spared: usize,
    pub rejected: usize,
}

impl CullFound {
    /// How many photos there are apart from the best ones.
    pub fn repeats(&self) -> usize {
        self.groups.iter().map(|g| g.len() - 1).sum()
    }
}

impl Model {
    pub(super) fn open_culling(&mut self) {
        if !self.has_or_ask(Skill::Cull, Then::Cull) {
            return;
        }
        let selected = self.photos_of(ExportScope::SelectedPhotos);
        let is_selection = selected.len() > 1;
        let photos = if is_selection { selected } else { self.photos.clone() };
        let hidden = match is_selection {
            true => 0,
            false => self.library.count(&self.query.source).saturating_sub(photos.len()),
        };
        if photos.is_empty() {
            return self.say("There are no photos here");
        }
        let going = self.cull_form.going;
        self.cull_form = CullForm { photos, is_selection, hidden, going, ..CullForm::default() };
        self.show_culling();
    }

    /// The photos that a filter for flaws leaves out only because nobody has looked at
    /// them yet.
    pub fn not_looked_at(&self) -> Vec<PhotoId> {
        if !self.filter_on || self.flaws_shown() == 0 {
            return Vec::new();
        }
        let mut query = self.query.clone();
        (query.filter.soft_below, query.filter.closed_eyes) = (None, false);
        let is_missing = |id: PhotoId| self.library.file_of(id).is_none_or(|f| f.missing);
        let mut photos = self.library.list(&query).photos;
        photos.retain(|id| self.looked(*id).is_none() && !is_missing(*id));
        photos
    }

    /// Opens the dialog for those.
    pub fn cull_unseen(&mut self) {
        let photos = self.not_looked_at();
        if photos.is_empty() || !self.has_or_ask(Skill::Cull, Then::Cull) {
            return;
        }
        let going = self.cull_form.going;
        self.cull_form = CullForm { photos, are_unseen: true, going, ..CullForm::default() };
        self.show_culling();
    }

    /// Opens the dialog for the same photos as before.
    pub fn show_culling(&mut self) {
        self.dialog = Some(Dialog::Culling);
        self.update_culling();
        self.dirty = true;
    }

    pub fn change_culling(&mut self, change: impl FnOnce(&mut CullOptions)) {
        change(&mut self.cull);
        self.cull.alike = self.cull.alike.min(ALIKE.len() - 1);
        self.dirty = true;
    }

    /// What a look at the photo has found, unless that was too long ago to count.
    pub fn looked(&self, id: PhotoId) -> Option<&Looked> {
        self.library.file_of(id)?.looked.as_deref().filter(|l| l.version == ASSESSMENT)
    }

    /// Whether the photo is out of focus, and whether someone's eyes are closed.
    pub fn flaws(&self, id: PhotoId) -> (bool, bool) {
        self.looked(id).map_or((false, false), |l| {
            (l.sharp.is_some_and(|s| s < self.cull.soft_below), l.closed > 0)
        })
    }

    /// The user has decided about this photo, or has worked on it by itself. What an
    /// import or a workflow did to all of them says nothing about any one.
    fn is_precious(&self, id: PhotoId) -> bool {
        let decided = |p: &pm_catalog::Photo| p.flag == Flag::Picked || p.rating > 0;
        self.library.photo(id).is_some_and(decided) || self.is_worked_on(id)
    }

    /// Brings what the dialog shows up to date.
    pub fn update_culling(&mut self) {
        let from = Some((self.library.revision, self.cull));
        if self.dialog != Some(Dialog::Culling) || self.cull_form.found_from == from {
            return;
        }
        let mut known = std::mem::take(&mut self.cull_form.likeness);
        let mut found =
            CullFound { groups: self.repeated_shots(&mut known), ..CullFound::default() };
        for id in &self.cull_form.photos {
            let Some(file) = self.library.file_of(*id) else { continue };
            if self.looked(*id).is_none() {
                if !file.missing && !found.unseen.contains(&file.id) {
                    found.unseen.push(file.id);
                }
                continue;
            }
            let (soft, closed) = self.flaws(*id);
            found.soft.extend(soft.then_some(*id));
            found.closed.extend(closed.then_some(*id));
        }
        let options = &self.cull;
        let ticked = |photos: &[PhotoId], on: bool| if on { photos.to_vec() } else { Vec::new() };
        let mut chosen = ticked(&found.soft, options.soft);
        chosen.extend(ticked(&found.closed, options.closed));
        for group in found.groups.iter().filter(|_| options.repeats) {
            chosen.extend(&group[1..]);
        }
        let wanted: std::collections::HashSet<PhotoId> = chosen.into_iter().collect();
        for id in self.cull_form.photos.iter().filter(|id| wanted.contains(id)) {
            if self.is_precious(*id) {
                found.spared += 1;
            } else if self.library.photo(*id).is_some_and(|p| p.flag == Flag::Rejected) {
                found.rejected += 1;
            } else {
                found.chosen.push(*id);
            }
        }
        self.cull_form.likeness = known;
        (self.cull_form.found, self.cull_form.found_from) = (found, from);
        self.dirty = true;
    }

    /// Photos taken one after the other of the same thing.
    fn repeated_shots(&self, known: &mut HashMap<(FileId, FileId), f32>) -> Vec<Vec<PhotoId>> {
        let shot = |id: &PhotoId| {
            let file = self.library.file_of(*id)?;
            // A virtual copy is the same photo again.
            let is_first = self.library.photo(*id)?.copy == 0;
            let look = &self.looked(*id).filter(|_| is_first)?.look;
            Some((&*file.facts.camera, file.facts.time(), file.id, *id, look))
        };
        let mut shots: Vec<_> = self.cull_form.photos.iter().filter_map(shot).collect();
        shots.sort_unstable_by_key(|(camera, time, file, ..)| (*camera, *time, *file));
        let enough = ALIKE[self.cull.alike];
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for (i, this) in shots.iter().enumerate() {
            let mut is_like = |other: usize, enough: f32| {
                let other = &shots[other];
                let near = other.0 == this.0 && this.1 - other.1 <= SCENE;
                near && {
                    let compare = || likeness(other.4, this.4);
                    *known.entry((other.2, this.2)).or_insert_with(compare) >= enough
                }
            };
            // The first one as well, or a slow turn would bring everything together.
            match groups.last_mut() {
                Some(group)
                    if is_like(group[group.len() - 1], enough)
                        && is_like(group[0], enough - 0.1) =>
                {
                    group.push(i);
                }
                _ => groups.push(vec![i]),
            }
        }
        groups.retain(|g| g.len() > 1);
        let best_first = |group: Vec<usize>| {
            let mut photos: Vec<PhotoId> = group.into_iter().map(|i| shots[i].3).collect();
            photos.sort_by_cached_key(|id| std::cmp::Reverse(self.worth(*id)));
            photos
        };
        groups.into_iter().map(best_first).collect()
    }

    /// Which of several shots is the best. What the user thinks of them counts
    /// first, then open eyes, and then how sharp they are.
    fn worth(&self, id: PhotoId) -> impl Ord + use<> {
        let (flag, stars) = self.library.photo(id).map_or((0, 0), |p| {
            let flag = match p.flag {
                Flag::Picked => 2,
                Flag::None => 1,
                Flag::Rejected => 0,
            };
            (flag, p.rating)
        });
        let looked = self.looked(id);
        let is_open = looked.is_some_and(|l| l.closed == 0);
        (flag, stars, self.is_edited(id), is_open, looked.and_then(|l| l.sharp))
    }

    /// Looks at the photos that nobody has looked at yet.
    pub fn look_at_photos(&mut self) {
        if self.cull_form.going.is_none() && !self.cull_form.found.unseen.is_empty() {
            self.cull_form.going = Some((0, self.cull_form.found.unseen.len()));
            self.actions.push(Action::LookAt(self.cull_form.found.unseen.clone()));
            self.dirty = true;
        }
    }

    /// Selects what was found, to see it before anything is done with it.
    pub fn select_found(&mut self) {
        let chosen = std::mem::take(&mut self.cull_form.found.chosen);
        self.close_dialog();
        match self.select_photos(&chosen) {
            0 => {}
            1 => self.say("1 photo is selected. X rejects it"),
            n => self.say(format!("{n} photos are selected. X rejects them")),
        }
    }

    pub fn stack_found(&mut self) {
        let groups = std::mem::take(&mut self.cull_form.found.groups);
        self.close_dialog();
        self.step("Stack similar shots", |l| {
            for group in &groups {
                l.make_stack(group);
            }
        });
        match groups.len() {
            0 => {}
            1 => self.offer_undo("1 stack made, with the best shot on top".into()),
            n => self.offer_undo(format!("{n} stacks made, each with the best shot on top")),
        }
    }

    pub fn reject_found(&mut self) {
        let chosen = std::mem::take(&mut self.cull_form.found.chosen);
        self.close_dialog();
        self.step("Reject", |l| l.change_all(&chosen, |p| p.flag = Flag::Rejected));
        match chosen.len() {
            0 => {}
            1 => self.offer_undo("1 photo rejected".into()),
            n => self.offer_undo(format!("{n} photos rejected")),
        }
    }

    /// What the filter bar can look for: nothing special, photos out of focus, closed
    /// eyes, or either of them.
    pub fn look_for_flaws(&mut self, which: usize) {
        let below = Some(self.cull.soft_below);
        self.change_filter(|f| {
            (f.soft_below, f.closed_eyes) = match which {
                1 => (below, false),
                2 => (None, true),
                3 => (below, true),
                _ => (None, false),
            };
        });
        self.mention_unseen();
    }

    /// Says so if a filter for flaws leaves out photos only because nobody has looked at them
    /// yet. If nothing is found at all, that is written in place of the photos.
    pub(super) fn mention_unseen(&mut self) {
        let unseen = self.not_looked_at().len();
        if unseen > 0 && !self.photos.is_empty() {
            let text = match unseen {
                1 => "One photo here has not been analysed yet".into(),
                n => format!("{n} photos here have not been analysed yet"),
            };
            self.actions.push(Action::Say { text, offer: Some(super::Offer::CullUnseen) });
        }
    }
}
