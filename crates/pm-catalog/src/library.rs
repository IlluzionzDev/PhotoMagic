//! Everything in the catalog that has to be at hand at once: photos, folders,
//! collections and keywords. It is changed here first; what has to be written
//! to disk collects in `writes`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use pm_edit::HistoryRecord;
use serde::{Deserialize, Serialize};

use crate::ids::{
    CollectionId, ContentId, FileId, FolderId, KeywordId, PhotoId, StackId, fingerprint,
};
use crate::rules::Rules;
use crate::scan::{is_same_file, size_and_time};
use crate::{Edit, is_finished, look_of, sidecar_of, time};

/// Always there, for gathering photos quickly.
pub const QUICK: CollectionId = CollectionId(1);
/// Everything else is numbered from here.
const FIRST_ID: i64 = 100;

/// A RAW file on disk.
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub id: FileId,
    pub folder: FolderId,
    pub name: Box<str>,
    pub facts: Facts,
    /// When it came into the catalog.
    pub added: i64,
    /// Which import or folder it came with.
    pub import: i64,
    /// Not where it should be. Only known while the app runs.
    pub missing: bool,
    /// Only if somebody asked for it.
    pub looked: Option<Arc<Looked>>,
}

/// What a look at the picture itself has found, to help with choosing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Looked {
    /// Which way of judging it comes from. An older one is as good as none.
    pub version: u8,
    /// How sharp the subject is, from 0 to 100, if that could be told.
    pub sharp: Option<u8>,
    /// How many people the photo is about, and how many of them have their eyes
    /// closed.
    pub faces: u8,
    pub closed: u8,
    /// What it looks like in a few numbers, to compare it with others.
    pub look: Box<[u8]>,
}

impl File {
    /// How sharp it is, if that is known.
    pub fn sharp(&self) -> Option<u8> {
        self.looked.as_ref()?.sharp
    }

    pub fn has_closed_eyes(&self) -> bool {
        self.looked.as_ref().is_some_and(|l| l.closed > 0)
    }
}

/// What can be read from the file itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    pub size: u64,
    pub modified: i64,
    pub content: ContentId,
    /// On the camera's clock: see [`crate::time`].
    pub taken: Option<i64>,
    pub camera: Arc<str>,
    pub lens: Arc<str>,
    pub iso: Option<u32>,
    /// In seconds.
    pub shutter: Option<f32>,
    pub aperture: Option<f32>,
    pub focal: Option<f32>,
    /// Once upright. 0 if not known.
    pub width: u32,
    pub height: u32,
}

impl Facts {
    /// When it was taken, or else when the file was last changed.
    pub fn time(&self) -> i64 {
        self.taken.unwrap_or_else(|| time::here(self.modified))
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub enum Flag {
    Rejected,
    #[default]
    None,
    Picked,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub enum Label {
    #[default]
    None,
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
}

impl Label {
    pub const ALL: [Self; 6] =
        [Self::None, Self::Red, Self::Yellow, Self::Green, Self::Blue, Self::Purple];

    pub fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Red => "Red",
            Self::Yellow => "Yellow",
            Self::Green => "Green",
            Self::Blue => "Blue",
            Self::Purple => "Purple",
        }
    }

    /// Understands our names, and those that Adobe's apps come with: other sets
    /// of words, and the colours in other languages.
    pub fn named(name: &str) -> Option<Self> {
        const OTHERS: [(Label, &[&str]); 5] = [
            (
                Label::Red,
                &["select", "to delete", "rot", "rouge", "rojo", "rosso", "rood", "vermelho"],
            ),
            (
                Label::Yellow,
                &[
                    "second",
                    "color correction needed",
                    "gelb",
                    "jaune",
                    "amarillo",
                    "giallo",
                    "geel",
                    "amarelo",
                ],
            ),
            (Label::Green, &["approved", "good to use", "grün", "vert", "verde", "groen"]),
            (Label::Blue, &["review", "retouching needed", "blau", "bleu", "azul", "blu", "blauw"]),
            (
                Label::Purple,
                &[
                    "to do", "to print", "lila", "violet", "pourpre", "púrpura", "viola", "paars",
                    "roxo",
                ],
            ),
        ];
        let name = name.trim().to_lowercase();
        let ours = Self::ALL.into_iter().find(|l| l.name().to_lowercase() == name);
        ours.or_else(|| Some(OTHERS.iter().find(|(_, words)| words.contains(&&*name))?.0))
    }
}

/// What people write about a photo.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Words {
    pub title: Box<str>,
    pub caption: Box<str>,
    pub creator: Box<str>,
    pub copyright: Box<str>,
    /// Tells virtual copies apart.
    pub copy_name: Box<str>,
}

/// One version of a file: the original, or a virtual copy.
#[derive(Clone, Debug, PartialEq)]
pub struct Photo {
    pub id: PhotoId,
    pub file: FileId,
    /// 0 for the original, then counting up.
    pub copy: u32,
    pub rating: u8,
    pub flag: Flag,
    pub label: Label,
    pub words: Words,
    pub keywords: Vec<KeywordId>,
    pub stack: Option<StackId>,
    /// Its place in the stack.
    pub place: u32,
    /// An edit has been saved for it, perhaps one that changes nothing.
    pub saved: bool,
    /// A fingerprint of its settings, or 0 if they are the usual ones.
    pub look: u64,
    /// The look that an import gave it. Nobody has worked on it since then if it
    /// still has that.
    pub arrived: u64,
    /// The look that it was given last together with other photos, unless somebody
    /// had worked on it by itself before.
    pub made: u64,
    /// When its settings last changed.
    pub edited: i64,
    /// Taken out of the library, though not forgotten.
    pub removed: bool,
    /// Everything it can be found by, in lower case.
    pub(crate) text: Box<str>,
}

/// What is known about a file that was exported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exported {
    pub path: Box<str>,
    pub photo: PhotoId,
    /// How the photo looked then.
    pub look: u64,
    /// The pattern that its name was made from.
    pub naming: Arc<str>,
    /// What was made of it, such as a JPEG of some size, in words.
    pub kind: Arc<str>,
    pub at: i64,
    pub upkeep: Upkeep,
    /// Stands for everything that it takes to make it again, see `how_made`. 0 if that is
    /// not known.
    pub(crate) options: u64,
    pub stamp: Stamp,
}

impl Exported {
    pub fn folder(&self) -> &Path {
        Path::new(&*self.path).parent().unwrap_or(Path::new(""))
    }

    /// See [`Stamp::is_changed`].
    pub fn is_changed(&self, source: &Path) -> bool {
        self.stamp.is_changed(Path::new(&*self.path), source)
    }
}

