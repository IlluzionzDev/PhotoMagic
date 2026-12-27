//! Bulk edits and workflows on real photos: what they do, that everything else goes
//! on in the meantime, and that one press takes them back.

use pm_catalog::{Flag, Label};
use pm_edit::UprightMode;
use pm_engine::Develop;

use super::*;
use crate::model::{Noise, Step, Workflow};

/// How long the slowest of these may take, on photos of 24 megapixels.
const PATIENCE: Duration = Duration::from_secs(90);

fn select(app: &mut App, photos: std::ops::Range<usize>) -> Result<()> {
    command(app, Command::Library)?;
    app.model.borrow_mut().actions.push(crate::model::Action::Show(photos.start));
    app.act()?;
    app.model.borrow_mut().selection = photos.collect();
    settle(app)
}

fn jobs(app: &App) -> Vec<ui::JobRow> {
    app.ui.global::<ui::Flow>().get_jobs().iter().collect()
}

fn finish(app: &mut App, what: &str) -> Result<Duration> {
    let start = Instant::now();
    while app.is_working() {
        ensure!(start.elapsed() < PATIENCE, "{what} takes too long");
        app.wait_for_frame();
        app.act()?;
        app.idle()?;
        app.draw()?;
    }
    settle(app)?;
    Ok(start.elapsed())
}

fn edited(app: &App) -> usize {
    app.model.borrow().edited().len()
}

fn all(app: &App, photos: std::ops::Range<usize>, wanted: impl Fn(&Settings) -> bool) -> bool {
    let model = app.model.borrow();
    model.photos[photos].iter().all(|id| wanted(&model.settings_of(*id)))
}

/// How bright a photo is with its settings, read again from its file.
fn brightness(app: &App, develop: &Develop, index: usize) -> Result<f32> {
    let model = app.model.borrow();
    let id = model.photos[index];
    let path = model.library.path(id).context("no path")?;
    let raw = pm_raw::PhotoFile::open(&path)?.decode()?;
    Ok(develop.load(&raw).brightness(&model.settings_of(id)))
}

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    command(app, Command::Library)?;
    ensure!(app.model.borrow().photos.len() >= 60, "this needs more photos");
    ensure!(edited(app) == 0, "some photos are edited already");
    {
        // Rejected ones would be left out.
        let mut model = app.model.borrow_mut();
        let photos = model.photos.clone();
        model.library.step("flags", |library| {
            library.change_all(&photos, |photo| photo.flag = Flag::None);
        });
    }
    settle(app)?;
    tones(app)?;
    matching(app)?;
    pausing(app)?;
    cut_short(app)?;
    alongside(app)?;
    flow(app, folder)?;
    the_rest(app, folder)?;
    up_to_date(app, folder)?;
    noise(app, folder)
}

/// Auto tone by clicking its button, and taking it back.
fn tones(app: &mut App) -> Result<()> {
    select(app, 0..12)?;
    command(app, Command::ActionPanel)?;
    // The first button of the panel, below what it is for.
    click(app, 62.0, app.ui.get_list_y() + 84.0)?;
    ensure!(app.is_working(), "clicking “Auto tone” did nothing");
    let time = finish(app, "auto tone")?;
    let done = edited(app);
    println!(
        "auto tone: {done} of 12 photos changed in {:.1} s, {:.0} ms each",
        time.as_secs_f64(),
        time.as_secs_f64() * 1e3 / 12.0
    );
    ensure!(done >= 11, "auto tone changed only {done} of 12 photos");
    let status = app.ui.get_status();
    ensure!(status.starts_with("Auto tone: "), "the message is “{status}”");
    ensure!(app.ui.get_status_button() == "Undo", "there is no way back next to it");
    command(app, Command::Undo)?;
    ensure!(edited(app) == 0, "undo did not take all of it back");
    command(app, Command::Redo)?;
    ensure!(edited(app) == done, "redo did not bring all of it back");
    // The button next to the message does the same, and so does the list.
    let row = jobs(app).into_iter().find(|j| j.name == "Auto tone").context("it is not listed")?;
    ensure!(row.about.contains("undone"), "the list says “{}”", row.about);
    command(app, Command::Undo)?;
    ensure!(edited(app) == 0, "undo after redo left {} photos", edited(app));
    Ok(())
}

