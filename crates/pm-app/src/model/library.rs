//! The library: what is listed, culling, collections, keywords and stacks, and
//! taking any of it back.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use pm_catalog::{
    Collection, CollectionId, FileId, Flag, KeywordId, Kind, Label, Listing, PhotoId, QUICK, Query,
    Source, Step, look_of,
};
use pm_edit::{History, Settings};
use serde::{Deserialize, Serialize};

use super::{Action, Change, Compare, Dialog, Document, Model, Shot, Tool};
use crate::commands::Command;
use crate::flow::count;

/// What fills the middle of the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Screen {
    #[default]
    Grid,
    /// One photo, for looking and choosing.
    Loupe,
    /// The best so far on the left, and the next one on the right.
    Compare,
    /// All the selected photos at once.
    Survey,
    Develop,
    /// Choosing what to bring in.
    Import,
}

impl Screen {
    /// Whether the RAW itself is drawn, rather than thumbnails.
    pub fn shows_photo(self) -> bool {
        matches!(self, Self::Loupe | Self::Compare | Self::Develop)
    }

    pub fn is_library(self) -> bool {
        matches!(self, Self::Grid | Self::Loupe | Self::Compare | Self::Survey)
    }
}

/// What goes to the bin along with some photos, and what stays.
#[derive(Debug, Default, PartialEq)]
pub struct ToBin {
    pub files: Vec<FileId>,
    /// Photos that only leave the library, as their file is still needed.
    pub copies: Vec<PhotoId>,
    /// JPEGs that go along, by the path of their RAW.
    pub beside: HashMap<PathBuf, Vec<PathBuf>>,
}

/// Something that was done and can be taken back.
#[derive(Debug)]
pub(super) enum Done {
    Library(Step),
    Together(Batch),
    /// The next step in one photo's own history.
    Edit(PhotoId),
}

/// Several photos changed at once, or one after the other in the background.
#[derive(Debug, Default)]
pub(super) struct Batch {
    pub number: u64,
    pub name: String,
    /// Ratings, labels and so on that changed along with them.
    pub notes: Option<Step>,
    /// It is part of an import.
    pub arrives: bool,
    /// With the step that each is at.
    pub photos: Vec<(PhotoId, usize)>,
}

impl Batch {
    /// The photos that are different now, whether by their settings or their marks.
    fn changed(&self) -> HashSet<PhotoId> {
        let edited = self.photos.iter().map(|(id, _)| *id);
        edited.chain(self.notes.iter().flat_map(Step::photos)).collect()
    }
}

/// Photos that were changed by hand while a batch was still to come to them, as they
/// were before that.
#[derive(Debug, Default)]
pub(super) struct Since {
    /// Once the batch has been stopped, the ones that it has not come to.
    pub only: Option<HashSet<PhotoId>>,
    pub before: HashMap<PhotoId, Settings>,
}

#[derive(Debug, Default)]
pub(super) struct Log {
    pub done: Vec<Done>,
    pub undone: Vec<Done>,
    /// Goes up whenever something is done or taken back.
    pub changes: u64,
}

/// Every star and flag is one, so that a long evening with thousands of photos
/// does not push out what was done to all of them before.
const LONGEST: usize = 5000;

impl Log {
    pub fn add(&mut self, done: Done) {
        self.changes += 1;
        self.undone.clear();
        self.done.push(done);
        if self.done.len() > LONGEST {
            self.done.remove(0);
        }
    }

    fn find(&self, number: u64) -> Option<usize> {
        self.done.iter().rposition(|d| matches!(d, Done::Together(b) if b.number == number))
    }

    /// The batch of this number, which starts afresh if it is not there.
    pub fn batch(&mut self, number: u64, name: &str) -> &mut Batch {
        let at = self.find(number).unwrap_or_else(|| {
            self.add(Done::Together(Batch { number, name: name.into(), ..Batch::default() }));
            self.done.len() - 1
        });
        match &mut self.done[at] {
            Done::Together(batch) => batch,
            _ => unreachable!("only batches are found"),
        }
    }

    /// The batch of this number becomes the latest, as there is more to come of it.
    pub fn go_on(&mut self, number: u64, name: &str) -> &mut Batch {
        if let Some(batch) = self.take(number) {
            self.add(batch);
        }
        self.batch(number, name)
    }

    /// Whether something was done after this batch to photos that it has changed.
    pub fn is_covered(&self, number: u64) -> bool {
        let Some(at) = self.find(number) else { return false };
        let Done::Together(batch) = &self.done[at] else { return false };
        let edited: HashSet<PhotoId> = batch.photos.iter().map(|(id, _)| *id).collect();
        let noted: HashSet<PhotoId> = batch.notes.iter().flat_map(Step::photos).collect();
        self.done[at + 1..].iter().any(|later| match later {
            Done::Edit(id) => edited.contains(id),
            Done::Library(step) => step.photos().any(|id| noted.contains(&id)),
            Done::Together(later) => {
                later.photos.iter().any(|(id, _)| edited.contains(id))
                    || later.notes.iter().flat_map(Step::photos).any(|id| noted.contains(&id))
            }
        })
    }

    /// Takes a batch out of the list.
    pub fn take(&mut self, number: u64) -> Option<Done> {
        self.find(number).map(|at| self.done.remove(at))
    }

    pub fn has(&self, number: u64) -> bool {
        self.find(number).is_some()
    }

    pub fn is_undone(&self, number: u64) -> bool {
        self.undone.iter().any(|d| matches!(d, Done::Together(b) if b.number == number))
    }

    /// How many photos a batch has changed. One that did nothing is forgotten.
    pub fn close(&mut self, number: u64) -> usize {
        let Some(at) = self.find(number) else { return 0 };
        let Done::Together(batch) = &self.done[at] else { return 0 };
        let count = batch.changed().len();
        if count == 0 && batch.notes.is_none() {
            self.done.remove(at);
        }
        count
    }
}

