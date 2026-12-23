//! Edits from before the catalog, when each photo had a small file of its own.
//! They are carried over when a photo is added, and the files are left alone.

use std::collections::HashSet;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use pm_edit::HistoryRecord;
use serde::Deserialize;

use crate::Edit;
use crate::edit::EditRecord;
use crate::ids::ContentId;

/// The newest layout there was. Format 1, from Phase 1, wrote out every setting.
const FORMAT: u32 = 2;

#[derive(Deserialize)]
struct Record {
    format: u32,
    #[serde(flatten)]
    edit: EditRecord,
}

/// A folder of edit files.
#[derive(Clone, Debug, Default)]
pub struct OldEdits {
    folder: PathBuf,
    known: HashSet<ContentId>,
}

impl OldEdits {
    pub fn open(folder: impl Into<PathBuf>) -> Self {
        let folder = folder.into();
        let entries = std::fs::read_dir(&folder).into_iter().flatten().flatten();
        let id = |name: &str| ContentId::from_text(name.strip_suffix(".json")?);
        let known = entries.filter_map(|e| id(e.file_name().to_str()?)).collect();
        Self { folder, known }
    }

    pub fn load(&self, id: ContentId) -> Result<Option<(Edit, HistoryRecord)>> {
        if !self.known.contains(&id) {
            return Ok(None);
        }
        let text = std::fs::read(self.folder.join(format!("{id}.json")))
            .context("cannot read this photo's earlier edit")?;
        let record: Record =
            serde_json::from_slice(&text).context("this photo's earlier edit is damaged")?;
        if record.format > FORMAT {
            bail!("this photo was edited in a newer version of PhotoMagic");
        }
        let edit = record.edit.edit()?;
        // Losing the steps does not lose any work.
        let history = std::fs::read(self.folder.join("history").join(format!("{id}.json")));
        let history = history.ok().and_then(|text| serde_json::from_slice(&text).ok());
        Ok(Some((edit, history.unwrap_or_default())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    const ID: &str = "bf10ae061e58be1722f6a99efb6dcb7a";

    #[test]
    fn edits_from_phase_1_look_the_same_as_they_did() {
        let scratch = Scratch::new("phase-1");
        let text = r#"{"format": 1, "process": 1, "photo": "a.cr3", "settings": {
            "white_balance": null, "exposure": 0.5, "contrast": 0, "highlights": -20,
            "shadows": 0, "whites": 0, "blacks": 0, "clarity": 0, "vibrance": 0,
            "saturation": 0, "curve": [[0, 0], [0.5, 0.6], [1, 1]], "turns": 1,
            "crop": {"x": 0.5, "y": 0.5, "width": 0.5, "height": 0.5, "angle": 0}}}"#;
        scratch.file(&format!("{ID}.json"), text.as_bytes());
        let old = OldEdits::open(&scratch.0);
        let (edit, _) = old.load(ContentId::from_text(ID).unwrap()).unwrap().unwrap();
        // None of what is on by default now was there then.
        let settings = &edit.settings;
        assert_eq!((settings.sharpen_amount, settings.noise_colour), (0.0, 0.0));
        assert!(!settings.lens_corrections && !settings.remove_fringes);
        assert_eq!((settings.exposure, settings.highlights, settings.turns), (0.5, -20.0, 1));
        assert_eq!((settings.curve.len(), settings.crop.is_some()), (3, true));
        assert_eq!(EditRecord::new(&edit).edit().unwrap(), edit);
    }

    #[test]
    fn edits_from_phase_2_bring_their_history() {
        let scratch = Scratch::new("phase-2");
        let text = r#"{"format": 2, "process": 2, "photo": "a.cr3",
            "settings": {"exposure": 1.0},
            "snapshots": [{"name": "Dark", "settings": {"exposure": -1.0}}]}"#;
        scratch.file(&format!("{ID}.json"), text.as_bytes());
        let mut history = pm_edit::History::default();
        history.now.exposure = 1.0;
        history.commit("Exposure", "+1.00", false);
        let record = serde_json::to_vec(&history.to_record()).unwrap();
        scratch.file(&format!("history/{ID}.json"), &record);
        scratch.file("0123.damaged.json", b"{");
        let old = OldEdits::open(&scratch.0);
        assert_eq!(old.known.len(), 1);
        let (edit, steps) = old.load(ContentId::from_text(ID).unwrap()).unwrap().unwrap();
        assert_eq!((edit.settings.exposure, edit.snapshots.len()), (1.0, 1));
        assert_eq!(pm_edit::History::from_record(&steps, &edit.settings), Some(history));
    }

    #[test]
    fn damaged_and_newer_files_are_reported_and_left_alone() {
        let scratch = Scratch::new("old-damaged");
        let id = ContentId::from_text(ID).unwrap();
        let file = scratch.file(&format!("{ID}.json"), b"{\"format\": 1, \"settings\"");
        let old = OldEdits::open(&scratch.0);
        assert!(old.load(id).unwrap_err().to_string().contains("damaged"));
        let newer = br#"{"format": 99, "process": 1, "settings": {}}"#;
        std::fs::write(&file, newer).unwrap();
        assert!(old.load(id).unwrap_err().to_string().contains("newer"));
        assert_eq!(std::fs::read(&file).unwrap(), newer);
        assert!(OldEdits::open("/no/such/folder").load(id).unwrap().is_none());
    }
}
