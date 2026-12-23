use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use pm_edit::{History, HistoryRecord, PROCESS_VERSION, Settings, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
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

/// What is kept about an edited photo, apart from its history.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edit {
    pub settings: Settings,
    pub snapshots: Vec<Snapshot>,
}

/// The layout of an edit file. Raise it if older versions could not read it.
///
/// - 1: Phase 1. Every setting was written out.
/// - 2: Only settings that differ from the starting point, plus snapshots.
const FORMAT: u32 = 2;

#[derive(Serialize, Deserialize)]
struct Record {
    format: u32,
    /// Decides what settings that are not listed stand for.
    process: u32,
    /// Where the photo was last seen. For people reading the file, not for us.
    photo: PathBuf,
    settings: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    snapshots: Vec<SnapshotRecord>,
}

#[derive(Serialize, Deserialize)]
struct SnapshotRecord {
    name: String,
    settings: Map<String, Value>,
}

impl Record {
    fn new(photo: &Path, edit: &Edit) -> Self {
        let start = Settings::starting_point(PROCESS_VERSION);
        let snapshot = |s: &Snapshot| SnapshotRecord {
            name: s.name.clone(),
            settings: s.settings.changes_from(&start),
        };
        Self {
            format: FORMAT,
            process: PROCESS_VERSION,
            photo: photo.to_owned(),
            settings: edit.settings.changes_from(&start),
            snapshots: edit.snapshots.iter().map(snapshot).collect(),
        }
    }

    fn edit(&self) -> Edit {
        let start = Settings::starting_point(self.process);
        let snapshot = |s: &SnapshotRecord| Snapshot {
            name: s.name.clone(),
            settings: start.with(&s.settings),
        };
        Edit {
            settings: start.with(&self.settings),
            snapshots: self.snapshots.iter().map(snapshot).collect(),
        }
    }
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
    pub fn load(&self, id: &PhotoId) -> Result<Option<Edit>> {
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
            (_, Ok(record)) => Ok(Some(record.edit())),
            (_, Err(_)) => {
                // Keep the damaged file: someone may be able to rescue it.
                let aside = path.with_extension("damaged.json");
                std::fs::rename(&path, &aside).context("cannot set a damaged edit aside")?;
                bail!("this photo's saved edit was damaged and has been set aside")
            }
        }
    }

    pub fn save(&self, id: &PhotoId, photo: &Path, edit: &Edit) -> Result<()> {
        write_whole(&self.path(id), &serde_json::to_vec_pretty(&Record::new(photo, edit))?)
    }

    /// Histories live in a folder of their own, because they can be long and
    /// losing one does not lose any work.
    fn history_path(&self, id: &PhotoId) -> PathBuf {
        self.folder.join("history").join(format!("{}.json", id.0))
    }

    /// The steps that led to `now`, if they were kept and still lead there.
    pub fn load_history(&self, id: &PhotoId, now: &Settings) -> Option<History> {
        let text = std::fs::read(self.history_path(id)).ok()?;
        History::from_record(&serde_json::from_slice(&text).ok()?, now)
    }

    pub fn save_history(&self, id: &PhotoId, history: &HistoryRecord) -> Result<()> {
        let path = self.history_path(id);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)
                .with_context(|| format!("cannot create {}", folder.display()))?;
        }
        write_whole(&path, &serde_json::to_vec(history)?)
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
    // For tests, and for anyone who wants to keep it elsewhere.
    if let Some(folder) = variable("PHOTOMAGIC_DATA") {
        return Ok(folder);
    }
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

    fn brighter() -> Edit {
        let settings = Settings { exposure: 1.25, ..Default::default() };
        let snapshots = vec![Snapshot {
            name: "Before the crop".into(),
            settings: Settings { sharpen_amount: 0.0, ..Default::default() },
        }];
        Edit { settings, snapshots }
    }

    #[test]
    fn edits_from_phase_1_look_the_same_as_they_did() {
        let scratch = Scratch::new("older");
        let store = EditStore::open(&scratch.0).unwrap();
        let id = PhotoId("abc".into());
        let text = r#"{"format": 1, "process": 1, "photo": "a.cr3", "settings": {
            "white_balance": null, "exposure": 0.5, "contrast": 0, "highlights": -20,
            "shadows": 0, "whites": 0, "blacks": 0, "clarity": 0, "vibrance": 0,
            "saturation": 0, "curve": [[0, 0], [0.5, 0.6], [1, 1]], "turns": 1,
            "crop": {"x": 0.5, "y": 0.5, "width": 0.5, "height": 0.5, "angle": 0}}}"#;
        std::fs::write(store.path(&id), text).unwrap();
        let edit = store.load(&id).unwrap().unwrap();
        // None of what is on by default now was there then.
        let settings = &edit.settings;
        assert_eq!((settings.sharpen_amount, settings.noise_colour), (0.0, 0.0));
        assert!(!settings.lens_corrections && !settings.remove_fringes);
        assert_eq!((settings.exposure, settings.highlights, settings.turns), (0.5, -20.0, 1));
        assert_eq!((settings.curve.len(), settings.crop.is_some()), (3, true));
        // Saving it in the new layout keeps all of that.
        store.save(&id, Path::new("a.cr3"), &edit).unwrap();
        assert_eq!(store.load(&id).unwrap(), Some(edit));
    }

    #[test]
    fn a_history_is_only_used_if_it_leads_to_the_edit() {
        let scratch = Scratch::new("history");
        let store = EditStore::open(&scratch.0).unwrap();
        let id = PhotoId("abc".into());
        let mut history = History::default();
        history.now.exposure = 1.0;
        history.commit("Exposure", "+1.00", false);
        store.save_history(&id, &history.to_record()).unwrap();
        assert_eq!(store.load_history(&id, &history.now), Some(history));
        assert_eq!(store.load_history(&id, &Settings::default()), None);
        // It does not count as an edit by itself.
        assert!(store.known().is_empty());
        std::fs::write(store.history_path(&id), "{").unwrap();
        assert_eq!(store.load_history(&id, &Settings::default()), None);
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
