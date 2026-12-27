//! Files that were exported before their photos changed, and bringing them up to date.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pm_catalog::{ExportState, Exported, PhotoId, Upkeep, drive_is_there};
use pm_export::{ColourSpace, Existing, ExportOptions, MarkKind};

use super::{ExportBatch, ExportScope, Model, describe, pattern};
use crate::flow::count;

/// Files that were made within so many seconds were most likely made in one go.
const ONE_GO: i64 = 600;

/// Files in one folder that show photos as they were before they changed.
#[derive(Clone, Debug)]
pub struct OldFiles {
    pub folder: PathBuf,
    /// They were deleted or moved away.
    pub gone: bool,
    /// They are on a drive that is not connected.
    pub away: bool,
    files: Vec<OldFile>,
    /// They are to be made again.
    pub on: bool,
    /// When the last of them was made.
    at: i64,
    /// Somebody has said that they stay as they are. This is how it was before.
    kept: Option<Vec<(Box<str>, Upkeep)>>,
}

#[derive(Clone, Debug)]
struct OldFile {
    made: Exported,
    /// How to make it again, or why nobody can.
    options: Result<Arc<ExportOptions>, Obstacle>,
    /// Something else has changed it since.
    is_changed: bool,
}

/// Why a file cannot be made again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Obstacle {
    Forgotten,
    /// The photo itself is not there.
    NoPhoto,
    NoProfile,
    NoLogo,
}

impl Obstacle {
    fn text(self, files: usize) -> &'static str {
        match self {
            Self::Forgotten if files == 1 => "it is not known any more how it was made",
            Self::Forgotten => "it is not known any more how they were made",
            Self::NoPhoto if files == 1 => "the original photo is not there",
            Self::NoPhoto => "the original photos are not there",
            Self::NoProfile => "the colour profile is not there any more",
            Self::NoLogo => "the picture for the watermark is not there any more",
        }
    }
}

/// Why some of these files cannot be made again, and how many each is about.
fn obstacles(files: &[&OldFile]) -> Vec<(Obstacle, usize)> {
    let mut all: Vec<(Obstacle, usize)> = Vec::new();
    for why in files.iter().filter_map(|old| old.options.as_ref().err()) {
        match all.iter_mut().find(|(w, _)| w == why) {
            Some((_, n)) => *n += 1,
            None => all.push((*why, 1)),
        }
    }
    all
}

/// Whether something that files were made with is not there any more.
fn what_is_gone(options: &ExportOptions) -> Option<Obstacle> {
    if matches!(&options.space, ColourSpace::Profile(p) if !p.is_file()) {
        return Some(Obstacle::NoProfile);
    }
    let kind = &options.watermark.as_ref()?.kind;
    matches!(kind, MarkKind::Image(path) if !path.is_file()).then_some(Obstacle::NoLogo)
}

/// The same for the export dialog.
pub struct OldRow {
    /// Its place in `Model::old_files`.
    pub at: usize,
    pub name: String,
    pub about: String,
    pub folder: String,
    pub on: bool,
    pub kept: bool,
    /// Whether any of them can be made again.
    pub can: bool,
}

/// What it takes to remember how a file was made, see `Library::note_made`.
pub fn made_with(options: &ExportOptions) -> (String, String, String) {
    // That is another question every time.
    let bare = ExportOptions { existing: Existing::default(), ..options.clone() };
    let all = serde_json::to_string(&bare).unwrap_or_default();
    (pattern(options).to_owned(), describe(options), all)
}

impl Model {
    /// Photos on show whose files show an earlier state of them.
    fn outdated(&self) -> impl Iterator<Item = &pm_catalog::Photo> {
        let photos = self.photos.iter().filter_map(|id| self.library.photo(*id));
        photos.filter(|p| self.library.export_state(p) == ExportState::Outdated)
    }

