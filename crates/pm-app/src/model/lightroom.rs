//! What is to be taken over from a catalog of Lightroom's.

use std::path::PathBuf;

use pm_catalog::{FromLightroom, ImportPlan, Overview, Root};

use super::{Action, Model};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TakeOver {
    pub catalog: PathBuf,
    pub overview: Overview,
    pub roots: Vec<Root>,
    pub without_edits: bool,
}

impl TakeOver {
    /// Whether any photo would come along.
    pub fn can_start(&self) -> bool {
        self.roots.iter().any(|r| r.is_there && r.photos > 0)
    }

    pub fn plan(&self) -> ImportPlan {
        let moved = self.roots.iter().filter(|r| r.is_there && r.path != r.was);
        let from = FromLightroom {
            catalog: self.catalog.clone(),
            moved: moved.map(|r| (r.was.clone(), r.path.clone())).collect(),
            without_edits: self.without_edits,
        };
        ImportPlan { lightroom: Some(from), ..Default::default() }
    }
}

impl Model {
    pub fn start_take_over(&mut self) {
        if self.take_over.can_start() {
            let plan = self.take_over.plan();
            self.close_dialog();
            self.actions.push(Action::StartImport(Box::new(plan)));
        }
    }
}
