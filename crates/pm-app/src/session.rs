//! What to come back to the next time the app starts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Result;
use pm_catalog::{CollectionId, ImportPlan, Sort, Source};
use pm_engine::Overlay;
use pm_export::ExportOptions;
use serde::{Deserialize, Serialize};

use crate::model::{
    Brush, CullOptions, Healing, LeftTab, MergeOptions, Model, Noise, ProofView, Screen, Section,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    /// The folder that was open before there was a catalog. Only read.
    #[serde(skip_serializing)]
    pub folder: Option<PathBuf>,
    pub source: Option<Source>,
    pub photo: Option<PathBuf>,
    pub export: ExportOptions,
    pub proof: ProofView,
    pub editor: Option<PathBuf>,
    pub merge: MergeOptions,
    pub cull: CullOptions,
    pub noise: Noise,
    pub noise_later: bool,
    /// How the panels are arranged. `None` uses whatever is usual.
    pub panels: Option<Panels>,
    pub view: Option<LibraryView>,
    pub second_window: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Panels {
    pub left: LeftTab,
    pub open: BTreeSet<Section>,
    pub tabs: BTreeMap<Section, usize>,
    pub closed_groups: BTreeSet<String>,
    pub light_theme: bool,
    #[serde(default)]
    pub follows_system: bool,
    #[serde(default)]
    pub brush: Brush,
    #[serde(default)]
    pub healing: Healing,
    /// How masks are shown on the photo, as a place in `Overlay::ALL`.
    #[serde(default)]
    pub overlay: usize,
}

/// How the library is shown.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryView {
    pub screen: Screen,
    pub sort: Sort,
    pub this_folder_only: bool,
    pub thumb_size: f32,
    pub plain_thumbs: bool,
    pub no_filter_bar: bool,
    pub no_filmstrip: bool,
    pub show_info: bool,
    pub show_timings: bool,
    pub auto_advance: bool,
    pub no_speed_edit: bool,
    pub open_folders: BTreeSet<PathBuf>,
    pub closed_sets: BTreeSet<CollectionId>,
    pub closed_details: BTreeSet<usize>,
    pub import: ImportPlan,
}

impl Session {
    fn path(data: &Path) -> PathBuf {
        data.join("session.json")
    }

    pub fn of(model: &Model) -> Self {
        // Imports and comparisons are over once the app is closed.
        let screen = match model.screen {
            Screen::Import | Screen::Compare | Screen::Survey => Screen::Grid,
            other => other,
        };
        Self {
            folder: None,
            source: Some(model.query.source.clone()),
            photo: model.current().and_then(|id| model.library.path(id)),
            export: model.export.clone(),
            proof: model.proof.clone(),
            editor: model.editor.clone(),
            merge: model.merge,
            cull: model.cull,
            noise: model.usual_noise(),
            noise_later: !model.noise_now,
            second_window: model.second_window,
            panels: Some(Panels {
                left: model.left_tab,
                open: model.open_sections.clone(),
                tabs: model.tabs.clone(),
                closed_groups: model.closed_groups.clone(),
                light_theme: model.light_theme,
                follows_system: model.follows_system,
                brush: model.brush,
                healing: model.healing,
                overlay: Overlay::ALL.iter().position(|o| *o == model.overlay).unwrap_or(0),
            }),
            view: Some(LibraryView {
                screen,
                sort: model.query.sort,
                this_folder_only: !model.query.subfolders,
                thumb_size: model.thumb_size,
                plain_thumbs: !model.thumb_marks,
                no_filter_bar: !model.filter_bar,
                no_filmstrip: !model.filmstrip,
                show_info: model.show_info,
                show_timings: model.show_timings,
                auto_advance: model.auto_advance,
                no_speed_edit: !model.speed_edit,
                open_folders: model.open_folders.clone(),
                closed_sets: model.closed_sets.clone(),
                closed_details: model.closed_details.clone(),
                import: model.import.plan.clone(),
            }),
        }
    }

    /// Arranges everything as it was, apart from which photos are shown.
    pub fn restore(&self, model: &mut Model) {
        model.export = self.export.clone();
        model.proof = self.proof.clone();
        model.editor = self.editor.clone();
        model.merge = self.merge;
        model.second_window = self.second_window;
        model.change_culling(|c| *c = self.cull);
        (model.noise, model.noise_now) = (self.noise, !self.noise_later);
        if let Some(panels) = self.panels.clone() {
            (model.left_tab, model.open_sections) = (panels.left, panels.open);
            (model.tabs, model.closed_groups) = (panels.tabs, panels.closed_groups);
            (model.light_theme, model.follows_system) = (panels.light_theme, panels.follows_system);
            (model.brush, model.healing) = (panels.brush, panels.healing);
            model.overlay = Overlay::ALL.get(panels.overlay).copied().unwrap_or_default();
        }
        if let Some(view) = self.view.clone() {
            (model.screen, model.query.sort) = (view.screen, view.sort);
            model.query.subfolders = !view.this_folder_only;
            if view.thumb_size >= 90.0 {
                model.thumb_size = view.thumb_size.min(420.0);
            }
            (model.thumb_marks, model.filter_bar) = (!view.plain_thumbs, !view.no_filter_bar);
            (model.filmstrip, model.show_info) = (!view.no_filmstrip, view.show_info);
            model.auto_advance = view.auto_advance;
            model.speed_edit = !view.no_speed_edit;
            model.show_timings = view.show_timings;
            (model.open_folders, model.closed_sets) = (view.open_folders, view.closed_sets);
            model.closed_details = view.closed_details;
            model.import.plan = view.import;
        }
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
    use pm_export::Size;

    use super::*;

    #[test]
    fn a_session_survives_a_restart_and_damage_is_harmless() {
        let data = std::env::temp_dir().join(format!("pm-session-{}", std::process::id()));
        std::fs::create_dir_all(&data).unwrap();
        assert_eq!(Session::load(&data), Session::default());
        let session = Session {
            source: Some(Source::Folder("/photos".into())),
            photo: Some("/photos/a.cr3".into()),
            export: ExportOptions { quality: 80, size: Size::LongEdge(2048), ..Default::default() },
            panels: Some(Panels {
                left: LeftTab::Presets,
                open: Section::usual(),
                tabs: [(Section::Detail, 1)].into(),
                closed_groups: ["Film".to_owned()].into(),
                light_theme: true,
                follows_system: true,
                brush: Brush { size: 30.0, ..Default::default() },
                healing: Healing { opacity: 80.0, ..Default::default() },
                overlay: 2,
            }),
            view: Some(LibraryView { thumb_size: 200.0, ..Default::default() }),
            ..Default::default()
        };
        session.save(&data).unwrap();
        assert_eq!(Session::load(&data), session);
        // From before there was a catalog.
        let old = r#"{"folder": "/photos", "photo": "/photos/b.cr3", "panels": {"left": "Folders",
            "open": [], "tabs": {}, "closed_groups": [], "light_theme": false}}"#;
        std::fs::write(data.join("session.json"), old).unwrap();
        let session = Session::load(&data);
        assert_eq!(session.folder, Some("/photos".into()));
        assert_eq!(session.panels.unwrap().left, LeftTab::Library);
        std::fs::write(data.join("session.json"), "{ half a file").unwrap();
        assert_eq!(Session::load(&data), Session::default());
        std::fs::remove_dir_all(data).unwrap();
    }
}
