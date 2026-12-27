//! The export dialog: what is in the form, and what that means.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use pm_export::{
    Afterwards, ColourSpace, Existing, ExportOptions, Format, MarkKind, Medium, Metadata, Sharpen,
    Size, Strength, Watermark,
};
use slint::{ComponentHandle, SharedString};

use crate::model::{Action, ExportFile, ExportScope, Model};
use crate::panels::{names, set_list};
use crate::{folders, ui};

const EXISTING: [Existing; 4] =
    [Existing::Ask, Existing::Rename, Existing::Overwrite, Existing::Skip];
const MEDIA: [Medium; 3] = [Medium::Screen, Medium::Matte, Medium::Glossy];
const STRENGTHS: [Strength; 3] = [Strength::Low, Strength::Standard, Strength::High];
const DETAILS: [Metadata; 3] = [Metadata::All, Metadata::CopyrightOnly, Metadata::Nothing];
/// The usual ways to name files, with an example.
const NAMINGS: [(&str, &str); 5] = [
    ("{name}", "As the photo"),
    ("{date} {name}", "2026-12-24 IMG_0001"),
    ("{date}-{number}", "2026-12-24-0001"),
    ("{date} {time}", "2026-12-24 10.25.00"),
    ("{number}", "0001"),
];
const PARTS: [&str; 5] = ["{name}", "{date}", "{time}", "{number}", "{camera}"];

fn place<T: PartialEq>(list: &[T], value: &T) -> i32 {
    list.iter().position(|v| v == value).unwrap_or(0) as i32
}

fn at<T: Copy>(list: &[T], index: i32) -> T {
    list[(index.max(0) as usize).min(list.len() - 1)]
}

fn formats() -> Vec<Format> {
    Format::available().collect()
}

/// A typed number, or what it was before if that is not one.
fn number<T: std::str::FromStr>(text: &str, before: T) -> T {
    text.trim().replace(',', ".").parse().unwrap_or(before)
}

fn form_of(options: &ExportOptions) -> ui::ExportForm {
    let text = |v: f32| SharedString::from(format!("{v}"));
    let (size, wide, high) = match options.size {
        Size::Full => (0, "2048".into(), "1365".into()),
        Size::LongEdge(v) => (1, text(v as f32), "1365".into()),
        Size::ShortEdge(v) => (2, text(v as f32), "1365".into()),
        Size::Within(a, b) => (3, text(a as f32), text(b as f32)),
        Size::Megapixels(v) => (4, text(v), "1365".into()),
        Size::Percent(v) => (5, text(v), "1365".into()),
    };
    let mark = options.watermark.clone().unwrap_or_default();
    let (mark_kind, mark_text) = match (&options.watermark, &mark.kind) {
        (None, _) => (0, String::new()),
        (Some(_), MarkKind::Text(text)) => (1, text.clone()),
        (Some(_), MarkKind::Image(_)) => (2, String::new()),
    };
    let sharpen = options.sharpen.unwrap_or_default();
    ui::ExportForm {
        subfolder: options.subfolder.as_str().into(),
        naming: options.naming.as_str().into(),
        first: options.first.to_string().into(),
        existing: place(&EXISTING, &options.existing),
        afterwards: match options.afterwards {
            Afterwards::Nothing => 0,
            Afterwards::Show => 1,
            Afterwards::OpenIn(_) => 2,
        },
        format: place(&formats(), &options.format),
        quality: options.quality.into(),
        limited: options.most_kilobytes.is_some(),
        kilobytes: options.most_kilobytes.unwrap_or(2000).to_string().into(),
        depth: options.deep.into(),
        space: space_index(&options.space),
        intent: options.perceptual.into(),
        hdr: options.hdr,
        size,
        wide,
        high,
        enlarge: options.enlarge,
        resolution: options.resolution.to_string().into(),
        sharpen: options.sharpen.map_or(0, |s| place(&MEDIA, &s.medium) + 1),
        strength: place(&STRENGTHS, &sharpen.strength),
        details: place(&DETAILS, &options.details),
        with_place: !options.without_place,
        with_people: !options.without_people,
        mark: mark_kind,
        mark_text: mark_text.into(),
        mark_position: mark.position.into(),
        mark_size: mark.size,
        mark_opacity: mark.opacity,
        mark_dark: mark.dark,
    }
}