/// The most photos that are still large enough to tell apart.
pub const MOST_SURVEYED: usize = 24;

// What is listed.
impl Model {
    pub fn current(&self) -> Option<PhotoId> {
        self.photos.get(self.index).copied()
    }

    /// The selected photos in the order they are shown.
    pub fn selected(&self) -> Vec<PhotoId> {
        self.selection.iter().filter_map(|i| self.photos.get(*i).copied()).collect()
    }

    /// The photos an action is for: all the selected ones in the grid, and only
    /// the one on screen otherwise.
    pub fn targets(&self) -> Vec<PhotoId> {
        let all = matches!(self.screen, Screen::Grid | Screen::Survey) || self.syncs();
        if all && self.selection.len() > 1 {
            self.selected()
        } else {
            self.current().into_iter().collect()
        }
    }

    /// The photos that stars, flags and labels go to, or that leave the library. Among
    /// several that are being compared it is one, as the point is to tell them apart.
    pub fn marked(&self) -> Vec<PhotoId> {
        match self.screen {
            Screen::Survey => self.current().into_iter().collect(),
            _ => self.targets(),
        }
    }

    pub(super) fn syncs(&self) -> bool {
        self.auto_sync && self.screen == Screen::Develop
    }

    fn effective_query(&self) -> Query {
        let mut query = self.query.clone();
        if !self.filter_on {
            query.filter = Default::default();
        }
        query
    }

    pub fn is_outdated(&self) -> bool {
        self.listed != self.library.revision
    }

    /// Brings the list up to date if anything in the library has changed. A photo
    /// that is being looked at or edited stays, unless it was marked or taken away
    /// by hand: nobody wants it gone after the first slider.
    pub fn refresh(&mut self) {
        if self.is_outdated() {
            let stays = !std::mem::take(&mut self.may_leave) && self.screen.shows_photo();
            self.list_again(self.current().filter(|_| stays));
        }
    }

    /// Lists again, keeping the same photos selected as far as possible.
    pub fn relist(&mut self) {
        self.list_again(None);
    }

    fn list_again(&mut self, staying: Option<PhotoId>) {
        self.listed = self.library.revision;
        let Listing { mut photos, stacks, unfiltered } = self.library.list(&self.effective_query());
        self.staying = staying
            .filter(|id| self.library.photo(*id).is_some_and(|p| !p.removed))
            .filter(|id| !photos.contains(id));
        if let Some(id) = self.staying {
            // Right after the one that was before it.
            let earlier: HashSet<PhotoId> = self.photos[..self.index].iter().copied().collect();
            let at = photos.iter().rposition(|p| earlier.contains(p)).map_or(0, |at| at + 1);
            photos.insert(at, id);
        }
        (self.stacks, self.unfiltered) = (stacks, unfiltered);
        self.rearrange();
        self.dirty = true;
        if photos == self.photos {
            return;
        }
        let old = std::mem::replace(&mut self.photos, photos);
        let places: HashMap<PhotoId, usize> =
            self.photos.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        let kept: BTreeSet<usize> =
            self.selection.iter().filter_map(|i| places.get(old.get(*i)?).copied()).collect();
        // Without the current photo, the next one that is still there.
        let after = old.iter().skip(self.index).chain(old.iter().take(self.index).rev());
        let next = after.filter_map(|id| places.get(id).copied()).next().unwrap_or(0);
        let same = old.get(self.index) == self.photos.get(next) && !self.photos.is_empty();
        self.selection = kept;
        self.selection.insert(next);
        self.index = next;
        if same {
            if self.screen == Screen::Grid {
                self.scroll = self.scroll.min(self.scroll_end());
            }
            self.actions.push(Action::ViewChanged);
        } else {
            self.actions.push(Action::Show(next));
        }
    }

    /// Shows photos from somewhere else, starting with one of them if it is
    /// there.
    pub fn browse_source(&mut self, source: Source, photo: Option<PhotoId>) {
        self.finish_drag();
        self.query.source = source;
        let current = photo.or_else(|| self.current());
        self.compare = Compare::Nothing;
        self.listed = self.library.revision;
        let Listing { photos, stacks, unfiltered } = self.library.list(&self.effective_query());
        (self.photos, self.stacks, self.unfiltered) = (photos, stacks, unfiltered);
        self.rearrange();
        self.index = current.and_then(|c| self.photos.iter().position(|p| *p == c)).unwrap_or(0);
        self.selection = [self.index].into();
        self.scroll = 0.0;
        if matches!(self.screen, Screen::Compare | Screen::Survey | Screen::Import) {
            self.screen = Screen::Grid;
        }
        self.dirty = true;
        self.actions.push(Action::Show(self.index));
        if let Source::Folder(folder) = &self.query.source {
            self.actions.push(Action::CheckFolder(folder.clone()));
        }
        self.mention_unseen();
    }

    pub fn folder(&self) -> Option<PathBuf> {
        match &self.query.source {
            Source::Folder(folder) => Some(folder.clone()),
            _ => self.library.path(self.current()?)?.parent().map(Into::into),
        }
    }

    pub fn change_filter(&mut self, change: impl FnOnce(&mut pm_catalog::Filter)) {
        change(&mut self.query.filter);
        self.filter_on = true;
        self.relist();
    }

    /// The name of what is being shown.
    pub fn source_name(&self) -> String {
        match &self.query.source {
            Source::All => "All photos".into(),
            Source::LastImport => "Last import".into(),
            Source::Folder(path) => crate::folders::name(path),
            Source::Collection(id) => {
                self.library.collection(*id).map(|c| c.name.clone()).unwrap_or_default()
            }
        }
    }

