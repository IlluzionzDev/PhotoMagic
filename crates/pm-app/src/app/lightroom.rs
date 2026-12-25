//! Takes over the catalogs of Lightroom Classic.

use std::path::{Path, PathBuf};

use anyhow::Result;
use pm_catalog::Lightroom;

use super::{App, Message};
use crate::crash::guard;
use crate::folders;
use crate::model::{Dialog, TakeOver};

impl App {
    pub(super) fn choose_lightroom(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .set_title("Choose a Lightroom Classic catalog")
            .add_filter("Lightroom catalogs", &["lrcat"]);
        // Where Lightroom puts them by itself.
        if let Some(usual) =
            std::env::home_dir().map(|p| p.join("Pictures/Lightroom")).filter(|p| p.is_dir())
        {
            dialog = dialog.set_directory(usual);
        }
        if let Some(path) = dialog.pick_file() {
            self.look_at_lightroom(path);
        }
    }

    /// Reads what is in a catalog, which can take a moment.
    pub fn look_at_lightroom(&mut self, catalog: PathBuf) {
        self.say(format!("Reading {}…", folders::name(&catalog)), false);
        let send = self.send.clone();
        std::thread::spawn(move || {
            let found = guard(|| {
                let all = Lightroom::open(&catalog)?;
                let roots = all.roots.iter().filter(|r| r.photos > 0).cloned().collect();
                Ok(TakeOver { overview: all.overview(), roots, catalog, without_edits: false })
            });
            send(Message::Lightroom(Box::new(found)));
        });
    }

    pub(super) fn lightroom_opened(&mut self, found: Result<TakeOver>) {
        match found {
            Ok(found) => {
                self.status = None;
                let mut model = self.model.borrow_mut();
                (model.take_over, model.dialog) = (found, Some(Dialog::Lightroom));
                model.dirty = true;
            }
            Err(e) => self.say(format!("{e:#}"), true),
        }
    }

    pub(super) fn find_root(&mut self, at: usize) {
        let Some(root) = self.model.borrow().take_over.roots.get(at).cloned() else { return };
        let title = format!("Where is “{}” now?", folders::name(&root.was));
        let start = Some(root.path.as_path()).filter(|p| p.is_dir());
        if let Some(folder) = super::actions::choose_folder(&title, start) {
            self.set_root(at, &folder);
        }
    }

    pub fn set_root(&mut self, at: usize, folder: &Path) {
        let mut model = self.model.borrow_mut();
        if let Some(root) = model.take_over.roots.get_mut(at) {
            (root.path, root.is_there) = (folder.to_owned(), folder.is_dir());
        }
        model.dirty = true;
    }
}