    /// Finds out where there are such files. What was made last is most likely what has to
    /// be made again.
    pub(super) fn find_old_files(&mut self) {
        self.library.look_for_old_files(&self.photos);
        let mut found: HashMap<(&Path, bool), OldFiles> = HashMap::new();
        let mut known: HashMap<&str, Result<Arc<ExportOptions>, Obstacle>> = HashMap::new();
        for photo in self.outdated() {
            let is_there = self.library.file_of(photo.id).is_some_and(|file| !file.missing);
            let Some(source) = self.library.path(photo.id) else { continue };
            let old = self.library.old_files(photo).map(|made| (made, false));
            let lost = self.library.lost_files(photo).map(|made| (made, true));
            // Those that are on their way are not to be made twice.
            let is_coming = |made: &Exported| self.updating.get(&made.path) == Some(&photo.look);
            for (made, gone) in old.chain(lost).filter(|(made, _)| !is_coming(made)) {
                let files = found.entry((made.folder(), gone)).or_insert_with(|| OldFiles {
                    folder: made.folder().to_owned(),
                    gone,
                    away: !drive_is_there(made.folder()),
                    files: Vec::new(),
                    on: false,
                    at: 0,
                    kept: None,
                });
                files.at = files.at.max(made.at);
                let how = self.library.how_made(made).ok_or(Obstacle::Forgotten);
                let options = how.and_then(|how| {
                    let read = || {
                        let options = serde_json::from_str(how).map_err(|_| Obstacle::Forgotten)?;
                        what_is_gone(&options).map_or_else(|| Ok(Arc::new(options)), Err)
                    };
                    known.entry(how).or_insert_with(read).clone()
                });
                // One made from a smart preview would be smaller.
                let options = options.and_then(|o| is_there.then_some(o).ok_or(Obstacle::NoPhoto));
                let is_changed = made.is_changed(&source);
                files.files.push(OldFile { made: made.clone(), options, is_changed });
            }
        }
        let mut files: Vec<OldFiles> = found.into_values().collect();
        // What is still there comes first, and of that what was made last.
        files.sort_by(|a, b| {
            (a.gone || a.away, -a.at, &a.folder).cmp(&(b.gone || b.away, -b.at, &b.folder))
        });
        let last = files.first().map_or(0, |f| f.at);
        files.iter_mut().for_each(|f| f.on = !f.gone && !f.away && last - f.at <= ONE_GO);
        self.old_files = files;
    }

    /// The photos that all of these files are of.
    pub(super) fn photos_with_old_files(&self) -> Vec<PhotoId> {
        let all: HashSet<PhotoId> =
            self.old_files.iter().flat_map(|f| &f.files).map(|old| old.made.photo).collect();
        self.photos.iter().copied().filter(|id| all.contains(id)).collect()
    }

