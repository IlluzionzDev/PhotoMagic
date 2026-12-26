//! What trained models find, away from the photo on screen: copied to other
//! photos, in a preset, on thumbnails and in exports.

use std::path::PathBuf;

use pm_ai::Skill;
use pm_edit::{Group, LocalSlider, Patch};

use super::assisted::wait_for_models;
use super::retouch::set;
use super::*;
use crate::helpers::Helped;
use crate::model::{Action, Change, ExportScope, Purpose};

/// A model that is not there for a while. It comes back whatever happens.
struct Away(PathBuf, PathBuf);

impl Away {
    fn new(app: &App, skill: Skill) -> Result<Self> {
        let folder = app.put_models_away().join(skill.folder());
        let away = folder.with_extension("away");
        std::fs::rename(&folder, &away)?;
        Ok(Self(folder, away))
    }
}

impl Drop for Away {
    fn drop(&mut self) {
        let _ = std::fs::rename(&self.1, &self.0);
    }
}

fn go(app: &mut App, index: usize) -> Result<()> {
    app.model.borrow_mut().actions.push(Action::Show(index));
    app.act()?;
    wait_until(app, "loading another photo", |app| app.photo_ready())?;
    settle(app)
}

/// Whether the thumbnail that is kept for a photo looks like it does now.
fn is_drawn(app: &App, index: usize) -> bool {
    let model = app.model.borrow();
    let id = model.photos[index];
    app.cache.small(id).is_some_and(|s| s.look == model.look(id))
}

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    ensure!(app.model.borrow().photos.len() >= 6, "this needs six photos");
    command(app, Command::SkyMask)?;
    wait_for_models(app, "finding the sky")?;
    set(app, LocalSlider::Exposure, "-2");
    settle(app)?;

    app.model.borrow_mut().copy(&[Group::Masks]);
    go(app, 3)?;
    command(app, Command::PasteSettings)?;
    ensure!(settings(app).masks.len() == 1, "the mask was not pasted");
    wait_for_models(app, "finding the sky after pasting")?;
    screenshot(app, folder, "120-pasted")?;

    command(app, Command::NewPreset)?;
    {
        let mut model = app.model.borrow_mut();
        ensure!(model.dialog == Some(Dialog::Groups(Purpose::NewPreset)), "no dialog");
        model.chosen_groups = vec![Group::Masks];
        model.confirm_groups("Dark sky", "Test");
    }
    app.act()?;
    go(app, 4)?;
    app.model.borrow_mut().apply_preset("Test/Dark sky");
    settle(app)?;
    ensure!(settings(app).masks.len() == 1, "the preset brought no mask");
    wait_for_models(app, "finding the sky for a preset")?;
    screenshot(app, folder, "121-preset")?;

    thumbnails(app, folder)?;
    exports(app, folder)
}

/// Those that were drawn while a model was missing are drawn again.
fn thumbnails(app: &mut App, folder: &Path) -> Result<()> {
    let away = Away::new(app, Skill::Sky)?;
    app.look_for_models();
    go(app, 5)?;
    app.model.borrow_mut().apply_preset("Test/Dark sky");
    settle(app)?;
    ensure!(app.model.borrow().ai.missing == [Skill::Sky], "nobody was told about the model");
    screenshot(app, folder, "122-model-missing")?;
    command(app, Command::Library)?;
    for index in [0, 3, 4] {
        wait_until(app, "drawing thumbnails", |app| is_drawn(app, index))?;
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        settle(app)?;
    }
    ensure!(!is_drawn(app, 5), "a thumbnail without its mask was kept");
    screenshot(app, folder, "123-thumbnails-before")?;
    drop(away);
    app.helped(Helped::ModelDone(Skill::Sky, None));
    let time = wait_until(app, "drawing it again", |app| is_drawn(app, 5))?;
    println!("thumbnail drawn {:.1} s after its model arrived", time.as_secs_f64());
    settle(app)?;
    screenshot(app, folder, "124-thumbnails-after")
}

/// Exports with models at work show how far they are, and can be stopped.
fn exports(app: &mut App, folder: &Path) -> Result<()> {
    let out = folder.join("assisted");
    app.model.borrow_mut().selection = [0, 3, 4, 5].into();
    // Some of them were rejected further up, and would be left out.
    command(app, Command::Unflag)?;
    {
        let mut model = app.model.borrow_mut();
        model.export.folder = Some(out.clone());
        let clean = Settings { denoise: 50.0, ..Settings::default() };
        let patch = Patch::copy(&clean, &[Group::Denoise]);
        let photos = model.selected();
        model.change_many(&photos, &Change::Patch { label: "Denoise".into(), patch, before: None });
        model.finish_pending();
        model.actions.push(Action::Export(ExportScope::SelectedPhotos));
    }
    app.act()?;
    let start = Instant::now();
    let mut shares = Vec::new();
    while app.exported_files() == 0 {
        ensure!(start.elapsed() < Duration::from_secs(90), "the first export took too long");
        app.idle()?;
        app.draw()?;
        shares.push(app.ui.global::<ui::Flow>().get_share());
        std::thread::sleep(Duration::from_millis(20));
    }
    shares.dedup();
    ensure!(shares.len() > 5, "nobody can see how far it is: {shares:?}");
    println!(
        "export with models: {:.1} s for the first, {} steps to see",
        start.elapsed().as_secs_f64(),
        shares.len()
    );
    while start.elapsed() < Duration::from_secs(90)
        && app.ui.global::<ui::Flow>().get_share() < 0.35
    {
        settle(app)?;
    }
    screenshot(app, folder, "125-exporting")?;
    let stop = Instant::now();
    app.model.borrow_mut().actions.push(Action::StopActivity);
    app.act()?;
    wait_until(app, "stopping", |app| !app.is_exporting())?;
    println!("stopped after {:.1} s: “{}”", stop.elapsed().as_secs_f64(), app.ui.get_status());
    screenshot(app, folder, "126-stopped")?;
    let status = app.ui.get_status();
    ensure!(
        status.starts_with("Stopped. 1 photo exported, ") && status.ends_with(" left"),
        "stopping was reported as “{status}”"
    );
    let mut whole = 0;
    for file in std::fs::read_dir(&out)? {
        image::open(file?.path()).context("a damaged export was left behind")?;
        whole += 1;
    }
    ensure!((1..4).contains(&whole), "{whole} files were made");
    Ok(())
}