    /// What to say when there is nothing in it: a title, and how photos get there.
    pub fn nothing_here(&self) -> (String, String) {
        let name = self.source_name();
        let (title, about) = match &self.query.source {
            Source::All | Source::LastImport => ("Nothing here yet".into(), String::new()),
            Source::Folder(_) => (
                format!("No photos in “{name}”"),
                "Photos that are added to this folder show up here by themselves.".into(),
            ),
            Source::Collection(id) => {
                let collection = self.library.collection(*id);
                let about = match collection.map(|c| &c.kind) {
                    Some(Kind::Smart(_)) => {
                        "Photos show up here as soon as they fit its rules.".into()
                    }
                    Some(Kind::Set) => "It shows whatever is in the collections inside it.".into(),
                    _ => match self.keymap.first(Command::Collect) {
                        key if *id == self.target_collection() && !key.is_empty() => {
                            format!("Press {key} on a photo, or drag photos onto it in the list.")
                        }
                        _ => "Drag photos onto it in the list on the left.".into(),
                    },
                };
                (format!("“{name}” is empty"), about)
            }
        };
        (title, about)
    }

    /// How many more photos the filter would find if it was not only for this place.
    pub fn found_elsewhere(&self) -> usize {
        let is_filtered = self.filter_on && !self.query.filter.is_empty();
        if is_filtered { self.library.found_elsewhere(&self.query) } else { 0 }
    }

    pub fn name_of(&self, id: PhotoId) -> String {
        let (Some(photo), Some(file)) = (self.library.photo(id), self.library.file_of(id)) else {
            return String::new();
        };
        match photo.copy {
            0 => file.name.to_string(),
            _ => format!("{} ({})", file.name, photo.words.copy_name),
        }
    }
}

// Edits, which are read when they are first needed.
impl Model {
    pub(super) fn shot_of(&self, id: PhotoId) -> Shot {
        let facts = self.library.file_of(id).map(|f| &f.facts);
        let finished = self.library.is_finished(id);
        facts.map_or_else(Shot::default, |f| Shot {
            camera: f.camera.to_string(),
            iso: f.iso,
            finished,
        })
    }

    /// Makes sure that a photo's edit is in memory. False if it cannot be read,
    /// in which case it must not be changed either.
    pub fn load_document(&mut self, id: PhotoId) -> bool {
        if self.documents.contains_key(&id) {
            return true;
        }
        let Some(photo) = self.library.photo(id) else { return false };
        if self.locked.contains_key(&id) {
            return false;
        }
        let saved = if photo.saved { (self.read_edit)(id) } else { Ok(None) };
        let shot = self.shot_of(id);
        let start = self.start_for(&shot);
        let (history, snapshots) = match saved {
            Ok(None) => (History::new("Original", start.clone()), Vec::new()),
            Ok(Some((edit, history))) => {
                let history = history.unwrap_or_else(|| {
                    let mut history = History::new("Original", start.clone());
                    history.now = edit.settings;
                    history.commit("Earlier edit", "", false);
                    history
                });
                (history, edit.snapshots)
            }
            Err(e) => {
                let reason = format!("{}: {e:#}", self.name_of(id));
                self.locked.insert(id, reason.clone());
                self.actions.push(Action::Warn(reason));
                return false;
            }
        };
        self.documents.insert(id, Document { history, snapshots, start, shot });
        true
    }

    /// A fingerprint of how a photo looks now, for its thumbnail.
    pub fn look(&self, id: PhotoId) -> u64 {
        match self.library.photo(id) {
            Some(photo) if photo.saved => photo.look,
            Some(_) => self.start_look(id),
            None => 0,
        }
    }

    /// How it looks before anyone has changed it.
    fn start_look(&self, id: PhotoId) -> u64 {
        if !self.presets.has_defaults() {
            return 0;
        }
        let shot = self.shot_of(id);
        if let Some(look) = self.start_looks.borrow().get(&shot) {
            return *look;
        }
        let look = look_of(&self.start_for(&shot), shot.finished);
        self.start_looks.borrow_mut().insert(shot, look);
        look
    }

    pub fn is_edited(&self, id: PhotoId) -> bool {
        match self.documents.get(&id) {
            Some(d) => d.history.now != d.start,
            None => {
                let saved = self.library.photo(id).filter(|p| p.saved);
                saved.is_some_and(|p| p.look != self.start_look(id))
            }
        }
    }

    /// Whether somebody has worked on this photo by itself, and not only on many of
    /// them at once.
    pub fn is_worked_on(&self, id: PhotoId) -> bool {
        self.is_edited(id)
            && self.library.photo(id).is_none_or(|p| ![p.made, p.arrived].contains(&p.look))
    }

    /// Whether it has changed since it came here.
    pub fn is_changed(&self, id: PhotoId) -> bool {
        self.is_edited(id) && self.library.photo(id).is_none_or(|p| p.look != p.arrived)
    }

    /// Settings to render a photo with, wherever they are.
    pub fn settings_for(&mut self, id: PhotoId) -> Option<Settings> {
        self.load_document(id).then(|| self.settings_of(id))
    }
}

// Changes to the library.
impl Model {
    /// Does something that can be undone, and says so if it went to more than
    /// the photo on screen.
    pub(super) fn step(&mut self, label: &str, change: impl FnOnce(&mut pm_catalog::Library)) {
        self.finish_drag();
        self.finish_pending();
        if let Some(step) = self.library.step(label, change) {
            self.log.add(Done::Library(step));
            self.may_leave = true;
            self.dirty = true;
        }
    }

    /// Changes the notes of the photos an action is for.
    fn mark(&mut self, label: &str, advance: bool, change: impl Fn(&mut pm_catalog::Photo) + Copy) {
        let targets = self.marked();
        self.menu = None;
        if targets.is_empty() {
            return;
        }
        // Outside the grid it goes on among the selected ones.
        let next = match self.screen {
            Screen::Grid => Some(self.index + 1),
            _ => self.neighbour(1),
        };
        let next = next.and_then(|i| self.photos.get(i)).copied();
        self.step(label, |l| l.change_all(&targets, change));
        if targets.len() > 1 {
            self.say(format!("{label}: {} photos", targets.len()));
        } else if self.screen.shows_photo() {
            self.say(label.to_owned());
        }
        if (advance || self.auto_advance) && targets.len() == 1 {
            // A filter may take the photo away, and then the next one is already
            // the current one.
            self.refresh();
            if let Some(at) = next.and_then(|n| self.photos.iter().position(|p| *p == n)) {
                self.actions.push(Action::Show(at));
                if self.screen == Screen::Grid {
                    self.selection = [at].into();
                }
            }
        }
    }

