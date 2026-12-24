//! The dialog for merging photos.

use std::cell::RefCell;
use std::rc::Rc;

use pm_merge::Kind;
use slint::ComponentHandle;

use crate::model::{Action, GHOSTS, Model, PROJECTIONS};
use crate::ui;

pub fn show(ui: &ui::App, model: &Model, kind: Kind) {
    let merging = ui.global::<ui::Merging>();
    let (form, options) = (&model.merge_form, &model.merge);
    merging.set_is_panorama(kind == Kind::Panorama);
    merging.set_count(form.photos.len() as i32);
    merging.set_progress(form.progress);
    merging.set_note(form.note.as_str().into());
    merging.set_has_problem(form.is_problem);
    merging.set_can_merge(!form.is_problem);
    let place = PROJECTIONS.iter().position(|p| *p == options.panorama.projection);
    merging.set_projection(place.unwrap_or(0) as i32);
    merging.set_crop(options.panorama.crop);
    merging.set_align(options.hdr.align);
    let place = GHOSTS.iter().position(|g| *g == options.hdr.ghosts);
    merging.set_ghosts(place.unwrap_or(0) as i32);
    merging.set_auto(options.auto);
}

pub fn connect(ui: &ui::App, model: &Rc<RefCell<Model>>) {
    macro_rules! on {
        ($name:ident, |$m:ident $(, $arg:ident)*| $body:expr) => {{
            let model = model.clone();
            ui.global::<ui::Merging>().$name(move |$($arg),*| {
                let mut $m = model.borrow_mut();
                $body;
                $m.dirty = true;
            });
        }};
    }
    on!(on_choose_projection, |m, i| {
        m.change_merge(|o| o.panorama.projection = PROJECTIONS[i.clamp(0, 3) as usize]);
    });
    on!(on_choose_ghosts, |m, i| {
        m.change_merge(|o| o.hdr.ghosts = GHOSTS[i.clamp(0, 3) as usize]);
    });
    on!(on_toggle_crop, |m| m.change_merge(|o| o.panorama.crop = !o.panorama.crop));
    on!(on_toggle_align, |m| m.change_merge(|o| o.hdr.align = !o.hdr.align));
    on!(on_toggle_auto, |m| m.change_merge(|o| o.auto = !o.auto));
    on!(on_merge, |m| m.actions.push(Action::Merge));
    on!(on_close, |m| m.close_dialog());
}
