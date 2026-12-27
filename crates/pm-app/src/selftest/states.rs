//! What the tour in `looks.rs` leaves out: menus that are open, hints, filters, lists
//! with nothing in them, and windows of other sizes.

use pm_catalog::Label;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;

use super::looks::{both, choose, dialog, look, survey};
use super::*;
use crate::model::{ExportScope, Held, Model, Offer, Report};

/// Gives the window another size, as if somebody had dragged its corner.
pub fn resize(app: &mut App, width: f32, height: f32) -> Result<()> {
    resize_only(app, width, height)?;
    settle(app)
}

pub fn resize_only(app: &mut App, width: f32, height: f32) -> Result<()> {
    let wanted = LogicalSize::new(width, height).to_physical::<u32>(app.window.scale_factor());
    _ = app.window.request_inner_size(wanted);
    app.window_event(WindowEvent::Resized(wanted))
}

fn point_at(app: &mut App, x: f32, y: f32) {
    app.ui.global::<ui::Tip>().set_held(false);
    app.ui_window.send(UiEvent::PointerMoved { position: at(x, y) });
}

/// The export form when files in several folders are out of date.
fn old_files(app: &mut App, folder: &Path) -> Result<()> {
    let all: Vec<_> = app.model.borrow().photos[..12].to_vec();
    let logo = pm_export::MarkKind::Image(folder.join("no such logo.png"));
    let logo = pm_export::Watermark { kind: logo, ..Default::default() };
    for (name, count) in [("Finals", 5), ("Web", 8), ("Proofs", 12), ("Print", 4)] {
        let to = folder.join("Smith wedding").join(name);
        std::fs::create_dir_all(&to)?;
        let options = pm_export::ExportOptions {
            folder: Some(to.clone()),
            watermark: (name == "Print").then(|| logo.clone()),
            ..Default::default()
        };
        let (naming, kind, how) = crate::model::made_with(&options);
        let mut model = app.model.borrow_mut();
        for id in &all[..count] {
            let file = to.join(format!("{}.jpg", id.0));
            std::fs::write(&file, "")?;
            // As if each had looked different then.
            let look = model.look(*id) ^ 1;
            model.library.note_made(&file, *id, look, (&naming, &kind, &how));
        }
    }
    // One was retouched since, and the original of another is on a drive that is away.
    let wanted: Vec<_> = {
        let model = app.model.borrow();
        all.iter().copied().filter(|id| !model.is_rejected(*id)).take(2).collect()
    };
    let retouched = folder.join("Smith wedding/Finals").join(format!("{}.jpg", wanted[0].0));
    std::fs::write(retouched, "retouched")?;
    let away = app.model.borrow().library.photo(wanted[1]).map(|p| p.file);
    app.model.borrow_mut().library.set_missing(away, true);
    settle(app)?;
    command(app, Command::Export)?;
    {
        let mut model = app.model.borrow_mut();
        model.library.set_missing(away, false);
        model.export_scope = ExportScope::ChangedSince;
        let place = |model: &Model, name: &str| {
            let at = model.old_files.iter().position(|old| old.folder.ends_with(name));
            at.with_context(|| format!("nothing is known of “{name}”"))
        };
        let (web, proofs) = (place(&model, "Web")?, place(&model, "Proofs")?);
        model.old_files[web].on = false;
        model.keep_old_files(proofs);
        model.dirty = true;
    }
    let button = app.model.borrow().export_button();
    ensure!(button.starts_with("Update "), "the button is “{button}”");
    look(app, folder, "s18-export-changed")?;
    key(app, Key::Escape);
    settle(app)
}

/// Rests on something until it explains itself.
fn rest_on(app: &mut App, x: f32, y: f32) -> Result<()> {
    point_at(app, x, y);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(700) {
        settle(app)?;
    }
    Ok(())
}

