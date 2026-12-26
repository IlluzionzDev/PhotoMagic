//! What the panels of the library show: where photos come from, and what is
//! known about the selected ones.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use pm_catalog::time::{Civil, here};
use pm_catalog::{
    Added, Arrival, Collection, CollectionId, Flag, ImportPlan, KeywordId, Kind, Label, PhotoId,
    QUICK, Source, Words,
};
use pm_edit::{Settings, Slider};

use super::{Change, Model, Screen, Step, keyword_paths};

/// Reading the edits of more photos than this takes too long just to show values.
const MOST_READ: usize = 200;

/// A line in the list of folders and collections.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceRow {
    pub kind: RowKind,
    pub name: String,
    /// The folder it is in, for the first of a branch.
    pub place: String,
    pub depth: usize,
    pub count: usize,
    pub current: bool,
    pub has_inside: bool,
    pub open: bool,
    pub missing: bool,
    /// Where B puts photos.
    pub target: bool,
    pub source: Option<Source>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    FolderHeading,
    CollectionHeading,
    BuiltIn,
    Folder,
    Set,
    Manual,
    Smart,
}

/// Settings that can be changed in steps without opening the photo, with a
/// small and a large step.
pub const QUICK_DEVELOP: [(&str, Slider, [f32; 2]); 10] = [
    // In percent of what it is, as a step means more in warm light.
    ("Temperature", Slider::Temperature, [4.0, 12.0]),
    ("Tint", Slider::Tint, [3.0, 10.0]),
    ("Exposure", Slider::Exposure, [0.33, 1.0]),
    ("Contrast", Slider::Contrast, [5.0, 20.0]),
    ("Highlights", Slider::Highlights, [5.0, 20.0]),
    ("Shadows", Slider::Shadows, [5.0, 20.0]),
    ("Whites", Slider::Whites, [5.0, 20.0]),
    ("Blacks", Slider::Blacks, [5.0, 20.0]),
    ("Clarity", Slider::Clarity, [5.0, 20.0]),
    ("Vibrance", Slider::Vibrance, [5.0, 20.0]),
];

/// Something that can be written about a photo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Title,
    Caption,
    Creator,
    Copyright,
    CopyName,
}

impl Field {
    pub const ALL: [Self; 5] =
        [Self::Title, Self::Caption, Self::Creator, Self::Copyright, Self::CopyName];

    pub fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Caption => "Caption",
            Self::Creator => "Creator",
            Self::Copyright => "Copyright",
            Self::CopyName => "Copy name",
        }
    }

    pub fn of(self, words: &Words) -> &str {
        match self {
            Self::Title => &words.title,
            Self::Caption => &words.caption,
            Self::Creator => &words.creator,
            Self::Copyright => &words.copyright,
            Self::CopyName => &words.copy_name,
        }
    }

    fn set(self, words: &mut Words, text: &str) {
        let place = match self {
            Self::Title => &mut words.title,
            Self::Caption => &mut words.caption,
            Self::Creator => &mut words.creator,
            Self::Copyright => &mut words.copyright,
            Self::CopyName => &mut words.copy_name,
        };
        *place = text.trim().into();
    }
}

/// Something being typed. It belongs to the photos that were selected when the
/// typing began, whatever is clicked next.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    photos: Vec<PhotoId>,
    field: Field,
    text: String,
}

/// A keyword of the selected photos.
#[derive(Clone, Debug, PartialEq)]
pub struct Tag {
    pub id: KeywordId,
    pub name: String,
    /// All of them have it, not only some.
    pub all: bool,
}

/// How many keywords are offered to click on.
const SUGGESTED: usize = 9;

/// More photos than this are not looked through one by one for what they have in
/// common.
const COMPARED: usize = 2000;