/// Everything in the form. What was chosen in a window of the system, such as the
/// folder, stays as it is.
fn read(form: &ui::ExportForm, options: &mut ExportOptions) {
    options.subfolder = form.subfolder.to_string();
    options.naming = form.naming.to_string();
    options.first = number(&form.first, options.first);
    options.existing = at(&EXISTING, form.existing);
    options.afterwards = match (form.afterwards, &options.afterwards) {
        (0, _) => Afterwards::Nothing,
        (2, Afterwards::OpenIn(app)) => Afterwards::OpenIn(app.clone()),
        // Until an app has been chosen.
        (2, _) => Afterwards::Nothing,
        _ => Afterwards::Show,
    };
    options.format = at(&formats(), form.format);
    options.quality = form.quality.round().clamp(1.0, 100.0) as u8;
    let limit = number(&form.kilobytes, options.most_kilobytes.unwrap_or(2000));
    options.most_kilobytes = form.limited.then_some(limit.max(1));
    options.deep = form.depth == 1;
    if let Some((space, _)) = ColourSpace::NAMED.get(form.space as usize) {
        options.space = space.clone();
    }
    options.perceptual = form.intent == 1;
    options.hdr = form.hdr;
    let (wide, high) = (number(&form.wide, 0.0f32).max(0.0), number(&form.high, 0.0f32).max(0.0));
    options.size = match form.size {
        1 => Size::LongEdge(wide as u32),
        2 => Size::ShortEdge(wide as u32),
        3 => Size::Within(wide as u32, high as u32),
        4 => Size::Megapixels(wide),
        5 => Size::Percent(wide),
        _ => Size::Full,
    };
    options.enlarge = form.enlarge;
    options.resolution = number(&form.resolution, options.resolution).clamp(1, 9999);
    options.sharpen = (form.sharpen > 0).then(|| Sharpen {
        medium: at(&MEDIA, form.sharpen - 1),
        strength: at(&STRENGTHS, form.strength),
    });
    options.details = at(&DETAILS, form.details);
    options.without_place = !form.with_place;
    options.without_people = !form.with_people;
    let before = options.watermark.take().unwrap_or_default();
    let kind = match (form.mark, before.kind) {
        (0, _) => None,
        (1, _) => Some(MarkKind::Text(form.mark_text.to_string())),
        (_, image @ MarkKind::Image(_)) => Some(image),
        _ => Some(MarkKind::Image(PathBuf::new())),
    };
    options.watermark = kind.map(|kind| Watermark {
        kind,
        position: form.mark_position.clamp(0, 8) as u8,
        size: form.mark_size,
        opacity: form.mark_opacity,
        inset: before.inset,
        dark: form.mark_dark,
    });
}

/// The names of all colour spaces, then the profile in use, then a way to others.
fn spaces(current: &ColourSpace) -> Vec<SharedString> {
    let mut spaces: Vec<String> = ColourSpace::NAMED.iter().map(|s| s.1.into()).collect();
    if let ColourSpace::Profile(path) = current {
        spaces.push(folders::name(path));
    }
    spaces.push("Another profile…".into());
    spaces.into_iter().map(SharedString::from).collect()
}

fn space_index(space: &ColourSpace) -> i32 {
    let named = ColourSpace::NAMED.iter().position(|(s, _)| s == space);
    named.unwrap_or(ColourSpace::NAMED.len()) as i32
}

/// What was picked from the list above. `None` asks for another profile.
fn space_at(index: i32, current: &ColourSpace) -> Option<ColourSpace> {
    match ColourSpace::NAMED.get(index.max(0) as usize) {
        Some((space, _)) => Some(space.clone()),
        None if index as usize == ColourSpace::NAMED.len()
            && matches!(current, ColourSpace::Profile(_)) =>
        {
            Some(current.clone())
        }
        None => None,
    }
}

/// The bar for soft proofing.
pub fn show_proof(ui: &ui::App, model: &Model) {
    let is_on = model.is_proofing();
    ui.set_proofing(is_on);
    if !is_on {
        return;
    }
    let (proofing, proof) = (ui.global::<ui::Proofing>(), &model.proof);
    set_list(proofing.get_spaces(), spaces(&proof.space), |l| proofing.set_spaces(l));
    proofing.set_space(space_index(&proof.space));
    proofing.set_perceptual(proof.perceptual);
    proofing.set_has_intent(matches!(proof.space, ColourSpace::Profile(_)));
    proofing.set_paper(proof.paper);
    proofing.set_marks(proof.marks);
    let export = &model.export;
    proofing.set_for_export((&export.space, export.perceptual) == (&proof.space, proof.perceptual));
}