    pub fn rate(&mut self, stars: u8, advance: bool) {
        let label = match stars {
            0 => "No rating".into(),
            1 => "1 star".into(),
            n => format!("{n} stars"),
        };
        self.mark(&label, advance, |p| p.rating = stars.min(5));
    }

    pub fn flag(&mut self, flag: Flag, advance: bool) {
        let label = match flag {
            Flag::Picked => "Picked",
            Flag::None => "Flag removed",
            Flag::Rejected => "Rejected",
        };
        self.mark(label, advance, |p| p.flag = flag);
    }

    /// The same label again takes it away.
    pub fn label(&mut self, label: Label, advance: bool) {
        let all = self
            .marked()
            .iter()
            .all(|id| self.library.photo(*id).is_some_and(|p| p.label == label));
        let label = if all { Label::None } else { label };
        let name = if label == Label::None {
            "Label removed".into()
        } else {
            format!("{} label", label.name())
        };
        self.mark(&name, advance, |p| p.label = label);
    }

    /// Adds keywords as typed: several with commas between them, and `>` in
    /// front of what one belongs to, as in `Wellington > New Zealand`.
    pub fn add_keywords(&mut self, typed: &str) {
        let targets = self.targets();
        let paths = keyword_paths(typed);
        if targets.is_empty() || paths.is_empty() {
            return;
        }
        let mut used = Vec::new();
        self.step("Add keywords", |l| {
            for path in &paths {
                if let Some(keyword) = l.add_keyword(path) {
                    l.tag(&targets, keyword, true);
                    used.push(keyword);
                }
            }
        });
        used.into_iter().for_each(|k| self.used_keyword(k));
        self.keyword_search.clear();
    }

    pub fn tag(&mut self, keyword: KeywordId, on: bool) {
        let targets = self.targets();
        let label = if on { "Add keyword" } else { "Remove keyword" };
        self.step(label, |l| l.tag(&targets, keyword, on));
        if on {
            self.used_keyword(keyword);
        }
    }

    /// Adds the photos to a collection, or takes them out if all of them are in
    /// it already.
    pub fn toggle_collected(&mut self, collection: CollectionId) {
        let targets = self.marked();
        let Some(name) = self.library.collection(collection).map(|c| c.name.clone()) else {
            return;
        };
        let all = targets.iter().all(|id| self.library.is_in(collection, *id));
        let label = format!("{} “{name}”", if all { "Remove from" } else { "Add to" });
        self.step(&label, |l| l.collect(collection, &targets, !all));
        let count = match targets.len() {
            1 => "1 photo".into(),
            n => format!("{n} photos"),
        };
        let verb = if all { "taken out of" } else { "added to" };
        self.say(format!("{count} {verb} “{name}”"));
    }

    /// Puts photos that were dragged into a collection, if that is what they were
    /// dropped on.
    pub fn drop_photos(&mut self, on: Option<&Source>) {
        if let Some(Source::Collection(id)) = on
            && self.carrying().is_some()
        {
            self.collect_into(*id);
        }
    }

    /// Whether photos can be put there.
    pub fn takes_photos(&self, source: &Source) -> bool {
        matches!(source, Source::Collection(id)
            if self.library.collection(*id).is_some_and(|c| c.items().is_some()))
    }

    /// Adds the photos to a collection.
    pub fn collect_into(&mut self, collection: CollectionId) {
        let mut targets = self.targets();
        let Some(name) = self.library.collection(collection).map(|c| c.name.clone()) else {
            return;
        };
        targets.retain(|id| !self.library.is_in(collection, *id));
        let label = format!("Add to “{name}”");
        if targets.is_empty() {
            return self.say(format!("Already in “{name}”"));
        }
        self.step(&label, |l| l.collect(collection, &targets, true));
        let photos = crate::flow::count(targets.len(), "photo");
        self.offer_undo(format!("{photos} added to “{name}”"));
    }

    /// Takes everything out of a collection.
    pub(super) fn empty_collection(&mut self, collection: CollectionId) {
        let Some(found) = self.library.collection(collection) else { return };
        let items: Vec<PhotoId> = found.items().into_iter().flatten().copied().collect();
        let name = found.name.clone();
        self.step("Empty collection", |l| l.collect(collection, &items, false));
        self.offer_undo(format!("“{name}” emptied. The photos are still in the library."));
    }

    /// Where B puts photos.
    pub fn target_collection(&self) -> CollectionId {
        let chosen = self.library.setting("target").and_then(|v| v.parse().ok()).map(CollectionId);
        let manual = |id: &CollectionId| {
            let collection = self.library.collection(*id);
            collection.is_some_and(|c| matches!(c.kind, Kind::Manual(_)))
        };
        chosen.filter(manual).unwrap_or(QUICK)
    }

