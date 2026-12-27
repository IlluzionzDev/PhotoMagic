//! The dialogs about trained models.

use std::cell::RefCell;
use std::rc::Rc;

use pm_ai::{Models, Skill};
use slint::{ComponentHandle, Model as _};

use crate::model::{Action, Dialog, Model};
use crate::panels::model_of;
use crate::ui;

fn size(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    if mb < 10.0 { format!("{mb:.1} MB") } else { format!("{mb:.0} MB") }
}

/// With a capital, for the start of a line.
fn upper(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    first + letters.as_str()
}

fn row(model: &Model, known: &pm_ai::Model) -> ui::AiRow {
    let coming = model.ai.coming(known.skill);
    ui::AiRow {
        title: known.title.into(),
        about: known.about.into(),
        does: upper(known.about).into(),
        size: size(known.bytes()).into(),
        by: known.by.into(),
        licence: known.licence.into(),
        is_ready: model.ai.has(known.skill),
        is_coming: coming.share.is_some(),
        share: coming.share.unwrap_or(0.0),
        problem: coming.problem.into(),
    }
}

/// Asks for one model.
pub fn show_wanted(ui: &ui::App, model: &Model, skill: Skill) {
    let models = ui.global::<ui::AiModels>();
    models.set_wanted(row(model, skill.model()));
    let also = model.needed_with(skill).into_iter().map(|s| {
        let known = row(model, s.model());
        format!("“{}” ({})", known.title, known.size)
    });
    models.set_also(also.collect::<Vec<_>>().join(" and ").into());
}

/// Lists all of them.
pub fn show(ui: &ui::App, model: &Model) {
    let models = ui.global::<ui::AiModels>();
    let rows: Vec<_> = Models::all().iter().map(|known| row(model, known)).collect();
    let old = models.get_rows();
    if old.row_count() == rows.len() {
        // A button that is being pressed must stay.
        for (i, row) in rows.into_iter().enumerate() {
            if old.row_data(i).as_ref() != Some(&row) {
                old.set_row_data(i, row);
            }
        }
    } else {
        models.set_rows(model_of(rows));
    }
    let saved = model.ai.saved;
    let room = format!("There is room for about {:.0}\u{a0}GB", saved.limit as f64 / 1e9);
    models.set_saved(match saved.used {
        0 => format!("{room}.").into(),
        bytes if bytes < 1_000_000_000 => format!("{room}, {} are in use.", size(bytes)).into(),
        bytes => format!("{room}, {:.1}\u{a0}GB are in use.", bytes as f64 / 1e9).into(),
    });
    models.set_has_saved(saved.used > 0);
    models.set_holds_import(model.holds_import());
}

pub fn connect(ui: &ui::App, model: &Rc<RefCell<Model>>) {
    macro_rules! on {
        ($name:ident, |$m:ident $(, $arg:ident)*| $body:expr) => {{
            let model = model.clone();
            ui.global::<ui::AiModels>().$name(move |$($arg),*| {
                let mut $m = model.borrow_mut();
                $body;
                $m.dirty = true;
            });
        }};
    }
    let at = |i: i32| Models::all()[(i.max(0) as usize).min(Models::all().len() - 1)].skill;
    let wanted = |m: &Model| match m.dialog {
        Some(Dialog::GetModel(skill)) => Some(skill),
        _ => None,
    };
    on!(on_get, |m, i| m.get_model(at(i)));
    on!(on_stop, |m, i| m.actions.push(Action::StopModel(at(i))));
    on!(on_delete, |m, i| m.actions.push(Action::DeleteModel(at(i))));
    on!(on_get_wanted, |m| {
        if let Some(skill) = wanted(&m) {
            m.get_model(skill);
        }
    });
    on!(on_stop_wanted, |m| {
        if let Some(skill) = wanted(&m) {
            m.actions.push(Action::StopModel(skill));
        }
    });
    on!(on_clear, |m| m.actions.push(Action::ClearResults));
    on!(on_close, |m| match wanted(&m) {
        Some(skill) if m.holds_import() && m.ai.is_coming(skill) => m.import_meanwhile(),
        _ => m.close_dialog(),
    });
    on!(on_import_anyway, |m| m.import_meanwhile());
}
