//! What is chosen for merging photos, and how far that is.

use pm_catalog::PhotoId;
use pm_merge::{Ghosts, HdrOptions, Kind, PanoramaOptions, Projection};
use serde::{Deserialize, Serialize};

use super::{Action, Dialog, ExportScope, Model};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeOptions {
    pub hdr: HdrOptions,
    pub panorama: PanoramaOptions,
    /// Begins with automatic light instead of no edits.
    pub auto: bool,
}

impl Default for MergeOptions {
    fn default() -> Self {
        Self { hdr: HdrOptions::default(), panorama: PanoramaOptions::default(), auto: true }
    }
}

/// What the dialog for merging shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MergeForm {
    pub photos: Vec<PhotoId>,
    /// How far the photos are looked at, from 0 to 1.
    pub progress: f32,
    pub note: String,
    pub is_problem: bool,
}

impl Model {
    /// Opens the dialog, if there is something to merge.
    pub(super) fn open_merge(&mut self, kind: Kind) {
        // A virtual copy is the same photo again.
        let mut files = Vec::new();
        let mut photos = self.photos_of(ExportScope::Targets);
        photos.retain(|id| {
            let file = self.library.file_of(*id).map(|f| f.id);
            let is_new = file.is_some() && !files.contains(&file);
            files.push(file);
            is_new
        });
        if photos.len() < 2 {
            let text = "Select at least two photos to merge".to_owned();
            return self.actions.push(Action::Say { text, offer: None });
        }
        self.merge_form = MergeForm { photos, ..MergeForm::default() };
        self.dialog = Some(Dialog::Merge(kind));
        self.actions.push(Action::PrepareMerge(kind));
    }

    pub fn change_merge(&mut self, change: impl FnOnce(&mut MergeOptions)) {
        let before = self.merge;
        change(&mut self.merge);
        if self.merge != before {
            self.actions.push(Action::ChangeMerge);
            self.dirty = true;
        }
    }
}

pub const GHOSTS: [Ghosts; 4] = [Ghosts::Off, Ghosts::Low, Ghosts::Medium, Ghosts::High];
pub const PROJECTIONS: [Projection; 4] =
    [Projection::Auto, Projection::Perspective, Projection::Cylindrical, Projection::Spherical];