/// By what to tell whether something else has changed an exported file since it was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    /// Its size and time once it was made.
    pub(crate) file: (u64, i64),
    /// The same for the edit that was written next to it, or nothing.
    pub(crate) beside: (u64, i64),
}

impl Stamp {
    pub fn of(file: &Path, beside: Option<&Path>) -> Self {
        let of = |path: &Path| size_and_time(path).unwrap_or_default();
        Self { file: of(file), beside: beside.map(of).unwrap_or_default() }
    }

    /// Whether something else has changed the file, or the edit next to it. If that is also
    /// the one next to `source`, the photo itself, it changes all the time and says nothing.
    pub fn is_changed(self, file: &Path, source: &Path) -> bool {
        let beside = sidecar_of(file);
        is_other(file, self.file)
            || self.beside != (0, 0)
                && is_other(&beside, self.beside)
                && !is_same_file(&beside, &sidecar_of(source))
    }

    /// Whether nobody loses anything if what is at `place` is replaced: the file, or the
    /// edit next to it.
    pub fn may_replace(self, file: &Path, place: &Path, source: &Path) -> bool {
        if *place == *sidecar_of(file) {
            return !is_other(place, self.beside);
        }
        place == file && !self.is_changed(file, source)
    }
}

/// Whether a file is there, but not the one that had this size and time.
fn is_other(path: &Path, stamp: (u64, i64)) -> bool {
    size_and_time(path).is_ok_and(|now| now != stamp)
}

/// Whether a file that was exported has to be made again when its photo changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Upkeep {
    #[default]
    Wanted,
    /// It was deleted or moved away.
    Gone,
    /// It stays as it is, as somebody has said.
    Finished,
}

impl Upkeep {
    pub(crate) fn number(self) -> i64 {
        self as i64
    }

    pub(crate) fn from_number(number: i64) -> Self {
        match number {
            1 => Self::Gone,
            2 => Self::Finished,
            _ => Self::Wanted,
        }
    }
}

/// Whether a photo was exported, as far as that is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportState {
    Never,
    Done,
    /// Its settings have changed since.
    Outdated,
}

impl Photo {
    /// Whether its settings are others than those it came with.
    pub fn is_changed(&self) -> bool {
        self.is_change(self.look)
    }

    fn is_change(&self, look: u64) -> bool {
        look != 0 && look != self.arrived
    }