impl Model {
    pub fn source_rows(&self) -> Vec<SourceRow> {
        let row = |kind, name: &str, source: Option<Source>| SourceRow {
            kind,
            name: name.into(),
            place: String::new(),
            depth: 0,
            count: source.as_ref().map_or(0, |s| self.library.count(s)),
            current: source.as_ref() == Some(&self.query.source),
            has_inside: false,
            open: false,
            missing: false,
            target: false,
            source,
        };
        let target = self.target_collection();
        let mut rows = vec![row(RowKind::BuiltIn, "All photos", Some(Source::All))];
        if self.library.setting("last_import").is_some() {
            rows.push(row(RowKind::BuiltIn, "Last import", Some(Source::LastImport)));
        }
        let quick = row(RowKind::BuiltIn, "Quick collection", Some(Source::Collection(QUICK)));
        rows.push(SourceRow { target: target == QUICK, ..quick });

        rows.push(row(RowKind::FolderHeading, "Folders", None));
        rows.extend(self.library.folder_rows(&self.open_folders).into_iter().map(|f| SourceRow {
            kind: RowKind::Folder,
            // Many folders have the same name inside others that do not.
            place: match f.path.parent().filter(|_| f.depth == 0) {
                Some(parent) => crate::folders::name(parent),
                None => String::new(),
            },
            name: f.name,
            depth: f.depth,
            count: f.photos,
            current: matches!(&self.query.source, Source::Folder(p) if *p == f.path),
            has_inside: f.has_inside,
            open: f.open,
            missing: self.missing_folders.iter().any(|m| f.path.starts_with(m)),
            target: false,
            source: Some(Source::Folder(f.path)),
        }));

        rows.push(row(RowKind::CollectionHeading, "Collections", None));
        self.collection_rows(None, 0, &mut rows, &row, target);
        rows
    }

    fn collection_rows(
        &self,
        parent: Option<CollectionId>,
        depth: usize,
        rows: &mut Vec<SourceRow>,
        row: &dyn Fn(RowKind, &str, Option<Source>) -> SourceRow,
        target: CollectionId,
    ) {
        let inside = self.library.collections().filter(|c| c.parent == parent && c.id != QUICK);
        let mut inside: Vec<&Collection> = inside.collect();
        // Sets first, then by name.
        inside.sort_by_key(|c| (c.kind != Kind::Set, c.name.to_lowercase()));
        for collection in inside {
            let kind = match collection.kind {
                Kind::Set => RowKind::Set,
                Kind::Manual(_) => RowKind::Manual,
                Kind::Smart(_) => RowKind::Smart,
            };
            let open = !self.closed_sets.contains(&collection.id);
            rows.push(SourceRow {
                depth,
                has_inside: kind == RowKind::Set,
                open,
                target: collection.id == target,
                ..row(kind, &collection.name, Some(Source::Collection(collection.id)))
            });
            if kind == RowKind::Set && open {
                self.collection_rows(Some(collection.id), depth + 1, rows, row, target);
            }
        }
    }

    /// Shows or hides what is inside a folder or a set.
    pub fn toggle_source(&mut self, source: &Source) {
        // Taken out if it was in, and otherwise put in.
        match source {
            Source::Folder(path) if self.open_folders.remove(path) => {}
            Source::Folder(path) => _ = self.open_folders.insert(path.clone()),
            Source::Collection(id) if self.closed_sets.remove(id) => {}
            Source::Collection(id) => _ = self.closed_sets.insert(*id),
            _ => {}
        }
        self.shelf += 1;
    }

    /// The rating, flag and label that the photos have in common.
    pub fn common_marks(&self) -> (Option<u8>, Option<Flag>, Option<Label>) {
        let targets = self.marked();
        let mut photos = targets.iter().take(COMPARED).filter_map(|id| self.library.photo(*id));
        let Some(first) = photos.next() else { return (None, None, None) };
        let mut common = (Some(first.rating), Some(first.flag), Some(first.label));
        for photo in photos {
            common.0 = common.0.filter(|r| *r == photo.rating);
            common.1 = common.1.filter(|f| *f == photo.flag);
            common.2 = common.2.filter(|l| *l == photo.label);
        }
        common
    }

    /// What is written about the photos. `None` where they differ.
    pub fn common_words(&self) -> [Option<String>; 5] {
        let targets = self.targets();
        let mut photos = targets.iter().take(COMPARED).filter_map(|id| self.library.photo(*id));
        let Some(first) = photos.next() else { return Default::default() };
        let mut common = Field::ALL.map(|f| Some(f.of(&first.words)));
        for photo in photos {
            for (field, value) in Field::ALL.into_iter().zip(&mut common) {
                *value = value.filter(|v| *v == field.of(&photo.words));
            }
        }
        common.map(|v| v.map(str::to_owned))
    }

    pub fn write_draft(&mut self, field: Field, text: &str) {
        let old = self.draft.take().filter(|d| d.field == field);
        let photos = old.map_or_else(|| self.targets(), |d| d.photos);
        self.draft = Some(Draft { photos, field, text: text.into() });
    }