/// What tells people what is about to happen, what has, and how to go back.
fn trust(app: &mut App, folder: &Path) -> Result<()> {
    // The keyboard goes away from the photo that others are matched to.
    choose(app, 2..3)?;
    let current = app.model.borrow().index;
    app.model.borrow_mut().hold(Held { shift: true, ..Held::default() });
    command(app, Command::NextPhoto)?;
    command(app, Command::NextPhoto)?;
    app.model.borrow_mut().hold(Held::default());
    ensure!(app.model.borrow().index == current, "the photo to copy from has changed");
    ensure!(app.model.borrow().selection.len() == 3, "Shift did not select on the way");
    dialog(app, folder, Command::Sync, "v01-sync")?;
    command(app, Command::BlackAndWhite)?;
    settle(app)?;
    app.model.borrow_mut().actions.clear();
    let batch = match app.offered() {
        Some(Offer::UndoBatch(batch)) => batch,
        other => anyhow::bail!("this is offered: {other:?}"),
    };
    let lines = vec!["IMG_0001.CR3: the file is damaged".to_owned()];
    let title = "Black and white: 1 photo went wrong".to_owned();
    let photos = vec![app.model.borrow().photos[2]];
    let report = Report { undo: Some(batch), photos, ..Report::new(title, lines) };
    app.model.borrow_mut().report(report);
    look(app, folder, "v02-report")?;
    app.ui.global::<ui::Dialogs>().invoke_undo_report();
    settle(app)?;
    // With its message, for once.
    screenshot(app, folder, "v03-undone")?;
    ensure!(app.offered().is_none(), "what was undone is offered again");

    // What was typed is only found elsewhere.
    let (inside, outside) = {
        let mut model = app.model.borrow_mut();
        let inside = model.photos[0];
        let name = model.name_of(model.photos[5]);
        model.selection = [0].into();
        model.save_collection(None, "One", Kind::Manual(Default::default()));
        (inside, name)
    };
    settle(app)?;
    {
        let mut model = app.model.borrow_mut();
        let Source::Collection(one) = model.query.source else { anyhow::bail!("no collection") };
        model.library.collect(one, &[inside], true);
        model.filter_bar = true;
        model.change_filter(|f| f.text = outside.trim_end_matches(".CR3").into());
    }
    look(app, folder, "v04-found-elsewhere")?;
    app.model.borrow_mut().change_filter(|f| f.text = "cr3".into());
    look(app, folder, "v07-more-elsewhere")?;
    app.model.borrow_mut().change_filter(|f| {
        f.text = outside.trim_end_matches(".CR3").into();
    });
    app.ui.global::<ui::Filters>().invoke_look_everywhere();
    settle(app)?;
    ensure!(app.model.borrow().photos.len() == 1, "it was not found in all photos");
    app.ui.global::<ui::Filters>().invoke_clear();
    app.model.borrow_mut().filter_bar = false;
    settle(app)?;

    app.model.borrow_mut().exports.ticked.clear();
    app.model.borrow_mut().exports.tick(1);
    app.model.borrow_mut().exports.tick(3);
    choose(app, 0..4)?;
    dialog(app, folder, Command::Export, "v05-export-kinds")?;
    app.model.borrow_mut().exports.ticked.clear();
    command(app, Command::Export)?;
    settle(app)?;
    let size = app.ui.window().size().to_logical(app.ui.window().scale_factor());
    let position = at(size.width / 2.0 + 100.0, size.height / 2.0);
    app.ui_window.send(UiEvent::PointerMoved { position });
    app.ui_window.send(UiEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -2000.0 });
    look(app, folder, "v08-export-end")?;
    let scrolled = app.ui.global::<ui::Exporting>().get_scrolled();
    ensure!(scrolled < -100.0, "the export form only scrolled to {scrolled}");
    key(app, Key::Escape);
    settle(app)?;
    dialog(app, folder, Command::NewCollection, "v06-new-collection")?;
    lists(app, folder)
}