    pub fn new(id: PhotoId, file: FileId) -> Self {
        Self {
            id,
            file,
            copy: 0,
            rating: 0,
            flag: Flag::None,
            label: Label::None,
            words: Words::default(),
            keywords: Vec::new(),
            stack: None,
            place: 0,
            saved: false,
            look: 0,
            arrived: 0,
            made: 0,
            edited: 0,
            removed: false,
            text: "".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Collection {
    pub id: CollectionId,
    pub parent: Option<CollectionId>,
    pub name: String,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Holds other collections.
    Set,
    Manual(BTreeSet<PhotoId>),
    Smart(Rules),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Keyword {
    pub id: KeywordId,
    pub parent: Option<KeywordId>,
    pub name: String,
    pub synonyms: Vec<String>,
}

/// Something to write to disk.
#[derive(Clone, Debug)]
pub enum Write {
    Folder(FolderId, Option<PathBuf>),
    File(Box<File>),
    Photo(Box<Photo>),
    Collection(CollectionId, Option<Box<Collection>>),
    /// Photos added to or taken from a collection.
    Items(CollectionId, Vec<PhotoId>, bool),
    Keyword(KeywordId, Option<Box<Keyword>>),
    /// Whether a stack is spread out.
    Stack(StackId, bool),
    /// For the file with this content.
    Looked(FileId, ContentId, Arc<Looked>),
    Setting(String, String),
    /// A file that was made from a photo.
    Exported(Exported),
    Edit(PhotoId, Box<(Edit, HistoryRecord)>),
    /// A virtual copy starts with the edit of the photo it was made from.
    CopyEdit(PhotoId, PhotoId),
    /// Says when everything before it is safely on disk.
    Sync(std::sync::mpsc::Sender<()>),
}

/// A finished change to the library that can be taken back.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Step {
    pub label: String,
    /// What was changed, in that order.
    rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// How it was, or `None` if it was not there, and what it became.
    Photo(PhotoId, Option<Box<Photo>>, Box<Photo>),
    /// The photos that were put into a collection, and those that were taken out.
    Items(CollectionId, Vec<PhotoId>, Vec<PhotoId>),
    /// How these were, or `None` if they were not there.
    Collection(CollectionId, Option<Box<Collection>>),
    Keyword(KeywordId, Option<Box<Keyword>>),
    Stack(StackId, bool),
    /// How it was for an exported file.
    Upkeep(Box<str>, Upkeep),
}

impl Step {
    /// The photos it changed. Some may come more than once.
    pub fn photos(&self) -> impl Iterator<Item = PhotoId> + '_ {
        self.rows.iter().flat_map(|row| {
            let (one, new, gone): (_, &[_], &[_]) = match row {
                Row::Photo(id, ..) => (Some(*id), &[], &[]),
                Row::Items(_, new, gone) => (None, new, gone),
                _ => (None, &[], &[]),
            };
            one.into_iter().chain(new.iter().chain(gone).copied())
        })
    }

    /// Forgets what it did to these photos, so that they stay as they are.
    pub fn leave_out(&mut self, photos: &HashSet<PhotoId>) {
        self.rows.retain_mut(|row| match row {
            Row::Photo(id, ..) => !photos.contains(id),
            Row::Items(_, new, gone) => {
                new.retain(|id| !photos.contains(id));
                gone.retain(|id| !photos.contains(id));
                !(new.is_empty() && gone.is_empty())
            }
            _ => true,
        });
    }

    /// Makes one step of this and what was done after it.
    pub fn append(&mut self, later: Self) {
        self.rows.extend(later.rows);
    }
}

#[derive(Debug, Default)]
pub struct Library {
    pub(crate) folders: BTreeMap<FolderId, PathBuf>,
    pub(crate) files: HashMap<FileId, File>,
    pub(crate) photos: HashMap<PhotoId, Photo>,
    pub(crate) collections: BTreeMap<CollectionId, Collection>,
    pub(crate) keywords: BTreeMap<KeywordId, Keyword>,
    pub(crate) open_stacks: HashSet<StackId>,
    pub(crate) settings: BTreeMap<String, String>,

    folder_at: HashMap<PathBuf, FolderId>,
    file_at: HashMap<(FolderId, Box<str>), FileId>,
    by_content: HashMap<ContentId, FileId>,
    /// The photos made from each file, in the order they were made.
    made_from: HashMap<FileId, Vec<PhotoId>>,
    /// Cameras and lenses, each stored once.
    names: HashSet<Arc<str>>,
    /// Keywords that were looked up by their path before.
    keyword_at: HashMap<Vec<String>, KeywordId>,
    /// Exported files by their path in small letters, as most disks see no
    /// difference, and those of each photo.
    exported: HashMap<Box<str>, Exported>,
    exported_from: HashMap<PhotoId, Vec<Box<str>>>,
    /// How each photo looks in the files that were made from it, see `see_exports`.
    exported_looks: HashMap<PhotoId, Vec<u64>>,
    last_id: i64,

    recording: Option<Vec<Row>>,
    pub writes: Vec<Write>,
    /// Goes up with every change.
    pub revision: u64,
}

// Looking things up.
impl Library {
    pub fn photo(&self, id: PhotoId) -> Option<&Photo> {
        self.photos.get(&id)
    }

    pub fn file(&self, id: FileId) -> Option<&File> {
        self.files.get(&id)
    }

    pub fn file_of(&self, id: PhotoId) -> Option<&File> {
        self.files.get(&self.photos.get(&id)?.file)
    }

    /// Whether its file is a picture that was finished before it came here.
    pub fn is_finished(&self, id: PhotoId) -> bool {
        self.file_of(id).is_some_and(|f| is_finished(f.name.as_ref().as_ref()))
    }

    /// Photos in the library, with their files.
    pub fn live(&self) -> impl Iterator<Item = (&Photo, &File)> {
        self.photos.values().filter(|p| !p.removed).filter_map(|p| Some((p, self.file(p.file)?)))
    }

    pub fn path(&self, id: PhotoId) -> Option<PathBuf> {
        self.file_path(self.photos.get(&id)?.file)
    }

    pub fn file_path(&self, id: FileId) -> Option<PathBuf> {
        let file = self.files.get(&id)?;
        Some(self.folders.get(&file.folder)?.join(&*file.name))
    }

    /// The original photo of the file at a path.
    pub fn at(&self, path: &Path) -> Option<PhotoId> {
        let folder = self.folder_at.get(path.parent()?)?;
        let name = path.file_name()?.to_str()?;
        let file = *self.file_at.get(&(*folder, name.into()))?;
        self.versions(file).into_iter().next()
    }

    /// The photos made from a file, the original first.
    pub fn versions(&self, file: FileId) -> Vec<PhotoId> {
        let mut all = self.made_from.get(&file).cloned().unwrap_or_default();
        all.sort_by_key(|id| self.photos.get(id).map(|p| p.copy));
        all
    }

    pub fn has_content(&self, content: ContentId) -> Option<&File> {
        self.files.get(self.by_content.get(&content)?)
    }

    pub fn folders(&self) -> impl Iterator<Item = (FolderId, &Path)> {
        self.folders.iter().map(|(id, path)| (*id, path.as_path()))
    }

    pub fn folder_id(&self, path: &Path) -> Option<FolderId> {
        self.folder_at.get(path).copied()
    }

    /// The files of one folder, without those in folders inside it.
    pub fn files_in(&self, folder: FolderId) -> impl Iterator<Item = &File> {
        self.files.values().filter(move |f| f.folder == folder)
    }

    pub fn collections(&self) -> impl Iterator<Item = &Collection> {
        self.collections.values()
    }

    pub fn collection(&self, id: CollectionId) -> Option<&Collection> {
        self.collections.get(&id)
    }

    /// The photos put in a collection by hand.
    pub fn is_in(&self, collection: CollectionId, photo: PhotoId) -> bool {
        match self.collections.get(&collection).map(|c| &c.kind) {
            Some(Kind::Manual(items)) => items.contains(&photo),
            _ => false,
        }
    }

    pub fn keywords(&self) -> impl Iterator<Item = &Keyword> {
        self.keywords.values()
    }

    pub fn keyword(&self, id: KeywordId) -> Option<&Keyword> {
        self.keywords.get(&id)
    }

    /// A keyword and everything above it, starting at the top.
    pub fn keyword_path(&self, id: KeywordId) -> Vec<&Keyword> {
        let mut path = Vec::new();
        let mut next = Some(id);
        // A damaged catalog could go round in circles.
        while let Some(keyword) =
            next.and_then(|id| self.keywords.get(&id)).filter(|_| path.len() < 32)
        {
            path.push(keyword);
            next = keyword.parent;
        }
        path.reverse();
        path
    }

    pub fn is_open(&self, stack: StackId) -> bool {
        self.open_stacks.contains(&stack)
    }

    /// The photos of a stack, from the top.
    pub fn stack(&self, stack: StackId) -> Vec<PhotoId> {
        let of_stack = |p: &&Photo| p.stack == Some(stack) && !p.removed;
        let mut photos: Vec<_> = self.photos.values().filter(of_stack).collect();
        photos.sort_by_key(|p| (p.place, p.id));
        photos.into_iter().map(|p| p.id).collect()
    }

    pub fn setting(&self, key: &str) -> Option<&str> {
        self.settings.get(key).map(String::as_str)
    }

    pub fn set_setting(&mut self, key: &str, value: impl Into<String>) {
        let value = value.into();
        if self.setting(key) != Some(&value) {
            self.settings.insert(key.into(), value.clone());
            self.writes.push(Write::Setting(key.into(), value));
        }
    }
}

/// What the exports of a photo mean for it now, by how it looked in each of them.
pub(crate) fn state_after(looks: Option<&Vec<u64>>, look: u64) -> ExportState {
    match looks {
        None => ExportState::Never,
        Some(looks) if looks.iter().all(|l| *l == look) => ExportState::Done,
        Some(_) => ExportState::Outdated,
    }
}

/// Whether a file was deleted or moved away. A drive that is not connected may be back later.
fn is_gone(path: &Path) -> bool {
    path.try_exists().is_ok_and(|there| !there) && drive_is_there(path)
}

/// Whether the drive is connected that a path leads to, as far as the path says which.
pub fn drive_is_there(path: &Path) -> bool {
    let parts: Vec<Component<'_>> = path.components().collect();
    let part = |at: usize| parts.get(at).and_then(|p| p.as_os_str().to_str()).unwrap_or_default();
    // How much of the path is where the drive is.
    let drive = match (part(1), part(2)) {
        _ if matches!(parts.first(), Some(Component::Prefix(_))) => 2,
        ("Volumes" | "mnt", _) => 3,
        ("media", _) => 4,
        ("run", "media") => 5,
        _ => return true,
    };
    let drive: PathBuf = parts.iter().take(drive).collect();
    // The folder for it can stay behind when it is taken away.
    let is_empty = || std::fs::read_dir(&drive).is_ok_and(|mut inside| inside.next().is_none());
    drive.is_dir() && !is_empty()
}

// Files that were exported from here. They are not taken for new photos when they
// turn up in a folder of the library.
impl Library {
    fn exports_in(folder: &Path) -> String {
        format!("exported: {}", folder.display())
    }

    pub fn note_export(&mut self, path: &Path) {
        if self.is_export(path) {
            return;
        }
        if let (Some(folder), Some(name)) = (path.parent(), path.file_name()) {
            let key = Self::exports_in(folder);
            let before = self.setting(&key).unwrap_or_default();
            let all = format!("{before}{}\n", name.to_string_lossy());
            self.set_setting(&key, all);
        }
    }

    /// Remembers which photo a file was made from and how it looked then. `made` is the
    /// pattern of its name, what was made of the photo in words, and all it takes to do
    /// that again.
    pub fn note_made(&mut self, path: &Path, photo: PhotoId, look: u64, made: (&str, &str, &str)) {
        let stamp = Stamp::of(path, None);
        let path = path.to_string_lossy().into();
        let (naming, kind) = (self.name(made.0), self.name(made.1));
        let options = if made.2.is_empty() { 0 } else { fingerprint(made.2.as_bytes()) };
        if options != 0 {
            // The same for thousands of files, so it is only kept once.
            self.set_setting(&Self::how_key(options), made.2);
        }
        let (at, upkeep) = (time::now(), Upkeep::Wanted);
        let exported = Exported { path, photo, look, naming, kind, at, upkeep, options, stamp };
        self.writes.push(Write::Exported(exported.clone()));
        self.load_exported(exported);
        self.revision += 1;
    }

    /// Remembers by what to recognise such a file, if that was found out when it was made.
    pub fn note_stamp(&mut self, path: &Path, stamp: Stamp) {
        let key = path.to_string_lossy().to_lowercase();
        if let Some(made) = self.exported.get_mut(&*key).filter(|made| made.stamp != stamp) {
            made.stamp = stamp;
            self.writes.push(Write::Exported(made.clone()));
        }
    }

    fn how_key(options: u64) -> String {
        format!("export settings: {options:016x}")
    }

    /// All it takes to make a file again, as it was given to `note_made`.
    pub fn how_made(&self, made: &Exported) -> Option<&str> {
        self.setting(&Self::how_key(made.options))
    }

    pub(crate) fn load_exported(&mut self, exported: Exported) {
        let key: Box<str> = exported.path.to_lowercase().into();
        let photo = exported.photo;
        let old = self.exported.insert(key.clone(), exported);
        if old.is_none_or(|old| old.photo != photo) {
            self.exported_from.entry(photo).or_default().push(key);
        }
        self.see_exports(photo);
    }

    /// Sums up how a photo looks in the files that were made from it.
    fn see_exports(&mut self, photo: PhotoId) {
        let mut looks: Vec<u64> =
            self.last_files(photo, Upkeep::Wanted).map(|made| made.look).collect();
        if looks.is_empty() {
            // It may have been sent to somebody before it was deleted, so the last one says
            // whether they have got the photo as it is now.
            let gone = self.files_made(photo).filter(|made| made.upkeep == Upkeep::Gone);
            looks.extend(gone.max_by_key(|made| made.at).map(|made| made.look));
        }
        self.exported_looks.insert(photo, looks);
    }

    /// The last file of each kind that was made from a photo in each folder.
    fn last_files(&self, photo: PhotoId, upkeep: Upkeep) -> impl Iterator<Item = &Exported> {
        let mut last: Vec<&Exported> = Vec::new();
        for made in self.files_made(photo).filter(|made| made.upkeep == upkeep) {
            let is_like_it =
                |m: &&mut &Exported| m.kind == made.kind && m.folder() == made.folder();
            match last.iter_mut().find(is_like_it) {
                Some(other) if other.at <= made.at => *other = made,
                Some(_) => {}
                None => last.push(made),
            }
        }
        last.into_iter()
    }

    /// The files made from a photo that show it as it was before its last changes.
    pub fn old_files(&self, photo: &Photo) -> impl Iterator<Item = &Exported> {
        let look = photo.look;
        self.last_files(photo.id, Upkeep::Wanted).filter(move |made| made.look != look)
    }

    /// The same for files that are gone, if none is left that has to keep up with it.
    pub fn lost_files(&self, photo: &Photo) -> impl Iterator<Item = &Exported> {
        let (look, id) = (photo.look, photo.id);
        let all_gone = self.last_files(id, Upkeep::Wanted).next().is_none();
        let gone = self.last_files(id, Upkeep::Gone).filter(move |made| made.look != look);
        gone.filter(move |_| all_gone)
    }

    /// Looks whether old files of these photos are still there, and whether others are back.
    /// Those that are gone do not have to be made again.
    pub fn look_for_old_files(&mut self, photos: &[PhotoId]) {
        let mut found = Vec::new();
        for photo in photos.iter().filter_map(|id| self.photos.get(id)) {
            let gone = self.old_files(photo).filter(|made| is_gone(Path::new(&*made.path)));
            found.extend(gone.map(|made| (made.path.clone(), Upkeep::Gone)));
            let gone = self.files_made(photo.id).filter(|made| made.upkeep == Upkeep::Gone);
            let back = gone.filter(|made| Path::new(&*made.path).exists());
            found.extend(back.map(|made| (made.path.clone(), Upkeep::Wanted)));
        }
        self.set_upkeep(&found);
    }

    /// Says of files whether they have to keep up with their photos. Returns how it was.
    pub fn set_upkeep(&mut self, files: &[(Box<str>, Upkeep)]) -> Vec<(Box<str>, Upkeep)> {
        let mut before = Vec::new();
        for (path, upkeep) in files {
            let Some(made) = self.exported.get_mut(path.to_lowercase().as_str()) else { continue };
            if made.upkeep == *upkeep {
                continue;
            }
            let old = std::mem::replace(&mut made.upkeep, *upkeep);
            let (made, photo) = (made.clone(), made.photo);
            self.writes.push(Write::Exported(made));
            self.see_exports(photo);
            self.record(|_| Row::Upkeep(path.clone(), old));
            before.push((path.clone(), old));
        }
        before
    }

    /// The files that were made from a photo, as far as nothing else has taken
    /// their place.
    pub fn files_made(&self, photo: PhotoId) -> impl Iterator<Item = &Exported> {
        let keys = self.exported_from.get(&photo).into_iter().flatten();
        keys.filter_map(|key| self.exported.get(key)).filter(move |e| e.photo == photo)
    }

    /// What was exported to this path the last time, if anything was.
    pub fn made_as(&self, path: &Path) -> Option<&Exported> {
        self.exported.get(path.to_string_lossy().to_lowercase().as_str())
    }

    /// The looks that each photo has in the files that were made from it.
    pub(crate) fn exported_looks(&self) -> &HashMap<PhotoId, Vec<u64>> {
        &self.exported_looks
    }

    pub fn export_state(&self, photo: &Photo) -> ExportState {
        state_after(self.exported_looks.get(&photo.id), photo.look)
    }

    pub fn is_export(&self, path: &Path) -> bool {
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else { return false };
        let names = self.setting(&Self::exports_in(folder)).unwrap_or_default();
        names.lines().any(|n| n == name.to_string_lossy())
    }
}

// Used while reading the catalog from disk.
impl Library {
    pub(crate) fn name(&mut self, name: &str) -> Arc<str> {
        if let Some(name) = self.names.get(name) {
            return name.clone();
        }
        let name: Arc<str> = name.into();
        self.names.insert(name.clone());
        name
    }

    pub(crate) fn load_folder(&mut self, id: FolderId, path: PathBuf) {
        self.used(id.0);
        self.folder_at.insert(path.clone(), id);
        self.folders.insert(id, path);
    }

    pub(crate) fn load_file(&mut self, file: File) {
        self.used(file.id.0);
        self.file_at.insert((file.folder, file.name.clone()), file.id);
        self.by_content.entry(file.facts.content).or_insert(file.id);
        self.files.insert(file.id, file);
    }

    pub(crate) fn load_photo(&mut self, photo: Photo) {
        self.used(photo.id.0);
        self.last_id = self.last_id.max(photo.stack.map_or(0, |s| s.0));
        self.made_from.entry(photo.file).or_default().push(photo.id);
        self.photos.insert(photo.id, photo);
    }

    /// Everything has been read.
    pub(crate) fn finish_loading(&mut self) {
        let highest = |last: Option<i64>| last.unwrap_or(0).max(FIRST_ID);
        self.used(highest(self.collections.keys().next_back().map(|c| c.0)));
        self.used(highest(self.keywords.keys().next_back().map(|k| k.0)));
        let name = "Quick collection";
        match self.collections.get_mut(&QUICK) {
            Some(quick) => quick.name = name.into(),
            None => {
                let kind = Kind::Manual(BTreeSet::new());
                self.put_collection(Collection {
                    id: QUICK,
                    parent: None,
                    name: name.into(),
                    kind,
                });
            }
        }
        let ids: Vec<PhotoId> = self.photos.keys().copied().collect();
        self.index(ids);
    }

    fn used(&mut self, id: i64) {
        self.last_id = self.last_id.max(id);
    }

    fn new_id(&mut self) -> i64 {
        self.last_id += 1;
        self.last_id
    }

    /// Works out what photos can be found by.
    fn index(&mut self, photos: impl IntoIterator<Item = PhotoId>) {
        for id in photos {
            let Some(photo) = self.photos.get(&id) else { continue };
            let Words { title, caption, creator, copyright, copy_name } = &photo.words;
            let mut text = String::new();
            let mut add = |part: &str| {
                if !part.is_empty() {
                    text.extend(part.chars().flat_map(char::to_lowercase));
                    text.push('\n');
                }
            };
            for part in [title, caption, creator, copyright, copy_name] {
                add(part);
            }
            if let Some(file) = self.files.get(&photo.file) {
                add(&file.name);
                add(&file.facts.camera);
                add(&file.facts.lens);
            }
            for keyword in photo.keywords.iter().flat_map(|k| self.keyword_path(*k)) {
                add(&keyword.name);
                keyword.synonyms.iter().for_each(|s| add(s));
            }
            let text = text.into_boxed_str();
            if let Some(photo) = self.photos.get_mut(&id) {
                photo.text = text;
            }
        }
    }
}

// Changing rows. Every change passes through here, so that it is written to
// disk and can be taken back.
impl Library {
    /// Does something as one step. `None` if nothing changed.
    pub fn step(&mut self, label: &str, change: impl FnOnce(&mut Self)) -> Option<Step> {
        self.recording = Some(Vec::new());
        change(self);
        let rows = self.recording.take().unwrap_or_default();
        (!rows.is_empty()).then(|| Step { label: label.into(), rows })
    }

    /// Takes a step back, and returns the one that does it again. Whatever has
    /// been changed since by something else stays as it is.
    pub fn swap(&mut self, step: Step) -> Step {
        let Step { label, rows } = step;
        self.recording = Some(Vec::new());
        for row in rows.into_iter().rev() {
            match row {
                Row::Photo(id, Some(old), new) => self.change(id, |p| p.take_back(&old, &new)),
                Row::Photo(id, None, _) => self.change(id, |p| p.removed = true),
                Row::Items(id, new, gone) => {
                    self.collect(id, &new, false);
                    self.collect(id, &gone, true);
                }
                Row::Collection(_, Some(collection)) => self.put_collection(*collection),
                Row::Collection(id, None) => self.drop_collection(id),
                Row::Keyword(_, Some(keyword)) => self.put_keyword(*keyword),
                // Other photos may have been given it since.
                Row::Keyword(id, None) if !self.having(id).is_empty() => {}
                Row::Keyword(id, None) => self.drop_keyword(id),
                Row::Stack(id, open) => self.open_stack(id, open),
                Row::Upkeep(path, upkeep) => {
                    self.set_upkeep(&[(path, upkeep)]);
                }
            }
        }
        Step { label, rows: self.recording.take().unwrap_or_default() }
    }

    fn record(&mut self, row: impl FnOnce(&Self) -> Row) {
        self.revision += 1;
        // Taken out for a moment, as the row is made from the library.
        if let Some(mut rows) = self.recording.take() {
            rows.push(row(self));
            self.recording = Some(rows);
        }
    }

    fn put_photo(&mut self, photo: Photo) {
        let id = photo.id;
        // Without what it can be found by, as that follows from the rest.
        let bare = |p: &Photo| Box::new(Photo { text: "".into(), ..p.clone() });
        self.record(|l| Row::Photo(id, l.photos.get(&id).map(bare), bare(&photo)));
        self.writes.push(Write::Photo(Box::new(photo.clone())));
        let file = photo.file;
        if self.photos.insert(id, photo).is_none() {
            self.made_from.entry(file).or_default().push(id);
        }
        self.index([id]);
    }

    /// Changes one photo. Nothing is recorded if it stays the same.
    pub fn change(&mut self, id: PhotoId, change: impl FnOnce(&mut Photo)) {
        let Some(old) = self.photos.get(&id) else { return };
        let mut new = old.clone();
        change(&mut new);
        if new != *old {
            self.put_photo(new);
        }
    }

    pub fn change_all(&mut self, ids: &[PhotoId], mut change: impl FnMut(&mut Photo)) {
        for id in ids {
            self.change(*id, &mut change);
        }
    }

    fn put_collection(&mut self, collection: Collection) {
        let id = collection.id;
        let none = BTreeSet::new();
        let old = self.collections.get(&id);
        let before = old.and_then(Collection::items).unwrap_or(&none);
        let after = collection.items().unwrap_or(&none);
        let gone: Vec<_> = before.difference(after).copied().collect();
        let new: Vec<_> = after.difference(before).copied().collect();
        let same = old.is_some_and(|o| {
            (&o.name, o.parent) == (&collection.name, collection.parent)
                && match (&o.kind, &collection.kind) {
                    (Kind::Smart(a), Kind::Smart(b)) => a == b,
                    (a, b) => std::mem::discriminant(a) == std::mem::discriminant(b),
                }
        });
        if same {
            self.record(|_| Row::Items(id, new.clone(), gone.clone()));
        } else {
            self.record(|l| Row::Collection(id, l.collections.get(&id).cloned().map(Box::new)));
            // Without the photos, which are written separately.
            let kind = match &collection.kind {
                Kind::Manual(_) => Kind::Manual(BTreeSet::new()),
                kind => kind.clone(),
            };
            let row = Collection { kind, name: collection.name.clone(), ..collection };
            self.writes.push(Write::Collection(id, Some(Box::new(row))));
        }
        for (photos, on) in [(gone, false), (new, true)] {
            if !photos.is_empty() {
                self.writes.push(Write::Items(id, photos, on));
            }
        }
        self.collections.insert(id, collection);
    }

    fn drop_collection(&mut self, id: CollectionId) {
        self.record(|l| Row::Collection(id, l.collections.get(&id).cloned().map(Box::new)));
        self.writes.push(Write::Collection(id, None));
        self.collections.remove(&id);
    }

    fn put_keyword(&mut self, keyword: Keyword) {
        let id = keyword.id;
        self.record(|l| Row::Keyword(id, l.keywords.get(&id).cloned().map(Box::new)));
        self.writes.push(Write::Keyword(id, Some(Box::new(keyword.clone()))));
        // No photo has it yet if it is new.
        if self.keywords.insert(id, keyword).is_some() {
            self.keyword_at.clear();
            let having: Vec<_> = self.having(id);
            self.index(having);
        }
    }

    fn drop_keyword(&mut self, id: KeywordId) {
        self.record(|l| Row::Keyword(id, l.keywords.get(&id).cloned().map(Box::new)));
        self.writes.push(Write::Keyword(id, None));
        self.keywords.remove(&id);
        self.keyword_at.clear();
    }

    /// Spreads a stack out, or gathers it up again.
    pub fn open_stack(&mut self, stack: StackId, open: bool) {
        if self.is_open(stack) != open {
            self.record(|_| Row::Stack(stack, !open));
            self.writes.push(Write::Stack(stack, open));
            if open {
                self.open_stacks.insert(stack);
            } else {
                self.open_stacks.remove(&stack);
            }
        }
    }
}

impl Photo {
    /// Undoes what turned `old` into `new`, as far as that is still how it is.
    /// Its settings have a history of their own.
    fn take_back(&mut self, old: &Self, new: &Self) {
        fn put<T: PartialEq + Clone>(now: &mut T, old: &T, new: &T) {
            if old != new && now == new {
                *now = old.clone();
            }
        }
        put(&mut self.rating, &old.rating, &new.rating);
        put(&mut self.flag, &old.flag, &new.flag);
        put(&mut self.label, &old.label, &new.label);
        put(&mut self.copy, &old.copy, &new.copy);
        put(&mut self.removed, &old.removed, &new.removed);
        let (now, was, became) = (&mut self.words, &old.words, &new.words);
        put(&mut now.title, &was.title, &became.title);
        put(&mut now.caption, &was.caption, &became.caption);
        put(&mut now.creator, &was.creator, &became.creator);
        put(&mut now.copyright, &was.copyright, &became.copyright);
        put(&mut now.copy_name, &was.copy_name, &became.copy_name);
        let mut place = (self.stack, self.place);
        put(&mut place, &(old.stack, old.place), &(new.stack, new.place));
        (self.stack, self.place) = place;
        self.keywords.retain(|k| old.keywords.contains(k) || !new.keywords.contains(k));
        let gone = old.keywords.iter().filter(|k| !new.keywords.contains(k));
        self.keywords.extend(gone);
        self.keywords.sort_unstable();
        self.keywords.dedup();
    }
}

impl Collection {
    pub fn items(&self) -> Option<&BTreeSet<PhotoId>> {
        match &self.kind {
            Kind::Manual(items) => Some(items),
            _ => None,
        }
    }
}

/// A file to be added, with everything that was found along with it.
#[derive(Clone, Debug)]
pub struct Arrival {
    pub path: PathBuf,
    pub facts: Facts,
    /// With the steps that led to it, as far as they are known.
    pub edit: Option<Box<(Edit, HistoryRecord)>>,
    pub notes: crate::xmp::Notes,
}

/// What came of adding a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Added {
    New(PhotoId),
    /// It had been removed, moved or changed, and is up to date again.
    Known(PhotoId),
}

impl Added {
    pub fn photo(self) -> PhotoId {
        match self {
            Self::New(id) | Self::Known(id) => id,
        }
    }
}

// Folders and files. These are not steps to undo, as they follow the disk.
impl Library {
    /// The folder at a path, added if it is new.
    pub fn add_folder(&mut self, path: &Path) -> FolderId {
        if let Some(id) = self.folder_at.get(path) {
            return *id;
        }
        let id = FolderId(self.new_id());
        self.revision += 1;
        self.load_folder(id, path.to_owned());
        self.writes.push(Write::Folder(id, Some(path.to_owned())));
        id
    }