    /// Keeps what was being typed.
    pub fn finish_draft(&mut self) {
        let Some(Draft { photos, field, text }) = self.draft.take() else { return };
        self.step(&format!("Change {}", field.label().to_lowercase()), |l| {
            l.change_all(&photos, |p| field.set(&mut p.words, &text));
        });
    }

    pub fn tags(&self) -> Vec<Tag> {
        let targets = self.targets();
        let mut counts = std::collections::BTreeMap::<KeywordId, usize>::new();
        for photo in targets.iter().filter_map(|id| self.library.photo(*id)) {
            for keyword in &photo.keywords {
                *counts.entry(*keyword).or_default() += 1;
            }
        }
        let tag = |(id, count): (KeywordId, usize)| {
            Some(Tag { id, name: self.keyword_name(id)?, all: count == targets.len() })
        };
        let mut tags: Vec<Tag> = counts.into_iter().filter_map(tag).collect();
        tags.sort_by_key(|t| t.name.to_lowercase());
        tags
    }

    /// `Wellington` with what it belongs to, if that is needed to tell.
    fn keyword_name(&self, id: KeywordId) -> Option<String> {
        let keyword = self.library.keyword(id)?;
        let twins = self.library.keywords().filter(|k| k.name == keyword.name).count();
        let parent = keyword.parent.and_then(|p| self.library.keyword(p));
        Some(match parent.filter(|_| twins > 1) {
            Some(parent) => format!("{} > {}", keyword.name, parent.name),
            None => keyword.name.clone(),
        })
    }

    /// Keywords that fit what is being typed, or else those used last.
    pub fn suggested(&self, tags: &[Tag]) -> Vec<Tag> {
        let typed = self.keyword_search.rsplit([',', ';']).next().unwrap_or("").trim();
        let typed = typed.to_lowercase();
        let unused = |id: &KeywordId| !tags.iter().any(|t| t.id == *id && t.all);
        let found: Vec<KeywordId> = if typed.is_empty() {
            self.recent_keywords.iter().copied().filter(unused).take(SUGGESTED).collect()
        } else {
            let fits = |name: &str| {
                let at = name.to_lowercase().find(&typed)?;
                Some(at != 0)
            };
            let mut found: Vec<_> = self
                .library
                .keywords()
                .filter(|k| unused(&k.id))
                .filter_map(|k| {
                    let names = std::iter::once(&k.name).chain(&k.synonyms);
                    Some((names.filter_map(|n| fits(n)).min()?, k.name.to_lowercase(), k.id))
                })
                .collect();
            found.sort();
            found.into_iter().take(SUGGESTED).map(|(.., id)| id).collect()
        };
        let tag = |id| Some(Tag { id, name: self.keyword_name(id)?, all: false });
        found.into_iter().filter_map(tag).collect()
    }

    /// One that was suggested while typing, and all that were typed before it.
    pub fn use_keyword(&mut self, id: KeywordId) {
        let typed = std::mem::take(&mut self.keyword_search);
        if let Some((before, _)) = typed.rsplit_once([',', ';']) {
            self.add_keywords(before);
        }
        self.tag(id, true);
    }

    pub(super) fn used_keyword(&mut self, id: KeywordId) {
        self.recent_keywords.retain(|k| *k != id);
        self.recent_keywords.insert(0, id);
        self.recent_keywords.truncate(SUGGESTED * 2);
    }

    pub fn change_keyword(&mut self, id: KeywordId, name: &str, synonyms: &str) {
        let name = name.trim();
        self.dialog = None;
        let Some(old) = self.library.keyword(id).cloned().filter(|_| !name.is_empty()) else {
            return;
        };
        let synonyms = synonyms.split([',', ';']).map(|s| s.trim().to_owned());
        let synonyms: Vec<String> = synonyms.filter(|s| !s.is_empty()).collect();
        let new = pm_catalog::Keyword { name: name.into(), synonyms, ..old };
        self.step("Change keyword", |l| l.change_keyword(new));
    }

    pub fn remove_keyword(&mut self, id: KeywordId) {
        self.dialog = None;
        let Some(name) = self.library.keyword(id).map(|k| k.name.clone()) else { return };
        self.step("Delete keyword", |l| l.remove_keyword(id));
        self.offer_undo(format!("Keyword “{name}” deleted"));
    }