    pub fn save_collection(&mut self, id: Option<CollectionId>, name: &str, kind: Kind) {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return self.say("Give it a name first");
        }
        let mut made = id;
        // Inside the set that is being shown, if it is one.
        let parent = match &self.query.source {
            Source::Collection(c) => self.library.collection(*c).and_then(|c| match c.kind {
                Kind::Set => Some(c.id),
                _ => c.parent,
            }),
            _ => None,
        };
        let photos = if matches!(kind, Kind::Manual(_)) && id.is_none() && self.collect_selected {
            self.targets()
        } else {
            Vec::new()
        };
        let label = if id.is_some() { "Change collection" } else { "New collection" };
        self.step(label, |l| match id.and_then(|id| l.collection(id)).cloned() {
            Some(old) => l.change_collection(Collection { name, kind, ..old }),
            None => {
                let new = l.add_collection(&name, parent, kind);
                l.collect(new, &photos, true);
                made = Some(new);
            }
        });
        self.dialog = None;
        if let Some(id) = made.filter(|_| self.screen.is_library()) {
            self.browse_source(Source::Collection(id), None);
        }
    }

    pub fn remove_collection(&mut self, id: CollectionId) {
        let Some(name) = self.library.collection(id).map(|c| c.name.clone()) else { return };
        self.step("Delete collection", |l| l.remove_collection(id));
        self.offer_undo(format!("“{name}” deleted. The photos are still in the library."));
        if self.query.source == Source::Collection(id) {
            self.browse_source(Source::All, None);
        }
    }

    /// Takes photos out of the collection being shown, or else out of the
    /// library. The files stay where they are.
    pub fn remove_photos(&mut self) {
        let targets = self.marked();
        if targets.is_empty() {
            return;
        }
        let count = match targets.len() {
            1 => "1 photo".into(),
            n => format!("{n} photos"),
        };
        if let Source::Collection(id) = self.query.source {
            let manual = self.library.collection(id).is_some_and(|c| c.items().is_some());
            if manual {
                self.step("Remove from collection", |l| l.collect(id, &targets, false));
                return self.offer_undo(format!("{count} taken out of the collection"));
            }
            // Taking them out of here is all that was meant, and that cannot be done.
            let name = self.source_name();
            let text = format!("“{name}” fills itself, so nothing can be taken out of it by hand");
            let offer = Some(super::Offer::FromLibrary(targets));
            return self.actions.push(Action::Say { text, offer });
        }
        self.remove_from_library(&targets);
    }

    pub fn remove_from_library(&mut self, photos: &[PhotoId]) {
        self.step("Remove from library", |l| l.change_all(photos, |p| p.removed = true));
        let count = crate::flow::count(photos.len(), "photo");
        self.offer_undo(format!("{count} removed from the library. The files were not touched."));
    }

    /// Takes everything in a folder out of the library. The files stay.
    pub fn remove_folder(&mut self, folder: &std::path::Path) {
        let inside: std::collections::HashSet<_> = self
            .library
            .folders()
            .filter(|(_, p)| p.starts_with(folder))
            .map(|(id, _)| id)
            .collect();
        let photos = self.library.live().filter(|(_, f)| inside.contains(&f.folder));
        let photos: Vec<PhotoId> = photos.map(|(p, _)| p.id).collect();
        self.step("Remove folder", |l| l.change_all(&photos, |p| p.removed = true));
        let name = crate::folders::name(folder);
        self.offer_undo(format!("“{name}” removed from the library. The files were not touched."));
        if matches!(&self.query.source, Source::Folder(f) if f.starts_with(folder)) {
            self.browse_source(Source::All, None);
        }
    }

    /// Takes out virtual copies whose file is still needed.
    pub fn remove_copies(&mut self, copies: &[PhotoId]) {
        self.step("Remove virtual copies", |l| l.change_all(copies, |p| p.removed = true));
    }

    /// Takes out the rejected photos, perhaps with their files.
    pub fn remove_rejected(&mut self, files: bool) {
        self.dialog = None;
        let rejected = self.rejected();
        if files {
            self.actions.push(Action::DeleteFiles(rejected));
        } else {
            let count = rejected.len();
            self.step("Remove rejected", |l| l.change_all(&rejected, |p| p.removed = true));
            let photos = if count == 1 { "1 photo".into() } else { format!("{count} photos") };
            self.offer_undo(format!("{photos} removed from the library"));
        }
    }

    /// Shows some photos in the grid and selects them, in the whole library if not all
    /// of them are on show here. Returns how many that are.
    pub fn select_photos(&mut self, photos: &[PhotoId]) -> usize {
        self.show_screen(Screen::Grid);
        self.refresh();
        let wanted: HashSet<_> = photos.iter().collect();
        let places = |m: &Self| -> BTreeSet<usize> {
            let shown = m.photos.iter().enumerate();
            shown.filter(|(_, id)| wanted.contains(id)).map(|(i, _)| i).collect()
        };
        let mut found = places(self);
        if found.len() < wanted.len() {
            self.query.filter = Default::default();
            self.browse_source(Source::All, None);
            found = places(self);
        }
        let Some(first) = found.first().copied() else {
            self.say("These photos are not in the library any more");
            return 0;
        };
        self.selection = found;
        self.actions.push(Action::Show(first));
        self.dirty = true;
        self.selection.len()
    }

    /// Keeps in mind which photos are selected, if there are several. One click is
    /// enough to lose a selection that took minutes.
    pub fn note_selection(&mut self) {
        if self.selection.len() > 1 && self.selection != self.many.0 {
            self.many = (self.selection.clone(), self.selected());
        }
    }

    pub(super) fn select_previous(&mut self) {
        let before: HashSet<PhotoId> = self.many.1.iter().copied().collect();
        if before.is_empty() {
            return self.say("No other photos were selected before");
        }
        let shown = self.photos.iter().enumerate();
        let places: BTreeSet<usize> =
            shown.filter(|(_, id)| before.contains(id)).map(|(i, _)| i).collect();
        let Some(first) = places.first().copied() else {
            return self.say("None of the photos that were selected before are on show here");
        };
        let missing = before.len() - places.len();
        if !places.contains(&self.index) {
            self.actions.push(Action::Show(first));
        }
        self.selection = places;
        self.dirty = true;
        let selected = count(self.selection.len(), "photo");
        self.say(match missing {
            0 => format!("{selected} selected again"),
            n => format!("{selected} selected again, {n} more are not on show here"),
        });
    }

    /// What goes to the bin with these photos. A file that another photo is made from
    /// stays, such as when only a virtual copy is rejected.
    pub fn files_to_bin(&self, photos: &[PhotoId]) -> ToBin {
        let all: HashSet<PhotoId> = photos.iter().copied().collect();
        let is_live = |id: &PhotoId| self.library.photo(*id).is_some_and(|p| !p.removed);
        let mut bin = ToBin::default();
        let mut seen = HashSet::new();
        for id in photos {
            let Some(file) = self.library.photo(*id).map(|p| p.file) else { continue };
            let versions = self.library.versions(file);
            if versions.iter().any(|v| is_live(v) && !all.contains(v)) {
                bin.copies.push(*id);
            } else if seen.insert(file) {
                bin.files.push(file);
            }
        }
        // What a camera saved along with a RAW goes with it, or else it would turn up
        // as a new photo. What was exported from here stays.
        let paths: Vec<_> = bin.files.iter().filter_map(|f| self.library.file_path(*f)).collect();
        for (raw, mut beside) in pm_catalog::beside_raw(&paths) {
            beside.retain(|path| !self.library.is_export(path) && self.library.at(path).is_none());
            if !beside.is_empty() {
                bin.beside.insert(raw, beside);
            }
        }
        bin
    }

    /// Photos marked as rejected in the folder or collection being shown, also
    /// those that a filter or a closed stack hides.
    pub fn rejected(&self) -> Vec<PhotoId> {
        let inside = self.library.inside(&self.query);
        inside.filter(|p| p.flag == Flag::Rejected).map(|p| p.id).collect()
    }

    pub fn virtual_copy(&mut self) {
        let targets = self.targets();
        let mut made = Vec::new();
        for id in &targets {
            // Read before the copy exists, so that it starts from the same.
            self.load_document(*id);
        }
        self.step("Virtual copy", |l| made.extend(targets.iter().filter_map(|t| l.copy_photo(*t))));
        for (from, to) in targets.iter().zip(&made) {
            if let Some(document) = self.documents.get(from).cloned() {
                self.documents.insert(*to, document);
            }
        }
        self.relist();
        if let Some(at) = made.first().and_then(|m| self.photos.iter().position(|p| p == m)) {
            self.selection =
                made.iter().filter_map(|m| self.photos.iter().position(|p| p == m)).collect();
            self.actions.push(Action::Show(at));
        }
        match made.len() {
            0 => {}
            1 => self.say("Virtual copy made. It can be edited by itself."),
            n => self.say(format!("{n} virtual copies made")),
        }
    }

    pub fn stack(&mut self) {
        let targets = self.selected();
        if targets.len() < 2 {
            return self.say("Select the photos that belong together first");
        }
        self.step("Stack", |l| _ = l.make_stack(&targets));
    }

    /// Takes whole stacks apart, whichever of their photos is selected.
    pub fn unstack(&mut self) {
        let targets = self.targets();
        let stacks: BTreeSet<_> =
            targets.iter().filter_map(|id| self.library.photo(*id)?.stack).collect();
        if stacks.is_empty() {
            return self.say("This photo is not in a stack");
        }
        let photos: Vec<PhotoId> = stacks.into_iter().flat_map(|s| self.library.stack(s)).collect();
        self.step("Unstack", |l| l.unstack(&photos));
    }

    pub fn toggle_stack(&mut self) {
        let Some(stack) = self.current().and_then(|id| self.library.photo(id)?.stack) else {
            return self.say("This photo is not in a stack");
        };
        let open = !self.library.is_open(stack);
        let top = self.library.stack(stack).first().copied();
        self.library.open_stack(stack, open);
        self.relist();
        // Closed, only the top photo is left to stand on.
        if let Some(at) =
            top.filter(|_| !open).and_then(|t| self.photos.iter().position(|p| *p == t))
        {
            self.selection = [at].into();
            self.actions.push(Action::Show(at));
        }
    }

    /// Stacks photos taken within so many seconds of the one before.
    pub fn stack_by_time(&mut self, seconds: i64) {
        let mut shown: Vec<(i64, PhotoId)> = self
            .photos
            .iter()
            .filter_map(|id| Some((self.library.file_of(*id)?.facts.time(), *id)))
            .filter(|(_, id)| self.library.photo(*id).is_some_and(|p| p.stack.is_none()))
            .collect();
        shown.sort_unstable();
        let groups: Vec<Vec<PhotoId>> = shown
            .chunk_by(|a, b| b.0 - a.0 <= seconds)
            .filter(|g| g.len() > 1)
            .map(|g| g.iter().map(|(_, id)| *id).collect())
            .collect();
        let count = groups.len();
        self.step("Stack by time", |l| {
            for group in &groups {
                l.make_stack(group);
            }
        });
        match count {
            0 => self.say("No photos were taken that close together"),
            1 => self.offer_undo("1 stack made".into()),
            n => self.offer_undo(format!("{n} stacks made")),
        }
    }

    pub fn offer_undo(&mut self, text: String) {
        let offer = Some(super::Offer::UndoLast(self.log.changes));
        self.actions.push(Action::Say { text, offer });
    }
}