/// Choosing from a list with nothing but the keyboard, in a form with more rules than
/// there is room for.
pub fn lists(app: &mut App, folder: &Path) -> Result<()> {
    command(app, Command::NewSmartCollection)?;
    app.model.borrow_mut().rules.rules.extend((0..11).map(|_| pm_catalog::Field::Iso.rule()));
    settle(app)?;
    for text in [Key::Tab, Key::Space, Key::DownArrow, Key::Return] {
        key(app, text);
        settle(app)?;
    }
    ensure!(app.model.borrow().rules.any, "“any of these” was not chosen with the keyboard");
    // The list opens where the button is right then, and the form may still scroll.
    key(app, Key::Tab);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(400) {
        settle(app)?;
    }
    for text in [Key::Space, Key::DownArrow, Key::DownArrow] {
        key(app, text);
        settle(app)?;
    }
    look(app, folder, "v09-rules")?;
    key(app, Key::Escape);
    settle(app)?;
    let dialog = app.model.borrow().dialog.clone();
    ensure!(dialog.is_some(), "Escape closed the form instead of the list");
    key(app, Key::Escape);
    app.act()?;
    settle(app)?;
    screenshot(app, folder, "v10-not-saved")?;
    ensure!(app.ui.get_status_button() == "Go on with it…", "no way back to the form");
    app.model.borrow_mut().actions.push(crate::model::Action::DropMessage);
    app.act()?;
    settle(app)
}

/// Everything that opens at the pointer, and photos on their way to a collection.
fn menus(app: &mut App, folder: &Path) -> Result<()> {
    let (left, top) = (app.ui.get_photo_x(), app.ui.get_photo_y());
    app.model.borrow_mut().right_clicked(200.0, 90.0, [left + 200.0, top + 90.0]);
    app.model.borrow_mut().menu_point(4, true);
    look(app, folder, "m01-photo-menu")?;
    key(app, Key::Escape);
    command(app, Command::FolderPanel)?;
    let row = app
        .model
        .borrow()
        .source_rows()
        .into_iter()
        .find(|r| r.source.as_ref().is_some_and(|s| app.model.borrow().takes_photos(s)));
    let row = row.context("no collection")?;
    app.model.borrow_mut().open_source_menu(&row, [150.0, 300.0]);
    look(app, folder, "m02-collection-menu")?;
    key(app, Key::Escape);
    app.model.borrow_mut().open_add_menu([200.0, 260.0]);
    look(app, folder, "m09-add-menu")?;
    key(app, Key::Escape);
    let width = app.ui.window().size().to_logical(app.ui.window().scale_factor()).width;
    app.model.borrow_mut().open_app_menu([width - 10.0, 46.0]);
    look(app, folder, "m10-app-menu")?;
    key(app, Key::Escape);
    {
        let mut model = app.model.borrow_mut();
        model.pressed(200.0, 90.0);
        model.dragged(60.0, 120.0);
        model.dirty = true;
    }
    look(app, folder, "m03-dragging")?;
    app.model.borrow_mut().let_go();
    let was = std::mem::replace(&mut app.model.borrow_mut().filter_columns, true);
    look(app, folder, "m04-filter-columns")?;
    app.model.borrow_mut().filter_columns = was;
    // Whichever button is there, a menu has to open below it.
    click(app, left + 620.0, top - 20.0)?;
    ensure!(app.model.borrow().menu.is_some(), "the state menu is somewhere else");
    look(app, folder, "m07-state-menu")?;
    key(app, Key::Escape);
    settle(app)?;
    let hint = |app: &App| app.ui.global::<ui::Tip>().get_text();
    rest_on(app, left + 621.0, top - 20.0)?;
    ensure!(hint(app).starts_with("Edited"), "the state button has no hint");
    command(app, Command::CompareTwo)?;
    settle(app)?;
    ensure!(hint(app).is_empty(), "a hint stays although its button is gone");
    both(app)?;
    look(app, folder, "m05-compare")?;
    survey(app)?;
    look(app, folder, "m06-survey")?;
    command(app, Command::Library)?;
    choose(app, 1..3)?;
    survey(app)?;
    look(app, folder, "m08-survey-of-two")?;
    command(app, Command::Library)?;
    choose(app, 0..8)?;
    command(app, Command::ActionPanel)
}

