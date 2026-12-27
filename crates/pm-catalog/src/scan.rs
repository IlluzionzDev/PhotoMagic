//! Finding photos on disk and reading what they say about themselves.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use pm_raw::PhotoFile;

use crate::ids::ContentId;
use crate::library::Facts;
use crate::time::Civil;

const RAW: [&str; 10] = ["cr3", "cr2", "nef", "arw", "raf", "dng", "orf", "rw2", "pef", "srw"];

/// Pictures that are already finished.
const FINISHED: [&str; 5] = ["jpg", "jpeg", "png", "tif", "tiff"];

/// Pictures and videos that cameras also make, which are not supported yet.
const OTHER: [&str; 6] = ["heic", "heif", "hif", "mp4", "mov", "crm"];

/// What cameras save next to a RAW file, as a second copy of the same photo.
const PAIRED: [&str; 2] = ["jpg", "jpeg"];

/// Things that look like folders but are really documents or apps.
const PACKAGES: [&str; 6] = ["app", "photoslibrary", "lrdata", "lrcat-data", "bundle", "aplibrary"];

fn has_extension(path: &Path, list: &[&str]) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    list.iter().any(|e| e.eq_ignore_ascii_case(extension))
}

fn is_hidden(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

fn is_raw(path: &Path) -> bool {
    has_extension(path, &RAW) && !is_hidden(path)
}

/// Whether a file, going by its name, holds a picture that someone has already
/// made, rather than what a sensor recorded.
pub fn is_finished(path: &Path) -> bool {
    has_extension(path, &FINISHED)
}

pub fn is_photo(path: &Path) -> bool {
    is_raw(path) || (is_finished(path) && !is_hidden(path))
}

/// The same for all files that a camera made of one photo.
fn stem(path: &Path) -> String {
    path.with_extension("").to_string_lossy().to_lowercase()
}

/// The JPEGs that lie beside RAW files under the same name, for each of those that
/// has any.
pub fn beside_raw(files: &[PathBuf]) -> HashMap<PathBuf, Vec<PathBuf>> {
    let raw: Vec<&PathBuf> = files.iter().filter(|f| is_raw(f)).collect();
    let folders: BTreeSet<&Path> = raw.iter().filter_map(|f| f.parent()).collect();
    let mut found: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for entry in folders.into_iter().filter_map(|f| std::fs::read_dir(f).ok()).flatten().flatten() {
        let path = entry.path();
        if has_extension(&path, &PAIRED) && !is_hidden(&path) {
            found.entry(stem(&path)).or_default().push(path);
        }
    }
    raw.into_iter().filter_map(|f| Some((f.clone(), found.get(&stem(f))?.clone()))).collect()
}

/// Leaves out the pictures that a camera saved along with its RAW files.
pub(crate) fn without_pairs<T>(photos: &mut Vec<T>, path: impl Fn(&T) -> PathBuf) {
    let raw: HashSet<String> =
        photos.iter().map(&path).filter(|p| is_raw(p)).map(|p| stem(&p)).collect();
    photos.retain(|photo| {
        let path = path(photo);
        !(has_extension(&path, &PAIRED) && raw.contains(&stem(&path)))
    });
}

fn is_folder(path: &Path) -> bool {
    !is_hidden(path) && !has_extension(path, &PACKAGES) && path.is_dir()
}

/// The folders directly inside a folder.
pub fn list_folders(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut folders: Vec<_> = entries.map(|e| e.path()).filter(|p| is_folder(p)).collect();
    folders.sort();
    folders
}

/// What there is in a folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub photos: Vec<PathBuf>,
    /// Pictures and videos that cannot be used.
    pub others: usize,
    /// JPEGs that a camera saved beside its RAW files. Those are the same photos.
    pub paired: usize,
}