/// `Birds, Wellington > New Zealand` becomes `[Birds]` and `[New Zealand,
/// Wellington]`, which start at the top.
pub fn keyword_paths(typed: &str) -> Vec<Vec<String>> {
    let path = |text: &str| -> Vec<String> {
        let names = text.split('>').map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
        let mut names: Vec<String> = names.collect();
        names.reverse();
        names
    };
    typed.split([',', ';']).map(path).filter(|p| !p.is_empty()).collect()
}

// Undo and redo, which take back whatever happened last.
impl Model {
    pub fn undo(&mut self) {
        self.retrace(false);
    }

    pub fn redo(&mut self) {
        self.retrace(true);
    }

    /// What would be taken back, or done again. None if there is nothing of the kind.
    pub fn next_step(&self, redo: bool) -> Option<String> {
        let of_photo = |id: &PhotoId| {
            let history = &self.documents.get(id)?.history;
            let step = history.steps().get(history.position() + usize::from(redo));
            step.filter(|_| redo || history.position() > 0).map(|step| step.label.clone())
        };
        let last = if redo { self.log.undone.last() } else { self.log.done.last() };
        match last {
            Some(Done::Library(step)) => Some(step.label.clone()),
            Some(Done::Together(batch)) => {
                let photos = count(batch.changed().len(), "photo");
                Some(format!("{}, {photos}", batch.name))
            }
            Some(Done::Edit(id)) => Some(of_photo(id).unwrap_or_default()),
            None if self.screen == Screen::Develop => self.current().and_then(|id| of_photo(&id)),
            None => None,
        }
    }

