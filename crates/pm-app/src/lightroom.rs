//! The dialog for taking over a catalog of Lightroom's.

use std::cell::RefCell;
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::model::{Action, Model};
use crate::ui;

/// "1 photo" or "12 photos".
fn count(number: usize, one: &str) -> String {
    format!("{number} {one}{}", if number == 1 { "" } else { "s" })
}

pub fn show(ui: &ui::App, model: &Model) {
    let shown = ui.global::<ui::TakingOver>();
    let (from, all) = (&model.take_over, &model.take_over.overview);
    let name = from.catalog.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    shown.set_name(name.into());
    let mut summary = vec![count(all.photos, "photo")];
    for (number, one) in
        [(all.copies, "virtual cop"), (all.collections, "collection"), (all.keywords, "keyword")]
    {
        match (number, one) {
            (0, _) => {}
            (1, "virtual cop") => summary.push("1 virtual copy".into()),
            (n, "virtual cop") => summary.push(format!("{n} virtual copies")),
            (n, one) => summary.push(count(n, one)),
        }
    }
    let version = all.version.map_or(String::new(), |v| format!(" (Lightroom {v})"));
    shown.set_summary(format!("{}{version}", summary.join(", ")).into());
    let row = |root: &pm_catalog::Root| ui::RootRow {
        path: root.path.to_string_lossy().into_owned().into(),
        count: count(root.photos, "photo").into(),
        is_there: root.is_there,
    };
    let rows: Vec<_> = from.roots.iter().map(row).collect();
    shown.set_roots(ModelRc::new(VecModel::from(rows)));
    shown.set_edits(!from.without_edits);
    shown.set_can_start(from.can_start());
}

pub fn connect(ui: &ui::App, model: &Rc<RefCell<Model>>) {
    let global = ui.global::<ui::TakingOver>();
    let m = model.clone();
    global.on_find(move |at| {
        m.borrow_mut().actions.push(Action::FindRoot(at.max(0) as usize));
    });
    let m = model.clone();
    global.on_toggle_edits(move || {
        let mut model = m.borrow_mut();
        model.take_over.without_edits = !model.take_over.without_edits;
        model.dirty = true;
    });
    let m = model.clone();
    global.on_start(move || m.borrow_mut().start_take_over());
    let m = model.clone();
    global.on_close(move || {
        let mut model = m.borrow_mut();
        model.close_dialog();
        model.dirty = true;
    });
}
