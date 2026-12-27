//! What to export, and under which names.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use pm_catalog::{ExportState, Naming, PhotoId};
use pm_edit::Canvas;
use pm_export::{
    About, Afterwards, ColourSpace, Existing, ExportOptions, ExportPreset, MarkKind, Size,
    first_presets, wanted_path,
};
use serde::{Deserialize, Serialize};

use super::{Change, Dialog, ExportFile, ExportScope, Model};

/// Saved export settings, and which of them are ticked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportList {
    pub presets: Vec<ExportPreset>,
    pub ticked: BTreeSet<String>,
    /// The one the form was filled in from.
    #[serde(skip)]
    pub chosen: Option<String>,
    /// The presets before one of them was removed or replaced, to put them back.
    #[serde(skip)]
    pub before: Option<Vec<ExportPreset>>,
}

impl Default for ExportList {
    fn default() -> Self {
        Self { presets: first_presets(), ticked: BTreeSet::new(), chosen: None, before: None }
    }
}

impl ExportList {
    fn path(data: &Path) -> PathBuf {
        data.join("export-presets.json")
    }

    /// A file that cannot be read is put aside, as someone may want it back.
    pub fn load(data: &Path) -> Self {
        let path = Self::path(data);
        let Ok(text) = std::fs::read(&path) else { return Self::default() };
        serde_json::from_slice(&text).unwrap_or_else(|_| {
            let _ = std::fs::rename(&path, path.with_extension("damaged.json"));
            Self::default()
        })
    }

    pub fn save(&self, data: &Path) -> Result<()> {
        pm_catalog::write_whole(&Self::path(data), &serde_json::to_vec_pretty(self)?)
    }

    pub fn tick(&mut self, index: usize) {
        if let Some(preset) = self.presets.get(index)
            && !self.ticked.remove(&preset.name)
        {
            self.ticked.insert(preset.name.clone());
        }
    }

    fn all_ticked(&self) -> Vec<ExportPreset> {
        let ticked = self.presets.iter().filter(|p| self.ticked.contains(&p.name));
        ticked.cloned().collect()
    }

    /// Replaces the one of the same name, if there is one.
    pub fn keep(&mut self, name: &str, options: &ExportOptions) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let preset = ExportPreset { name: name.into(), options: options.clone() };
        let is_there = self.presets.iter().any(|p| p.name == name);
        self.before = is_there.then(|| self.presets.clone());
        match self.presets.iter_mut().find(|p| p.name == name) {
            Some(old) => *old = preset,
            None => self.presets.push(preset),
        }
        self.chosen = Some(name.into());
    }

    pub fn remove_chosen(&mut self) {
        if let Some(name) = self.chosen.take() {
            self.before = Some(self.presets.clone());
            self.presets.retain(|p| p.name != name);
            self.ticked.remove(&name);
        }
    }

    pub fn put_back(&mut self) {
        if let Some(before) = self.before.take() {
            self.presets = before;
        }
    }
}

/// Files of several kinds in one folder would only differ by a number at the end
/// of their names. So each kind gets a folder inside, named after its preset.
fn folder_for(name: &str) -> String {
    name.replace(['/', '\\', ':'], "-")
}

fn inside(folder: &str, name: &str) -> String {
    match folder.trim() {
        "" => name.into(),
        folder => format!("{folder}/{name}"),
    }
}

/// Gives each its own, where several would share one.
fn keep_apart(presets: &mut [ExportPreset]) {
    let place =
        |p: &ExportPreset| (p.options.folder.clone(), p.options.subfolder.trim().to_owned());
    let places: Vec<_> = presets.iter().map(place).collect();
    for (i, preset) in presets.iter_mut().enumerate() {
        let is_shared = places.iter().enumerate().any(|(j, p)| j != i && *p == places[i]);
        if is_shared {
            preset.options.subfolder = inside(&places[i].1, &folder_for(&preset.name));
        }
    }
}

/// One go at exporting: which files each photo becomes.
#[derive(Debug, Default, PartialEq)]
pub struct ExportBatch {
    pub outputs: Vec<Arc<ExportOptions>>,
    /// A name for each output.
    pub names: HashMap<PhotoId, Vec<String>>,
}

/// Files that are still to come of an export, under the names that they were given
/// at the start of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Planned {
    pub outputs: Vec<ExportOptions>,
    pub names: Vec<(PhotoId, Vec<String>)>,
}