    fn retrace(&mut self, redo: bool) {
        self.finish_drag();
        self.finish_pending();
        self.end_preview();
        self.dirty = true;
        if !redo && self.take_from_batch() {
            return;
        }
        while let Some(done) = if redo { self.log.undone.pop() } else { self.log.done.pop() } {
            if self.retrace_done(done, redo, true) {
                return;
            }
        }
        // Steps from before the app was started.
        if let Some(id) = self.current().filter(|_| self.screen == Screen::Develop) {
            let step = if redo { History::redo } else { History::undo };
            self.retrace_photo(id, step);
        }
    }

    /// Something that was asked for earlier may have come to a photo after it was
    /// edited by hand. Then that is what this photo is about to lose, and all the
    /// others keep it. False if there is nothing of the kind.
    fn take_from_batch(&mut self) -> bool {
        let Some(Done::Edit(id)) = self.log.done.last() else { return false };
        let id = *id;
        let Some(document) = self.documents.get(&id) else { return false };
        let step = (id, document.history.position());
        let batches = self.log.done.iter_mut().filter_map(|d| match d {
            Done::Together(batch) => Some(batch),
            _ => None,
        });
        let Some(batch) = batches.into_iter().find(|b| b.photos.contains(&step)) else {
            return false;
        };
        batch.photos.retain(|p| *p != step);
        let (arrives, by_hand) = (batch.arrives, self.is_worked_on(id));
        let done = self.retrace_done(Done::Edit(id), false, true);
        if !by_hand {
            self.library.note_look(id, arrives);
        }
        done
    }

    /// Does one thing the other way round, and keeps how to do it again. False
    /// if there was nothing left of it. `goes` to where that was.
    pub(super) fn retrace_done(&mut self, done: Done, redo: bool, goes: bool) -> bool {
        self.log.changes += 1;
        self.may_leave |= goes;
        let step = if redo { History::redo } else { History::undo };
        let verb = if redo { "Redone" } else { "Undone" };
        let mut moved = None;
        let mut changed = HashSet::new();
        match done {
            Done::Library(step) => {
                let back = self.library.swap(step);
                changed = back.photos().collect();
                self.say(format!("{verb}: {}{}", back.label, self.whose(&changed)));
                moved = Some(Done::Library(back));
            }
            Done::Together(Batch { number, name, notes, arrives, photos }) => {
                // Whatever is still to come of it in the background is off.
                self.taken_back.push(number);
                self.changed_since.remove(&number);
                let mut kept: HashSet<PhotoId> = photos.iter().map(|(id, _)| *id).collect();
                let photos = self.retrace_all(photos, step, arrives);
                photos.iter().for_each(|(id, _)| _ = kept.remove(id));
                // They keep their stars and labels as well.
                let notes = notes.map(|mut notes| {
                    notes.leave_out(&kept);
                    self.library.swap(notes)
                });
                let batch = Batch { number, name, notes, arrives, photos };
                changed = batch.changed();
                let since = match kept.len() {
                    1 => "it was edited since",
                    _ => "they were edited since",
                };
                let name = &batch.name;
                self.say(match (changed.len(), kept.len()) {
                    (0, 0) => format!("{verb}: {name}"),
                    (0, n) => format!("“{name}” stays on {}, as {since}", count(n, "photo")),
                    (_, 0) => format!("{verb}: {name}{}", self.whose(&changed)),
                    (_, n) => {
                        let whose = self.whose(&changed);
                        format!("{verb}: {name}{whose}. {n} kept, as {since}")
                    }
                });
                moved = (!changed.is_empty()).then_some(Done::Together(batch));
                if moved.is_none() && !kept.is_empty() {
                    return true;
                }
            }
            Done::Edit(id) => {
                let label = self.load_document(id).then(|| self.retrace_photo(id, step)).flatten();
                if let Some(label) = label {
                    changed.insert(id);
                    // In Develop everyone can see it.
                    if self.current() != Some(id) || self.screen != Screen::Develop {
                        self.say(format!("{verb}: {label}{}", self.whose(&changed)));
                    }
                    moved = Some(Done::Edit(id));
                }
            }
        }
        self.refresh();
        if goes {
            self.land_on(&changed);
        }
        let has_moved = moved.is_some();
        let to = if redo { &mut self.log.done } else { &mut self.log.undone };
        to.extend(moved);
        has_moved
    }

    /// Which photos a message is about, unless that is the one everybody sees.
    fn whose(&self, photos: &HashSet<PhotoId>) -> String {
        let one = photos.iter().next().filter(|_| photos.len() == 1);
        match one {
            _ if photos.is_empty() => String::new(),
            Some(id) if self.current() == Some(*id) => String::new(),
            Some(id) if self.photos.contains(id) => format!(", {}", self.name_of(*id)),
            Some(id) => format!(", {}, which is not shown here", self.name_of(*id)),
            None => format!(", {}", count(photos.len(), "photo")),
        }
    }