/// Photos in a folder and in all the folders inside it, in order. Stops early if
/// told to.
pub fn find_photos(folder: &Path, stop: &dyn Fn() -> bool) -> Result<Found> {
    let (mut photos, mut others) = (Vec::new(), 0);
    let mut waiting = vec![folder.to_owned()];
    let mut first = true;
    while let Some(folder) = waiting.pop() {
        if stop() {
            break;
        }
        let entries = std::fs::read_dir(&folder);
        // Only the folder that was asked for has to be readable.
        let entries = match (entries, std::mem::take(&mut first)) {
            (Ok(entries), _) => entries,
            (Err(_), false) => continue,
            (Err(e), true) => {
                let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy();
                return Err(e).with_context(|| format!("“{name}” could not be opened"));
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            // A link to a folder further up would go round for ever.
            let is_link = entry.file_type().is_ok_and(|t| t.is_symlink());
            if is_photo(&path) {
                photos.push(path);
            } else if has_extension(&path, &OTHER) && !is_hidden(&path) {
                others += 1;
            } else if !is_link && is_folder(&path) {
                waiting.push(path);
            }
        }
    }
    let all = photos.len();
    without_pairs(&mut photos, PathBuf::clone);
    photos.sort();
    Ok(Found { others, paired: all - photos.len(), photos })
}

/// How large a file is, and when it was last written, in seconds.
pub fn size_and_time(path: &Path) -> std::io::Result<(u64, i64)> {
    let about = std::fs::metadata(path)?;
    let modified = about.modified()?.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    Ok((about.len(), modified))
}

/// Whether two paths lead to the same place.
pub fn is_same_file(a: &Path, b: &Path) -> bool {
    a == b || std::fs::canonicalize(a).is_ok_and(|a| std::fs::canonicalize(b).is_ok_and(|b| a == b))
}

/// Everything the catalog keeps about a file.
pub fn facts_of(path: &Path) -> Result<Facts> {
    let (size, modified) =
        size_and_time(path).with_context(|| format!("cannot read {}", path.display()))?;
    let content = ContentId::of(path)?;
    let file = PhotoFile::open(path)?;
    let info = file.info()?;
    let (width, height) = file.size().unwrap_or_default();
    let seconds = info.capture.exposure_time.filter(|t| t.1 > 0);
    Ok(Facts {
        size,
        modified,
        content,
        taken: info.capture.taken.as_deref().and_then(Civil::parse).map(Civil::seconds),
        camera: Arc::from(info.camera.trim()),
        lens: Arc::from(info.lens.trim()),
        iso: info.iso,
        shutter: seconds.map(|(n, d)| n as f32 / d as f32),
        aperture: info.aperture.filter(|a| *a > 0.0),
        focal: info.focal_length.filter(|f| *f > 0.0),
        width,
        height,
    })
}

/// What is in a folder right now, to compare with the catalog.
#[derive(Debug)]
pub struct FolderCheck {
    pub folder: PathBuf,
    /// `None` if the folder is not there, for example on an unplugged drive.
    pub files: Option<Vec<(String, u64, i64)>>,
}

pub fn check_folder(folder: &Path) -> FolderCheck {
    let entries = std::fs::read_dir(folder).ok();
    let files = entries.map(|entries| {
        let photo = |entry: std::fs::DirEntry| {
            let path = entry.path();
            let name = path.file_name()?.to_str().filter(|_| is_photo(&path))?.to_owned();
            let (size, modified) = size_and_time(&path).ok()?;
            Some((name, size, modified))
        };
        let mut files: Vec<_> = entries.flatten().filter_map(photo).collect();
        without_pairs(&mut files, |f| PathBuf::from(&f.0));
        files
    });
    FolderCheck { folder: folder.to_owned(), files }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    #[test]
    fn photos_are_found_in_folders_within_folders() {
        let scratch = Scratch::new("find");
        for file in [
            "2.CR3",
            "1.cr3",
            "notes.txt",
            "._1.cr3",
            "1.JPG",
            "clip.mov",
            "b/scan.jpg",
            "b/3.nef",
            "b/c/4.arw",
            ".hidden/5.cr3",
            "Pictures.photoslibrary/6.cr3",
        ] {
            scratch.file(file, b"x");
        }
        let found = find_photos(&scratch.0, &|| false).unwrap();
        let names: Vec<_> = found
            .photos
            .iter()
            .map(|p| p.strip_prefix(&scratch.0).unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            (names, found.others, found.paired),
            (vec!["1.cr3", "2.CR3", "b/3.nef", "b/c/4.arw", "b/scan.jpg"], 1, 1)
        );
        let beside = beside_raw(&[scratch.0.join("1.cr3"), scratch.0.join("2.CR3")]);
        assert_eq!(beside[&scratch.0.join("1.cr3")], [scratch.0.join("1.JPG")]);
        assert_eq!(beside.len(), 1);
        assert_eq!(list_folders(&scratch.0), [scratch.0.join("b")]);
        let check = check_folder(&scratch.0).files.unwrap();
        assert_eq!(check.len(), 2);
        assert!(check_folder(Path::new("/no/such/folder")).files.is_none());
        assert!(find_photos(Path::new("/no/such/folder"), &|| false).is_err());
    }
}