/// Shows the dialog as it should be now. `shown` is the state of the form when it
/// was last filled in from the model.
pub fn show(ui: &ui::App, model: &Model, shown: &mut Option<u64>) {
    let exporting = ui.global::<ui::Exporting>();
    let options = &model.export;
    if *shown != Some(model.export_form) {
        *shown = Some(model.export_form);
        exporting.set_formats(names(formats().into_iter().map(Format::label)));
        exporting.set_namings(names(NAMINGS.iter().map(|n| n.1).chain(["In your own way"])));
        exporting.set_form(form_of(options));
    }
    let list = &model.exports;
    let presets = list.presets.iter().map(|p| ui::ExportPresetRow {
        name: p.name.as_str().into(),
        ticked: list.ticked.contains(&p.name),
        chosen: list.ticked.is_empty() && list.chosen.as_ref() == Some(&p.name),
    });
    set_list(exporting.get_presets(), presets.collect(), |l| exporting.set_presets(l));
    exporting.set_has_chosen(list.ticked.is_empty() && list.chosen.is_some());
    exporting.set_can_put_back(list.before.is_some());
    let kinds = model.export_kinds().into_iter().map(|(name, about, folder)| ui::ExportKind {
        name: name.into(),
        about: about.into(),
        folder: folder.into(),
    });
    set_list(exporting.get_kinds(), kinds.collect(), |l| exporting.set_kinds(l));
    exporting.set_ticked(list.ticked.len() as i32);
    let folder = options.folder.as_deref().map(folders::name);
    exporting.set_folder(folder.unwrap_or_else(|| "You choose it next".into()).into());

    set_list(exporting.get_spaces(), spaces(&options.space), |l| exporting.set_spaces(l));
    let app = match &options.afterwards {
        Afterwards::OpenIn(app) => {
            app.file_stem().unwrap_or_default().to_string_lossy().into_owned()
        }
        _ => String::new(),
    };
    exporting.set_app(app.into());
    let logo = match options.watermark.as_ref().map(|m| &m.kind) {
        Some(MarkKind::Image(path)) if path != &PathBuf::new() => folders::name(path),
        _ => String::new(),
    };
    exporting.set_logo(logo.into());
    exporting.set_has_quality(options.format.has_quality());
    exporting.set_has_depth(options.format.has_depth());
    exporting.set_has_hdr(options.format.has_hdr());
    exporting.set_is_drawn(options.format.is_drawn());
    let naming = NAMINGS.iter().position(|n| n.0 == options.naming);
    exporting.set_naming_at(naming.unwrap_or(NAMINGS.len()) as i32);
    exporting.set_has_number(options.naming.contains("{number}"));
    exporting.set_unit(
        match options.size {
            Size::Megapixels(_) => "megapixels",
            Size::Percent(_) => "percent",
            _ => "pixels",
        }
        .into(),
    );
    let (example, has_problem) = match model.export_example() {
        Ok(text) => (text, false),
        Err(text) => (text, true),
    };
    exporting.set_example(example.into());
    exporting.set_has_problem(has_problem);
    let scopes = model.export_scopes();
    let at = scopes.iter().position(|(scope, _)| *scope == model.export_scope);
    exporting.set_scope(at.unwrap_or(0) as i32);
    let scopes = scopes.into_iter().map(|(_, name)| name.into()).collect();
    set_list(exporting.get_scopes(), scopes, |l| exporting.set_scopes(l));
    let rejected = model.rejected_among(&model.photos_of(model.export_scope));
    exporting.set_skips(model.skip_rejected);
    exporting.set_rejected(crate::flow::rejected_text(rejected).into());
    let updates = model.export_scope == ExportScope::ChangedSince;
    exporting.set_updates(updates);
    let rows = if updates { model.old_files_rows() } else { Vec::new() };
    let rows = rows.into_iter().map(|row| ui::OldFilesRow {
        at: row.at as i32,
        name: row.name.into(),
        about: row.about.into(),
        folder: row.folder.into(),
        on: row.on,
        kept: row.kept,
        can: row.can,
    });
    let rows = rows.collect();
    set_list(exporting.get_old_files(), rows, |l| exporting.set_old_files(l));
    exporting.set_button(model.export_button().into());
}