/// Photos of the same scene become equally bright, whatever they were.
fn matching(app: &mut App) -> Result<()> {
    select(app, 0..6)?;
    let gpu = app.gpu.clone();
    let develop = Develop::new(&gpu, std::sync::Arc::new(pm_profile::ProfileLibrary::builtin()));
    let wanted = brightness(app, &develop, 0)?;
    let before: Vec<f32> = (1..6).map(|i| brightness(app, &develop, i)).collect::<Result<_>>()?;
    command(app, Command::MatchLight)?;
    let time = finish(app, "matching the light")?;
    let after: Vec<f32> = (1..6).map(|i| brightness(app, &develop, i)).collect::<Result<_>>()?;
    println!(
        "match light: to {wanted:.3} in {:.1} s: {before:.3?} became {after:.3?}",
        time.as_secs_f64()
    );
    ensure!(!app.model.borrow().is_edited(app.model.borrow().photos[0]), "it changed the first");
    let off = |light: &f32| (light / wanted - 1.0).abs();
    ensure!(after.iter().all(|l| off(l) < 0.05), "they are not equally bright");
    command(app, Command::Undo)?;
    command(app, Command::Straighten)?;
    finish(app, "straightening")?;
    let level = |s: &Settings| s.upright.mode == UprightMode::Level && s.upright.angles.is_some();
    ensure!(all(app, 0..6, level), "not all were straightened");
    command(app, Command::Undo)?;
    ensure!(edited(app) == 0, "undo left something behind");
    Ok(())
}

/// Pausing holds everything, and stopping keeps what is done so far.
fn pausing(app: &mut App) -> Result<()> {
    select(app, 0..50)?;
    command(app, Command::AutoTone)?;
    wait_until(app, "the first few photos", |app| edited(app) >= 4)?;
    let going = |app: &App| jobs(app).into_iter().find(|j| j.can_stop && j.name == "Auto tone");
    let id = going(app).context("it is not listed")?.id;
    app.ui.global::<ui::Flow>().invoke_pause(id);
    // Those that were begun are finished.
    let rest = |app: &mut App, time: u64| -> Result<()> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(time) {
            app.act()?;
            app.idle()?;
            app.draw()?;
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    };
    let mut held = 0;
    for _ in 0..8 {
        rest(app, 1500)?;
        if std::mem::replace(&mut held, edited(app)) == edited(app) {
            break;
        }
    }
    rest(app, 1000)?;
    ensure!(edited(app) == held && held < 50, "it went on while paused: {held}");
    let about = going(app).context("it is gone from the list")?.about;
    ensure!(about.starts_with("Paused"), "the list says “{about}”");
    app.ui.global::<ui::Flow>().invoke_pause(id);
    wait_until(app, "going on", |app| edited(app) > held + 3)?;
    app.ui.global::<ui::Flow>().invoke_stop(id);
    app.act()?;
    settle(app)?;
    let kept = edited(app);
    ensure!(!app.is_working() && kept < 50, "it did not stop");
    rest(app, 800)?;
    ensure!(edited(app) == kept, "something still arrived after it was stopped");
    println!("pausing: held at {held}, stopped at {kept} of 50 photos");
    // The list can take it back, however it ended.
    let row = jobs(app).into_iter().find(|j| j.can_undo).context("there is no way back")?;
    ensure!(row.about.starts_with("Stopped"), "the list says “{}”", row.about);
    ensure!(row.offer == "Do the rest", "the list offers “{}”", row.offer);
    app.ui.global::<ui::Flow>().invoke_undo_task(row.id);
    app.act()?;
    settle(app)?;
    ensure!(edited(app) == 0, "{} photos are still edited", edited(app));
    let row = jobs(app).into_iter().find(|j| j.id == row.id).context("it is gone")?;
    ensure!(row.offer.is_empty() && !row.can_undo, "it still offers “{}”", row.offer);
    Ok(())
}

