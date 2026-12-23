//! Finding photos and folders on disk.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

const RAW_EXTENSIONS: [&str; 10] =
    ["cr3", "cr2", "nef", "arw", "raf", "dng", "orf", "rw2", "pef", "srw"];

/// Things that look like folders but are really documents or apps.
const PACKAGES: [&str; 5] = ["app", "photoslibrary", "lrdata", "bundle", "aplibrary"];

fn has_extension(path: &Path, list: &[&str]) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    list.iter().any(|e| e.eq_ignore_ascii_case(extension))
}

fn is_hidden(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

pub fn is_raw(path: &Path) -> bool {
    has_extension(path, &RAW_EXTENSIONS) && !is_hidden(path)
}

/// What is directly inside a folder.
#[derive(Default)]
pub struct Listing {
    pub photos: Vec<PathBuf>,
    pub folders: Vec<PathBuf>,
}

pub fn list(folder: &Path) -> Result<Listing> {
    let entries = std::fs::read_dir(folder)
        .with_context(|| format!("“{}” could not be opened", name(folder)))?;
    let mut listing = Listing::default();
    for entry in entries.flatten() {
        let path = entry.path();
        if is_raw(&path) {
            listing.photos.push(path);
        } else if !is_hidden(&path) && !has_extension(&path, &PACKAGES) && path.is_dir() {
            listing.folders.push(path);
        }
    }
    listing.photos.sort();
    listing.folders.sort_by_key(|p| name(p).to_lowercase());
    Ok(listing)
}

/// A name to show, also for the top of a disk, which has no file name.
pub fn name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into())
}

/// Opens the system's file browser with a file selected.
pub fn reveal(path: &Path) -> Result<()> {
    use std::process::Command;
    let mut command = if cfg!(target_os = "macos") {
        let mut command = Command::new("open");
        command.arg("-R").arg(path);
        command
    } else if cfg!(windows) {
        let mut select = std::ffi::OsString::from("/select,");
        select.push(path);
        let mut command = Command::new("explorer");
        command.arg(select);
        command
    } else {
        let mut command = Command::new("xdg-open");
        command.arg(path.parent().unwrap_or(path));
        command
    };
    command.spawn().context("the file browser could not be opened")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_lists_photos_and_folders_in_order() {
        let root = std::env::temp_dir().join(format!("pm-folders-{}", std::process::id()));
        for folder in ["b", "A", ".hidden", "Pictures.photoslibrary", "odd.cr3x"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for file in ["2.CR3", "1.cr3", "notes.txt", "._1.cr3", "3.nef"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        let listing = list(&root).unwrap();
        let names = |paths: &[PathBuf]| paths.iter().map(|p| name(p)).collect::<Vec<_>>();
        assert_eq!(names(&listing.photos), ["1.cr3", "2.CR3", "3.nef"]);
        assert_eq!(names(&listing.folders), ["A", "b", "odd.cr3x"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        assert!(list(Path::new("/no/such/folder")).is_err());
    }
}