    /// Adds a file, or brings the one already known up to date. A file that was
    /// known somewhere else and is no longer there has moved.
    pub fn add_file(&mut self, arrival: &Arrival, import: i64) -> Option<Added> {
        let (parent, name) = (arrival.path.parent()?, arrival.path.file_name()?.to_str()?);
        let folder = self.add_folder(parent);
        let mut facts = arrival.facts.clone();
        (facts.camera, facts.lens) = (self.name(&facts.camera), self.name(&facts.lens));
        let here = self.file_at.get(&(folder, name.into())).copied();
        let moved = || self.has_content(facts.content).filter(|f| f.missing).map(|f| f.id);
        if let Some(id) = here.or_else(moved) {
            let old = self.files.get(&id)?.clone();
            let looked = old.looked.clone().filter(|_| old.facts.content == facts.content);
            let file = File { folder, name: name.into(), facts, missing: false, looked, ..old };
            self.put_file(file);
            let versions = self.versions(id);
            let first = *versions.first()?;
            // Adding it again means that it is wanted after all.
            self.change(first, |p| p.removed = false);
            self.index(versions);
            return Some(Added::Known(first));
        }
        let id = FileId(self.new_id());
        let (name, added) = (name.into(), time::now());
        let (missing, looked) = (false, None);
        self.put_file(File { id, folder, name, facts, added, import, missing, looked });
        let mut photo = Photo::new(PhotoId(self.new_id()), id);
        let notes = &arrival.notes;
        (photo.rating, photo.flag, photo.label) =
            (notes.rating.unwrap_or(0), notes.flag, notes.label);
        photo.words = notes.words.clone();
        for path in &notes.keywords {
            photo.keywords.extend(self.add_keyword(path));
        }
        photo.keywords.sort_unstable();
        photo.keywords.dedup();
        let photo_id = photo.id;
        self.put_photo(photo);
        if let Some(edit) = &arrival.edit {
            let (edit, history) = (**edit).clone();
            self.save_edit(
                photo_id,
                look_of(&edit.settings, is_finished(&arrival.path)),
                edit,
                history,
            );
        }
        Some(Added::New(photo_id))
    }