/// Quitting in the middle of something, and going on with it the next time.
fn cut_short(app: &mut App) -> Result<()> {
    select(app, 0..50)?;
    command(app, Command::AutoTone)?;
    wait_until(app, "the first few photos", |app| edited(app) >= 4)?;
    let left = app.left_over().iter().map(crate::model::Again::count).sum::<usize>();
    ensure!((1..50).contains(&left), "{left} of 50 photos would be left");
    app.keep_left_over();
    let id = jobs(app).into_iter().find(|j| j.can_stop).context("it is not listed")?.id;
    app.ui.global::<ui::Flow>().invoke_stop(id);
    app.act()?;
    settle(app)?;
    let before = edited(app);

    // The next time there is nothing in the list yet. What is left goes last.
    app.ui.global::<ui::Flow>().invoke_clear_finished();
    app.act()?;
    settle(app)?;
    ensure!(jobs(app).len() == 1, "{} lines in the list", jobs(app).len());
    app.ui.global::<ui::Flow>().invoke_clear_finished();
    app.act()?;
    settle(app)?;
    let last: Vec<_> = jobs(app).iter().map(|j| format!("{}: {}", j.name, j.about)).collect();
    ensure!(last.is_empty(), "the list cannot be cleared: {last:?}");
    app.offer_left_over();
    settle(app)?;
    let status = app.ui.get_status();
    let wanted = format!("Cut short last time: Auto tone, {left} photos left");
    ensure!(status == wanted.as_str(), "the message is “{status}”");
    let row = jobs(app).into_iter().find(|j| j.offer == "Go on").context("no way to go on")?;
    app.ui.global::<ui::Flow>().invoke_take_offer(row.id);
    app.act()?;
    let time = finish(app, "the rest")?;
    ensure!(edited(app) == 50, "{} of 50 photos were changed in all", edited(app));
    ensure!(app.left_over().is_empty(), "it would be offered once more");
    println!("cut short: {before} photos before quitting, the rest in {:.1} s", time.as_secs_f64());
    command(app, Command::Undo)?;
    command(app, Command::Undo)?;
    settle(app)?;
    ensure!(edited(app) == 0, "{} photos are still edited", edited(app));
    app.keep_left_over();
    Ok(())
}

/// Editing one photo by hand while all are changed.
fn alongside(app: &mut App) -> Result<()> {
    const LAST: usize = 23;
    select(app, 0..LAST + 1)?;
    command(app, Command::AutoTone)?;
    app.model.borrow_mut().actions.push(crate::model::Action::Show(LAST));
    app.act()?;
    command(app, Command::Develop)?;
    wait_until(app, "the photo", |app| app.photo_ready())?;
    let (x, y) = slider_at(app, Slider::Contrast)?;
    let mut frames = Samples::new("dragging while other photos are changed");
    app.ui_window.send(UiEvent::PointerMoved { position: at(x, y) });
    app.ui_window.send(UiEvent::PointerPressed { position: at(x, y), button: LEFT });
    let mut step = 0;
    while app.is_working() && step < 300 {
        step += 1;
        let to = x + (step as f32 * 0.15).sin() * 50.0;
        frames.time(|| {
            app.ui_window.send(UiEvent::PointerMoved { position: at(to, y) });
            app.idle()?;
            app.draw()?;
            app.wait_for_frame();
            Ok(())
        })?;
        app.act()?;
    }
    app.ui_window.send(UiEvent::PointerReleased { position: at(x, y), button: LEFT });
    settle(app)?;
    if step > 10 {
        frames.report();
    }
    let contrast = settings(app).contrast;
    finish(app, "auto tone")?;
    let now = settings(app);
    ensure!(now.exposure != 0.0 || now.whites != 0.0, "the photo at hand was left out");
    println!("alongside: contrast {contrast} by hand, {} at the end, {step} frames", now.contrast);
    ensure!(now.contrast == contrast, "what was done by hand was overwritten");
    ensure!(edited(app) > LAST - 2, "only {} photos were changed", edited(app));
    command(app, Command::Library)?;
    // What was done last is taken back first: this photo's part of the batch, which
    // came after the contrast, then the contrast, and then the batch for all others.
    for _ in 0..3 {
        command(app, Command::Undo)?;
    }
    ensure!(edited(app) == 0, "undoing all of it left {} photos", edited(app));
    Ok(())
}

