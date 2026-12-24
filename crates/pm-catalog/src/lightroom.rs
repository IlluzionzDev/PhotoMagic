//! Reads the catalogs of Lightroom Classic, and never writes to them.
//!
//! Such a catalog is an SQLite database. Adobe does not describe what is in it,
//! so this goes by what others have worked out and published. Tables and columns
//! differ between versions: whatever is not there is taken as empty.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context, Result, ensure};
use pm_edit::{HistoryRecord, Snapshot};
use pm_preset::{lua, read_edit};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, Row};

use crate::ids::PhotoId;
use crate::import::frame_of;
use crate::library::{Facts, Flag, Kind, Label, Library, Photo, QUICK, Words};
use crate::rules::Rules;
use crate::time::Civil;
use crate::xmp::Notes;
use crate::{Edit, is_finished, look_of, scan, start_of};
use smart::rules_of;

pub mod sample;
mod smart;
#[cfg(test)]
mod tests;

/// A folder that holds photos, with everything inside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
    /// Where Lightroom had it.
    pub was: PathBuf,
    pub path: PathBuf,
    pub is_there: bool,
    pub photos: usize,
}

/// What a catalog holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overview {
    /// Of Lightroom, such as 13.
    pub version: Option<u32>,
    pub photos: usize,
    pub copies: usize,
    pub collections: usize,
    pub keywords: usize,
}

/// A photo or a virtual copy.
struct Image {
    id: i64,
    root: usize,
    /// Its place inside that folder.
    inside: String,
    /// The photo a virtual copy was made from.
    master: Option<i64>,
    copy_name: String,
    rating: u8,
    flag: Flag,
    /// As written, since people can choose their own words for the colours.
    label: String,
    orientation: Option<u32>,
    taken: Option<i64>,
    /// The row that holds its settings, if that is noted.
    settings: Option<i64>,
}

struct Word {
    path: Vec<String>,
    synonyms: Vec<String>,
}

pub struct Lightroom {
    data: Connection,
    /// A copy of the catalog, to be deleted afterwards.
    copy: Option<PathBuf>,
    version: Option<u32>,
    pub roots: Vec<Root>,
    photos: Vec<Image>,
    copies: Vec<Image>,
    /// Files that cannot be used, such as videos.
    others: usize,
    /// JPEGs that a camera saved along with a RAW file.
    pairs: usize,
    words: HashMap<i64, Word>,
    tags: HashMap<i64, Vec<i64>>,
    described: HashMap<i64, (String, String)>,
    settings: HashMap<i64, i64>,
    packets: HashMap<i64, i64>,
    snapshots: HashMap<i64, Vec<i64>>,
}

/// One photo with everything known about it, before any of it is understood.
pub(crate) struct Found {
    pub path: PathBuf,
    pub notes: Notes,
    settings: Option<String>,
    snapshots: Vec<(String, String)>,
    orientation: Option<u32>,
    pub taken: Option<i64>,
    /// A colour label with a name of its own.
    pub unknown_label: Option<String>,
}

/// What is to be done once the photos are there.
#[derive(Debug, Default)]
pub struct Arrangement {
    keywords: Vec<(Vec<String>, Vec<String>)>,
    places: HashMap<i64, PathBuf>,
    copies: Vec<Copy>,
    /// From top to bottom, and whether each is spread out.
    stacks: Vec<(Vec<i64>, bool)>,
    /// Those that hold others come first.
    collections: Vec<Gathering>,
    /// What could not be brought along, for people to read.
    pub notes: Vec<String>,
}

#[derive(Debug)]
struct Copy {
    id: i64,
    of: PathBuf,
    notes: Notes,
    edit: Option<Edit>,
}

#[derive(Debug)]
struct Gathering {
    id: i64,
    parent: Option<i64>,
    name: String,
    kind: Gathered,
}

#[derive(Debug)]
enum Gathered {
    Set,
    Photos(Vec<i64>),
    Quick(Vec<i64>),
    Smart(Rules),
}