    fn put_file(&mut self, file: File) {
        self.revision += 1;
        if let Some(old) = self.files.get(&file.id) {
            self.file_at.remove(&(old.folder, old.name.clone()));
            if self.by_content.get(&old.facts.content) == Some(&old.id) {
                self.by_content.remove(&old.facts.content);
            }
        }
        self.writes.push(Write::File(Box::new(file.clone())));
        self.load_file(file);
    }

    /// Keeps what a look at a file has found. That can be found again, so there is
    /// nothing to undo.
    pub fn set_looked(&mut self, id: FileId, looked: Looked) {
        if let Some(file) = self.files.get_mut(&id) {
            let looked = Arc::new(looked);
            file.looked = Some(looked.clone());
            self.writes.push(Write::Looked(id, file.facts.content, looked));
            self.revision += 1;
        }
    }

    /// Notes which files are where they should be.
    pub fn set_missing(&mut self, files: impl IntoIterator<Item = FileId>, missing: bool) -> bool {
        let mut changed = false;
        for id in files {
            if let Some(file) = self.files.get_mut(&id).filter(|f| f.missing != missing) {
                file.missing = missing;
                changed = true;
            }
        }
        self.revision += u64::from(changed);
        changed
    }

    /// A folder was moved or renamed: everything inside comes along.
    pub fn move_folder(&mut self, from: &Path, to: &Path) {
        let inside: Vec<(FolderId, PathBuf)> = self
            .folders
            .iter()
            .filter_map(|(id, path)| Some((*id, to.join(path.strip_prefix(from).ok()?))))
            .collect();
        for (id, path) in inside {
            // Joining an empty path leaves a slash at the end.
            let path: PathBuf = path.components().collect();
            let old = self.folders.get(&id).cloned().unwrap_or_default();
            self.folder_at.remove(&old);
            match self.folder_at.get(&path).copied() {
                // The new place is already known, so the two become one.
                Some(other) if other != id => {
                    let files: Vec<File> = self.files_in(id).cloned().collect();
                    for file in files {
                        if !self.file_at.contains_key(&(other, file.name.clone())) {
                            self.put_file(File { folder: other, ..file });
                        }
                    }
                    self.folders.remove(&id);
                    self.writes.push(Write::Folder(id, None));
                }
                _ => {
                    self.load_folder(id, path.clone());
                    self.writes.push(Write::Folder(id, Some(path)));
                }
            }
        }
        self.revision += 1;
    }