/// Marks, an edit and an export, all from one key.
fn flow(app: &mut App, folder: &Path) -> Result<()> {
    let out = folder.join("flow");
    app.model.borrow_mut().export.folder = Some(out.clone());
    let steps = vec![
        Step::BlackAndWhite,
        Step::AutoTone,
        Step::Stars(3),
        Step::Label(Label::Green),
        Step::Export("Web, 2048 pixels".into()),
    ];
    let workflow = Workflow { name: "To the web".into(), steps, ..Workflow::default() };
    app.model.borrow_mut().workflows.workflows.insert(0, workflow);
    select(app, 30..36)?;
    let start = Instant::now();
    command(app, Command::Workflow1)?;
    finish(app, "the workflow")?;
    wait_until(app, "its export", |app| !app.is_exporting())?;
    let files = || walk(&out);
    ensure!(files().len() == 6, "{} files came out of 6 photos", files().len());
    println!(
        "workflow: 6 photos in {:.1} s, from the RAW to the file",
        start.elapsed().as_secs_f64()
    );
    for file in files() {
        let (w, h) = image::image_dimensions(&file)?;
        ensure!(w.max(h) == 2048, "{} is {w}x{h}", file.display());
    }
    let marked = |app: &App| {
        let model = app.model.borrow();
        let marks = model.photos[30..36].iter().filter_map(|id| model.library.photo(*id));
        marks.filter(|p| p.rating == 3 && p.label == Label::Green).count()
    };
    ensure!(marked(app) == 6 && all(app, 30..36, |s| s.monochrome), "a step is missing");
    screenshot(app, folder, "f1-workflow")?;
    command(app, Command::Undo)?;
    ensure!(marked(app) == 0, "undo left the marks");
    ensure!(all(app, 30..36, |s| *s == Settings::default()), "undo left the edits");
    Ok(())
}

/// An export that is stopped half way, and then goes on with what is missing.
fn the_rest(app: &mut App, folder: &Path) -> Result<()> {
    let out = folder.join("the-rest");
    let _ = std::fs::remove_dir_all(&out);
    {
        let mut model = app.model.borrow_mut();
        model.exports.ticked.clear();
        model.export = pm_export::ExportOptions {
            folder: Some(out.clone()),
            naming: "part-{number}".into(),
            size: pm_export::Size::LongEdge(1200),
            ..Default::default()
        };
    }
    select(app, 40..52)?;
    command(app, Command::ExportAgain)?;
    wait_until(app, "the first files", |app| app.exported_files() >= 3)?;
    let left = |app: &App| app.left_over().iter().map(crate::model::Again::count).sum::<usize>();
    ensure!((1..12).contains(&left(app)), "{} of 12 would be left after quitting", left(app));
    app.model.borrow_mut().actions.push(crate::model::Action::StopActivity);
    app.act()?;
    wait_until(app, "stopping", |app| !app.is_exporting())?;
    let made = walk(&out).len();
    let status = app.ui.get_status();
    let wanted = format!("Stopped. {made} photos exported, {} left", 12 - made);
    ensure!(status == wanted.as_str(), "the message is “{status}”, not “{wanted}”");
    let button = app.ui.get_status_button();
    ensure!(button == "Export the rest", "the button is “{button}”");
    app.model.borrow_mut().actions.push(crate::model::Action::TakeOffer);
    app.act()?;
    app.act()?;
    wait_until(app, "the rest", |app| !app.is_exporting())?;
    let mut names: Vec<String> = walk(&out).iter().map(|p| crate::folders::name(p)).collect();
    names.sort();
    let all: Vec<String> = (1..=12).map(|at| format!("part-{at:04}.jpg")).collect();
    ensure!(names == all, "the files are {names:?}");
    let again = jobs(app).iter().any(|j| j.offer == "Export the rest");
    ensure!(!again, "the rest would be exported twice");
    println!("the rest of an export: {made} files at first, then the other {}", 12 - made);
    Ok(())
}