/// The text of a column, whatever form it is stored in. Newer versions pack
/// longer texts, with their length in front. Which ones is nowhere described, so
/// this looks for the start of what zlib makes.
fn unpack(value: ValueRef<'_>) -> Option<String> {
    const LONGEST: u64 = 256 << 20;
    let bytes = match value {
        ValueRef::Null => return None,
        ValueRef::Integer(number) => return Some(number.to_string()),
        ValueRef::Real(number) => return Some(number.to_string()),
        ValueRef::Text(text) => return Some(String::from_utf8_lossy(text).into_owned()),
        ValueRef::Blob(bytes) => bytes,
    };
    let is_start = |b: &[u8]| {
        b.len() > 2 && b[0] == 0x78 && (u32::from(b[0]) * 256 + u32::from(b[1])).is_multiple_of(31)
    };
    for at in [4, 0, 8] {
        let Some(packed) = bytes.get(at..).filter(|b| is_start(b)) else { continue };
        let mut text = Vec::new();
        let reader = flate2::read::ZlibDecoder::new(packed);
        if reader.take(LONGEST).read_to_end(&mut text).is_ok() {
            return Some(String::from_utf8_lossy(&text).into_owned());
        }
    }
    String::from_utf8(bytes.to_vec()).ok()
}

fn text(row: &Row<'_>, column: usize) -> rusqlite::Result<String> {
    Ok(unpack(row.get_ref(column)?).unwrap_or_default())
}

fn number(row: &Row<'_>, column: usize) -> rusqlite::Result<Option<f64>> {
    Ok(match row.get_ref(column)? {
        ValueRef::Integer(number) => Some(number as f64),
        ValueRef::Real(number) => Some(number),
        ValueRef::Text(text) => std::str::from_utf8(text).ok().and_then(|t| t.trim().parse().ok()),
        _ => None,
    })
}

fn whole(row: &Row<'_>, column: usize) -> rusqlite::Result<Option<i64>> {
    Ok(number(row, column)?.map(|n| n as i64))
}