    /// Those of the files that are not of photos which are left out.
    fn wanted_files<'a>(&self, old: &'a OldFiles) -> Vec<&'a OldFile> {
        let wanted: HashSet<PhotoId> =
            self.photos_to_export(ExportScope::ChangedSince).into_iter().collect();
        old.files.iter().filter(|old| wanted.contains(&old.made.photo)).collect()
    }

    /// Files in the ticked folders. One where nothing can be made again is not ticked.
    fn ticked_files(&self) -> impl Iterator<Item = &OldFile> {
        let ticked = self.old_files.iter().filter(|f| f.on && !f.away && f.kept.is_none());
        let files = ticked.map(|old| self.wanted_files(old));
        files.filter(|files| files.iter().any(|old| old.options.is_ok())).flatten()
    }

    /// Those that are to be made again, and how.
    fn files_to_make(&self) -> Vec<(&OldFile, &ExportOptions)> {
        self.ticked_files().filter_map(|old| Some((old, &**old.options.as_ref().ok()?))).collect()
    }

    /// The ticked files are on their way.
    pub fn update_ticked(&mut self) {
        let look = |made: &Exported| self.library.photo(made.photo).map(|photo| photo.look);
        let coming = self.files_to_make().into_iter();
        let coming: Vec<_> =
            coming.filter_map(|(old, _)| Some((old.made.path.clone(), look(&old.made)?))).collect();
        self.updating.extend(coming);
    }

    pub fn old_files_rows(&self) -> Vec<OldRow> {
        let row = |(at, old): (usize, &OldFiles)| {
            let files = self.wanted_files(old);
            let first = files.first()?;
            let first = &first.made.kind;
            let kinds: HashSet<&str> = files.iter().map(|old| &*old.made.kind).collect();
            let kind = match kinds.len() {
                1 => first.to_string(),
                2 => format!("{first}, and one other kind"),
                n => format!("{first}, and {} other kinds", n - 1),
            };
            let can = !old.away && files.iter().any(|old| old.options.is_ok());
            let obstacles = obstacles(&files);
            let number = count(files.len(), "file");
            let kept = old.kept.is_some();
            let about = match (kept, old.gone) {
                (true, _) if files.len() == 1 => "1 file stays as it is".into(),
                (true, _) => format!("{number} stay as they are"),
                _ if old.away => format!("{number} on a drive that is not connected"),
                _ if !can => match obstacles[..] {
                    [(why, n)] => format!("{number}, but {}", why.text(n)),
                    _ => format!("{number}, but none of them can be made again"),
                },
                (_, true) => format!("{number}, deleted or moved since: {kind}"),
                (_, false) => format!("{number}: {kind}"),
            };
            Some(OldRow {
                at,
                name: crate::folders::name(&old.folder),
                about,
                folder: crate::folders::short_path(&old.folder, 48),
                on: old.on && !kept && can,
                kept,
                can,
            })
        };
        self.old_files.iter().enumerate().filter_map(row).collect()
    }

    /// Says that files stay as they are, whatever has happened to their photos, or takes
    /// that back.
    pub fn keep_old_files(&mut self, at: usize) {
        let Some(old) = self.old_files.get(at) else { return };
        let files = self.wanted_files(old);
        if let Some(before) = old.kept.clone() {
            let label = format!("Keep {} up to date", count(files.len(), "file"));
            self.step(&label, |l| _ = l.set_upkeep(&before));
            self.old_files[at].kept = None;
            return;
        }
        // Those of the same kind from before that would take their place otherwise.
        let with_earlier = |old: &&OldFile| {
            let now = &old.made;
            let all = self.library.files_made(now.photo);
            let like_it = all.filter(|m| m.folder() == now.folder() && m.kind == now.kind);
            let earlier = like_it.filter(|m| m.upkeep == now.upkeep && m.at <= now.at);
            earlier.map(|m| (m.path.clone(), Upkeep::Finished)).collect::<Vec<_>>()
        };
        let all: Vec<_> = files.iter().flat_map(with_earlier).collect();
        let (number, place) = (count(files.len(), "file"), crate::folders::name(&old.folder));
        let stay = if files.len() == 1 { "stays as it is" } else { "stay as they are" };
        let label =
            format!("Leave {number} as {}", if files.len() == 1 { "it is" } else { "they are" });
        let mut before = Vec::new();
        self.step(&label, |l| before = l.set_upkeep(&all));
        self.old_files[at].kept = Some(before);
        self.offer_undo(format!("{number} in “{place}” {stay}"));
    }

    /// What it takes to make the ticked files again: at the same place, under the same name
    /// and with the same settings. A file that was changed in another app is not replaced.
    pub fn old_files_again(&self) -> Vec<(Vec<PhotoId>, ExportBatch)> {
        let mut batches: Vec<(ExportOptions, Vec<PhotoId>, ExportBatch)> = Vec::new();
        for (old, options) in self.files_to_make() {
            let (made, mut options) = (&old.made, options.clone());
            options.folder = Some(made.folder().to_owned());
            options.subfolder = String::new();
            options.existing = Existing::Overwrite;
            let name = Path::new(&*made.path).file_stem().unwrap_or_default().to_string_lossy();
            let fits = |(o, _, batch): &(ExportOptions, _, ExportBatch)| {
                *o == options && !batch.names.contains_key(&made.photo)
            };
            let batch = match batches.iter().position(fits) {
                Some(at) => &mut batches[at],
                None => {
                    let outputs = vec![Arc::new(options.clone())];
                    let batch = ExportBatch { outputs, names: HashMap::new(), updates: true };
                    batches.push((options, Vec::new(), batch));
                    batches.last_mut().expect("it was just added")
                }
            };
            batch.1.push(made.photo);
            batch.2.names.insert(made.photo, vec![name.into_owned()]);
        }
        batches.into_iter().map(|(_, photos, batch)| (photos, batch)).collect()
    }

    /// What will happen to them, or why nothing can.
    pub(super) fn about_old_files(&self) -> Result<String, String> {
        let files = self.files_to_make();
        if files.is_empty() {
            return Err("Tick what to bring up to date".into());
        }
        let stuck = obstacles(&self.ticked_files().collect::<Vec<_>>());
        let number: usize = stuck.iter().map(|(_, n)| n).sum();
        let stay = if number == 1 { "stays" } else { "stay" };
        let stay = format!("{} {stay} as before", count(number, "file"));
        let stuck = match stuck[..] {
            [] => None,
            [(why, n)] => Some(format!("{stay}, because {}", why.text(n))),
            _ => {
                let each = stuck.iter().map(|(why, n)| format!("{n} because {}", why.text(*n)));
                Some(format!("{stay}: {}", each.collect::<Vec<_>>().join(", ")))
            }
        };
        let changed = match files.iter().filter(|(old, _)| old.is_changed).count() {
            0 => None,
            1 => Some("1 changed in another app is kept, and the new one gets a number".into()),
            n => {
                Some(format!("{n} changed in another app are kept, and the new ones get a number"))
            }
        };
        Ok(changed.into_iter().chain(stuck).collect::<Vec<_>>().join(". "))
    }

    pub(super) fn update_button(&self) -> String {
        match self.files_to_make().len() {
            0 => "Update".into(),
            n => format!("Update {}", count(n, "file")),
        }
    }
}