/// What floats, in the light colours.
fn in_the_light(app: &mut App, folder: &Path) -> Result<()> {
    command(app, Command::Theme)?;
    choose(app, 0..8)?;
    command(app, Command::ActionPanel)?;
    rest_on(app, 170.0, app.ui.get_list_y() + 84.0)?;
    look(app, folder, "x01-light-hint")?;
    point_at(app, 600.0, 400.0);
    let (left, top) = (app.ui.get_photo_x(), app.ui.get_photo_y());
    app.model.borrow_mut().right_clicked(200.0, 90.0, [left + 200.0, top + 90.0]);
    look(app, folder, "x02-light-menu")?;
    key(app, Key::Escape);
    dialog(app, folder, Command::Export, "x03-light-export")?;
    dialog(app, folder, Command::RemoveNoise, "x04-light-noise")?;
    dialog(app, folder, Command::NewWorkflow, "x05-light-workflow")?;
    dialog(app, folder, Command::Palette, "x06-light-palette")?;
    dialog(app, folder, Command::Settings, "x07-light-settings")?;
    command(app, Command::Develop)?;
    wait_until(app, "the photo", |app| app.photo_ready())?;
    app.model.borrow_mut().open_sections = [Section::Curve, Section::Mixer].into();
    look(app, folder, "x08-light-curve")?;
    command(app, Command::Crop)?;
    look(app, folder, "x09-light-crop")?;
    key(app, Key::Escape);
    command(app, Command::Library)?;
    command(app, Command::Theme)
}

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    let window = app.window.inner_size().to_logical::<f32>(app.ui_window.scale().into());
    command(app, Command::Library)?;
    {
        // As it looks after a first round of choosing.
        let mut model = app.model.borrow_mut();
        let photos = model.photos.clone();
        model.library.step("marks", |library| {
            for (at, id) in photos.iter().take(40).enumerate() {
                library.change_all(&[*id], |photo| {
                    photo.rating = [0, 3, 5, 0, 2, 4, 1][at % 7];
                    photo.flag = [Flag::None, Flag::Picked, Flag::None, Flag::Rejected][at % 4];
                    photo.label =
                        [Label::None, Label::None, Label::Green, Label::Red, Label::Blue][at % 5];
                });
            }
        });
    }
    look(app, folder, "s01-marked")?;
    app.model.borrow_mut().change_filter(|f| f.stars = 3);
    look(app, folder, "s02-filtered")?;
    app.model.borrow_mut().change_filter(|f| f.text = "nothing at all".into());
    look(app, folder, "s03-nothing-found")?;
    app.model.borrow_mut().change_filter(|f| *f = Default::default());
    command(app, Command::ActionPanel)?;
    rest_on(app, 170.0, app.ui.get_list_y() + 84.0)?;
    look(app, folder, "s04-hint")?;
    point_at(app, 600.0, 400.0);
    choose(app, 0..8)?;
    menus(app, folder)?;
    let bar = app.ui.get_photo_y() + app.ui.get_photo_height() - 62.0;
    let middle = app.ui.get_photo_x() + app.ui.get_photo_width() / 2.0;
    app.ui.global::<ui::Flow>().invoke_run_menu(middle + 160.0, bar);
    look(app, folder, "s05-workflow-menu")?;
    key(app, Key::Escape);
    settle(app)?;
    app.ui.global::<ui::Flow>().invoke_preset_menu(middle + 90.0, bar);
    look(app, folder, "s06-preset-menu")?;
    key(app, Key::Escape);
    settle(app)?;
    // Two of the eight are rejected.
    dialog(app, folder, Command::RemoveNoise, "s16-noise-rejected")?;
    dialog(app, folder, Command::Export, "s17-export-rejected")?;
    old_files(app, folder)?;
    command(app, Command::Palette)?;
    type_text(app, "zzzz")?;
    look(app, folder, "s07-palette-nothing")?;
    key(app, Key::Escape);
    settle(app)?;
    dialog(app, folder, Command::Welcome, "s08-welcome")?;
    dialog(app, folder, Command::About, "s09-about")?;
    dialog(app, folder, Command::NewCollection, "s10-name")?;
    dialog(app, folder, Command::RemoveRejected, "s11-remove")?;
    let quick = app.model.borrow().target_collection();
    app.model.borrow_mut().browse_source(Source::Collection(quick), None);
    look(app, folder, "s12-empty-collection")?;
    command(app, Command::Develop)?;
    look(app, folder, "s13-develop-nothing")?;
    command(app, Command::Library)?;
    app.model.borrow_mut().browse_source(Source::All, None);
    let from = app.model.borrow().folder().context("no folder")?;
    command(app, Command::Import)?;
    app.model.borrow_mut().look_in(from);
    wait_until(app, "looking for photos", |app| !app.model.borrow().import.looking)?;
    app.model.borrow_mut().import.ticked = (0..9).collect();
    settle(app)?;
    wait_until(app, "loading what could be imported", |app| app.blank_cells == 0)?;
    look(app, folder, "s14-import")?;
    app.model.borrow_mut().import.at = Some(6);
    key(app, Key::Space);
    look(app, folder, "s15-import-one")?;
    key(app, Key::Escape);
    command(app, Command::Library)?;

    trust(app, folder)?;

    // Several in Develop, and what the first tour did not open.
    choose(app, 5..9)?;
    command(app, Command::Develop)?;
    wait_until(app, "the photo", |app| app.photo_ready())?;
    command(app, Command::PresetPanel)?;
    rest_on(app, 100.0, app.ui.get_list_y() + 24.0 * 5.0 + 12.0)?;
    look(app, folder, "t01-preset-shown")?;
    point_at(app, 600.0, 400.0);
    let pairs: [&[Section]; 5] = [
        &[Section::PointColour, Section::Detail],
        &[Section::Lens, Section::Transform],
        &[Section::Blur, Section::Effects],
        &[Section::Calibration, Section::Presence],
        &[],
    ];
    for (at, open) in pairs.into_iter().enumerate() {
        app.model.borrow_mut().open_sections = open.iter().copied().collect();
        look(app, folder, &format!("t0{}-sections", at + 2))?;
    }
    // One near the bottom comes into view when it is opened.
    let (x, top) =
        (app.ui.get_photo_x() + app.ui.get_photo_width() + 100.0, app.ui.get_sections_y());
    click(app, x, top + 11.5 * 34.0)?;
    look(app, folder, "t11-section-opened")?;
    ensure!(app.ui.get_sections_y() < top - 60.0, "the section stayed out of sight");
    app.model.borrow_mut().open_sections = [Section::Light, Section::Presence].into();
    command(app, Command::Crop)?;
    look(app, folder, "t09-crop")?;
    command(app, Command::Crop)?;
    command(app, Command::LinearMask)?;
    let (x, y) = (app.ui.get_photo_x() + 200.0, app.ui.get_photo_y() + 150.0);
    drag(app, (x, y), (x + 60.0, y + 200.0))?;
    let button = app.ui.get_photo_x() + app.ui.get_photo_width() + 230.0;
    app.model.borrow_mut().open_mask_menu([button, 260.0]);
    look(app, folder, "t10-mask-menu")?;
    key(app, Key::Escape);
    command(app, Command::Masks)?;
    command(app, Command::Zoom)?;
    look(app, folder, "t07-zoomed")?;
    command(app, Command::Zoom)?;
    command(app, Command::SidePanels)?;
    look(app, folder, "t08-no-panels")?;
    command(app, Command::SidePanels)?;

    for (at, (width, height)) in
        [(960.0, 600.0), (1100.0, 700.0), (1680.0, 980.0)].iter().enumerate()
    {
        resize(app, *width, *height)?;
        command(app, Command::Develop)?;
        wait_until(app, "the photo", |app| app.photo_ready())?;
        look(app, folder, &format!("w{at}-develop"))?;
        command(app, Command::Library)?;
        choose(app, 0..5)?;
        look(app, folder, &format!("w{at}-grid"))?;
        if at == 0 {
            let bar = app.ui.get_photo_y() + app.ui.get_photo_height() - 62.0;
            let left = app.ui.get_photo_x() + app.ui.get_photo_width() / 2.0;
            app.ui.global::<ui::Flow>().invoke_more_menu(left, bar, false);
            look(app, folder, "w0-more-menu")?;
            key(app, Key::Escape);
            settle(app)?;
            dialog(app, folder, Command::Export, "w0-export")?;
            dialog(app, folder, Command::NewWorkflow, "w0-workflow")?;
            dialog(app, folder, Command::Settings, "w0-settings")?;
            dialog(app, folder, Command::Models, "w0-models")?;
        }
    }
    resize(app, window.width, window.height)?;
    in_the_light(app, folder)?;
    println!("states done");
    Ok(())
}