/// Goes through a table. Columns that this version does not have are empty, and
/// so are whole tables.
fn each(
    data: &Connection,
    table: &str,
    columns: &[&str],
    mut read: impl FnMut(&Row<'_>) -> rusqlite::Result<()>,
) -> Result<()> {
    let mut known = data.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let known: HashSet<String> =
        known.query_map([table], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    if known.is_empty() {
        return Ok(());
    }
    let there = columns.iter().map(|name| if known.contains(*name) { *name } else { "NULL" });
    let list = there.collect::<Vec<_>>().join(", ");
    let mut rows = data.prepare(&format!("SELECT {list} FROM {table}"))?;
    let mut rows = rows.query([])?;
    while let Some(row) = rows.next()? {
        read(row)?;
    }
    Ok(())
}

/// The numbers Exif uses. Two letters name the corners along the top.
fn orientation(corners: &str) -> Option<u32> {
    match corners {
        "AB" => Some(1),
        "BA" => Some(2),
        "CD" => Some(3),
        "DC" => Some(4),
        "AD" => Some(5),
        "BC" => Some(6),
        "CB" => Some(7),
        "DA" => Some(8),
        _ => None,
    }
}

impl Drop for Lightroom {
    fn drop(&mut self) {
        if let Some(folder) = &self.copy {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

/// Opens the database so that not a byte near it is touched. The second part is
/// a folder to delete later.
fn open(path: &Path) -> Result<(Connection, Option<PathBuf>)> {
    let beside = |ending: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(ending);
        PathBuf::from(name)
    };
    let lock = beside(".lock");
    ensure!(
        !lock.exists(),
        "Lightroom has this catalog open. Quit Lightroom and try again. If it is not running, \
         open the catalog in Lightroom and quit once more, so that everything is saved."
    );
    let log = beside("-wal");
    if std::fs::metadata(&log).is_ok_and(|m| m.len() > 0) {
        // Some of it is in a second file that SQLite would want to tidy up.
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let name = format!("photomagic-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&folder)?;
        let copied = std::fs::copy(path, folder.join("c.lrcat"))
            .and_then(|_| std::fs::copy(&log, folder.join("c.lrcat-wal")))
            .context("the catalog could not be copied for reading")
            .and_then(|_| Ok(Connection::open(folder.join("c.lrcat"))?));
        if copied.is_err() {
            let _ = std::fs::remove_dir_all(&folder);
        }
        return Ok((copied?, Some(folder)));
    }
    let mut address = String::from("file:");
    let place = path.to_str().context("the catalog's name cannot be read")?.replace('\\', "/");
    if !place.starts_with('/') {
        address += "/";
    }
    for c in place.chars() {
        match c {
            '%' | '?' | '#' => address += &format!("%{:02X}", c as u32),
            _ => address.push(c),
        }
    }
    address += "?immutable=1";
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    Ok((Connection::open_with_flags(address, flags)?, None))
}

impl Lightroom {
    pub fn open(path: &Path) -> Result<Self> {
        ensure!(path.is_file(), "the catalog is not there");
        let path = std::path::absolute(path)?;
        let (data, copy) = open(&path)?;
        let mut catalog = Self {
            data,
            copy,
            version: None,
            roots: Vec::new(),
            photos: Vec::new(),
            copies: Vec::new(),
            others: 0,
            pairs: 0,
            words: HashMap::new(),
            tags: HashMap::new(),
            described: HashMap::new(),
            settings: HashMap::new(),
            packets: HashMap::new(),
            snapshots: HashMap::new(),
        };
        catalog.read(&path).context("this does not look like a Lightroom Classic catalog")?;
        Ok(catalog)
    }

    fn read(&mut self, path: &Path) -> Result<()> {
        let mut root_word = None;
        let mut version = None;
        each(&self.data, "Adobe_variablesTable", &["name", "value"], |row| {
            match text(row, 0)?.as_str() {
                // Such as 1300000 for version 13.
                "Adobe_DBVersion" => {
                    version = text(row, 1)?.trim().parse::<u32>().ok().map(|v| v / 100_000);
                }
                "AgLibraryKeyword_rootTagID" => root_word = whole(row, 1)?,
                _ => {}
            }
            Ok(())
        })?;
        self.version = version;
        self.read_photos(path)?;
        self.read_words(root_word)?;

        let settings = &mut self.settings;
        each(&self.data, "Adobe_imageDevelopSettings", &["image", "id_local"], |row| {
            if let (Some(image), Some(id)) = (whole(row, 0)?, whole(row, 1)?) {
                let newest = settings.entry(image).or_insert(id);
                *newest = id.max(*newest);
            }
            Ok(())
        })?;
        for image in self.photos.iter().chain(&self.copies) {
            if let Some(id) = image.settings {
                self.settings.insert(image.id, id);
            }
        }
        let packets = &mut self.packets;
        each(&self.data, "Adobe_AdditionalMetadata", &["image", "id_local"], |row| {
            if let (Some(image), Some(id)) = (whole(row, 0)?, whole(row, 1)?) {
                packets.insert(image, id);
            }
            Ok(())
        })?;
        let snapshots = &mut self.snapshots;
        let columns = ["image", "id_local"];
        each(&self.data, "Adobe_libraryImageDevelopSnapshot", &columns, |row| {
            if let (Some(image), Some(id)) = (whole(row, 0)?, whole(row, 1)?) {
                snapshots.entry(image).or_default().push(id);
            }
            Ok(())
        })
    }

    fn read_photos(&mut self, catalog: &Path) -> Result<()> {
        let home = catalog.parent().unwrap_or(Path::new(""));
        let mut roots = HashMap::new();
        let columns = ["id_local", "absolutePath", "relativePathFromCatalog"];
        each(&self.data, "AgLibraryRootFolder", &columns, |row| {
            let was = PathBuf::from(text(row, 1)?);
            // The catalog may have moved together with its photos.
            let nearby = Some(text(row, 2)?).filter(|p| !p.is_empty()).map(|p| home.join(p));
            let path = Some(was.clone()).filter(|p| p.is_dir());
            let path = path.or(nearby.filter(|p| p.is_dir()));
            let is_there = path.is_some();
            roots.insert(whole(row, 0)?.unwrap_or(-1), self.roots.len());
            let path = path.unwrap_or_else(|| was.clone());
            self.roots.push(Root { was, path, is_there, photos: 0 });
            Ok(())
        })?;
        let mut folders = HashMap::new();
        let columns = ["id_local", "rootFolder", "pathFromRoot"];
        each(&self.data, "AgLibraryFolder", &columns, |row| {
            if let Some(root) = roots.get(&whole(row, 1)?.unwrap_or(-1)) {
                folders.insert(whole(row, 0)?.unwrap_or(-1), (*root, text(row, 2)?));
            }
            Ok(())
        })?;
        let mut files = HashMap::new();
        let columns = ["id_local", "folder", "baseName", "extension"];
        each(&self.data, "AgLibraryFile", &columns, |row| {
            if let Some((root, folder)) = folders.get(&whole(row, 1)?.unwrap_or(-1)) {
                let (name, extension) = (text(row, 2)?, text(row, 3)?);
                let dot = if extension.is_empty() { "" } else { "." };
                let folder = folder.trim_matches('/');
                let slash = if folder.is_empty() { "" } else { "/" };
                let inside = format!("{folder}{slash}{name}{dot}{extension}");
                files.insert(whole(row, 0)?.unwrap_or(-1), (*root, inside));
            }
            Ok(())
        })?;
        let columns = [
            "id_local",
            "rootFile",
            "masterImage",
            "copyName",
            "rating",
            "pick",
            "colorLabels",
            "orientation",
            "captureTime",
            "developSettingsIDCache",
        ];
        let mut seen = false;
        each(&self.data, "Adobe_images", &columns, |row| {
            seen = true;
            let Some((root, inside)) = files.get(&whole(row, 1)?.unwrap_or(-1)) else {
                return Ok(());
            };
            let image = Image {
                id: whole(row, 0)?.unwrap_or(-1),
                root: *root,
                inside: inside.clone(),
                master: whole(row, 2)?,
                copy_name: text(row, 3)?,
                rating: number(row, 4)?.unwrap_or(0.0).clamp(0.0, 5.0) as u8,
                flag: match number(row, 5)? {
                    Some(pick) if pick > 0.0 => Flag::Picked,
                    Some(pick) if pick < 0.0 => Flag::Rejected,
                    _ => Flag::None,
                },
                label: text(row, 6)?,
                orientation: orientation(&text(row, 7)?),
                taken: Civil::parse(&text(row, 8)?).map(Civil::seconds),
                settings: whole(row, 9)?,
            };
            if !scan::is_photo(Path::new(inside)) {
                self.others += usize::from(image.master.is_none());
            } else if image.master.is_some() {
                self.copies.push(image);
            } else {
                self.photos.push(image);
            }
            Ok(())
        })?;
        ensure!(seen || !self.roots.is_empty(), "there are no photos in it");
        let all = self.photos.len();
        scan::without_pairs(&mut self.photos, |p| format!("{}/{}", p.root, p.inside).into());
        self.pairs = all - self.photos.len();
        self.photos.sort_by(|a, b| (a.root, &a.inside).cmp(&(b.root, &b.inside)));
        let kept: HashSet<i64> = self.photos.iter().map(|p| p.id).collect();
        self.copies.retain(|c| c.master.is_some_and(|m| kept.contains(&m)));
        for photo in &self.photos {
            self.roots[photo.root].photos += 1;
        }
        let described = &mut self.described;
        each(&self.data, "AgLibraryIPTC", &["image", "caption", "copyright"], |row| {
            let words = (text(row, 1)?, text(row, 2)?);
            if words != Default::default() {
                described.insert(whole(row, 0)?.unwrap_or(-1), words);
            }
            Ok(())
        })
    }

    fn read_words(&mut self, root: Option<i64>) -> Result<()> {
        let mut all = BTreeMap::new();
        each(&self.data, "AgLibraryKeyword", &["id_local", "name", "parent"], |row| {
            if let Some(id) = whole(row, 0)?.filter(|id| Some(*id) != root) {
                all.insert(id, (text(row, 1)?, whole(row, 2)?));
            }
            Ok(())
        })?;
        for (id, (name, _)) in &all {
            let (mut path, mut at) = (Vec::new(), Some(*id));
            while let Some((name, parent)) = at.and_then(|id| all.get(&id)) {
                // No tree of keywords is this deep, but a damaged one can be endless.
                if path.len() > 40 {
                    break;
                }
                if !name.trim().is_empty() {
                    path.insert(0, name.trim().to_owned());
                }
                at = *parent;
            }
            if !name.trim().is_empty() {
                self.words.insert(*id, Word { path, synonyms: Vec::new() });
            }
        }
        let words = &mut self.words;
        each(&self.data, "AgLibraryKeywordSynonym", &["keyword", "name"], |row| {
            let name = text(row, 1)?;
            if let Some(word) = words.get_mut(&whole(row, 0)?.unwrap_or(-1))
                && !name.trim().is_empty()
            {
                word.synonyms.push(name.trim().to_owned());
            }
            Ok(())
        })?;
        let tags = &mut self.tags;
        each(&self.data, "AgLibraryKeywordImage", &["image", "tag"], |row| {
            if let (Some(image), Some(tag)) = (whole(row, 0)?, whole(row, 1)?) {
                tags.entry(image).or_default().push(tag);
            }
            Ok(())
        })
    }

    pub fn overview(&self) -> Overview {
        let mut collections = 0;
        let _ = self.each_collection(|_, _, _, kind| {
            collections += usize::from(kind.is_some_and(|k| k != Named::Set && k != Named::Quick));
        });
        Overview {
            version: self.version,
            photos: self.photos.len(),
            copies: self.copies.len(),
            collections,
            keywords: self.words.len(),
        }
    }

    /// Says where a folder is now.
    pub fn move_root(&mut self, was: &Path, path: &Path) {
        for root in self.roots.iter_mut().filter(|r| r.was == was) {
            (root.path, root.is_there) = (path.to_owned(), path.is_dir());
        }
    }

    pub(crate) fn count(&self) -> usize {
        self.photos.len()
    }

    fn path(&self, image: &Image) -> PathBuf {
        self.roots[image.root].path.join(&image.inside)
    }

    /// The text in one row of a table.
    fn packed(&self, table: &str, column: &str, id: i64) -> Option<String> {
        let query = format!("SELECT {column} FROM {table} WHERE id_local = ?1");
        let mut statement = self.data.prepare_cached(&query).ok()?;
        statement.query_row([id], |row| Ok(unpack(row.get_ref(0)?))).ok()?
    }

    /// Everything about the photo at a place in the list.
    pub(crate) fn photo(&self, at: usize) -> Found {
        self.found(&self.photos[at], self.path(&self.photos[at]))
    }

    pub(crate) fn is_there(&self, at: usize) -> bool {
        self.roots[self.photos[at].root].is_there
    }

    fn found(&self, image: &Image, path: PathBuf) -> Found {
        let settings = self
            .settings
            .get(&image.id)
            .and_then(|id| self.packed("Adobe_imageDevelopSettings", "text", *id));
        // Titles are kept nowhere else.
        let packet = self
            .packets
            .get(&image.id)
            .and_then(|id| self.packed("Adobe_AdditionalMetadata", "xmp", *id))
            .and_then(|text| Notes::read(&text).ok())
            .unwrap_or_default();
        let snapshot = |id: &i64| {
            let table = "Adobe_libraryImageDevelopSnapshot";
            Some((self.packed(table, "name", *id)?, self.packed(table, "text", *id)?))
        };
        let snapshots = self.snapshots.get(&image.id).into_iter().flatten().filter_map(snapshot);
        let (caption, copyright) = self.described.get(&image.id).cloned().unwrap_or_default();
        let or = |ours: String, other: Box<str>| if ours.is_empty() { other } else { ours.into() };
        let label = Label::named(&image.label);
        let is_unknown = label.is_none() && !image.label.trim().is_empty();
        let tags = self.tags.get(&image.id).into_iter().flatten();
        Found {
            path,
            settings: settings.filter(|t| !t.trim().is_empty()),
            snapshots: snapshots.collect(),
            orientation: image.orientation,
            taken: image.taken,
            unknown_label: is_unknown.then(|| image.label.trim().to_owned()),
            notes: Notes {
                rating: Some(image.rating),
                flag: image.flag,
                label: label.unwrap_or_default(),
                words: Words {
                    caption: or(caption, packet.words.caption),
                    copyright: or(copyright, packet.words.copyright),
                    copy_name: image.copy_name.trim().into(),
                    ..packet.words
                },
                keywords: tags.filter_map(|t| Some(self.words.get(t)?.path.clone())).collect(),
                edit: None,
            },
        }
    }

    /// The virtual copies, whose files have to be there.
    pub(crate) fn copies(&self, files: &HashMap<i64, PathBuf>) -> Vec<(i64, Found)> {
        let found = |copy: &Image| {
            let path = files.get(&copy.master?)?.clone();
            Some((copy.id, self.found(copy, path)))
        };
        self.copies.iter().filter_map(found).collect()
    }

    pub(crate) fn id(&self, at: usize) -> i64 {
        self.photos[at].id
    }

    /// Collections, stacks and keywords. `places` says where photos ended up.
    pub(crate) fn arrangement(&self, places: HashMap<i64, PathBuf>) -> Result<Arrangement> {
        let mut words: Vec<_> =
            self.words.values().map(|w| (w.path.clone(), w.synonyms.clone())).collect();
        words.sort();
        let mut all = Arrangement { keywords: words, places, ..Default::default() };

        let mut stacks: BTreeMap<i64, Vec<(i64, i64)>> = BTreeMap::new();
        let columns = ["stack", "position", "image"];
        each(&self.data, "AgLibraryFolderStackImage", &columns, |row| {
            if let (Some(stack), Some(image)) = (whole(row, 0)?, whole(row, 2)?) {
                let position = whole(row, 1)?.unwrap_or(i64::MAX);
                stacks.entry(stack).or_default().push((position, image));
            }
            Ok(())
        })?;
        let mut open = HashSet::new();
        each(&self.data, "AgLibraryFolderStack", &["id_local", "collapsed"], |row| {
            if whole(row, 1)? == Some(0) {
                open.insert(whole(row, 0)?.unwrap_or(-1));
            }
            Ok(())
        })?;
        for (stack, mut images) in stacks {
            images.sort_unstable();
            let images = images.into_iter().map(|(_, image)| image).collect();
            all.stacks.push((images, open.contains(&stack)));
        }

        let mut inside: HashMap<i64, Vec<i64>> = HashMap::new();
        each(&self.data, "AgLibraryCollectionImage", &["collection", "image"], |row| {
            if let (Some(collection), Some(image)) = (whole(row, 0)?, whole(row, 1)?) {
                inside.entry(collection).or_default().push(image);
            }
            Ok(())
        })?;
        let mut contents = HashMap::new();
        let columns = ["collection", "owningModule", "content"];
        each(&self.data, "AgLibraryCollectionContent", &columns, |row| {
            if text(row, 1)? == "ag.library.smart_collection" {
                contents.insert(whole(row, 0)?.unwrap_or(-1), text(row, 2)?);
            }
            Ok(())
        })?;
        let (mut waiting, mut notes) = (Vec::new(), Vec::new());
        self.each_collection(|id, name, parent, kind| {
            let photos = || inside.get(&id).cloned().unwrap_or_default();
            let kind = match kind {
                None => return,
                Some(Named::Set) => Gathered::Set,
                Some(Named::Quick) => Gathered::Quick(photos()),
                Some(Named::Photos) => Gathered::Photos(photos()),
                Some(Named::Smart) => {
                    let rules = contents.get(&id).context("its rules are missing");
                    match rules.and_then(|text| rules_of(&lua::read(text)?)) {
                        Ok(rules) => Gathered::Smart(rules),
                        Err(why) => {
                            let left = format!("The smart collection “{name}”: {why:#}");
                            return notes.push(left);
                        }
                    }
                }
            };
            waiting.push(Gathering { id, parent, name: name.to_owned(), kind });
        })?;
        all.notes = notes;
        // Those that hold others first. What is left goes round in circles.
        let known: HashSet<i64> = waiting.iter().map(|g| g.id).collect();
        let mut done = HashSet::new();
        while !waiting.is_empty() {
            let is_ready = |g: &mut Gathering| {
                g.parent.is_none_or(|p| !known.contains(&p) || done.contains(&p))
            };
            let mut ready: Vec<_> = waiting.extract_if(.., is_ready).collect();
            if ready.is_empty() {
                break;
            }
            ready.sort_by(|a, b| a.name.cmp(&b.name));
            done.extend(ready.iter().map(|g| g.id));
            all.collections.extend(ready);
        }
        let count = |n: usize, one: &str, many: &str| match n {
            1 => one.to_owned(),
            _ => format!("{n} {many}"),
        };
        if self.others > 0 {
            let many = "files are of a kind that cannot be opened, such as videos";
            all.notes.push(count(self.others, "1 file cannot be opened, such as a video", many));
        }
        if self.pairs > 0 {
            let many = "JPEGs were left out, as the RAW files they belong to are here";
            let one = "1 JPEG was left out, as the RAW file it belongs to is here";
            all.notes.push(count(self.pairs, one, many));
        }
        Ok(all)
    }

    fn each_collection(
        &self,
        mut found: impl FnMut(i64, &str, Option<i64>, Option<Named>),
    ) -> Result<()> {
        let columns = ["id_local", "name", "parent", "creationId", "systemOnly"];
        each(&self.data, "AgLibraryCollection", &columns, |row| {
            let (name, made_by) = (text(row, 1)?, text(row, 3)?);
            let is_system = number(row, 4)?.is_some_and(|v| v != 0.0);
            let kind = match made_by.as_str() {
                "com.adobe.ag.library.group" => Some(Named::Set),
                "com.adobe.ag.library.smart_collection" => Some(Named::Smart),
                "com.adobe.ag.library.collection" if is_system => Some(Named::Quick),
                // What is set up for a book or a slideshow is left half finished.
                _ if is_system || made_by.ends_with(".unsaved") => None,
                _ => Some(Named::Photos),
            };
            found(whole(row, 0)?.unwrap_or(-1), &name, whole(row, 2)?, kind);
            Ok(())
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Named {
    Set,
    Photos,
    Quick,
    Smart,
}

/// Counts what could not be brought along.
#[derive(Default)]
pub(crate) struct Losses(BTreeMap<String, usize>);

impl Losses {
    pub fn add(&mut self, what: impl IntoIterator<Item = String>) {
        for what in what {
            *self.0.entry(what).or_default() += 1;
        }
    }

    /// The most common first.
    pub fn lines(self) -> Vec<String> {
        let mut all: Vec<_> = self.0.into_iter().collect();
        all.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        let line = |(what, count): (String, usize)| match count {
            1 => format!("Not brought along: {what} (1 photo)"),
            _ => format!("Not brought along: {what} ({count} photos)"),
        };
        all.into_iter().map(line).collect()
    }
}

impl Found {
    /// The edit in our terms, if it changes anything, and what it lacks.
    pub fn edit(&self, facts: &Facts) -> (Option<Edit>, Vec<String>) {
        if self.settings.is_none() && self.snapshots.is_empty() {
            return (None, Vec::new());
        }
        let start = start_of(is_finished(&self.path));
        let frame = frame_of(&self.path, facts, self.orientation);
        let (mut lost, mut broken) = (Vec::new(), false);
        let mut read = |text: &str| match read_edit(text, &start, frame) {
            Ok((settings, missing)) => {
                lost.extend(missing);
                Some(settings)
            }
            Err(_) => {
                broken = true;
                None
            }
        };
        let settings = self.settings.as_ref().and_then(|text| read(text));
        let snapshots: Vec<Snapshot> = self
            .snapshots
            .iter()
            .filter_map(|(name, text)| Some(Snapshot { name: name.clone(), settings: read(text)? }))
            .collect();
        if broken {
            lost.push("settings that cannot be read".into());
        }
        lost.sort();
        lost.dedup();
        let settings = settings.unwrap_or_else(|| start.clone());
        let is_edited = settings != start || !snapshots.is_empty();
        (is_edited.then_some(Edit { settings, snapshots }), lost)
    }
}

/// Finds files under the names they really have. Lightroom may write an accented
/// letter or a capital differently, and here a name stands for a file.
#[derive(Default)]
pub(crate) struct RealNames(HashMap<PathBuf, HashSet<OsString>>);

impl RealNames {
    /// `None` if the file is not there.
    pub fn find(&mut self, path: &Path) -> Option<PathBuf> {
        let (folder, name) = (path.parent()?, path.file_name()?);
        let names = self.0.entry(folder.to_owned()).or_insert_with(|| {
            let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
            entries.map(|e| e.file_name()).collect()
        });
        if names.contains(name) {
            return Some(path.to_owned());
        }
        if !path.is_file() {
            return None;
        }
        let real = std::fs::canonicalize(path).ok();
        let real = real.as_deref().and_then(Path::file_name).filter(|n| names.contains(*n));
        Some(real.map_or_else(|| path.to_owned(), |name| folder.join(name)))
    }
}

impl Arrangement {
    pub(crate) fn add_copy(&mut self, id: i64, found: Found, edit: Option<Edit>) {
        self.copies.push(Copy { id, of: found.path, notes: found.notes, edit });
    }
}

impl Library {
    /// Makes the copies, stacks and collections of a catalog whose photos have
    /// arrived. Doing it again adds only what is new.
    pub fn arrange(&mut self, all: &Arrangement) {
        for (path, synonyms) in &all.keywords {
            let Some(id) = self.add_keyword(path) else { continue };
            if let Some(mut keyword) = self.keyword(id).cloned() {
                for synonym in synonyms {
                    if !keyword.synonyms.contains(synonym) {
                        keyword.synonyms.push(synonym.clone());
                    }
                }
                self.change_keyword(keyword);
            }
        }
        let mut photos: HashMap<i64, PhotoId> =
            all.places.iter().filter_map(|(id, path)| Some((*id, self.at(path)?))).collect();
        // Two copies of a photo can have the same name.
        let mut taken = HashSet::new();
        for copy in &all.copies {
            let Some(original) = self.at(&copy.of) else { continue };
            let Some(file) = self.file_of(original).map(|f| f.id) else { continue };
            let is_same = |id: &PhotoId| {
                let photo = self.photo(*id);
                photo.is_some_and(|p| p.copy > 0 && p.words.copy_name == copy.notes.words.copy_name)
            };
            let known = self.versions(file).into_iter().find(|v| is_same(v) && !taken.contains(v));
            let id = match known {
                Some(id) => id,
                None => {
                    let Some(id) = self.copy_photo(original) else { continue };
                    self.describe_copy(id, copy);
                    id
                }
            };
            taken.insert(id);
            photos.insert(copy.id, id);
        }
        for (images, open) in &all.stacks {
            let members: Vec<PhotoId> =
                images.iter().filter_map(|i| photos.get(i).copied()).collect();
            let is_free = |id: &PhotoId| self.photo(*id).is_some_and(|p| p.stack.is_none());
            if members.iter().all(is_free)
                && let Some(stack) = self.make_stack(&members)
            {
                self.open_stack(stack, *open);
            }
        }
        let mut collections = HashMap::new();
        for gathering in &all.collections {
            let (images, kind) = match &gathering.kind {
                Gathered::Set => (None, Kind::Set),
                Gathered::Smart(rules) => (None, Kind::Smart(rules.clone())),
                Gathered::Photos(images) => (Some(images), Kind::Manual(Default::default())),
                Gathered::Quick(images) => {
                    let members: Vec<_> =
                        images.iter().filter_map(|i| photos.get(i).copied()).collect();
                    self.collect(QUICK, &members, true);
                    continue;
                }
            };
            let parent = gathering.parent.and_then(|p| collections.get(&p).copied());
            let known = self.collections().find(|c| {
                c.id != QUICK
                    && (c.parent, c.name.as_str()) == (parent, gathering.name.trim())
                    && std::mem::discriminant(&c.kind) == std::mem::discriminant(&kind)
            });
            let known = known.map(|c| c.id);
            let id = known.unwrap_or_else(|| self.add_collection(&gathering.name, parent, kind));
            collections.insert(gathering.id, id);
            if let Some(images) = images {
                let members: Vec<_> =
                    images.iter().filter_map(|i| photos.get(i).copied()).collect();
                self.collect(id, &members, true);
            }
        }
    }

    fn describe_copy(&mut self, id: PhotoId, copy: &Copy) {
        let mut keywords: Vec<_> =
            copy.notes.keywords.iter().filter_map(|path| self.add_keyword(path)).collect();
        keywords.sort_unstable();
        keywords.dedup();
        self.change(id, |photo: &mut Photo| {
            let notes = &copy.notes;
            (photo.rating, photo.flag, photo.label) =
                (notes.rating.unwrap_or(0), notes.flag, notes.label);
            let ours = photo.words.copy_name.clone();
            photo.words = notes.words.clone();
            if photo.words.copy_name.is_empty() {
                photo.words.copy_name = ours;
            }
            photo.keywords = keywords;
        });
        let finished = is_finished(&copy.of);
        let edit = copy.edit.clone();
        let edit = edit.unwrap_or_else(|| Edit { settings: start_of(finished), ..Edit::default() });
        self.save_edit(id, look_of(&edit.settings, finished), edit, HistoryRecord::default());
    }
}
