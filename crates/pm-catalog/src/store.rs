use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use pm_edit::{PROCESS_VERSION, Settings};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Identifies a photo by its contents, so edits follow it when it is renamed,
/// moved or copied to another drive.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PhotoId(String);

impl PhotoId {
    /// Reads only the end of the file. That is sensor data, whose noise makes
    /// it unique, and other apps leave it alone when they change metadata.
    pub fn of(path: &Path) -> Result<Self> {
        const TAIL: u64 = 256 * 1024;
        let read = || -> std::io::Result<Vec<u8>> {
            let mut file = File::open(path)?;
            let size = file.metadata()?.len();
            file.seek(SeekFrom::Start(size.saturating_sub(TAIL)))?;
            let mut tail = Vec::with_capacity(TAIL as usize);
            file.take(TAIL).read_to_end(&mut tail)?;
            Ok(tail)
        };
        let tail = read().with_context(|| format!("cannot read {}", path.display()))?;
        if tail.is_empty() {
            bail!("{} is empty", path.display());
        }
        Ok(Self(Sha256::digest(&tail)[..16].iter().map(|b| format!("{b:02x}")).collect()))
    }
}

/// The layout of an edit file. Raise it if older versions could not read it.
const FORMAT: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Record {
    format: u32,
    process: u32,
    /// Where the photo was last seen. For people reading the file, not for us.
    photo: PathBuf,
    settings: Settings,
}

/// A folder of edit files.
#[derive(Clone)]
pub struct EditStore {
    folder: PathBuf,
}

impl EditStore {
    pub fn open(folder: impl Into<PathBuf>) -> Result<Self> {
        let folder = folder.into();
        std::fs::create_dir_all(&folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;
        Ok(Self { folder })
    }

    fn path(&self, id: &PhotoId) -> PathBuf {
        self.folder.join(format!("{}.json", id.0))
    }

    /// The saved edit, if there is one.
    pub fn load(&self, id: &PhotoId) -> Result<Option<Settings>> {
        let path = self.path(id);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).context("cannot read this photo's saved edit"),
        };
        let format = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.get("format")?.as_u64());
        match (format, serde_json::from_str::<Record>(&text)) {
            (Some(format), _) if format > u64::from(FORMAT) => {
                bail!("this photo was edited in a newer version of PhotoMagic")
            }
            (_, Ok(record)) => Ok(Some(record.settings.sanitised())),
            (_, Err(_)) => {
                // Keep the damaged file: someone may be able to rescue it.
                let aside = path.with_extension("damaged.json");
                std::fs::rename(&path, &aside).context("cannot set a damaged edit aside")?;
                bail!("this photo's saved edit was damaged and has been set aside")
            }
        }
    }

    pub fn save(&self, id: &PhotoId, photo: &Path, settings: &Settings) -> Result<()> {
        let record = Record {
            format: FORMAT,
            process: PROCESS_VERSION,
            photo: photo.to_owned(),
            settings: settings.clone(),
        };
        write_whole(&self.path(id), &serde_json::to_vec_pretty(&record)?)
    }

    /// Every photo with a saved edit, for quickly ruling out the others.
    pub fn known(&self) -> HashSet<PhotoId> {
        let entries = std::fs::read_dir(&self.folder).into_iter().flatten().flatten();
        entries
            .filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".json")?.to_owned()))
            .filter(|name| !name.contains('.'))
            .map(PhotoId)
            .collect()
    }
}

/// Writes a file so that it is always either the old version or the new one,
/// even if the app or the computer stops half way.
pub fn write_whole(path: &Path, bytes: &[u8]) -> Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut file = File::create(&temporary)?;
        file.write_all(bytes)?;
        file.sync_data()?;
        std::fs::rename(&temporary, path)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        anyhow::Error::from(e).context(format!("cannot write {}", path.display()))
    })
}

/// The usual place for an app's data on this system.
pub fn data_folder() -> Result<PathBuf> {
    let variable = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        variable("APPDATA")
    } else if cfg!(target_os = "macos") {
        variable("HOME").map(|home| home.join("Library/Application Support"))
    } else {
        variable("XDG_DATA_HOME").or_else(|| Some(variable("HOME")?.join(".local/share")))
    };
    Ok(base.context("this account has no home folder")?.join("PhotoMagic"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A folder that is removed when the test ends.
    pub struct Scratch(pub PathBuf);
    impl Scratch {
        pub fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("pm-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }
        pub fn photo(&self, name: &str, contents: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, contents).unwrap();
            path
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn brighter() -> Settings {
        Settings { exposure: 1.25, ..Default::default() }
    }

    #[test]
    fn edits_follow_a_photo_when_it_moves_or_its_header_changes() {
        let scratch = Scratch::new("follow");
        let store = EditStore::open(scratch.0.join("edits")).unwrap();
        let sensor: Vec<u8> = (0..400_000u32).map(|i| ((i * 7919) >> 5) as u8).collect();
        let first = scratch.photo("a.cr3", &[b"header".as_slice(), &sensor].concat());
        let moved = scratch.photo("b.cr3", &[b"rated 5 stars".as_slice(), &sensor].concat());
        let other = scratch.photo("c.cr3", &[b"header".as_slice(), &sensor[..399_999]].concat());

        let id = PhotoId::of(&first).unwrap();
        store.save(&id, &first, &brighter()).unwrap();
        let load = |path: &Path| store.load(&PhotoId::of(path).unwrap()).unwrap();
        assert_eq!(load(&moved), Some(brighter()));
        assert_eq!(load(&other), None);
        assert_eq!(store.known(), HashSet::from([id]));
    }

    #[test]
    fn a_damaged_edit_is_set_aside_not_lost_or_overwritten() {
        let scratch = Scratch::new("damaged");
        let store = EditStore::open(&scratch.0).unwrap();
        let id = PhotoId("abc".into());
        std::fs::write(store.path(&id), "{\"format\": 1, \"settings\"").unwrap();
        assert!(store.load(&id).unwrap_err().to_string().contains("damaged"));
        assert!(scratch.0.join("abc.damaged.json").exists());
        assert_eq!(store.load(&id).unwrap(), None);
        assert!(store.known().is_empty());
    }

    #[test]
    fn an_edit_from_a_newer_version_is_left_alone() {
        let scratch = Scratch::new("newer");
        let store = EditStore::open(&scratch.0).unwrap();
        let id = PhotoId("abc".into());
        let text = r#"{"format": 99, "something": "new"}"#;
        std::fs::write(store.path(&id), text).unwrap();
        assert!(store.load(&id).unwrap_err().to_string().contains("newer"));
        assert_eq!(std::fs::read_to_string(store.path(&id)).unwrap(), text);
    }

    #[test]
    fn a_failed_write_leaves_nothing_behind() {
        let scratch = Scratch::new("failed");
        // A folder in the way makes the final rename fail.
        let target = scratch.0.join("edit.json");
        std::fs::create_dir_all(target.join("inside")).unwrap();
        assert!(write_whole(&target, b"text").is_err());
        assert_eq!(std::fs::read_dir(&scratch.0).unwrap().count(), 1);
    }
}
