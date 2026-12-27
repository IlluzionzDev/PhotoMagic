//! The pictures in the README. They need the free photos that are listed in
//! `docs/images/README.md`, under the names given there, and the models.

use pm_catalog::Label;

use super::assisted::wait_for_models;
use super::looks::{choose, look};
use super::states::resize;
use super::*;

fn find(app: &App, name: &str) -> Result<usize> {
    let model = app.model.borrow();
    let is_it = |id: &PhotoId| model.name_of(*id).split('.').next() == Some(name);
    model.photos.iter().position(is_it).with_context(|| format!("“{name}” is not there"))
}

fn find_all(app: &App, names: &[&str]) -> Result<Vec<usize>> {
    names.iter().map(|name| find(app, name)).collect()
}

/// Opens a photo in Develop.
fn open(app: &mut App, name: &str) -> Result<()> {
    command(app, Command::Library)?;
    let index = find(app, name)?;
    choose(app, [index])?;
    command(app, Command::Develop)?;
    wait_until(app, "the photo", |app| app.photo_ready())?;
    Ok(())
}

fn edit(app: &mut App, name: &str, change: impl FnOnce(&mut Settings)) -> Result<()> {
    open(app, name)?;
    app.model.borrow_mut().edit("Edited", "", change);
    settle(app)
}

fn show(app: &mut App, tab: LeftTab, sections: &[Section]) -> Result<()> {
    app.model.borrow_mut().left_tab = tab;
    app.model.borrow_mut().open_sections = sections.iter().copied().collect();
    settle(app)
}

fn collection(app: &mut App, name: &str, photos: &[&str]) -> Result<()> {
    let source = app.model.borrow().query.source.clone();
    let photos = find_all(app, photos)?;
    choose(app, photos)?;
    command(app, Command::NewCollection)?;
    type_text(app, name)?;
    key(app, Key::Return);
    settle(app)?;
    // The new one is on show now.
    app.model.borrow_mut().browse_source(source, None);
    settle(app)
}

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    resize(app, 1440.0, 900.0)?;
    command(app, Command::Library)?;

    // A library that somebody has been working in.
    for (stars, names) in [
        (5, &["Faraglioni", "Red rock", "Lorikeets"][..]),
        (4, &["Golden slope", "Harbour at dusk", "Lava", "Polar bear", "Two oaks"]),
        (3, &["Tulips", "Limestone", "Frost", "Tea garden", "Mountain stream", "Kingfisher"]),
    ] {
        let photos = find_all(app, names)?;
        choose(app, photos)?;
        app.model.borrow_mut().rate(stars, false);
    }
    for (label, names) in [
        (Label::Green, &["Red rock", "Faraglioni", "Lorikeets", "Two oaks"][..]),
        (Label::Yellow, &["Tall ship", "Limestone", "Tree tops"]),
        (Label::Blue, &["Columbine", "Tulips", "Poppies"]),
    ] {
        let photos = find_all(app, names)?;
        choose(app, photos)?;
        app.model.borrow_mut().label(label, false);
    }
    let picks = ["Red rock", "Lorikeets", "Faraglioni", "Golden slope", "Polar bear"];
    let photos = find_all(app, &picks)?;
    choose(app, photos)?;
    app.model.borrow_mut().flag(Flag::Picked, false);
    collection(app, "Prints for the hall", &["Red rock", "Faraglioni", "Golden slope"])?;
    collection(app, "Portfolio", &picks)?;
    collection(
        app,
        "Calendar",
        &["Frost", "Tulips", "Two oaks", "Lava", "Beach", "Harbour at dusk"],
    )?;

    edit(app, "Faraglioni", |s| {
        (s.exposure, s.contrast) = (0.1, 14.0);
        (s.highlights, s.shadows, s.whites, s.blacks) = (-38.0, 34.0, 16.0, -12.0);
        (s.clarity, s.dehaze, s.vibrance) = (14.0, 16.0, 18.0);
        s.grade_shadows = [215.0, 14.0, 0.0];
        s.grade_highlights = [42.0, 16.0, 0.0];
    })?;
    edit(app, "Red rock", |s| {
        s.exposure = 0.75;
        (s.highlights, s.shadows, s.whites, s.blacks) = (-45.0, 62.0, 22.0, -8.0);
        (s.clarity, s.vibrance) = (18.0, 22.0);
        s.white_balance = s.white_balance.map(|w| pm_edit::WhiteBalance { kelvin: 5900.0, ..w });
    })?;
    edit(app, "Golden slope", |s| {
        s.exposure = 0.55;
        (s.highlights, s.shadows, s.whites) = (-20.0, 38.0, 20.0);
        (s.clarity, s.vibrance) = (16.0, 20.0);
    })?;

    open(app, "Faraglioni")?;
    show(app, LeftTab::Presets, &[Section::Light, Section::Presence])?;
    look(app, folder, "develop")?;
    show(app, LeftTab::Library, &[Section::Profile, Section::Light])?;
    command(app, Command::BrowsePresets)?;
    look(app, folder, "presets")?;
    command(app, Command::BrowsePresets)?;

    // What the model finds for a mask.
    open(app, "Golden slope")?;
    command(app, Command::Masks)?;
    command(app, Command::SkyMask)?;
    wait_for_models(app, "finding the sky")?;
    look(app, folder, "masks")?;
    command(app, Command::Masks)?;

    open(app, "Red rock")?;
    resize(app, 1440.0, 620.0)?;
    command(app, Command::SidePanels)?;
    command(app, Command::SideBySide)?;
    look(app, folder, "before-after")?;
    command(app, Command::SideBySide)?;
    command(app, Command::SidePanels)?;
    resize(app, 1440.0, 900.0)?;

    command(app, Command::Library)?;
    let chosen = find_all(app, &["Tall ship", "Poppies", "Tulips", "Limestone"])?;
    choose(app, chosen)?;
    look(app, folder, "library")?;

    // Many photos at once, in the middle of it.
    app.model.borrow_mut().left_tab = LeftTab::Actions;
    let all = app.model.borrow().photos.len();
    choose(app, 0..all)?;
    command(app, Command::AutoTone)?;
    work(app, Duration::from_secs(60))?;
    choose(app, 0..12)?;
    command(app, Command::DeepenSky)?;
    command(app, Command::Activity)?;
    work(app, Duration::from_secs(6))?;
    screenshot(app, folder, "actions")?;
    println!("pictures for the README done");
    Ok(())
}

/// Lets the background get on with it, for so long at most.
fn work(app: &mut App, most: Duration) -> Result<()> {
    let start = Instant::now();
    while app.is_working() && start.elapsed() < most {
        app.act()?;
        app.idle()?;
        app.draw()?;
        std::thread::sleep(Duration::from_millis(5));
    }
    settle(app)
}
