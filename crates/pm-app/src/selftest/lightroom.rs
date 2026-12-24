//! Taking over a Lightroom catalog, with a made-up one.

use super::*;

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    let place = folder.join("from lightroom");
    let catalog = pm_catalog::lightroom::sample::catalog(&place)?;
    // As if the photos had been moved to another drive since.
    let now = place.join("Moved pictures");
    std::fs::rename(place.join("Pictures"), &now)?;

    command(app, Command::Library)?;
    app.look_at_lightroom(catalog);
    let is_open = |app: &App| app.model.borrow().dialog == Some(Dialog::Lightroom);
    wait_until(app, "reading the catalog", is_open)?;
    settle(app)?;
    let ui = app.ui.clone_strong();
    let dialog = ui.global::<ui::TakingOver>();
    ensure!(!dialog.get_can_start(), "there are no photos to import yet");
    screenshot(app, folder, "64-lightroom")?;
    app.set_root(0, &now);
    app.act()?;
    settle(app)?;
    ensure!(dialog.get_can_start(), "the folder that was pointed out is not used");
    let before = app.model.borrow().library.live().count();
    dialog.invoke_start();
    app.act()?;
    wait_until(app, "taking over the catalog", |app| !app.is_importing())?;
    settle(app)?;
    wait_until(app, "loading the photos", |app| app.blank_cells == 0)?;
    let added = app.model.borrow().library.live().count() - before;
    ensure!(added == 5, "{added} photos and copies instead of 5");
    let report = match &app.model.borrow().dialog {
        Some(Dialog::Report(title, lines)) => format!("{title}\n{}", lines.join("\n")),
        _ => anyhow::bail!("there is no report"),
    };
    println!("{report}");
    screenshot(app, folder, "65-lightroom-report")?;
    app.model.borrow_mut().close_dialog();
    app.act()?;
    screenshot(app, folder, "66-lightroom-photos")?;
    let model = app.model.borrow();
    let best = model.library.collections().find(|c| c.name == "Best").context("no collection")?;
    ensure!(best.items().is_some_and(|i| i.len() == 2), "the collection is not complete");
    Ok(())
}