    /// Goes to the first photo that has just changed, unless one of them is on
    /// screen or selected already.
    fn land_on(&mut self, changed: &HashSet<PhotoId>) {
        let places = || (0..self.photos.len()).filter(|i| changed.contains(&self.photos[*i]));
        let Some(first) = places().next().filter(|_| places().all(|i| i != self.index)) else {
            return;
        };
        match self.screen {
            Screen::Grid if places().any(|i| self.selection.contains(&i)) => return,
            Screen::Loupe | Screen::Develop if self.selection.contains(&first) => {}
            // Only this one, so that no key is pressed for all of them by mistake.
            Screen::Grid | Screen::Loupe | Screen::Develop => self.selection = [first].into(),
            Screen::Compare | Screen::Survey | Screen::Import => return,
        }
        self.dirty = true;
        self.go_to(first);
    }

    /// Returns the name of the step that was taken back or done again.
    fn retrace_photo(&mut self, id: PhotoId, step: fn(&mut History) -> bool) -> Option<String> {
        let history = &mut self.documents.get_mut(&id)?.history;
        let from = history.position();
        if !step(history) {
            return None;
        }
        let label = history.steps()[from.max(history.position())].label.clone();
        self.save(id);
        Some(label)
    }

    /// Whether what a message offers is still about the same thing.
    pub fn still_offers(&self, offer: &super::Offer) -> bool {
        match offer {
            super::Offer::UndoLast(changes) => self.log.changes == *changes,
            super::Offer::UndoBatch(batch) => self.log.has(*batch),
            _ => true,
        }
    }

    /// Leaves out photos that have been worked on since.
    fn retrace_all(
        &mut self,
        photos: Vec<(PhotoId, usize)>,
        step: fn(&mut History) -> bool,
        arrives: bool,
    ) -> Vec<(PhotoId, usize)> {
        let mut moved = Vec::new();
        for (id, at) in photos {
            let by_hand = self.is_worked_on(id);
            let Some(document) = self.documents.get_mut(&id) else { continue };
            if document.history.position() == at && step(&mut document.history) {
                moved.push((id, document.history.position()));
                self.save(id);
                if !by_hand {
                    self.library.note_look(id, arrives);
                }
            }
        }
        moved
    }
}

// Moving between screens.
impl Model {
    pub fn show_screen(&mut self, screen: Screen) {
        if self.screen == screen {
            return;
        }
        self.finish_drag();
        self.end_preview();
        self.tool = Tool::None;
        self.browse = None;
        self.dialog = None;
        let leaves_pair = self.screen == Screen::Compare || screen != Screen::Develop;
        if leaves_pair {
            // The one on the left was the best so far, so that is what one ends with.
            if let (Screen::Compare, Compare::Reference(best)) = (self.screen, self.compare)
                && let Some(at) = self.photos.iter().position(|p| *p == best)
            {
                self.actions.push(Action::Show(at));
            }
            self.compare = Compare::Nothing;
        }
        if std::mem::take(&mut self.survey_chose) {
            // Nobody has selected those, so nothing should happen to them by accident.
            self.selection = [self.index].into();
        }
        self.screen = screen;
        match screen {
            Screen::Compare => self.start_compare(),
            Screen::Survey if self.selection.len() < 2 => {
                self.survey_chose = true;
                // Something to look at: this one and those that follow.
                let last = (self.index + 4).min(self.photos.len());
                self.selection = (self.index..last.max(self.index + 1)).collect();
            }
            Screen::Grid => self.reveal_current(),
            _ => {}
        }
        self.actions.push(Action::ViewChanged);
        self.dirty = true;
    }

    /// Puts the current photo on the left, and the next selected one, or simply
    /// the next one, on the right.
    fn start_compare(&mut self) {
        let next = self.selection.iter().copied().find(|i| *i != self.index);
        let after = Some(self.index + 1).filter(|i| *i < self.photos.len());
        let Some(next) = next.or(after).or_else(|| self.index.checked_sub(1)) else {
            self.screen = Screen::Loupe;
            return self.say("There is only one photo here");
        };
        if let Some(best) = self.current() {
            self.load_document(best);
            self.compare = Compare::Reference(best);
            self.actions.push(Action::Show(next));
        }
    }

    /// The photo on the right becomes the best so far, and the next one takes
    /// its place.
    pub fn promote(&mut self) {
        let Some(id) = self.current().filter(|_| self.screen == Screen::Compare) else { return };
        self.compare = Compare::Reference(id);
        let more = self.neighbour(1);
        if let Some(next) = more.or_else(|| self.neighbour(-1)) {
            self.actions.push(Action::Show(next));
        }
        self.actions.push(Action::ViewChanged);
        self.dirty = true;
    }

    /// Swaps the two photos being compared.
    pub fn swap_compared(&mut self) {
        let (Compare::Reference(best), Some(id)) = (self.compare, self.current()) else { return };
        if let Some(at) = self.photos.iter().position(|p| *p == best) {
            self.compare = Compare::Reference(id);
            self.actions.push(Action::Show(at));
        }
    }

    /// The photo before or after this one, among those selected if there are
    /// several. When comparing, the best so far is skipped.
    pub fn neighbour(&self, by: isize) -> Option<usize> {
        let best = match self.compare {
            Compare::Reference(id) if self.screen == Screen::Compare => Some(id),
            _ => None,
        };
        let among = self.selection.len() > 1 && self.screen != Screen::Grid;
        let mut at = self.index;
        loop {
            at = if among {
                let mut others = self.selection.iter().copied();
                if by < 0 { others.rfind(|i| *i < at) } else { others.find(|i| *i > at) }
            } else {
                at.checked_add_signed(by).filter(|i| *i < self.photos.len())
            }?;
            if self.photos.get(at).copied() != best || best.is_none() {
                return Some(at);
            }
        }
    }

    pub(super) fn edit_all(&mut self, change: &Change) {
        self.change_many(&self.targets(), change);
    }

    pub(super) fn ask_remove_rejected(&mut self) {
        match self.rejected().len() {
            0 => {
                let place = self.source_name();
                self.say(format!("Nothing in “{place}” is rejected. Press X to reject a photo."));
            }
            _ => self.dialog = Some(Dialog::RemoveRejected),
        }
    }
}