    /// Changes a setting of all the photos in steps, from where each one is.
    pub fn quick_develop(&mut self, which: usize, steps: i32) {
        let Some((_, slider, [small, large])) = QUICK_DEVELOP.get(which) else { return };
        let size = if steps.abs() > 1 { *large } else { *small };
        let by = size * steps.signum() as f32;
        match slider {
            Slider::Temperature => self.act_on_photos(Step::WhiteBalance { warmer: by, tint: 0.0 }),
            Slider::Tint => self.act_on_photos(Step::WhiteBalance { warmer: 0.0, tint: by }),
            _ => self.edit_all(&Change::Nudge(*slider, by)),
        }
    }

    /// The photos whose values are shown there: those that the steps change, unless
    /// there are too many of them.
    fn quick_photos(&self) -> Vec<PhotoId> {
        let is_shown = self.right_panel
            && !matches!(self.screen, Screen::Develop | Screen::Import)
            && !self.closed_details.contains(&0)
            && self.selection.len() <= MOST_READ;
        if is_shown { self.targets() } else { Vec::new() }
    }

    /// Reads the edits of those photos, a few at a time.
    pub fn read_quick(&mut self) {
        let start = Instant::now();
        for id in self.quick_photos() {
            let is_saved = self.library.photo(id).is_some_and(|p| p.saved);
            if !is_saved || self.documents.contains_key(&id) || self.locked.contains_key(&id) {
                continue;
            }
            if start.elapsed() > Duration::from_millis(8) {
                self.dirty = true;
                return;
            }
            self.load_document(id);
        }
    }

    /// What each of them is now, and whether any photo has been changed there.
    pub fn quick_values(&self) -> Vec<(String, bool)> {
        // What the photos have in common so far.
        #[derive(Clone, Copy)]
        struct Shown {
            value: Option<f32>,
            differs: bool,
            changed: bool,
        }
        // The steps work all the same.
        let nothing = vec![("–".to_owned(), false); QUICK_DEVELOP.len()];
        let mut shown: Vec<Shown> = Vec::new();
        let mut starts = HashMap::new();
        for id in self.quick_photos() {
            let known = self.documents.get(&id);
            let (start, now) = match known {
                Some(document) => (&document.start, &document.history.now),
                None if self.library.photo(id).is_some_and(|p| !p.saved) => {
                    let shot = self.shot_of(id);
                    let start: &Settings =
                        starts.entry(shot).or_insert_with_key(|shot| self.start_for(shot));
                    (start, start)
                }
                // It has not been read yet, or it cannot be.
                None => return nothing,
            };
            let is_first = shown.is_empty();
            for (i, (_, slider, _)) in QUICK_DEVELOP.iter().enumerate() {
                let value = slider.get(now);
                let changed = value != slider.get(start);
                if is_first {
                    shown.push(Shown { value, differs: false, changed });
                } else {
                    let all = &mut shown[i];
                    all.differs |= all.value != value;
                    all.changed |= changed;
                }
            }
        }
        if shown.is_empty() {
            return nothing;
        }
        let text = |((_, slider, _), shown): (&(_, Slider, _), &Shown)| match shown.value {
            _ if shown.differs => ("Mixed".into(), shown.changed),
            Some(value) => (slider.text(value), shown.changed),
            None => ("As shot".into(), shown.changed),
        };
        QUICK_DEVELOP.iter().zip(&shown).map(text).collect()
    }

    /// What the camera and the catalog know about the current photo.
    pub fn facts(&self) -> Vec<(&'static str, String)> {
        let Some(id) = self.current() else { return Vec::new() };
        let (Some(photo), Some(file)) = (self.library.photo(id), self.library.file_of(id)) else {
            return Vec::new();
        };
        let facts = &file.facts;
        let folder = self.library.path(id).and_then(|p| p.parent().map(crate::folders::name));
        let pixels = u64::from(facts.width) * u64::from(facts.height);
        let mut lines = vec![
            ("File", self.name_of(id)),
            ("Folder", folder.unwrap_or_default()),
            ("Taken", facts.taken.map(|t| Civil::from_seconds(t).read_out()).unwrap_or_default()),
            ("Camera", facts.camera.to_string()),
            ("Lens", facts.lens.to_string()),
            ("Exposure", self.exposure_of(id)),
        ];
        if pixels > 0 {
            let millions = pixels as f64 / 1e6;
            lines.push(("Size", format!("{} × {}, {millions:.1} MP", facts.width, facts.height)));
        }
        lines.push(("File size", format!("{:.1} MB", facts.size as f64 / 1e6)));
        lines.push(("Added", Civil::from_seconds(here(file.added)).read_out()));
        if photo.saved {
            lines.push(("Edited", Civil::from_seconds(here(photo.edited)).read_out()));
        }
        if let Some(looked) = self.looked(id) {
            let sharp = looked.sharp.map(|s| format!("{s} of 100"));
            lines.push(("Sharpness", sharp.unwrap_or_default()));
            let eyes = match (looked.faces, looked.closed) {
                (_, 0) => String::new(),
                (1, _) => ", eyes closed".into(),
                (_, n) => format!(", {n} with eyes closed"),
            };
            if looked.faces > 0 {
                lines.push(("Faces", format!("{}{eyes}", looked.faces)));
            }
        }
        lines.retain(|(_, value)| !value.is_empty());
        lines
    }

