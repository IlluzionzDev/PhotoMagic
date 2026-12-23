//! What to come back to the next time the app starts.

use std::path::{Path, PathBuf};

use anyhow::Result;
use pm_export::ExportOptions;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub folder: Option<PathBuf>,
    pub photo: Option<PathBuf>,
    pub export: ExportOptions,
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
        };
        session.save(&data).unwrap();
        assert_eq!(Session::load(&data), session);
        std::fs::write(data.join("session.json"), "{ half a file").unwrap();
        assert_eq!(Session::load(&data), Session::default());
        std::fs::remove_dir_all(data).unwrap();
    }
}