pub fn connect(ui: &ui::App, model: &Rc<RefCell<Model>>) {
    macro_rules! on {
        ($global:ident . $name:ident, |$m:ident $(, $arg:ident)*| $body:expr) => {{
            let model = model.clone();
            ui.global::<ui::$global>().$name(move |$($arg),*| {
                #[allow(unused_mut)]
                let mut $m = model.borrow_mut();
                $body;
                $m.dirty = true;
            });
        }};
    }
    {
        let (model, weak) = (model.clone(), ui.as_weak());
        ui.global::<ui::Exporting>().on_changed(move || {
            // Filling the form in from the model needs no answer.
            let (Some(ui), Ok(mut model)) = (weak.upgrade(), model.try_borrow_mut()) else {
                return;
            };
            let mut options = model.export.clone();
            read(&ui.global::<ui::Exporting>().get_form(), &mut options);
            if options != model.export {
                model.export = options;
                model.dirty = true;
            }
        });
    }
    on!(Exporting.on_choose_preset, |m, i| {
        m.choose_export_preset(i.max(0) as usize);
        m.actions.push(Action::ExportPresetsChanged);
    });
    on!(Exporting.on_tick_preset, |m, i| {
        m.exports.tick(i.max(0) as usize);
        m.actions.push(Action::ExportPresetsChanged);
    });
    on!(Exporting.on_untick_all, |m| {
        m.exports.ticked.clear();
        m.actions.push(Action::ExportPresetsChanged);
    });
    on!(Exporting.on_toggle_skips, |m| m.skip_rejected = !m.skip_rejected);
    on!(Exporting.on_set_scope, |m, i| {
        if let Some((scope, _)) = m.export_scopes().get(i.max(0) as usize) {
            m.export_scope = *scope;
        }
    });
    on!(Exporting.on_toggle_old_files, |m, i| {
        if let Some(files) = m.old_files.get_mut(i.max(0) as usize) {
            files.on = !files.on;
        }
    });
    on!(Exporting.on_keep_old_files, |m, i| m.keep_old_files(i.max(0) as usize));
    on!(Exporting.on_save_preset, |m, name| {
        let options = m.export.clone();
        m.exports.keep(&name, &options);
        m.actions.push(Action::ExportPresetsChanged);
    });
    on!(Exporting.on_remove_preset, |m| {
        m.exports.remove_chosen();
        m.actions.push(Action::ExportPresetsChanged);
    });
    on!(Exporting.on_put_back, |m| {
        m.exports.put_back();
        m.actions.push(Action::ExportPresetsChanged);
    });
    on!(Exporting.on_choose_folder, |m| m.actions.push(Action::ChooseExportFolder));
    on!(Exporting.on_choose_app, |m| m.actions.push(Action::ChooseExportFile(ExportFile::App)));
    on!(Exporting.on_choose_logo, |m| m.actions.push(Action::ChooseExportFile(ExportFile::Logo)));
    on!(Exporting.on_choose_space, |m, i| match space_at(i, &m.export.space) {
        Some(space) => {
            m.export.space = space;
            m.export_form += 1;
        }
        None => m.actions.push(Action::ChooseExportFile(ExportFile::Profile)),
    });
    on!(Exporting.on_choose_naming, |m, i| {
        if let Some((pattern, _)) = NAMINGS.get(i.max(0) as usize) {
            m.export.naming = (*pattern).into();
            m.export_form += 1;
        }
    });
    on!(Exporting.on_insert_name, |m, i| {
        m.export.naming += at(&PARTS, i);
        m.export_form += 1;
    });
    on!(Proofing.on_choose_space, |m, i| match space_at(i, &m.proof.space) {
        Some(space) => m.proof.space = space,
        None => m.actions.push(Action::ChooseExportFile(ExportFile::ProofProfile)),
    });
    on!(Proofing.on_choose_intent, |m, i| m.proof.perceptual = i == 1);
    on!(Proofing.on_toggle_paper, |m| m.proof.paper = !m.proof.paper);
    on!(Proofing.on_toggle_marks, |m| m.proof.marks = !m.proof.marks);
    on!(Proofing.on_use_for_export, |m| {
        m.export.space = m.proof.space.clone();
        m.export.perceptual = m.proof.perceptual;
        m.export_form += 1;
    });
    on!(Proofing.on_close, |m| m.proofing = false);
    on!(Exporting.on_close, |m| m.close_dialog());
    on!(Exporting.on_export, |m| {
        let scope = m.export_scope;
        m.actions.push(Action::Export(scope));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_holds_every_choice() {
        let mut different = ExportOptions {
            subfolder: "web".into(),
            format: Format::Avif,
            deep: false,
            quality: 71,
            most_kilobytes: Some(800),
            size: Size::Within(1920, 1080),
            enlarge: true,
            resolution: 240,
            space: ColourSpace::Rec2020,
            perceptual: true,
            hdr: true,
            sharpen: Some(Sharpen { medium: Medium::Glossy, strength: Strength::High }),
            details: Metadata::CopyrightOnly,
            without_place: false,
            without_people: true,
            naming: "{date}-{number}".into(),
            first: 12,
            existing: Existing::Ask,
            afterwards: Afterwards::Show,
            watermark: Some(Watermark {
                kind: MarkKind::Text("Me".into()),
                position: 2,
                size: 12.0,
                dark: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        for size in [Size::Within(1920, 1080), Size::Megapixels(2.5), Size::Percent(50.0)] {
            different.size = size;
            let mut read_back = ExportOptions::default();
            read(&form_of(&different), &mut read_back);
            assert_eq!(read_back, different);
        }
        let mut read_back = different.clone();
        read(&form_of(&ExportOptions::default()), &mut read_back);
        assert_eq!(read_back, ExportOptions::default());
        // Nonsense leaves things as they were.
        let form = ui::ExportForm { resolution: "abc".into(), ..form_of(&different) };
        read(&form, &mut read_back);
        assert_eq!(read_back.resolution, 300);
    }
}