/// Files whose photos were edited since are made again, and nothing else is.
fn up_to_date(app: &mut App, folder: &Path) -> Result<()> {
    let out = folder.join("the-rest");
    let when = |app: &App, at: usize| -> Result<std::time::SystemTime> {
        let model = app.model.borrow();
        let made = model.library.files_made(model.photos[at]).next().context("no file is known")?;
        Ok(std::fs::metadata(&*made.path)?.modified()?)
    };
    let before = [when(app, 40)?, when(app, 43)?];
    select(app, 40..43)?;
    command(app, Command::BlackAndWhite)?;
    finish(app, "black and white")?;
    let retouch = |app: &App, at: usize| -> Result<std::path::PathBuf> {
        let model = app.model.borrow();
        let made = model.library.files_made(model.photos[at]).next().context("no file is known")?;
        std::fs::write(&*made.path, "retouched")?;
        Ok(std::path::PathBuf::from(&*made.path))
    };
    // One of them is retouched somewhere else.
    let early = retouch(app, 41)?;
    // The form is about something else, which must not matter.
    app.model.borrow_mut().export = pm_export::ExportOptions::default();
    command(app, Command::Export)?;
    {
        let mut model = app.model.borrow_mut();
        model.export_scope = crate::model::ExportScope::ChangedSince;
        // What was made of other photos before is another matter.
        model.old_files.iter_mut().for_each(|old| old.on = old.folder == out);
        ensure!(model.export_button() == "Update 3 files", "“{}”", model.export_button());
    }
    // Another one is retouched while the work has stopped, and nobody is asked again.
    app.pause_exports();
    app.ui.global::<ui::Exporting>().invoke_export();
    app.act()?;
    settle(app)?;
    app.model.borrow_mut().actions.push(crate::model::Action::StopActivity);
    app.act()?;
    wait_until(app, "stopping", |app| !app.is_exporting())?;
    settle(app)?;
    let button = app.ui.get_status_button();
    ensure!(button == "Export the rest", "the button is “{button}”");
    let late = retouch(app, 42)?;
    app.model.borrow_mut().actions.push(crate::model::Action::TakeOffer);
    app.act()?;
    app.act()?;
    wait_until(app, "bringing files up to date", |app| !app.is_exporting())?;
    let status = app.ui.get_status();
    let wanted = "3 photos exported, 2 got a number to keep what was there";
    ensure!(status == wanted, "the message is “{status}”");
    for file in [&early, &late] {
        ensure!(std::fs::read(file)? == b"retouched", "{} was replaced", file.display());
    }
    ensure!(walk(&out).len() == 14, "there are {} files", walk(&out).len());
    ensure!(when(app, 40)? > before[0], "the old file is still there");
    ensure!(when(app, 43)? == before[1], "a file was made again for nothing");
    let picture = {
        let model = app.model.borrow();
        let made = model.library.files_made(model.photos[40]).next().context("no file is known")?;
        image::open(&*made.path)?.to_rgb8()
    };
    ensure!(picture.width().max(picture.height()) == 1200, "it has another size now");
    let coloured = picture.pixels().filter(|p| p.0.iter().any(|v| v.abs_diff(p.0[0]) > 6)).count();
    ensure!(coloured * 100 < picture.pixels().len(), "it shows the photo as it was");
    command(app, Command::Export)?;
    let is_old = app.model.borrow().old_files.iter().any(|old| old.folder == out);
    ensure!(!is_old, "something is still out of date");
    key(app, Key::Escape);
    settle(app)?;
    println!("up to date: 1 file replaced, 2 kept next to the new ones");
    twice(app, &out)
}