    /// Gives a file a new place, after it was moved or renamed.
    pub fn move_file(&mut self, id: FileId, to: &Path) {
        let (Some(parent), Some(name)) = (to.parent(), to.file_name().and_then(|n| n.to_str()))
        else {
            return;
        };
        let folder = self.add_folder(parent);
        if let Some(file) = self.files.get(&id).cloned() {
            self.put_file(File { folder, name: name.into(), missing: false, ..file });
            let versions = self.versions(id);
            self.index(versions);
        }
    }

    /// Forgets folders that have nothing in them any more.
    pub fn drop_folders(&mut self, folder: &Path) {
        let empty: Vec<(FolderId, PathBuf)> = self
            .folders
            .iter()
            .filter(|(_, path)| path.starts_with(folder))
            .map(|(id, path)| (*id, path.clone()))
            .collect();
        let used: HashSet<FolderId> = self.files.values().map(|f| f.folder).collect();
        let live: HashSet<FolderId> = self.live().map(|(_, f)| f.folder).collect();
        for (id, path) in empty {
            // A folder of removed photos stays on disk for when they return.
            if !live.contains(&id) && !used.contains(&id) {
                self.folder_at.remove(&path);
                self.folders.remove(&id);
                self.writes.push(Write::Folder(id, None));
                self.revision += 1;
            }
        }
    }