impl Planned {
    pub fn batch(&self) -> ExportBatch {
        ExportBatch {
            outputs: self.outputs.iter().cloned().map(Arc::new).collect(),
            names: self.names.iter().cloned().collect(),
        }
    }
}

/// How files are named, which is never empty.
pub fn pattern(options: &ExportOptions) -> &str {
    match options.naming.trim() {
        "" => "{name}",
        pattern => pattern,
    }
}

/// Such as `JPEG, quality 90, long edge 2048 px`.
pub fn describe(options: &ExportOptions) -> String {
    let mut parts = vec![options.format.label().to_owned()];
    if options.format.has_quality() {
        parts.push(format!("quality {}", options.quality));
    }
    if options.format.is_drawn() {
        parts.push(match options.size {
            Size::Full => "full size".into(),
            Size::LongEdge(edge) => format!("long edge {edge} px"),
            Size::ShortEdge(edge) => format!("short edge {edge} px"),
            Size::Within(width, height) => format!("within {width} × {height} px"),
            Size::Megapixels(millions) => format!("{millions} megapixels"),
            Size::Percent(share) => format!("{share}% of its size"),
        });
    }
    if options.watermark.is_some() {
        parts.push("with a watermark".into());
    }
    parts.join(", ")
}

impl Model {
    pub fn photos_of(&self, scope: ExportScope) -> Vec<PhotoId> {
        match scope {
            ExportScope::ThisPhoto => self.current().into_iter().collect(),
            ExportScope::SelectedPhotos => self.selected(),
            ExportScope::EditedPhotos => self.edited(),
            ExportScope::ChangedSince => {
                let is_outdated = |id: &PhotoId| {
                    let photo = self.library.photo(*id);
                    photo.is_some_and(|p| self.library.export_state(p) == ExportState::Outdated)
                };
                self.photos.iter().copied().filter(is_outdated).collect()
            }
            ExportScope::Targets => self.targets(),
        }
    }

    /// The same without the rejected ones, unless the dialog says otherwise.
    pub fn photos_to_export(&self, scope: ExportScope) -> Vec<PhotoId> {
        match scope {
            ExportScope::Targets => self.without_rejected(self.targets()),
            _ => self.wanted(self.photos_of(scope)),
        }
    }

    pub(super) fn open_export(&mut self) {
        // What is selected is what is most likely meant.
        self.export_scope = match self.selection.len() {
            0 | 1 => ExportScope::ThisPhoto,
            _ => ExportScope::SelectedPhotos,
        };
        self.skip_rejected = true;
        self.exports.before = None;
        let changed = self.photos_of(ExportScope::ChangedSince);
        self.library.look_for_old_files(&changed);
        self.dialog = Some(Dialog::Export);
        self.export_form += 1;
    }

    /// The photos to choose from when exporting, by name.
    pub fn export_scopes(&self) -> Vec<(ExportScope, String)> {
        let mut scopes = vec![(ExportScope::ThisPhoto, "This photo".to_owned())];
        let selected = self.selection.len();
        if selected > 1 {
            scopes.push((ExportScope::SelectedPhotos, format!("{selected} selected")));
        }
        match self.edited().len() {
            0 => {}
            edited => scopes.push((ExportScope::EditedPhotos, format!("{edited} edited"))),
        }
        match self.photos_of(ExportScope::ChangedSince).len() {
            0 => {}
            n => scopes.push((ExportScope::ChangedSince, format!("{n} changed since export"))),
        }
        scopes
    }

    /// Where the files are that show photos as they were before they changed. Someone who
    /// makes only one kind of them again should know of the others.
    pub fn old_files_text(&self) -> String {
        if self.export_scope != ExportScope::ChangedSince {
            return String::new();
        }
        let mut folders: Vec<(PathBuf, usize)> = Vec::new();
        for id in self.photos_to_export(self.export_scope) {
            let Some(photo) = self.library.photo(id) else { continue };
            for made in self.library.old_files(photo) {
                let folder = Path::new(&*made.path).parent().unwrap_or(Path::new(""));
                match folders.iter_mut().find(|(f, _)| f == folder) {
                    Some((_, count)) => *count += 1,
                    None => folders.push((folder.to_owned(), 1)),
                }
            }
        }
        folders.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        let part =
            |(folder, n): &(PathBuf, usize)| format!("{n} in “{}”", crate::folders::name(folder));
        let mut parts: Vec<String> = folders.iter().take(3).map(part).collect();
        if folders.len() > 3 {
            let more: usize = folders[3..].iter().map(|(_, n)| n).sum();
            parts.push(format!("{more} elsewhere"));
        }
        if parts.is_empty() {
            return String::new();
        }
        format!("Files that are out of date: {}", parts.join(", "))
    }