/// Files that are already on their way are not made twice, and one whose photo changes in
/// the meantime takes the place of the first one.
fn twice(app: &mut App, out: &Path) -> Result<()> {
    select(app, 46..48)?;
    command(app, Command::BlackAndWhite)?;
    finish(app, "black and white")?;
    let update = |app: &mut App, wanted: &str| -> Result<()> {
        command(app, Command::Export)?;
        {
            let mut model = app.model.borrow_mut();
            model.export_scope = crate::model::ExportScope::ChangedSince;
            model.old_files.iter_mut().for_each(|old| old.on = old.folder == out);
            ensure!(model.export_button() == wanted, "“{}”", model.export_button());
        }
        app.ui.global::<ui::Exporting>().invoke_export();
        app.act()?;
        settle(app)
    };
    let before = walk(out).len();
    app.pause_exports();
    update(app, "Update 2 files")?;
    select(app, 46..47)?;
    app.model.borrow_mut().edit("Exposure", "", |s| s.exposure += 1.0);
    app.act()?;
    settle(app)?;
    update(app, "Update 1 file")?;
    app.pause_exports();
    wait_until(app, "both updates", |app| !app.is_exporting())?;
    ensure!(walk(out).len() == before, "there are {} files, not {before}", walk(out).len());
    command(app, Command::Export)?;
    let is_old = app.model.borrow().old_files.iter().any(|old| old.folder == out);
    ensure!(!is_old, "something is still out of date");
    key(app, Key::Escape);
    settle(app)?;
    println!("up to date: twice at once, and nothing was made in vain");
    two_folders(app, out)
}

/// Files in two folders are brought up to date, with a stop before the first of them. All
/// of them are remembered, also if it is stopped once more.
fn two_folders(app: &mut App, out: &Path) -> Result<()> {
    let other = out.with_file_name("the-rest-small");
    let _ = std::fs::remove_dir_all(&other);
    app.model.borrow_mut().export = pm_export::ExportOptions {
        folder: Some(other.clone()),
        size: pm_export::Size::LongEdge(400),
        ..Default::default()
    };
    select(app, 46..48)?;
    command(app, Command::ExportAgain)?;
    wait_until(app, "small files", |app| !app.is_exporting())?;
    let before = (walk(out).len(), walk(&other).len());
    ensure!(before.1 == 2, "there are {} small files", before.1);
    for at in 46..48 {
        select(app, at..at + 1)?;
        app.model.borrow_mut().edit("Exposure", "", |s| s.exposure -= 0.5);
        app.act()?;
    }
    settle(app)?;
    let are_ours = |old: &crate::model::OldFiles| old.folder == out || old.folder == other;
    command(app, Command::Export)?;
    {
        let mut model = app.model.borrow_mut();
        model.export_scope = crate::model::ExportScope::ChangedSince;
        model.old_files.iter_mut().for_each(|old| old.on = are_ours(old));
        ensure!(model.export_button() == "Update 4 files", "“{}”", model.export_button());
    }
    app.pause_exports();
    app.ui.global::<ui::Exporting>().invoke_export();
    for time in ["first", "second"] {
        app.act()?;
        settle(app)?;
        let left = app.left_over().iter().map(crate::model::Again::count).sum::<usize>();
        ensure!(left == 4, "{left} of 4 files would be left at the {time} stop");
        app.model.borrow_mut().actions.push(crate::model::Action::StopActivity);
        app.act()?;
        wait_until(app, "stopping", |app| !app.is_exporting())?;
        settle(app)?;
        let button = app.ui.get_status_button();
        ensure!(button == "Export the rest", "the button is “{button}”");
        app.pause_exports();
        app.model.borrow_mut().actions.push(crate::model::Action::TakeOffer);
        app.act()?;
    }
    app.pause_exports();
    app.act()?;
    wait_until(app, "both folders", |app| !app.is_exporting())?;
    let after = (walk(out).len(), walk(&other).len());
    ensure!(after == before, "there are {after:?} files, not {before:?}");
    command(app, Command::Export)?;
    let is_old = app.model.borrow().old_files.iter().any(are_ours);
    ensure!(!is_old, "something is still out of date");
    key(app, Key::Escape);
    settle(app)?;
    println!("up to date: 4 files in 2 folders, stopped twice");
    Ok(())
}