    /// Its look did not come from anyone working on it by itself. With `arrives`, it
    /// is part of the import.
    pub fn note_look(&mut self, id: PhotoId, arrives: bool) {
        let Some(photo) = self.photos.get_mut(&id) else { return };
        photo.made = photo.look;
        if arrives {
            self.revision += u64::from(photo.is_changed());
            photo.arrived = photo.look;
        }
        self.writes.push(Write::Photo(Box::new(photo.clone())));
    }

    /// A photo's settings have changed.
    pub fn save_edit(&mut self, id: PhotoId, look: u64, edit: Edit, history: HistoryRecord) {
        let Some(photo) = self.photos.get_mut(&id) else { return };
        // What is listed can depend on whether anyone has changed it.
        let is_new = !photo.saved || photo.is_changed() != photo.is_change(look);
        // Or on whether it was exported like this.
        let looks = self.exported_looks.get(&id);
        let is_outdated = state_after(looks, photo.look) != state_after(looks, look);
        self.revision += u64::from(is_new || is_outdated);
        (photo.saved, photo.look, photo.edited) = (true, look, time::now());
        self.writes.push(Write::Photo(Box::new(photo.clone())));
        self.writes.push(Write::Edit(id, Box::new((edit, history))));
    }
}

// Keywords.
impl Library {
    /// The keyword with a path such as `["Places", "Wellington"]`, added if it is
    /// new. A single word finds a keyword anywhere.
    pub fn add_keyword(&mut self, path: &[String]) -> Option<KeywordId> {
        if let Some(known) = self.keyword_at.get(path) {
            return Some(*known);
        }
        let found = self.find_or_add_keyword(path)?;
        self.keyword_at.insert(path.to_vec(), found);
        Some(found)
    }