    /// What the main button says: how many files there will be, or photos if that is the same.
    pub fn export_button(&self) -> String {
        let (photos, kinds) =
            (self.photos_to_export(self.export_scope).len(), self.exports.ticked.len().max(1));
        match (photos, kinds) {
            (0 | 1, 1) => "Export".into(),
            (_, 1) => format!("Export {photos} photos"),
            _ => format!("Export {} files", photos * kinds),
        }
    }

    /// The name of each ticked preset, what it makes and where that goes.
    pub fn export_kinds(&self) -> Vec<(String, String, String)> {
        let kind = |preset: ExportPreset| {
            let options = &preset.options;
            let folder = options.folder.as_ref().or(self.export.folder.as_ref());
            let mut place =
                folder.map_or("In the folder you choose".into(), |f| crate::folders::name(f));
            if !options.subfolder.trim().is_empty() {
                place += &format!(" / {}", options.subfolder.trim());
            }
            (preset.name.clone(), describe(options), place)
        };
        self.ticked_kinds().into_iter().map(kind).collect()
    }

    /// The ticked presets, each with the folder that its files go to.
    fn ticked_kinds(&self) -> Vec<ExportPreset> {
        let mut ticked = self.exports.all_ticked();
        self.keep_in_place(&mut ticked, &self.photos_to_export(self.export_scope));
        ticked
    }

    /// Together with other kinds a preset has a folder of its own. Alone it stays there if
    /// that is where the files of these photos are.
    pub(super) fn keep_in_place(&self, presets: &mut [ExportPreset], photos: &[PhotoId]) {
        keep_apart(presets);
        if let [only] = presets
            && let Some(own) = self.own_folder(only, self.export.folder.as_ref(), photos)
        {
            only.options.subfolder = own;
        }
    }

    fn own_folder(
        &self,
        preset: &ExportPreset,
        usual: Option<&PathBuf>,
        photos: &[PhotoId],
    ) -> Option<String> {
        let folder = preset.options.folder.as_ref().or(usual)?;
        let own = inside(&preset.options.subfolder, &folder_for(&preset.name));
        let folder = folder.join(&own);
        let is_in = |made: &pm_catalog::Exported| {
            let path = Path::new(&*made.path);
            path.parent() == Some(&folder) && path.exists()
        };
        photos.iter().any(|id| self.library.files_made(*id).any(is_in)).then_some(own)
    }

    /// What to make of each photo: all ticked presets, or else what is in the form.
    pub fn export_outputs(&self) -> Vec<ExportOptions> {
        let ticked = self.ticked_kinds().into_iter();
        let mut outputs: Vec<_> = ticked.map(|p| p.options).collect();
        if outputs.is_empty() {
            outputs.push(self.export.clone());
        }
        for options in &mut outputs {
            if options.folder.is_none() {
                options.folder = self.export.folder.clone();
            }
        }
        outputs
    }

    /// Fills the form in from a preset. Those without a folder use the last one.
    pub fn choose_export_preset(&mut self, index: usize) {
        let Some(preset) = self.exports.presets.get(index) else { return };
        if !self.exports.ticked.is_empty() {
            // The form is not there, and ticks are easily lost otherwise.
            return self.exports.tick(index);
        }
        let mut preset = preset.clone();
        let folder = preset.options.folder.take().or_else(|| self.export.folder.take());
        let photos = self.photos_to_export(self.export_scope);
        if let Some(own) = self.own_folder(&preset, folder.as_ref(), &photos) {
            preset.options.subfolder = own;
        }
        let ExportPreset { name, options } = preset;
        let options = ExportOptions { folder, ..options };
        self.export = options;
        self.exports.chosen = Some(name);
        self.export_form += 1;
    }