    /// Such as `35 mm  f/2.8  1/250 s  ISO 100`.
    pub fn exposure_of(&self, id: PhotoId) -> String {
        self.exposure_parts(id).join("  ")
    }

    pub fn exposure_parts(&self, id: PhotoId) -> Vec<String> {
        let Some(facts) = self.library.file_of(id).map(|f| &f.facts) else { return Vec::new() };
        let shutter = facts.shutter.filter(|s| *s > 0.0).map(|s| {
            if s < 0.3 {
                format!("1/{:.0} s", 1.0 / s)
            } else {
                let text = format!("{s:.1}");
                format!("{} s", text.trim_end_matches(".0"))
            }
        });
        let parts = [
            facts.focal.map(|f| format!("{f:.0} mm")),
            facts.aperture.map(|a| format!("f/{a:.1}")),
            shutter,
            facts.iso.map(|i| format!("ISO {i}")),
        ];
        parts.into_iter().flatten().collect()
    }

    /// Adds photos that were found or copied, with everything that was chosen
    /// for them. Returns those that are new.
    pub fn arrived(&mut self, arrivals: &[Arrival], plan: &ImportPlan) -> Vec<PhotoId> {
        let mut new = Vec::new();
        for arrival in arrivals {
            match self.library.add_file(arrival, plan.id) {
                Some(Added::New(id)) => new.push(id),
                Some(Added::Known(_)) | None => {}
            }
        }
        if new.is_empty() {
            return new;
        }
        for path in keyword_paths(&plan.keywords) {
            if let Some(keyword) = self.library.add_keyword(&path) {
                self.library.tag(&new, keyword, true);
            }
        }
        let (creator, copyright) = (plan.creator.trim(), plan.copyright.trim());
        if !creator.is_empty() || !copyright.is_empty() {
            self.library.change_all(&new, |p| {
                if !creator.is_empty() {
                    p.words.creator = creator.into();
                }
                if !copyright.is_empty() {
                    p.words.copyright = copyright.into();
                }
            });
        }
        let preset = plan.preset.as_ref().and_then(|id| self.presets.find(id));
        if let Some(preset) = preset.map(|e| e.preset.clone()) {
            for id in &new {
                // Edits that came along with the photo are not touched.
                let is_plain = self.library.photo(*id).is_some_and(|p| !p.saved);
                if !is_plain || !self.load_document(*id) {
                    continue;
                }
                if let Some(d) = self.documents.get_mut(id) {
                    d.history.now = preset.apply(&d.history.now, 1.0, d.shot.iso);
                    d.history.commit(&format!("Preset: {}", preset.name), "", false);
                    self.save(*id);
                    self.library.note_look(*id, true);
                }
            }
        }
        if let Some(collection) = plan.collection {
            self.library.collect(collection, &new, true);
        }
        new
    }

    /// Folders that are not where they were, perhaps on a drive that is not
    /// connected.
    pub fn folders_checked(&mut self, missing: Vec<PathBuf>) {
        if missing == self.missing_folders {
            return;
        }
        let before = std::mem::replace(&mut self.missing_folders, missing);
        let within = |folders: &[PathBuf]| -> Vec<_> {
            let inside = |id| {
                let path = self.library.file_path(id);
                path.is_some_and(|p| folders.iter().any(|f| p.starts_with(f)))
            };
            self.library.live().map(|(_, f)| f.id).filter(|id| inside(*id)).collect()
        };
        // Those that are back are looked at more closely when they are shown.
        let (back, lost) = (within(&before), within(&self.missing_folders));
        self.library.set_missing(back, false);
        self.library.set_missing(lost, true);
        self.shelf += 1;
        self.dirty = true;
    }
}