    fn find_or_add_keyword(&mut self, path: &[String]) -> Option<KeywordId> {
        let names: Vec<&str> = path.iter().map(|n| n.trim()).filter(|n| !n.is_empty()).collect();
        let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
        if let [name] = names[..]
            && let Some(known) = self
                .keywords
                .values()
                .find(|k| same(&k.name, name) || k.synonyms.iter().any(|s| same(s, name)))
        {
            return Some(known.id);
        }
        let mut parent = None;
        for name in names {
            let known = self.keywords.values().find(|k| k.parent == parent && same(&k.name, name));
            parent = Some(match known {
                Some(keyword) => keyword.id,
                None => {
                    let id = KeywordId(self.new_id());
                    let (name, synonyms) = (name.to_owned(), Vec::new());
                    self.put_keyword(Keyword { id, parent, name, synonyms });
                    id
                }
            });
        }
        parent
    }

    pub fn tag(&mut self, photos: &[PhotoId], keyword: KeywordId, on: bool) {
        self.change_all(photos, |p| {
            p.keywords.retain(|k| *k != keyword);
            if on {
                p.keywords.push(keyword);
                p.keywords.sort_unstable();
            }
        });
    }

    /// Changes a keyword's name, synonyms or place. It cannot go inside itself.
    pub fn change_keyword(&mut self, new: Keyword) {
        let circular = |parent| self.keyword_path(parent).iter().any(|k| k.id == new.id);
        let empty = new.name.trim().is_empty();
        if !empty && !new.parent.is_some_and(circular) && self.keyword(new.id) != Some(&new) {
            self.put_keyword(new);
        }
    }

    /// Deletes a keyword and those inside it, also from the photos.
    pub fn remove_keyword(&mut self, id: KeywordId) {
        let inside: Vec<_> = self.keywords.values().filter(|k| k.parent == Some(id)).collect();
        let inside: Vec<_> = inside.into_iter().map(|k| k.id).collect();
        for child in inside {
            self.remove_keyword(child);
        }
        let having: Vec<_> =
            self.photos.values().filter(|p| p.keywords.contains(&id)).map(|p| p.id).collect();
        self.tag(&having, id, false);
        self.drop_keyword(id);
    }

    /// Photos with a keyword, or one that belongs to it.
    fn having(&self, id: KeywordId) -> Vec<PhotoId> {
        let within: HashSet<KeywordId> = self.within_keyword(id);
        let has = |p: &&Photo| p.keywords.iter().any(|k| within.contains(k));
        self.photos.values().filter(has).map(|p| p.id).collect()
    }

    /// A keyword and all those inside it.
    pub fn within_keyword(&self, id: KeywordId) -> HashSet<KeywordId> {
        let inside = |k: &&Keyword| self.keyword_path(k.id).iter().any(|p| p.id == id);
        self.keywords.values().filter(inside).map(|k| k.id).collect()
    }
}

// Collections, copies and stacks.
impl Library {
    pub fn add_collection(
        &mut self,
        name: &str,
        parent: Option<CollectionId>,
        kind: Kind,
    ) -> CollectionId {
        let id = CollectionId(self.new_id());
        self.put_collection(Collection { id, parent, name: name.trim().into(), kind });
        id
    }

    /// Changes a collection's name, place or rules. It cannot go inside itself.
    pub fn change_collection(&mut self, new: Collection) {
        let mut above = new.parent;
        while let Some(id) = above {
            if id == new.id {
                return;
            }
            above = self.collection(id).and_then(|c| c.parent);
        }
        if !new.name.trim().is_empty() && self.collection(new.id) != Some(&new) {
            self.put_collection(new);
        }
    }

    /// Deletes a collection and, for a set, everything in it. The photos stay.
    pub fn remove_collection(&mut self, id: CollectionId) {
        if id == QUICK {
            return;
        }
        let inside: Vec<_> =
            self.collections.values().filter(|c| c.parent == Some(id)).map(|c| c.id).collect();
        for child in inside {
            self.remove_collection(child);
        }
        self.drop_collection(id);
    }

    /// Adds photos to a collection, or takes them out.
    pub fn collect(&mut self, id: CollectionId, photos: &[PhotoId], on: bool) {
        let Some(old) = self.collection(id) else { return };
        let mut new = old.clone();
        let Kind::Manual(items) = &mut new.kind else { return };
        for photo in photos {
            if on {
                items.insert(*photo);
            } else {
                items.remove(photo);
            }
        }
        if new != *old {
            self.put_collection(new);
        }
    }

    /// Makes another version of a photo that can be edited by itself.
    pub fn copy_photo(&mut self, id: PhotoId) -> Option<PhotoId> {
        let photo = self.photo(id)?.clone();
        let versions = self.versions(photo.file);
        let last = versions.iter().filter_map(|v| self.photo(*v)).map(|p| p.copy).max();
        let copy = last.unwrap_or(0) + 1;
        let words = Words { copy_name: format!("Copy {copy}").into(), ..photo.words };
        let new = PhotoId(self.new_id());
        self.put_photo(Photo { id: new, copy, words, stack: None, place: 0, ..photo });
        self.writes.push(Write::CopyEdit(id, new));
        Some(new)
    }

    /// Puts photos in one stack, in the order given. Stacks they were in come
    /// along whole.
    pub fn make_stack(&mut self, photos: &[PhotoId]) -> Option<StackId> {
        let mut all: Vec<PhotoId> = Vec::new();
        for id in photos {
            let stack = self.photo(*id)?.stack;
            all.extend(stack.map_or_else(|| vec![*id], |s| self.stack(s)));
        }
        let mut seen = HashSet::new();
        all.retain(|id| seen.insert(*id));
        if all.len() < 2 {
            return None;
        }
        let stack = StackId(self.new_id());
        for (place, id) in all.into_iter().enumerate() {
            self.change(id, |p| (p.stack, p.place) = (Some(stack), place as u32));
        }
        Some(stack)
    }

    /// Takes photos out of their stacks. One photo alone is no stack.
    pub fn unstack(&mut self, photos: &[PhotoId]) {
        let stacks: BTreeSet<StackId> =
            photos.iter().filter_map(|id| self.photo(*id)?.stack).collect();
        self.change_all(photos, |p| (p.stack, p.place) = (None, 0));
        for stack in stacks {
            if let [last] = self.stack(stack)[..] {
                self.change(last, |p| (p.stack, p.place) = (None, 0));
            }
        }
    }

    /// Makes a photo the one that shows when its stack is gathered up.
    pub fn to_top(&mut self, id: PhotoId) {
        let Some(stack) = self.photo(id).and_then(|p| p.stack) else { return };
        let mut order = self.stack(stack);
        order.retain(|p| *p != id);
        order.insert(0, id);
        for (place, id) in order.into_iter().enumerate() {
            self.change(id, |p| p.place = place as u32);
        }
    }
}