    /// Names every file. Two files of one go never get the same name, and neither does
    /// one that was made from another photo before. A photo that was exported like this
    /// before keeps its name, so that the file can be replaced or left out.
    pub fn export_batch(&self, photos: &[PhotoId], outputs: Vec<ExportOptions>) -> ExportBatch {
        // Most disks see no difference between large and small letters.
        let key = |path: &Path| path.to_string_lossy().to_lowercase();
        let mut taken = HashSet::new();
        let mut names = HashMap::new();
        // For each output, the first number that nothing has yet.
        let mut next: Vec<usize> = outputs.iter().map(|o| o.first).collect();
        for (i, id) in photos.iter().enumerate() {
            let (Some(source), Some(file)) = (self.library.path(*id), self.library.file_of(*id))
            else {
                continue;
            };
            let mut name = |(at, options): (usize, &ExportOptions)| {
                let pattern = pattern(options);
                let counts = pattern.contains("{number}");
                // Then every file is a new one.
                let adds = counts && options.existing == Existing::Rename;
                let named = |number| Naming(pattern).name(&source, &file.facts, number);
                // Without a folder, names still have to differ.
                let path_of =
                    |name: &str| wanted_path(&source, name, options).unwrap_or_else(|| name.into());
                let is_free = |name: &str| {
                    let path = path_of(name);
                    let of = self.library.made_as(&path).map(|made| made.photo);
                    let is_other = match of {
                        Some(photo) => (photo != *id || adds) && path.exists(),
                        // Counting goes on after files that are there already.
                        None => counts && options.existing != Existing::Skip && path.exists(),
                    };
                    !is_other && !taken.contains(&key(&path))
                };
                let number = next[at].max(options.first + i);
                let first = named(number);
                let is_own = |name: &str| {
                    self.library.made_as(&path_of(name)).is_some_and(|made| made.photo == *id)
                };
                let old = || self.exported_name(*id, options, &path_of(&first));
                let known = if adds || is_own(&first) { None } else { old() };
                let name = if let Some(old) = known.filter(|old| is_free(old)) {
                    old
                } else if counts {
                    let free = (number..).map(|n| (n, named(n))).find(|(_, name)| is_free(name));
                    let (used, name) = free.expect("some number is always free");
                    if used > number {
                        next[at] = used + 1;
                    }
                    name
                } else {
                    let numbered = (2..).map(|n| format!("{first}-{n}"));
                    let mut all = std::iter::once(first.clone()).chain(numbered);
                    all.find(|name| is_free(name)).expect("some number is always free")
                };
                taken.insert(key(&path_of(&name)));
                name
            };
            names.insert(*id, outputs.iter().enumerate().map(&mut name).collect());
        }
        ExportBatch { outputs: outputs.into_iter().map(Arc::new).collect(), names }
    }

    /// The name of the first file that was made from a photo in the same way and at the
    /// same place, and that still is there.
    fn exported_name(&self, id: PhotoId, options: &ExportOptions, wanted: &Path) -> Option<String> {
        let place = |path: &Path| {
            let part = |p: Option<&std::ffi::OsStr>| p.map(|p| p.to_string_lossy().to_lowercase());
            (part(path.parent().map(Path::as_os_str)), part(path.extension()))
        };
        let is_like_it = |made: &&pm_catalog::Exported| {
            let path = Path::new(&*made.path);
            *made.naming == *pattern(options) && place(path) == place(wanted) && path.exists()
        };
        let first = self.library.files_made(id).filter(is_like_it).min_by_key(|made| made.at)?;
        Some(Path::new(&*first.path).file_stem()?.to_string_lossy().into())
    }

    /// How many files are there already, of those that the user wants to be asked
    /// about.
    pub fn in_the_way(&self, batch: &ExportBatch) -> usize {
        let there = |(id, names): (&PhotoId, &Vec<String>)| {
            let Some(source) = self.library.path(*id) else { return 0 };
            let files = batch.outputs.iter().zip(names);
            files
                .filter(|(options, _)| options.existing == Existing::Ask)
                .filter_map(|(options, name)| wanted_path(&source, name, options))
                .filter(|path| path.exists())
                .count()
        };
        batch.names.iter().map(there).sum()
    }

    /// How many of those were made in another way, and how the first of them was.
    pub fn made_otherwise(&self, batch: &ExportBatch) -> Option<(usize, String)> {
        let kinds = batch.outputs.iter().map(|options| describe(options)).collect::<Vec<_>>();
        let others = |(id, names): (&PhotoId, &Vec<String>)| {
            let source = self.library.path(*id);
            let files = batch.outputs.iter().zip(names).zip(&kinds);
            let of = |((options, name), kind): ((&Arc<ExportOptions>, &String), &String)| {
                let path = wanted_path(source.as_ref()?, name, options).filter(|p| p.exists())?;
                let made = &self.library.made_as(&path)?.kind;
                (options.existing == Existing::Ask && **made != **kind).then(|| made.to_string())
            };
            files.filter_map(of).collect::<Vec<_>>()
        };
        let mut others: Vec<_> = batch.names.iter().flat_map(others).collect();
        others.sort();
        Some((others.len(), others.into_iter().next()?))
    }

