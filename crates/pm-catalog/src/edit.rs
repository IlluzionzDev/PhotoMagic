//! What is kept about an edited photo, and its form on disk.

use anyhow::{Context, Result, bail};
use pm_edit::{PROCESS_VERSION, Settings, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::ids::fingerprint;

/// A photo's settings and snapshots, apart from its history.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edit {
    pub settings: Settings,
    pub snapshots: Vec<Snapshot>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SnapshotRecord {
    pub name: String,
    pub settings: Map<String, Value>,
}

/// Only what differs from the starting point of a version of the engine.
#[derive(Serialize, Deserialize)]
pub(crate) struct EditRecord {
    /// Decides what settings that are not listed stand for.
    pub process: u32,
    pub settings: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshots: Vec<SnapshotRecord>,
}

impl EditRecord {
    pub fn new(edit: &Edit) -> Self {
        let start = Settings::starting_point(PROCESS_VERSION);
        let snapshot = |s: &Snapshot| SnapshotRecord {
            name: s.name.clone(),
            settings: s.settings.changes_from(&start),
        };
        Self {
            process: PROCESS_VERSION,
            settings: edit.settings.changes_from(&start),
            snapshots: edit.snapshots.iter().map(snapshot).collect(),
        }
    }

    pub fn edit(&self) -> Result<Edit> {
        if self.process > PROCESS_VERSION {
            bail!("this photo was edited in a newer version of PhotoMagic");
        }
        let start = Settings::starting_point(self.process);
        let snapshot = |s: &SnapshotRecord| Snapshot {
            name: s.name.clone(),
            settings: start.with(&s.settings),
        };
        Ok(Edit {
            settings: start.with(&self.settings),
            snapshots: self.snapshots.iter().map(snapshot).collect(),
        })
    }

    pub fn from_text(process: u32, settings: &str, snapshots: &str) -> Result<Self> {
        let damaged = "this photo's saved edit is damaged";
        Ok(Self {
            process,
            settings: serde_json::from_str(settings).context(damaged)?,
            snapshots: serde_json::from_str(snapshots).context(damaged)?,
        })
    }
}

/// The usual settings. A finished picture has been sharpened and corrected by
/// whoever made it, so it starts out as it is.
pub fn start_of(finished: bool) -> Settings {
    if finished { Settings::untouched() } else { Settings::default() }
}

/// Tells one look from another, for knowing when a thumbnail is out of date. 0
/// stands for the usual settings, which look like the camera's own picture, or
/// just like a picture that was finished already.
pub fn look_of(settings: &Settings, finished: bool) -> u64 {
    let changes = settings.changes_from(&start_of(finished));
    if changes.is_empty() {
        return 0;
    }
    let text = serde_json::to_vec(&(PROCESS_VERSION, changes)).unwrap_or_default();
    fingerprint(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_different_look_has_a_different_fingerprint() {
        let raw = |settings: &Settings| look_of(settings, false);
        assert_eq!(raw(&Settings::default()), 0);
        assert_eq!(look_of(&Settings::untouched(), true), 0);
        assert_ne!(look_of(&Settings::default(), true), 0);
        let bright = Settings { exposure: 1.0, ..Default::default() };
        let dark = Settings { exposure: -1.0, ..Default::default() };
        assert_ne!(raw(&bright), 0);
        assert_ne!(raw(&bright), raw(&dark));
        assert_eq!(raw(&bright), raw(&bright.clone()));
    }

    #[test]
    fn an_edit_from_a_newer_version_is_refused() {
        let record = EditRecord::from_text(PROCESS_VERSION + 1, "{}", "[]").unwrap();
        assert!(record.edit().unwrap_err().to_string().contains("newer"));
        assert!(EditRecord::from_text(1, "{", "[]").is_err());
    }
}