fn walk(folder: &Path) -> Vec<std::path::PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path());
    let (folders, files): (Vec<_>, Vec<_>) = entries.partition(|p| p.is_dir());
    files.into_iter().chain(folders.iter().flat_map(|f| walk(f))).collect()
}

/// Two photos lose their noise in the background, while someone looks through the
/// others. Opened later, they are ready.
fn noise(app: &mut App, folder: &Path) -> Result<()> {
    let noisy: Vec<usize> = {
        let model = app.model.borrow();
        let iso = |id: &pm_catalog::PhotoId| model.library.file_of(*id).and_then(|f| f.facts.iso);
        let all = model.photos.iter().enumerate();
        all.filter(|(_, id)| iso(id) >= Some(800)).map(|(i, _)| i).take(2).collect()
    };
    let [first, second] = noisy[..] else {
        println!("noise: there are no photos with any");
        return Ok(());
    };
    // One without noise is selected too, and is left alone.
    let clean = (0..).find(|i| ![first, second].contains(i)).unwrap_or_default();
    select(app, first..first + 1)?;
    app.model.borrow_mut().selection = [clean, first, second].into();
    app.model.borrow_mut().noise = Noise::default();
    command(app, Command::RemoveNoise)?;
    if app.model.borrow().dialog != Some(Dialog::Noise) {
        println!("noise: the model is not there");
        return Ok(());
    }
    screenshot(app, folder, "f2-noise")?;
    app.ui.global::<ui::Flow>().invoke_start_noise();
    app.act()?;
    ensure!(app.is_working(), "nothing began");
    let strong = |app: &App, i| {
        let model = app.model.borrow();
        model.settings_of(model.photos[i]).denoise
    };
    let amounts = [clean, first, second].map(|i| strong(app, i));
    ensure!(amounts[0] == 0.0 && amounts[1] >= 40.0 && amounts[2] >= 40.0, "{amounts:?}");
    let start = Instant::now();
    let mut frames = Samples::new("scrolling the library while noise is removed");
    let mut turn = 0;
    let mut shot = false;
    while app.is_working() {
        ensure!(start.elapsed() < PATIENCE, "it takes too long");
        turn += 1;
        frames.time(|| {
            let position = at(700.0, 400.0);
            let delta_y = if turn / 60 % 2 == 0 { -14.0 } else { 14.0 };
            app.ui_window.send(UiEvent::PointerScrolled { position, delta_x: 0.0, delta_y });
            app.idle()?;
            app.draw()?;
            app.wait_for_frame();
            Ok(())
        })?;
        app.act()?;
        if !shot && start.elapsed() > Duration::from_secs(6) {
            shot = true;
            command(app, Command::Activity)?;
            screenshot(app, folder, "f3-noise-going")?;
            command(app, Command::Activity)?;
        }
    }
    println!("noise: 2 photos got ready in {:.1} s", start.elapsed().as_secs_f64());
    frames.report();
    let status = app.ui.get_status();
    ensure!(status.contains("2 photos ready"), "the message is “{status}”");
    // It is there at once.
    app.model.borrow_mut().actions.push(crate::model::Action::Show(first));
    app.act()?;
    let start = Instant::now();
    command(app, Command::Develop)?;
    wait_until(app, "the clean photo", |app| app.photo_ready() && app.is_assisted())?;
    println!("noise: the clean photo opened in {:.1} s", start.elapsed().as_secs_f64());
    ensure!(start.elapsed() < Duration::from_secs(8), "its noise was removed once more");
    screenshot(app, folder, "f4-noise-gone")
}
