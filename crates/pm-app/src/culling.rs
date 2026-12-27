//! The dialog for assisted culling.

use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle;

use crate::model::{Action, Model};
use crate::ui;

fn photos(count: usize) -> String {
    if count == 1 { "1 photo".into() } else { format!("{count} photos") }
}

pub fn show(ui: &ui::App, model: &Model) {
    let culling = ui.global::<ui::Culling>();
    let (form, options, found) = (&model.cull_form, &model.cull, &model.cull_form.found);
    let all = photos(form.photos.len());
    let scope = match form.are_unseen {
        true => "that had not been analysed",
        false if form.is_selection => "selected",
        false => "on show",
    };
    let hidden = match form.hidden {
        0 => String::new(),
        n => format!(" {n} more are left out, as the filter or a closed stack hides them."),
    };
    let unseen = found.unseen.len();
    let about = format!("Suggestions for the {all} {scope}.{hidden}");
    culling.set_scope(match (unseen, form.photos.len()) {
        _ if form.going.is_some() => about.into(),
        (0, _) => about.into(),
        (n, all) if n == all && form.are_unseen => {
            let have = if n == 1 { "has" } else { "have" };
            format!("{} here {have} not been analysed yet.{hidden}", photos(n)).into()
        }
        (n, all) if n == all => format!("{about} None of them has been analysed yet.").into(),
        (1, _) => format!("{about} 1 of them has not been analysed yet.").into(),
        (n, _) => format!("{about} {n} of them have not been analysed yet.").into(),
    });
    culling.set_unseen(unseen as i32);
    let (done, total) = form.going.unwrap_or_default();
    culling.set_is_going(form.going.is_some());
    culling.set_progress(done as f32 / total.max(1) as f32);
    culling.set_progress_text(format!("{done} of {total}").into());
    culling.set_soft(options.soft);
    culling.set_soft_below(options.soft_below.into());
    culling.set_soft_count(found.soft.len() as i32);
    culling.set_closed(options.closed);
    culling.set_closed_count(found.closed.len() as i32);
    culling.set_repeats(options.repeats);
    culling.set_alike(options.alike as i32);
    culling.set_repeat_count(found.repeats() as i32);
    culling.set_group_count(found.groups.len() as i32);
    culling.set_chosen_count(found.chosen.len() as i32);
    let is = |n: usize| if n == 1 { "is" } else { "are" };
    let mut note = "Photos that you have picked, rated or edited are left alone".to_owned();
    if found.spared > 0 {
        note += &format!(", which {} {} of these", is(found.spared), found.spared);
    }
    if found.rejected > 0 {
        note += &format!(". {} {} rejected already", found.rejected, is(found.rejected));
    }
    culling.set_note(format!("{note}.").into());
}

pub fn connect(ui: &ui::App, model: &Rc<RefCell<Model>>) {
    macro_rules! on {
        ($name:ident, |$m:ident $(, $arg:ident)*| $body:expr) => {{
            let model = model.clone();
            ui.global::<ui::Culling>().$name(move |$($arg),*| {
                let mut $m = model.borrow_mut();
                $body;
                $m.dirty = true;
            });
        }};
    }
    on!(on_toggle_soft, |m| m.change_culling(|o| o.soft = !o.soft));
    on!(on_set_soft_below, |m, v| m.change_culling(|o| o.soft_below = v.clamp(0.0, 100.0) as u8));
    on!(on_toggle_closed, |m| m.change_culling(|o| o.closed = !o.closed));
    on!(on_toggle_repeats, |m| m.change_culling(|o| o.repeats = !o.repeats));
    on!(on_choose_alike, |m, i| m.change_culling(|o| o.alike = i.max(0) as usize));
    on!(on_look, |m| m.look_at_photos());
    on!(on_stop, |m| m.actions.push(Action::StopLooking));
    on!(on_select, |m| m.select_found());
    on!(on_stack, |m| m.stack_found());
    on!(on_reject, |m| m.reject_found());
    on!(on_close, |m| m.close_dialog());
}