    /// Exports photos, reading the edits of any that have not been opened yet.
    pub fn export_photos(&mut self, photos: &[PhotoId], batch: Arc<ExportBatch>) {
        self.change_many(photos, &Change::Export(batch));
    }

    /// Photos whose edits have to be read before they can be exported.
    pub fn exports_pending(&self) -> usize {
        let files = |change: &Change| match change {
            Change::Export(batch) => batch.outputs.len(),
            _ => 0,
        };
        self.pending.iter().map(|(_, _, change)| files(change)).sum()
    }

    pub fn drop_pending_exports(&mut self) {
        self.pending.retain(|(_, _, change)| !matches!(change, Change::Export(_)));
    }

    /// What has been written about a photo.
    pub fn about(&self, id: PhotoId) -> About {
        let Some(photo) = self.library.photo(id) else { return About::default() };
        let path = |k: &pm_catalog::KeywordId| {
            self.library.keyword_path(*k).iter().map(|k| k.name.clone()).collect()
        };
        About {
            title: photo.words.title.to_string(),
            caption: photo.words.caption.to_string(),
            creator: photo.words.creator.to_string(),
            copyright: photo.words.copyright.to_string(),
            rating: photo.rating,
            keywords: photo.keywords.iter().map(path).collect(),
        }
    }

    /// What the form makes of the current photo, or what is wrong with it.
    pub fn export_example(&self) -> Result<String, String> {
        let outputs = self.export_outputs();
        if outputs.iter().any(|o| matches!(&o.space, ColourSpace::Profile(p) if !p.is_file())) {
            return Err("The colour profile is not there any more".into());
        }
        for mark in outputs.iter().filter_map(|o| o.watermark.as_ref()) {
            match &mark.kind {
                MarkKind::Image(path) if !path.is_file() => {
                    return Err("Choose a picture for the watermark".into());
                }
                MarkKind::Text(text) if text.trim().is_empty() => {
                    return Err("The watermark has no text yet".into());
                }
                _ => {}
            }
        }
        let Some(photo) = self.current() else { return Ok(String::new()) };
        if outputs.len() > 1 {
            return Ok(format!("{} files from each photo", outputs.len()));
        }
        let batch = self.export_batch(&[photo], outputs);
        let (Some(names), Some(source)) = (batch.names.get(&photo), self.library.path(photo))
        else {
            return Ok(String::new());
        };
        let options = &batch.outputs[0];
        let own = source.extension().and_then(|e| e.to_str()).unwrap_or_default();
        let mut text = format!("{}.{}", names[0], options.format.extension().unwrap_or(own));
        if let Some((width, height)) = self.exported_size(photo, options) {
            text += &format!(", {width} × {height}");
        }
        Ok(text)
    }

    /// Width and height of the file, if the photo's are known.
    pub fn exported_size(&self, photo: PhotoId, options: &ExportOptions) -> Option<(u32, u32)> {
        let size = self.library.file_of(photo).map(|f| (f.facts.width, f.facts.height));
        let size = size.filter(|s| s.0 > 0 && options.format.is_drawn())?;
        Some(options.size.of(self.cropped(photo, size), options.enlarge))
    }

    /// The size of a photo after cropping, if its edit has been read.
    fn cropped(&self, photo: PhotoId, size: (u32, u32)) -> (u32, u32) {
        let Some(document) = self.documents.get(&photo) else { return size };
        let settings = &document.history.now;
        let size = if settings.turns % 2 == 1 { (size.1, size.0) } else { size };
        let canvas = Canvas::cropped(size, settings.crop);
        (canvas.width as u32, canvas.height as u32)
    }

    pub fn export_file_chosen(&mut self, which: ExportFile, chosen: Option<PathBuf>) {
        if let Some(path) = chosen {
            match which {
                ExportFile::Profile => self.export.space = ColourSpace::Profile(path),
                ExportFile::ProofProfile => self.proof.space = ColourSpace::Profile(path),
                ExportFile::App => self.export.afterwards = Afterwards::OpenIn(path),
                ExportFile::Editor => self.editor = Some(path),
                ExportFile::Logo => {
                    let mark = self.export.watermark.get_or_insert_default();
                    mark.kind = MarkKind::Image(path);
                }
            }
        }
        // Also if nothing was, as the form is ahead of what is known by then.
        self.export_form += 1;
    }
}
