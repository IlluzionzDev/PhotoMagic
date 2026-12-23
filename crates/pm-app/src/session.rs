//! What to come back to the next time the app starts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Result;
use pm_export::ExportOptions;
use serde::{Deserialize, Serialize};

use crate::model::{LeftTab, Section};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub folder: Option<PathBuf>,
    pub photo: Option<PathBuf>,
    pub export: ExportOptions,
    /// How the panels are arranged. `None` uses whatever is usual.
    pub panels: Option<Panels>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Panels {
    pub left: LeftTab,
    pub open: BTreeSet<Section>,
    pub tabs: BTreeMap<Section, usize>,
    pub closed_groups: BTreeSet<String>,
    pub light_theme: bool,
}

impl Session {
    fn path(data: &Path) -> PathBuf {
        data.join("session.json")
    }

    /// Nothing here is precious, so a missing or damaged file starts afresh.
    pub fn load(data: &Path) -> Self {
        let text = std::fs::read(Self::path(data)).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    }

    pub fn save(&self, data: &Path) -> Result<()> {
        pm_catalog::write_whole(&Self::path(data), &serde_json::to_vec_pretty(self)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_survives_a_restart_and_damage_is_harmless() {
        let data = std::env::temp_dir().join(format!("pm-session-{}", std::process::id()));
        std::fs::create_dir_all(&data).unwrap();
        assert_eq!(Session::load(&data), Session::default());
        let session = Session {
            folder: Some("/photos".into()),
            photo: Some("/photos/a.cr3".into()),
            export: ExportOptions { quality: 80, long_edge: Some(2048), ..Default::default() },
            panels: Some(Panels {
                left: LeftTab::Presets,
                open: Section::usual(),
                tabs: [(Section::Detail, 1)].into(),
                closed_groups: ["Film".to_owned()].into(),
                light_theme: true,
            }),
        };
        session.save(&data).unwrap();
        assert_eq!(Session::load(&data), session);
        std::fs::write(data.join("session.json"), "{ half a file").unwrap();
        assert_eq!(Session::load(&data), Session::default());
        std::fs::remove_dir_all(data).unwrap();
    }
}
