//! Every screen and dialog one after the other, to look at them and compare.

use super::*;

pub fn look(app: &mut App, folder: &Path, name: &str) -> Result<()> {
    settle(app)?;
    let start = Instant::now();
    while app.blank_cells > 0 && start.elapsed() < Duration::from_secs(5) {
        settle(app)?;
    }
    if app.blank_cells > 0 {
        println!("{name}: {} pictures are still blank", app.blank_cells);
    }
    // Nothing hides what is below, unless it is what this is about.
    app.model.borrow_mut().actions.push(crate::model::Action::DropMessage);
    screenshot(app, folder, name)
}

/// Selects these photos and goes to the first of them, as clicking on them does.
pub fn choose(app: &mut App, photos: impl IntoIterator<Item = usize>) -> Result<()> {
    let photos: std::collections::BTreeSet<usize> = photos.into_iter().collect();
    let first = photos.first().copied().context("nothing to select")?;
    app.model.borrow_mut().actions.push(crate::model::Action::Show(first));
    app.act()?;
    app.model.borrow_mut().selection = photos;
    app.model.borrow_mut().dirty = true;
    settle(app)
}

/// Waits until both photos that are being compared can be seen.
pub fn both(app: &mut App) -> Result<()> {
    wait_until(app, "both photos", |app| app.photo_ready() && app.neighbours_ready())?;
    Ok(())
}

/// Shows the selected photos next to each other, all of them drawn.
pub fn survey(app: &mut App) -> Result<()> {
    command(app, Command::Survey)?;
    wait_until(app, "drawing the photos", App::survey_is_drawn)?;
    Ok(())
}

pub fn dialog(app: &mut App, folder: &Path, which: Command, name: &str) -> Result<()> {
    command(app, which)?;
    look(app, folder, name)?;
    key(app, Key::Escape);
    settle(app)
}

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    command(app, Command::Library)?;
    wait_until(app, "loading thumbnails", |app| app.blank_cells == 0)?;
    look(app, folder, "a1-grid")?;
    app.model.borrow_mut().filter_columns = true;
    look(app, folder, "a2-grid-columns")?;
    app.model.borrow_mut().filter_columns = false;
    choose(app, [1, 2, 3, 6, 7])?;
    command(app, Command::ActionPanel)?;
    look(app, folder, "a3-grid-selected")?;
    dialog(app, folder, Command::RemoveNoise, "a4-noise")?;
    command(app, Command::NewWorkflow)?;
    {
        let mut model = app.model.borrow_mut();
        (0..7).step_by(2).for_each(|kind| model.add_step(kind));
        [8, 11].into_iter().for_each(|kind| model.add_step(kind));
    }
    settle(app)?;
    // The last one has to come into view.
    app.model.borrow_mut().add_step(15);
    look(app, folder, "a5-workflow")?;
    key(app, Key::Escape);
    dialog(app, folder, Command::Palette, "a6-palette")?;
    command(app, Command::Palette)?;
    type_text(app, "noise")?;
    look(app, folder, "a7-palette-typed")?;
    key(app, Key::Escape);
    settle(app)?;
    command(app, Command::AutoTone)?;
    command(app, Command::Activity)?;
    screenshot(app, folder, "a8-activity-going")?;
    wait_until(app, "a change to a few photos", |app| !app.is_working())?;
    screenshot(app, folder, "a9-activity-done")?;
    command(app, Command::Activity)?;
    dialog(app, folder, Command::AssistCulling, "b1-culling")?;
    dialog(app, folder, Command::Export, "b2-export")?;
    dialog(app, folder, Command::Settings, "b3-settings")?;
    dialog(app, folder, Command::Shortcuts, "b4-shortcuts")?;
    dialog(app, folder, Command::Models, "b5-models")?;
    dialog(app, folder, Command::Help, "b6-help")?;
    dialog(app, folder, Command::MergeHdr, "b7-merge")?;
    dialog(app, folder, Command::Keywords, "b8-keywords")?;
    dialog(app, folder, Command::NewSmartCollection, "b9-rules")?;
    dialog(app, folder, Command::CopySettings, "c1-groups")?;
    survey(app)?;
    look(app, folder, "c2-survey")?;
    command(app, Command::Library)?;
    command(app, Command::SelectNone)?;
    command(app, Command::FolderPanel)?;
    command(app, Command::Loupe)?;
    wait_until(app, "the photo", |app| app.photo_ready())?;
    look(app, folder, "c3-photo")?;
    command(app, Command::CompareTwo)?;
    both(app)?;
    look(app, folder, "c4-compare")?;
    command(app, Command::Library)?;
    dialog(app, folder, Command::Import, "c5-import")?;

    command(app, Command::Develop)?;
    wait_until(app, "the photo", |app| app.photo_ready())?;
    look(app, folder, "d1-develop")?;
    let position = at(app.ui.get_photo_x() + 200.0, app.ui.get_photo_y() + 200.0);
    app.ui_window.send(UiEvent::PointerMoved { position });
    app.ui_window.send(UiEvent::KeyPressed { text: "4".into() });
    let scroll = UiEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 500.0 };
    app.ui_window.send(scroll);
    look(app, folder, "d1-speed-edit")?;
    app.ui_window.send(UiEvent::KeyReleased { text: "4".into() });
    command(app, Command::Undo)?;
    command(app, Command::PresetPanel)?;
    app.model.borrow_mut().open_sections = [Section::WhiteBalance, Section::Mixer].into();
    look(app, folder, "d2-presets")?;
    command(app, Command::HistoryPanel)?;
    app.model.borrow_mut().open_sections = [Section::Curve, Section::Detail].into();
    look(app, folder, "d3-history")?;
    command(app, Command::ActionPanel)?;
    app.model.borrow_mut().open_sections = [Section::Grading, Section::Effects].into();
    look(app, folder, "d4-actions")?;
    command(app, Command::Crop)?;
    look(app, folder, "d5-crop")?;
    key(app, Key::Escape);
    command(app, Command::Heal)?;
    look(app, folder, "d6-heal")?;
    command(app, Command::Masks)?;
    look(app, folder, "d7-masks")?;
    command(app, Command::RadialMask)?;
    let (x, y) = (app.ui.get_photo_x(), app.ui.get_photo_y());
    let (w, h) = (app.ui.get_photo_width(), app.ui.get_photo_height());
    drag(app, (x + w * 0.5, y + h * 0.5), (x + w * 0.7, y + h * 0.75))?;
    look(app, folder, "d8-mask")?;
    command(app, Command::Masks)?;
    command(app, Command::SideBySide)?;
    look(app, folder, "d9-side-by-side")?;
    command(app, Command::SideBySide)?;
    command(app, Command::BrowsePresets)?;
    look(app, folder, "e1-browse")?;
    command(app, Command::BrowsePresets)?;
    command(app, Command::SoftProof)?;
    look(app, folder, "e2-proof")?;
    command(app, Command::SoftProof)?;
    command(app, Command::Theme)?;
    app.model.borrow_mut().open_sections = [Section::Light, Section::WhiteBalance].into();
    look(app, folder, "e3-light-develop")?;
    command(app, Command::Library)?;
    choose(app, [1, 2, 3])?;
    look(app, folder, "e4-light-grid")?;
    command(app, Command::Theme)?;
    println!("looks done");
    Ok(())
}
