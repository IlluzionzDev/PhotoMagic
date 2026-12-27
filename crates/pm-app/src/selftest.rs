//! Drives the real window with scripted input, measures it and saves
//! screenshots: `photomagic --self-test <results> <photos>`. Edits made here go
//! to a temporary folder, never to the user's own.

mod assisted;
mod batch;
mod flows;
mod lightroom;
mod looks;
mod merging;
mod readme;
mod retouch;
mod sharing;
mod states;
mod windows;

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use pm_catalog::{Flag, Handling, Kind, PhotoId, Source};
use pm_edit::{Settings, Slider};
use slint::platform::{Key, PointerEventButton, WindowEvent as UiEvent};
use slint::{ComponentHandle, LogicalPosition, Model as _};

use crate::app::App;
use crate::commands::Command;
use crate::model::{
    Compare, Dialog, ExportScope, FOOTER, FRAME, LeftTab, Model, RowKind, Screen, Section, Tool,
};
use crate::ui;

const LEFT: PointerEventButton = PointerEventButton::Left;

struct Samples(&'static str, Vec<f64>);

impl Samples {
    fn new(name: &'static str) -> Self {
        Self(name, Vec::new())
    }
    fn time<T>(&mut self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let start = Instant::now();
        let out = f()?;
        self.1.push(start.elapsed().as_secs_f64() * 1000.0);
        Ok(out)
    }
    fn report(mut self) {
        self.1.sort_by(f64::total_cmp);
        let at = |f: f64| self.1[((self.1.len() - 1) as f64 * f).round() as usize];
        println!(
            "{:<46} n {:>3}   median {:>6.2}   p95 {:>6.2}   worst {:>6.2} ms",
            self.0,
            self.1.len(),
            at(0.5),
            at(0.95),
            at(1.0)
        );
    }
}

fn at(x: f32, y: f32) -> LogicalPosition {
    LogicalPosition::new(x, y)
}

fn drag(app: &mut App, from: (f32, f32), to: (f32, f32)) -> Result<()> {
    app.ui_window.send(UiEvent::PointerMoved { position: at(from.0, from.1) });
    app.ui_window.send(UiEvent::PointerPressed { position: at(from.0, from.1), button: LEFT });
    for step in 1..=8 {
        let f = step as f32 / 8.0;
        let position = at(from.0 + (to.0 - from.0) * f, from.1 + (to.1 - from.1) * f);
        app.ui_window.send(UiEvent::PointerMoved { position });
        app.act()?;
        app.draw()?;
    }
    app.ui_window.send(UiEvent::PointerReleased { position: at(to.0, to.1), button: LEFT });
    settle(app)
}

fn click(app: &mut App, x: f32, y: f32) -> Result<()> {
    app.ui_window.send(UiEvent::PointerMoved { position: at(x, y) });
    app.ui_window.send(UiEvent::PointerPressed { position: at(x, y), button: LEFT });
    app.ui_window.send(UiEvent::PointerReleased { position: at(x, y), button: LEFT });
    settle(app)
}

fn key(app: &mut App, text: impl Into<slint::SharedString>) {
    let text = text.into();
    app.ui_window.send(UiEvent::KeyPressed { text: text.clone() });
    app.ui_window.send(UiEvent::KeyReleased { text });
}

/// Lets animations and background results finish.
fn settle(app: &mut App) -> Result<()> {
    for _ in 0..6 {
        app.idle()?;
        app.draw()?;
        std::thread::sleep(Duration::from_millis(8));
    }
    Ok(())
}

/// Only so that it ends some time: how fast things are is measured where it matters. Other
/// programs may keep the computer busy.
const PATIENCE: Duration = Duration::from_secs(30);

fn wait_until(app: &mut App, what: &str, done: impl Fn(&App) -> bool) -> Result<Duration> {
    let start = Instant::now();
    while !done(app) {
        ensure!(
            start.elapsed() < PATIENCE,
            "{what} took too long, {} are still blank",
            app.blank_cells
        );
        app.idle()?;
        app.draw()?;
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(start.elapsed())
}

fn screenshot(app: &mut App, folder: &Path, name: &str) -> Result<()> {
    settle(app)?;
    app.screenshot()?.save(folder.join(format!("{name}.png")))?;
    Ok(())
}

fn settings(app: &App) -> Settings {
    app.model.borrow().settings()
}

/// Opens one section on its own, and returns the middle of a slider's row.
fn slider_at(app: &mut App, slider: Slider) -> Result<(f32, f32)> {
    let mut found = None;
    {
        let mut model = app.model.borrow_mut();
        for (i, section) in Section::ALL.into_iter().enumerate() {
            let rows = model.contents(section).rows;
            if let Some(row) = rows.iter().position(|r| r.id() == slider.index()) {
                model.open_sections = [section].into();
                found = Some((i, row));
            }
        }
    }
    let (section, row) = found.context("the slider is not on show")?;
    settle(app)?;
    let top = app.ui.get_sections_y() + (section + 1) as f32 * 34.0;
    Ok((window_width(app) - 150.0, top + row as f32 * 30.0 + 21.0))
}

fn window_width(app: &App) -> f32 {
    app.window.inner_size().to_logical::<f32>(app.ui_window.scale().into()).width
}

/// The middle of a row in the list on the left.
fn list_row(app: &App, index: usize) -> (f32, f32) {
    (110.0, app.ui.get_list_y() + 24.0 * index as f32 + 12.0)
}

fn command(app: &mut App, command: Command) -> Result<()> {
    app.command(command);
    settle(app)
}

fn type_text(app: &mut App, text: &str) -> Result<()> {
    text.chars().for_each(|letter| key(app, letter));
    settle(app)
}

/// Reports memory at once, and again when the system has had time to take back
/// what was freed. The second is what someone would see in Activity Monitor.
fn memory(app: &mut App, when: &str) -> Result<()> {
    report_memory(app, when);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        app.idle()?;
        app.draw()?;
        std::thread::sleep(Duration::from_millis(100));
    }
    report_memory(app, "  two seconds later");
    Ok(())
}

fn report_memory(app: &App, when: &str) {
    if let Some(mb) = pm_engine::memory_in_use_mb() {
        let (photos, pictures) = (app.photo_bytes() >> 20, app.pictures.bytes() >> 20);
        println!("memory {when}: {mb} MB, of which photos {photos} MB and drawing {pictures} MB");
    }
}

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    let physical = app.window.inner_size();
    println!("window {}x{} pixels, {:?}", physical.width, physical.height, app.display);
    println!("{} photos", app.model.borrow().photos.len());
    // Each part can also be run by itself, which is quicker.
    let part = std::env::var("PHOTOMAGIC_TEST").unwrap_or_default();
    if part == "many" {
        return many_photos(app, folder);
    }
    if part == "edit" {
        return edit_until_killed(app);
    }
    if part == "batch" {
        return batch::run(app, folder);
    }
    if part == "looks" {
        return looks::run(app, folder);
    }
    if part == "resizing" {
        return windows::resized_while_busy(app);
    }
    if part == "readme" {
        return readme::run(app, folder);
    }
    if part == "states" {
        return states::run(app, folder);
    }
    if part == "lists" {
        return states::lists(app, folder);
    }
    if part == "flows" {
        return flows::run(app, folder);
    }
    if part == "files" {
        return importing(app, folder);
    }
    if part == "damaged" {
        return damaged(app, folder);
    }
    let opened = Instant::now();
    command(app, Command::Develop)?;
    wait_until(app, "loading the first photo", |app| app.photo_ready())?;
    println!(
        "first photo: ready {:.0} ms after it was opened",
        opened.elapsed().as_secs_f64() * 1e3
    );
    // By itself, without anything being touched.
    app.draw()?;
    let start = Instant::now();
    let drawn = |app: &App| {
        let picture = app.ui.global::<ui::Adjust>().get_histogram().to_rgba8();
        picture.is_some_and(|p| p.as_slice().iter().any(|p| p.a > 0 && p.r.max(p.g).max(p.b) > 60))
    };
    while !drawn(app) {
        ensure!(start.elapsed() < Duration::from_secs(1), "there is no histogram");
        app.idle()?;
        std::thread::sleep(Duration::from_millis(2));
    }
    println!(
        "histogram: shown {:.0} ms after the photo, {:.0} ms after it was opened",
        start.elapsed().as_secs_f64() * 1e3,
        opened.elapsed().as_secs_f64() * 1e3
    );
    screenshot(app, folder, "01-develop")?;
    memory(app, "in Develop")?;
    if part == "retouch" {
        return retouch::run(app, folder);
    }
    if part == "lightroom" {
        return lightroom::run(app, folder);
    }
    if part == "merge" {
        return merging::run(app, folder);
    }
    if part == "models" {
        return assisted::run(app, folder);
    }
    if part == "sharing" {
        return sharing::run(app, folder);
    }
    if part == "windows" {
        return windows::run(app, folder);
    }
    if part == "rest" {
        return windows::everything_rests(app);
    }
    if part == "culling" {
        return assisted::culling(app, folder);
    }

    sliders(app, folder)?;
    presets(app, folder)?;
    history(app, folder)?;
    compare(app, folder)?;
    dialogs(app, folder)?;
    panels(app, folder)?;
    crop(app, folder)?;
    retouch::run(app, folder)?;
    export(app, folder)?;
    soft_proof(app, folder)?;
    hdr(app, folder)?;
    next_photo(app, folder)?;
    if part == "develop" {
        return Ok(());
    }
    library(app, folder)?;
    several(app, folder)?;
    culling(app, folder)?;
    choosing(app, folder)?;
    details(app, folder)?;
    collections(app, folder)?;
    importing(app, folder)?;
    saved(app)?;
    folders(app)?;
    many_photos(app, folder)?;
    println!("self-test passed");
    Ok(())
}

/// Opens every photo of a folder in which some are damaged, and tries to edit it.
fn damaged(app: &mut App, folder: &Path) -> Result<()> {
    let message = |app: &App| app.ui.global::<ui::Stage>().get_message().to_string();
    command(app, Command::Develop)?;
    let (mut whole, mut broken) = (0, 0);
    let count = app.model.borrow().photos.len();
    for index in 0..count {
        app.model.borrow_mut().go_to(index);
        app.act()?;
        wait_until(app, "a photo or a reason", |a| a.photo_ready() || !message(a).is_empty())?;
        let is_whole = app.photo_ready();
        if !is_whole {
            println!("{}", message(app));
        }
        command(app, Command::AutoTone)?;
        command(app, Command::Before)?;
        command(app, Command::Before)?;
        let count = if is_whole { &mut whole } else { &mut broken };
        *count += 1;
        if *count == 1 {
            screenshot(app, folder, if is_whole { "141-whole" } else { "140-damaged" })?;
        }
    }
    println!("{whole} photos can be edited, {broken} cannot");
    command(app, Command::Library)?;
    screenshot(app, folder, "142-grid-of-damaged")
}

/// Holds a number key and scrolls over the photo, as if there were no panel.
fn speed_edit(app: &mut App, folder: &Path) -> Result<()> {
    let before = settings(app);
    let position =
        at(app.ui.get_photo_x() + 300.0, app.ui.get_photo_y() + app.ui.get_photo_height() / 2.0);
    app.ui_window.send(UiEvent::PointerMoved { position });
    app.ui_window.send(UiEvent::KeyPressed { text: "3".into() });
    let mut frames = Samples::new("holding a number key and scrolling");
    for _ in 0..20 {
        app.wait_for_frame();
        std::thread::sleep(Duration::from_millis(17));
        frames.time(|| {
            let (delta_x, delta_y) = (0.0, -40.0);
            app.ui_window.send(UiEvent::PointerScrolled { position, delta_x, delta_y });
            app.draw()?;
            app.wait_for_frame();
            Ok(())
        })?;
    }
    frames.report();
    screenshot(app, folder, "02-speed-edit")?;
    app.ui_window.send(UiEvent::KeyReleased { text: "3".into() });
    settle(app)?;
    let now = settings(app).highlights;
    ensure!((now - before.highlights + 66.7).abs() < 2.0, "scrolling made the highlights {now}");
    let stars = |app: &App| {
        let model = app.model.borrow();
        let photo = model.current().and_then(|id| model.library.photo(id));
        photo.map(|photo| photo.rating)
    };
    ensure!(stars(app) == Some(0), "a held key gave stars");
    command(app, Command::Undo)?;
    ensure!(settings(app) == before, "it takes more than one step to undo");
    key(app, "3");
    settle(app)?;
    ensure!(stars(app) == Some(3), "a tap does not give stars any more");
    key(app, "0");
    settle(app)
}

fn sliders(app: &mut App, folder: &Path) -> Result<()> {
    speed_edit(app, folder)?;
    drag_slider(app, Slider::Exposure, "exposure")?;
    let exposure = settings(app).exposure;
    ensure!(exposure != 0.0, "dragging did not move the slider");

    // The menu's undo and redo, and the whole drag as one step.
    command(app, Command::Undo)?;
    ensure!(settings(app) == Settings::default(), "undo did not undo the drag");
    command(app, Command::Redo)?;
    ensure!(settings(app).exposure == exposure, "redo did not bring it back");

    // Type a value: click the number, replace it, press Return.
    let (x, y) = slider_at(app, Slider::Shadows)?;
    let number = (window_width(app) - 24.0, y - 10.0);
    click(app, number.0, number.1)?;
    for letter in "42g".chars() {
        key(app, letter);
    }
    screenshot(app, folder, "02-typing")?;
    ensure!(app.model.borrow().screen == Screen::Develop, "typing triggered a shortcut");
    key(app, Key::Backspace);
    key(app, Key::Return);
    settle(app)?;
    ensure!(settings(app).shadows == 42.0, "typed value gave {}", settings(app).shadows);
    key(app, "j");
    settle(app)?;
    ensure!(app.model.borrow().warnings.highlights, "the keyboard did not return to the photo");
    screenshot(app, folder, "03-clipping")?;
    key(app, "j");

    // Clicking somewhere else keeps what was typed.
    click(app, number.0, number.1)?;
    key(app, "7");
    let photo = (app.ui.get_photo_x() + 40.0, app.ui.get_photo_y() + 4.0);
    click(app, photo.0, photo.1)?;
    ensure!(settings(app).shadows == 7.0, "clicking away lost the typed value");

    // Scrolling the panel must not touch the sliders.
    app.model.borrow_mut().open_sections = Section::ALL.into();
    settle(app)?;
    let (before, top) = (settings(app), app.ui.get_sections_y());
    let position = at(x, y);
    app.ui_window.send(UiEvent::PointerMoved { position });
    app.ui_window.send(UiEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -200.0 });
    settle(app)?;
    ensure!(settings(app) == before, "scrolling the panel changed a slider");
    ensure!(app.ui.get_sections_y() < top - 100.0, "the panel did not scroll");
    app.ui_window.send(UiEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 9000.0 });
    settle(app)?;
    app.model.borrow_mut().open_sections = Section::usual();

    // White balance: W, then click the middle of the photo.
    key(app, "w");
    let middle = (app.ui.get_photo_width() / 2.0, app.ui.get_photo_height() / 2.0);
    click(app, app.ui.get_photo_x() + middle.0, app.ui.get_photo_y() + middle.1)?;
    let light = settings(app).white_balance.context("the picker did nothing")?;
    println!("picker: {:.0} K, tint {:+.0}", light.kelvin, light.tint);
    ensure!(app.model.borrow().tool == Tool::None, "the picker stayed on");
    app.model.borrow_mut().use_light(0);
    settle(app)?;

    // A curve and a few more adjustments.
    {
        let mut model = app.model.borrow_mut();
        let row = Slider::index;
        model.row_type(row(Slider::Exposure), "0.3");
        model.row_type(row(Slider::Highlights), "-60");
        model.row_type(row(Slider::Clarity), "25");
        model.row_type(row(Slider::Vibrance), "30");
        model.curve_press(0.25, 0.25);
        model.curve_drag(0.25, 0.3);
        model.let_go();
    }
    screenshot(app, folder, "04-edited")?;

    // The slowest things to change, with everything else in use.
    drag_slider(app, Slider::Texture, "texture")?;
    command(app, Command::Undo)
}

/// Drags a slider exactly as a hand would, and times it.
fn drag_slider(app: &mut App, slider: Slider, name: &str) -> Result<()> {
    let (x, y) = slider_at(app, slider)?;
    app.ui_window.send(UiEvent::PointerMoved { position: at(x, y) });
    app.ui_window.send(UiEvent::PointerPressed { position: at(x, y), button: LEFT });
    let mut work = Samples::new("slider: event, interface, photo, GPU done");
    let mut submit = Samples::new("slider: event to frame handed over (vsync)");
    for i in 0..200 {
        let position = at(x + (i as f32 * 0.07).sin() * 60.0, y);
        if i % 2 == 0 {
            // Wait out the display first, so only our own work is timed.
            app.wait_for_frame();
            std::thread::sleep(Duration::from_millis(17));
            work.time(|| {
                app.ui_window.send(UiEvent::PointerMoved { position });
                app.draw()?;
                app.wait_for_frame();
                Ok(())
            })?;
        } else {
            submit.time(|| {
                app.ui_window.send(UiEvent::PointerMoved { position });
                app.draw()
            })?;
        }
        app.idle()?;
    }
    println!("dragging {name}:");
    work.report();
    submit.report();
    app.ui_window.send(UiEvent::PointerReleased { position: at(x, y), button: LEFT });
    settle(app)
}

fn presets(app: &mut App, folder: &Path) -> Result<()> {
    let before = settings(app);
    command(app, Command::PresetPanel)?;
    let rows = app.ui.global::<ui::Browse>().get_presets();
    let row = rows.iter().position(|r| !r.is_group).context("there are no presets")?;
    let count = rows.row_count();
    let (x, y) = list_row(app, row);

    // Resting on one shows it, moving away puts the photo back.
    let mut hover = Samples::new("resting on a preset: first frame");
    app.wait_for_frame();
    hover.time(|| {
        app.ui_window.send(UiEvent::PointerMoved { position: at(x, y) });
        app.idle()?;
        app.draw()?;
        app.wait_for_frame();
        Ok(())
    })?;
    hover.report();
    settle(app)?;
    ensure!(app.model.borrow().shown() != before, "resting on a preset did not show it");
    ensure!(settings(app) == before, "resting on a preset changed the photo");
    screenshot(app, folder, "05-preset-shown")?;
    app.ui_window.send(UiEvent::PointerMoved { position: at(500.0, 300.0) });
    settle(app)?;
    ensure!(app.model.borrow().shown() == before, "the preset stayed after moving away");

    click(app, x, y)?;
    ensure!(settings(app) != before, "clicking a preset did not apply it");
    screenshot(app, folder, "06-preset-applied")?;
    command(app, Command::Undo)?;
    ensure!(settings(app) == before, "undo did not take the preset off");

    // Star it, then use its shortcut.
    click(app, 18.0, y)?;
    let starred = app.model.borrow().presets.favourites().len();
    ensure!(starred == 1, "clicking the star did not make it a favourite");
    app.ui_window.send_shortcut("1", false, true, false);
    settle(app)?;
    ensure!(settings(app) != before, "the shortcut of the first favourite did nothing");
    command(app, Command::Undo)?;

    // Search narrows the list, and Escape gives the keyboard back.
    click(app, 110.0, app.ui.get_list_y() - 20.0)?;
    type_text(app, "film")?;
    let found = app.ui.global::<ui::Browse>().get_presets().row_count();
    ensure!((1..count).contains(&found), "searching found {found} of {count}");
    // Looking at another tab must not lose what was typed.
    command(app, Command::HistoryPanel)?;
    command(app, Command::PresetPanel)?;
    ensure!(app.ui.global::<ui::Browse>().get_search_text() == "film", "the search was lost");
    app.model.borrow_mut().preset_search.clear();
    let photo = (app.ui.get_photo_x() + 40.0, app.ui.get_photo_y() + 4.0);
    click(app, photo.0, photo.1)?;

    // Choose from pictures.
    let start = Instant::now();
    command(app, Command::BrowsePresets)?;
    wait_until(app, "drawing the presets", |app| !app.model.borrow().dirty)?;
    println!("browser: first screen of presets in {:.0} ms", start.elapsed().as_secs_f64() * 1e3);
    screenshot(app, folder, "07-browser")?;
    memory(app, "browsing presets")?;
    let [cx, cy, cw, ch] = {
        let model = app.model.borrow();
        model.browse_rows().rect(1).map(|v| v / model.scale)
    };
    let origin = (app.ui.get_photo_x(), app.ui.get_photo_y());
    click(app, origin.0 + cx + cw / 2.0, origin.1 + cy + ch / 2.0)?;
    ensure!(app.model.borrow().browse.is_none(), "choosing a picture did not close the browser");
    ensure!(settings(app) != before, "choosing a picture did not apply the preset");
    command(app, Command::Undo)?;
    command(app, Command::BrowseProfiles)?;
    wait_until(app, "drawing the profiles", |app| !app.model.borrow().dirty)?;
    screenshot(app, folder, "08-profiles")?;
    key(app, Key::Escape);
    settle(app)?;
    ensure!(settings(app) == before, "looking at profiles changed the photo");

    // A preset from Lightroom, dropped onto the window.
    let file = folder.join("Dropped.xmp");
    std::fs::write(&file, DROPPED)?;
    app.import(std::slice::from_ref(&file));
    settle(app)?;
    let model = app.model.borrow();
    let found = model.presets.entries().iter().find(|e| e.preset.name == "Dropped look");
    let applied = found.context("the preset was not imported")?.preset.apply(&before, 1.0, None);
    ensure!(applied.exposure == 0.5, "the imported preset has the wrong exposure");
    drop(model);
    many_presets(app, folder)
}

/// Collections of several hundred presets are common, and must not slow
/// anything down.
fn many_presets(app: &mut App, folder: &Path) -> Result<()> {
    const COUNT: usize = 500;
    let looks = folder.join("Many looks");
    std::fs::create_dir_all(&looks)?;
    for i in 0..COUNT {
        let text = DROPPED
            .replace("Dropped look", &format!("Look {i:03}"))
            .replace("+0.50", &format!("{:.2}", i as f32 / COUNT as f32));
        std::fs::write(looks.join(format!("{i:03}.xmp")), text)?;
    }
    let start = Instant::now();
    app.import(std::slice::from_ref(&looks));
    settle(app)?;
    let count = app.model.borrow().presets.entries().len();
    ensure!(count > COUNT, "only {count} presets after importing {COUNT}");
    println!("import {COUNT} presets in {:.0} ms", start.elapsed().as_secs_f64() * 1e3);

    let before = settings(app);
    let mut hover = Samples::new("moving over a long list of presets");
    for i in 0..20 {
        let (x, y) = list_row(app, 4 + i % 10);
        app.wait_for_frame();
        hover.time(|| {
            app.ui_window.send(UiEvent::PointerMoved { position: at(x, y) });
            app.idle()?;
            app.draw()?;
            app.wait_for_frame();
            Ok(())
        })?;
    }
    hover.report();
    app.ui_window.send(UiEvent::PointerMoved { position: at(500.0, 300.0) });
    settle(app)?;
    let start = Instant::now();
    command(app, Command::BrowsePresets)?;
    wait_until(app, "drawing the presets", |app| !app.model.borrow().dirty)?;
    println!("browser: first screen of many in {:.0} ms", start.elapsed().as_secs_f64() * 1e3);
    key(app, Key::Escape);
    settle(app)?;
    ensure!(settings(app) == before, "looking at presets changed the photo");
    Ok(())
}

const DROPPED: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
    crs:PresetType="Normal" crs:Version="15.0" crs:ProcessVersion="15.4" crs:Exposure2012="+0.50">
   <crs:Name><rdf:Alt><rdf:li xml:lang="x-default">Dropped look</rdf:li></rdf:Alt></crs:Name>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#;

fn history(app: &mut App, folder: &Path) -> Result<()> {
    let now = settings(app);
    command(app, Command::NewSnapshot)?;
    screenshot(app, folder, "09-history")?;
    let steps = app.ui.global::<ui::Browse>().get_steps().row_count();
    ensure!(steps > 3, "the history is empty");
    app.ui.global::<ui::Browse>().invoke_go_to(steps as i32 - 1);
    settle(app)?;
    ensure!(settings(app) == Settings::default(), "the first step is not the original");
    app.ui.global::<ui::Browse>().invoke_use_snapshot(0);
    settle(app)?;
    ensure!(settings(app) == now, "the snapshot is not how the photo was");
    Ok(())
}

fn compare(app: &mut App, folder: &Path) -> Result<()> {
    command(app, Command::Before)?;
    screenshot(app, folder, "10-before")?;
    command(app, Command::SideBySide)?;
    screenshot(app, folder, "11-side-by-side")?;
    command(app, Command::Zoom)?;
    screenshot(app, folder, "12-side-by-side-zoomed")?;
    memory(app, "comparing, zoomed in")?;
    command(app, Command::Zoom)?;
    command(app, Command::SideBySide)?;
    if app.model.borrow().photos.len() > 1 {
        command(app, Command::Reference)?;
        command(app, Command::NextPhoto)?;
        wait_until(app, "loading the next photo", |app| app.photo_ready())?;
        screenshot(app, folder, "13-reference")?;
        command(app, Command::Reference)?;
        command(app, Command::PreviousPhoto)?;
        wait_until(app, "loading the photo again", |app| app.photo_ready())?;
    }
    Ok(())
}

fn dialogs(app: &mut App, folder: &Path) -> Result<()> {
    let open = |app: &App| app.model.borrow().dialog.clone();
    command(app, Command::Palette)?;
    type_text(app, "grain am")?;
    screenshot(app, folder, "14-palette")?;
    key(app, Key::Return);
    settle(app)?;
    ensure!(open(app).is_none(), "Return did not choose from the list");
    key(app, Key::UpArrow);
    settle(app)?;
    ensure!(settings(app).grain_amount == 1.0, "the slider that was found is not selected");
    screenshot(app, folder, "15-found-slider")?;
    command(app, Command::Undo)?;

    command(app, Command::Shortcuts)?;
    screenshot(app, folder, "16-shortcuts")?;
    key(app, Key::Escape);
    settle(app)?;
    ensure!(open(app).is_none(), "Escape did not close the shortcuts");

    command(app, Command::NewPreset)?;
    type_text(app, "My look")?;
    screenshot(app, folder, "17-new-preset")?;
    key(app, Key::Return);
    settle(app)?;
    let saved = app.model.borrow().presets.find("My presets/My look").is_some();
    ensure!(saved && open(app).is_none(), "the new preset was not saved");

    // Shortcuts are for the photo again.
    key(app, "j");
    settle(app)?;
    ensure!(app.model.borrow().warnings.highlights, "the keyboard did not return to the photo");
    key(app, "j");
    settle(app)
}

/// Every section, the lighter theme and no panels at all.
fn panels(app: &mut App, folder: &Path) -> Result<()> {
    let sections = [
        ("18-curve", vec![Section::Curve, Section::Mixer]),
        ("19-colour", vec![Section::PointColour, Section::Grading]),
        ("20-detail", vec![Section::Detail, Section::Lens, Section::Transform]),
        ("21-effects", vec![Section::Effects, Section::Calibration]),
    ];
    let pick = {
        let model = app.model.borrow();
        [model.pane()[0] / 2.0, model.pane()[1] / 2.0].map(|v| v / model.scale)
    };
    command(app, Command::PickColour)?;
    let origin = (app.ui.get_photo_x(), app.ui.get_photo_y());
    click(app, origin.0 + pick[0], origin.1 + pick[1])?;
    ensure!(settings(app).point_colours.len() == 1, "no colour was picked");
    for (name, open) in sections {
        app.model.borrow_mut().open_sections = open.into_iter().collect();
        screenshot(app, folder, name)?;
    }
    command(app, Command::Undo)?;
    app.model.borrow_mut().open_sections = Section::usual();
    app.model.borrow_mut().left_tab = LeftTab::Presets;
    command(app, Command::Theme)?;
    screenshot(app, folder, "22-light")?;
    command(app, Command::Theme)?;
    let width = app.ui.get_photo_width();
    key(app, Key::Tab);
    settle(app)?;
    ensure!(app.ui.get_photo_width() > width + 400.0, "Tab did not hide the side panels");
    screenshot(app, folder, "23-no-panels")?;
    key(app, Key::Tab);
    app.model.borrow_mut().left_tab = LeftTab::Library;
    settle(app)
}

fn crop(app: &mut App, folder: &Path) -> Result<()> {
    let frame = |model: &Model| model.crop_frame().map(|f| f.map(|v| v / model.scale));
    key(app, "r");
    settle(app)?;
    ensure!(app.ui.global::<ui::Stage>().get_cropping(), "R did not start cropping");

    ensure!(
        app.ui.global::<ui::Adjust>().get_ratio() == 1,
        "an uncropped photo should start as Original"
    );

    // Choose a square, the third shape in the list.
    let width = window_width(app);
    click(app, width - 200.0, app.ui.get_ratio_y())?;
    screenshot(app, folder, "24-popup")?;
    click(app, width - 200.0, app.ui.get_ratio_y() + 15.0 + 4.0 + 26.0 * 2.5)?;
    let [_, _, w, h] = frame(&app.model.borrow()).context("no crop frame")?;
    ensure!((w - h).abs() < 1.0, "the list did not make the crop square: {w} x {h}");

    // Drag the top left corner in, then straighten by dragging outside.
    let origin = (app.ui.get_photo_x(), app.ui.get_photo_y());
    let [x, y, w, h] = frame(&app.model.borrow()).context("no crop frame")?;
    let corner = (origin.0 + x, origin.1 + y);
    drag(app, corner, (corner.0 + 80.0, corner.1 + 80.0))?;
    let [x2, _, w2, h2] = frame(&app.model.borrow()).context("no crop frame")?;
    ensure!((x2 - x - 80.0).abs() < 2.0, "the corner did not follow the hand: {x} to {x2}");
    ensure!((w2 - h2).abs() < 1.0 && w2 < w && h2 < h, "the crop lost its shape");
    let right = (origin.0 + x2 + w2 + 40.0, origin.1 + y + h / 2.0);
    drag(app, right, (right.0, right.1 + 20.0))?;
    let angle = settings(app).crop.map_or(0.0, |c| c.angle);
    ensure!(angle != 0.0, "dragging outside the frame did not straighten");
    screenshot(app, folder, "25-crop")?;
    key(app, Key::Return);
    settle(app)?;
    ensure!(app.model.borrow().tool == Tool::None, "Return did not finish cropping");
    println!("crop: {:?}", settings(app).crop);
    screenshot(app, folder, "26-cropped")
}

fn export(app: &mut App, folder: &Path) -> Result<()> {
    command(app, Command::Export)?;
    screenshot(app, folder, "27-export")?;
    ensure!(app.model.borrow().dialog == Some(Dialog::Export), "the export panel did not open");
    app.model.borrow_mut().export.folder = Some(folder.join("exports"));
    let start = Instant::now();
    app.model.borrow_mut().export_scope = ExportScope::ThisPhoto;
    app.ui.global::<ui::Exporting>().invoke_export();
    app.act()?;
    wait_until(app, "exporting", |app| !app.is_exporting())?;
    let path = app.last_export.clone().context("nothing was exported")?;
    let (width, height) = image::image_dimensions(&path)?;
    println!(
        "export: {width}x{height}, {} KB, in {:.0} ms",
        std::fs::metadata(&path)?.len() / 1024,
        start.elapsed().as_secs_f64() * 1000.0
    );
    ensure!(width.abs_diff(height) <= 1, "the exported crop is not square");
    screenshot(app, folder, "28-exported")?;

    // Two presets at once, which wait until they may go on.
    command(app, Command::Export)?;
    let exporting = || app.ui.global::<ui::Exporting>();
    exporting().invoke_choose_preset(1);
    exporting().invoke_tick_preset(1);
    exporting().invoke_tick_preset(4);
    app.act()?;
    screenshot(app, folder, "28b-export-presets")?;
    app.pause_exports();
    app.model.borrow_mut().export_scope = ExportScope::ThisPhoto;
    app.ui.global::<ui::Exporting>().invoke_export();
    app.act()?;
    screenshot(app, folder, "28c-export-paused")?;
    ensure!(app.is_exporting() && app.exported_files() == 0, "exports did not wait");
    app.pause_exports();
    wait_until(app, "exporting", |app| !app.is_exporting())?;
    let status = app.ui.get_status();
    ensure!(status.starts_with("2 files exported"), "two presets at once: {status}");
    let tiff = app.last_export.clone().context("nothing was exported")?;
    ensure!(tiff.extension().is_some_and(|e| e == "tif"), "the last one is not a TIFF");
    app.model.borrow_mut().exports.ticked.clear();
    Ok(())
}

fn soft_proof(app: &mut App, folder: &Path) -> Result<()> {
    command(app, Command::SoftProof)?;
    let plain = app.screenshot()?;
    let ui = app.ui.clone_strong();
    let proofing = || ui.global::<ui::Proofing>();
    // To the printer's profile that every Mac has, if this is one.
    let printer = Path::new("/System/Library/ColorSync/Profiles/Generic CMYK Profile.icc");
    if printer.exists() {
        app.model.borrow_mut().proof.space = pm_export::ColourSpace::Profile(printer.into());
        app.model.borrow_mut().dirty = true;
        proofing().invoke_toggle_paper();
    }
    let start = Instant::now();
    screenshot(app, folder, "29-proof")?;
    println!("soft proof: {:.0} ms, screenshot included", start.elapsed().as_secs_f64() * 1000.0);
    proofing().invoke_toggle_marks();
    screenshot(app, folder, "29b-proof-marks")?;
    ensure!(app.screenshot()? != plain, "the proof looks like the photo");
    command(app, Command::SoftProof)?;
    ensure!(!app.model.borrow().is_proofing(), "the proof did not close");
    Ok(())
}

/// Pictures of the screen hold nothing brighter than white, so this looks at what
/// is behind them too.
fn hdr(app: &mut App, folder: &Path) -> Result<()> {
    let plain = app.brightest()?;
    let before = settings(app);
    // Not every photo has something bright in it.
    app.model.borrow_mut().edit("HDR", "", |s| (s.hdr, s.exposure) = (2.0, 3.0));
    settle(app)?;
    // The screen takes a moment to make room.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        app.idle()?;
        app.draw()?;
        std::thread::sleep(Duration::from_millis(20));
    }
    screenshot(app, folder, "29c-hdr")?;
    let headroom = app.model.borrow().headroom;
    let bright = app.brightest()?;
    let most = app.screen_range().most;
    println!("HDR: the screen has room for {headroom:.2} stops now, {most:.2} at best");
    println!("HDR: brightest {plain:.2}, now {bright:.2}");
    ensure!(plain <= 1.0 && (bright > 1.0) == (headroom > 0.05), "HDR does not follow the screen");
    ensure!(app.is_bright() == (most > 0.1), "the window is not set up for the screen");
    if most > 0.1 {
        // However bright the screen is set, see what would be drawn with more room.
        app.model.borrow_mut().headroom = 1.0;
        app.model.borrow_mut().dirty = true;
        app.draw()?;
        let bright = app.brightest()?;
        println!("HDR: brightest {bright:.2} with room for one stop");
        ensure!(bright > 1.05, "highlights do not shine");
    }
    app.model.borrow_mut().edit("HDR", "", |s| *s = before);
    settle(app)?;
    ensure!(app.brightest()? <= 1.0, "HDR did not end");
    Ok(())
}

fn next_photo(app: &mut App, folder: &Path) -> Result<()> {
    if app.model.borrow().photos.len() > 1 {
        for (name, direction) in [
            ("next photo (starts another load)", Key::RightArrow),
            ("back again (nothing to load)", Key::LeftArrow),
            ("next photo (starts another load)", Key::RightArrow),
            ("back again (nothing to load)", Key::LeftArrow),
            ("next photo (starts another load)", Key::RightArrow),
        ] {
            wait_until(app, "loading ahead", |app| app.neighbours_ready())?;
            std::thread::sleep(Duration::from_millis(500));
            app.wait_for_frame();
            let mut switch = Samples::new(name);
            switch.time(|| {
                key(app, direction);
                app.act()?;
                app.draw()?;
                app.wait_for_frame();
                Ok(())
            })?;
            ensure!(app.photo_ready(), "the photo was not preloaded");
            switch.report();
        }
        wait_until(app, "loading ahead", |app| app.neighbours_ready())?;
        ensure!(settings(app) == Settings::default(), "an edit leaked onto the next photo");
    }
    key(app, "z");
    screenshot(app, folder, "29-zoomed")?;
    memory(app, "zoomed in, neighbours loaded")?;
    key(app, "z");
    settle(app)
}

fn library(app: &mut App, folder: &Path) -> Result<()> {
    key(app, "g");
    app.idle()?;
    app.draw()?;
    let time = wait_until(app, "loading thumbnails", |app| app.blank_cells == 0)?;
    println!("library: first screen of thumbnails in {:.0} ms", time.as_secs_f64() * 1000.0);
    // Give the screens above and below time to load too.
    for _ in 0..20 {
        settle(app)?;
    }
    screenshot(app, folder, "30-library")?;
    memory(app, "in the library")?;
    if app.model.borrow().photos.len() > 6 {
        // One in the second row, or else the last one.
        let (cell, wanted) = {
            let model = app.model.borrow();
            let rows = model.grid_rows();
            let below = rows.across(0, 1, model.area.0 / 2.0).unwrap_or(rows.len() - 1);
            let [x, y, w, h] = rows.rect(below);
            let unit = |v: f32| v / model.scale;
            ((unit(x + w / 2.0), unit(y + h / 2.0 - model.scroll)), below)
        };
        click(app, app.ui.get_photo_x() + cell.0, app.ui.get_photo_y() + cell.1)?;
        ensure!(app.model.borrow().index == wanted, "clicking chose the wrong photo");
    }
    let rows = app.ui.global::<ui::Sources>().get_rows();
    ensure!(rows.iter().any(|r| r.current && r.count > 0), "the open folder is not in the list");
    Ok(())
}

/// Settings from one photo go to every selected one, and come back off again.
fn several(app: &mut App, folder: &Path) -> Result<()> {
    let count = app.model.borrow().photos.len();
    if count < 3 {
        return Ok(());
    }
    app.model.borrow_mut().show_screen(Screen::Grid);
    let histogram = |app: &App| {
        app.ui.global::<ui::Adjust>().get_histogram().to_rgba8().map(|p| p.as_bytes().to_vec())
    };
    settle(app)?;
    let other = histogram(app);
    app.model.borrow_mut().actions.push(crate::model::Action::Show(0));
    app.act()?;
    wait_until(app, "measuring it in the library", |app| histogram(app) != other)?;
    app.model.borrow_mut().copy(&[pm_edit::Group::Light]);
    command(app, Command::SelectAll)?;
    let start = Instant::now();
    command(app, Command::PasteSettings)?;
    let light = settings(app).highlights;
    wait_until(app, "changing every photo", |app| {
        let model = app.model.borrow();
        // Those that were rejected further up are left out.
        let mut meant = model.photos.iter().filter(|id| !model.is_rejected(**id));
        meant.all(|id| model.settings_of(*id).highlights == light)
    })?;
    println!("paste to {count} photos in {:.0} ms", start.elapsed().as_secs_f64() * 1000.0);
    screenshot(app, folder, "31-selected")?;
    command(app, Command::Undo)?;
    let edited = app.model.borrow().edited().len();
    ensure!(edited == 1, "undo did not take it back from every photo: {edited} are edited");
    command(app, Command::SelectNone)
}

/// Rating, flagging, comparing and surveying, all from the keyboard.
fn culling(app: &mut App, folder: &Path) -> Result<()> {
    if app.model.borrow().photos.len() < 6 {
        return Ok(());
    }
    app.model.borrow_mut().actions.push(crate::model::Action::Show(1));
    settle(app)?;
    for (letter, wanted) in [("3", 1), ("p", 1), ("8", 1)] {
        key(app, letter);
        settle(app)?;
        ensure!(app.model.borrow().index == wanted, "{letter} moved to another photo");
    }
    let marks = |app: &App, index: usize| {
        let model = app.model.borrow();
        let photo = model.library.photo(model.photos[index]).cloned();
        photo.map(|p| (p.rating, p.flag, p.label as u8)).unwrap_or_default()
    };
    ensure!(marks(app, 1) == (3, Flag::Picked, 3), "the keys gave {:?}", marks(app, 1));

    // Clicking a star under a thumbnail.
    let at = {
        let model = app.model.borrow();
        let [x, y, w, h] = model.grid_rows().rect(2).map(|v| v / model.scale);
        // The fourth star, in the middle of the strip below the picture.
        let star = x + (5.0 + 3.0 * 12.0) * pm_engine::mark_unit(w, h, 1.0);
        (star, y - model.scroll / model.scale + h + FRAME + FOOTER / 2.0)
    };
    // It does not have to be selected first.
    click(app, app.ui.get_photo_x() + at.0, app.ui.get_photo_y() + at.1)?;
    ensure!(app.model.borrow().index == 2, "clicking a star did not select the photo");
    ensure!(marks(app, 2).0 == 4, "clicking the fourth star gave {}", marks(app, 2).0);
    screenshot(app, folder, "33-marks")?;

    key(app, "e");
    settle(app)?;
    wait_until(app, "loading the photo", |app| app.photo_ready())?;
    app.model.borrow_mut().show_info = true;
    wait_until(app, "loading the filmstrip", |app| app.photo_ready())?;
    screenshot(app, folder, "34-photo")?;
    app.model.borrow_mut().show_info = false;

    // Quickly through photos, as when picking the good ones.
    let mut skim = Samples::new("next photo in the library: key to GPU done");
    for _ in 0..12 {
        std::thread::sleep(Duration::from_millis(250));
        app.idle()?;
        app.draw()?;
        app.wait_for_frame();
        skim.time(|| {
            key(app, Key::RightArrow);
            app.act()?;
            app.idle()?;
            app.draw()?;
            app.wait_for_frame();
            Ok(())
        })?;
        settle(app)?;
    }
    skim.report();

    key(app, "c");
    settle(app)?;
    wait_until(app, "loading both photos", |app| app.photo_ready() && app.neighbours_ready())?;
    ensure!(matches!(app.model.borrow().compare, Compare::Reference(_)), "C did not compare");
    screenshot(app, folder, "35-compare")?;
    key(app, "n");
    settle(app)?;
    wait_until(app, "loading the survey", |app| app.blank_cells == 0)?;
    screenshot(app, folder, "36-survey")?;
    key(app, Key::Escape);
    settle(app)?;
    ensure!(app.model.borrow().screen == Screen::Grid, "Escape did not go back to the grid");

    // A virtual copy next to the photo, and a stack of them.
    command(app, Command::SelectNone)?;
    let before = app.model.borrow().photos.len();
    command(app, Command::VirtualCopy)?;
    ensure!(app.model.borrow().photos.len() == before + 1, "no virtual copy appeared");
    command(app, Command::Undo)?;
    ensure!(app.model.borrow().photos.len() == before, "undo did not take the copy away");
    Ok(())
}

/// Finding photos again.
fn choosing(app: &mut App, folder: &Path) -> Result<()> {
    let count = app.model.borrow().photos.len();
    if count < 6 {
        return Ok(());
    }
    if !app.model.borrow().filter_bar {
        command(app, Command::FilterBar)?;
    }
    app.ui.global::<ui::Filters>().invoke_set_stars(3);
    settle(app)?;
    let shown = app.model.borrow().photos.len();
    // Two from just now, and perhaps some that another app had rated.
    ensure!((2..count).contains(&shown), "{shown} photos have three stars or more");
    let all_good = {
        let model = app.model.borrow();
        model.photos.iter().all(|p| model.library.photo(*p).is_some_and(|p| p.rating >= 3))
    };
    ensure!(all_good, "the filter lets photos with fewer stars through");
    app.ui.global::<ui::Filters>().invoke_toggle_columns();
    screenshot(app, folder, "37-filter")?;
    app.ui.global::<ui::Filters>().invoke_toggle_columns();
    key(app, Key::Escape);
    settle(app)?;
    ensure!(app.model.borrow().photos.len() == shown, "Escape took the filter away");
    app.ui.global::<ui::Filters>().invoke_clear();
    settle(app)?;
    ensure!(app.model.borrow().photos.len() == count, "clearing the filter left some out");

    // Typing goes to the search field, not to the shortcuts.
    let name = {
        let model = app.model.borrow();
        model.name_of(model.photos[count / 2])
    };
    let stem = name.split('.').next().unwrap_or_default().to_owned();
    command(app, Command::Find)?;
    type_text(app, &stem.to_lowercase())?;
    let shown = app.model.borrow().photos.len();
    ensure!((1..count).contains(&shown), "looking for one name found {shown} of {count}");
    app.model.borrow_mut().change_filter(|f| *f = Default::default());
    app.ui.invoke_focus_photo();
    command(app, Command::FilterBar)
}

/// Keywords and words, typed into the panel on the right.
fn details(app: &mut App, folder: &Path) -> Result<()> {
    app.ui.global::<ui::Details>().invoke_add("Kea > Birds, Christmas".into());
    app.ui.global::<ui::Details>().invoke_write(0, "A kea".into());
    app.ui.global::<ui::Details>().invoke_written();
    screenshot(app, folder, "38-details")?;
    let model = app.model.borrow();
    let id = model.current().context("no photo is chosen")?;
    let photo = model.library.photo(id).context("the photo is gone")?;
    ensure!(photo.keywords.len() == 2, "it has {} keywords", photo.keywords.len());
    ensure!(photo.words.title.to_string() == "A kea", "the title was not kept");
    drop(model);
    command(app, Command::Keywords)?;
    screenshot(app, folder, "39-keywords")?;
    key(app, Key::Escape);
    command(app, Command::Settings)?;
    screenshot(app, folder, "40-settings")?;
    key(app, Key::Escape);
    settle(app)
}

fn collections(app: &mut App, folder: &Path) -> Result<()> {
    let source = app.model.borrow().query.source.clone();
    let count = app.model.borrow().photos.len();
    app.model.borrow_mut().selection = (0..count.min(4)).collect();
    command(app, Command::NewCollection)?;
    type_text(app, "Favourites")?;
    screenshot(app, folder, "41-collection")?;
    key(app, Key::Return);
    settle(app)?;
    command(app, Command::NewSmartCollection)?;
    type_text(app, "Good ones")?;
    screenshot(app, folder, "42-rules")?;
    key(app, Key::Return);
    settle(app)?;
    let made = |app: &App, name: &str| {
        let model = app.model.borrow();
        model.library.collections().find(|c| c.name == name).cloned()
    };
    let favourites = made(app, "Favourites").context("the collection was not made")?;
    let inside = app.model.borrow().library.count(&Source::Collection(favourites.id));
    ensure!(inside == count.min(4), "the collection has {inside} photos");
    let smart = made(app, "Good ones").context("the smart collection was not made")?;
    ensure!(matches!(smart.kind, Kind::Smart(_)), "it is not a smart collection");

    // Click it in the list.
    app.model.borrow_mut().left_tab = LeftTab::Library;
    settle(app)?;
    let rows = app.model.borrow().source_rows();
    let row = rows.iter().position(|r| r.source == Some(Source::Collection(favourites.id)));
    app.ui.global::<ui::Sources>().invoke_choose(row.context("it is not in the list")? as i32);
    settle(app)?;
    ensure!(app.model.borrow().photos.len() == count.min(4), "choosing it did not show it");
    screenshot(app, folder, "43-in-collection")?;
    app.model.borrow_mut().browse_source(source, None);
    settle(app)
}

/// Copies a few photos into a new folder, by way of the import screen.
fn importing(app: &mut App, folder: &Path) -> Result<()> {
    let source = app.model.borrow().query.source.clone();
    let from = app.model.borrow().folder().context("no folder")?;
    let into = folder.join("imported");
    app.model.borrow_mut().look_in(from);
    let start = Instant::now();
    wait_until(app, "looking for photos", |app| !app.model.borrow().import.looking)?;
    let (found, ticked) = {
        let model = app.model.borrow();
        (model.import.found.len(), model.import.ticked.len())
    };
    println!("import: {found} photos looked at in {:.0} ms", start.elapsed().as_secs_f64() * 1e3);
    ensure!(ticked == 0, "{ticked} photos that are in the library already are ticked");
    wait_until(app, "loading what could be imported", |app| app.blank_cells == 0)?;
    app.model.borrow_mut().import.plan.handling = Handling::Copy;
    app.model.borrow_mut().import.plan.into = into.clone();
    app.model.borrow_mut().import.plan.keywords = "Imported".into();
    app.model.borrow_mut().import.ticked = (0..found.min(3)).collect();
    app.model.borrow_mut().dirty = true;
    screenshot(app, folder, "44-import")?;
    let start = Instant::now();
    app.ui.global::<ui::Importing>().invoke_start();
    app.act()?;
    settle(app)?;
    wait_until(app, "importing", |app| !app.is_importing())?;
    let time = start.elapsed().as_secs_f64();
    let here = app.model.borrow().photos.len();
    ensure!(here == found.min(3), "{here} photos arrived");
    let copies = pm_catalog::find_photos(&into, &|| false)?.photos;
    ensure!(copies.len() == here, "{} files were copied", copies.len());
    println!("import: {here} photos copied, checked and listed in {time:.1} s");
    wait_until(app, "loading them", |app| app.blank_cells == 0)?;
    screenshot(app, folder, "45-imported")?;
    elsewhere(app, folder, &copies)?;
    away(app, folder, &copies)?;
    app.model.borrow_mut().browse_source(source, None);
    settle(app)
}

/// What is on disk should be what was on screen.
fn saved(app: &mut App) -> Result<()> {
    let first = app.model.borrow().edited().first().copied().context("nothing is edited")?;
    let expected = app.model.borrow().settings_of(first);
    app.act()?;
    let saved = app.saved_edit(first)?.context("the edit was not saved")?;
    ensure!(saved == expected, "the edit on disk is not what was on screen");
    ensure!(expected != Settings::default(), "there was no edit to save");
    println!("autosave: the edit on disk matches the screen");
    Ok(())
}

/// Everything and back to the folder again, by clicking the list.
fn folders(app: &mut App) -> Result<()> {
    let (source, count) = {
        let model = app.model.borrow();
        (model.query.source.clone(), model.photos.len())
    };
    app.model.borrow_mut().left_tab = LeftTab::Library;
    settle(app)?;
    let row = |app: &App, wanted: &Source| {
        let rows = app.model.borrow().source_rows();
        rows.iter().position(|r| r.source.as_ref() == Some(wanted))
    };
    // Headings are a little higher than the other rows.
    let place = |app: &App, index: usize| {
        let rows = app.model.borrow().source_rows();
        let is_heading = |r: &&_| {
            matches!(
                r,
                crate::model::SourceRow {
                    kind: RowKind::FolderHeading | RowKind::CollectionHeading,
                    ..
                }
            )
        };
        let headings = rows[..index].iter().filter(is_heading).count();
        let (x, y) = list_row(app, index);
        (x, y + headings as f32 * 10.0)
    };
    let all = row(app, &Source::All).context("All Photos is not in the list")?;
    let (x, y) = place(app, all);
    click(app, x, y)?;
    let everything = app.model.borrow().photos.len();
    ensure!(app.model.borrow().query.source == Source::All, "clicking did not show everything");
    ensure!(everything >= count, "all photos are fewer than those of one folder");
    let index = row(app, &source).context("the folder is not listed")?;
    if index < 12 {
        let (x, y) = place(app, index);
        click(app, x, y)?;
    } else {
        app.model.borrow_mut().browse_source(source.clone(), None);
        settle(app)?;
    }
    ensure!(app.model.borrow().query.source == source, "clicking did not go back to the folder");
    ensure!(app.model.borrow().photos.len() == count, "coming back did not find the photos");
    println!("folders: {everything} photos in all, {count} in the folder");
    Ok(())
}

/// A copy for another app, and what that app does to it. `copies` are files that
/// this test made itself.
fn elsewhere(app: &mut App, folder: &Path, copies: &[std::path::PathBuf]) -> Result<()> {
    // It has to be a program that does nothing.
    let Some(nothing) =
        ["/usr/bin/true", "/bin/true"].map(Path::new).into_iter().find(|p| p.exists())
    else {
        return Ok(());
    };
    app.model.borrow_mut().editor = Some(nothing.into());
    let (photo, before) = {
        let model = app.model.borrow();
        (model.current().context("no photo")?, model.photos.len())
    };
    let source = app.model.borrow().library.path(photo).context("no path")?;
    ensure!(copies.contains(&source) && source.starts_with(folder), "this is not a copy");
    let start = Instant::now();
    command(app, Command::EditIn)?;
    app.act()?;
    wait_until(app, "making a copy for another app", |app| !app.is_exporting())?;
    settle(app)?;
    println!("another app: copy made in {:.0} ms", start.elapsed().as_secs_f64() * 1e3);
    let (new, path) = {
        let model = app.model.borrow();
        let new = model.current().context("no photo")?;
        ensure!(model.library.photo(new).is_some_and(|p| p.stack.is_some()), "it is in no stack");
        (new, model.library.path(new).context("no path")?)
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    ensure!(new != photo && name.ends_with("-Edit.tif"), "the copy is not on top: {name}");
    wait_until(app, "loading the copy", |app| app.blank_cells == 0)?;
    screenshot(app, folder, "45b-copy-for-another-app")?;

    // The other app turns everything around and saves.
    image::open(&path)?.fliph().save(&path)?;
    let old = app.model.borrow().library.file_of(new).context("no file")?.facts.content;
    app.check_folders();
    let content = |app: &App| app.model.borrow().library.file_of(new).map(|f| f.facts.content);
    wait_until(app, "seeing the change", |app| content(app) != Some(old))?;
    settle(app)?;
    wait_until(app, "loading it again", |app| app.blank_cells == 0)?;
    screenshot(app, folder, "45c-changed-by-another-app")?;

    // Back to how it was, with a picture without changes, which goes as it is.
    command(app, Command::EditIn)?;
    app.act()?;
    ensure!(!app.is_exporting(), "a finished picture was copied");
    std::fs::remove_file(&path)?;
    let mut model = app.model.borrow_mut();
    model.library.unstack(&[new, photo]);
    model.library.change(new, |p| p.removed = true);
    model.relist();
    ensure!(model.photos.len() == before, "the copy is still there");
    if let Some(at) = model.photos.iter().position(|p| *p == photo) {
        model.actions.push(crate::model::Action::Show(at));
    }
    drop(model);
    app.act()?;
    settle(app)
}

/// Sidecars next to photos, and working on a photo whose file is not there.
/// `copies` are files that this test made itself.
fn away(app: &mut App, folder: &Path, copies: &[std::path::PathBuf]) -> Result<()> {
    app.model.borrow_mut().library.set_setting("sidecars", "on");
    app.model.borrow_mut().rate(4, false);
    app.act()?;
    let id = app.model.borrow().current().context("no photo")?;
    let file = {
        let model = app.model.borrow();
        let file = model.library.file_of(id).context("no file")?.id;
        model.library.file_path(file).context("no path")?
    };
    ensure!(copies.contains(&file) && file.starts_with(folder), "this is not a copy");
    let sidecar = file.with_extension("xmp");
    let start = Instant::now();
    wait_until(app, "writing the sidecar", |_| sidecar.exists())?;
    let text = std::fs::read_to_string(&sidecar)?;
    ensure!(text.contains("Rating") && text.contains("Imported"), "the sidecar lacks something");
    println!("sidecar: written {:.1} s after the change", start.elapsed().as_secs_f64());

    command(app, Command::SmartPreviews)?;
    settle(app)?;
    let making = app.smart_waiting();
    ensure!(making <= 1, "{making} smart previews were asked for, not one");
    wait_until(app, "making a smart preview", |app| app.smart_waiting() == 0)?;
    // As when a drive is taken away.
    let elsewhere = file.with_extension("away");
    std::fs::rename(&file, &elsewhere)?;
    command(app, Command::Develop)?;
    wait_until(app, "loading the smart preview", |app| app.photo_ready())?;
    ensure!(app.shows_smart(), "this is not the smart preview");
    let (x, y) = slider_at(app, Slider::Exposure)?;
    drag(app, (x, y), (x + 25.0, y))?;
    screenshot(app, folder, "46-smart-preview")?;
    command(app, Command::Export)?;
    app.model.borrow_mut().export.folder = Some(folder.join("exports"));
    app.model.borrow_mut().export_scope = ExportScope::ThisPhoto;
    app.ui.global::<ui::Exporting>().invoke_export();
    app.act()?;
    wait_until(app, "exporting", |app| !app.is_exporting())?;
    screenshot(app, folder, "47-smart-exported")?;
    let status = app.ui.get_status();
    ensure!(status.starts_with("1 photo exported from its smart"), "a missing file: {status}");
    let size = image::image_dimensions(app.last_export.as_ref().context("nothing exported")?)?;
    println!("a missing file: edited and exported at {}x{}", size.0, size.1);
    std::fs::rename(&elsewhere, &file)?;
    app.model.borrow_mut().library.set_setting("sidecars", "off");
    command(app, Command::Library)?;
    settle(app)
}

/// Keeps editing and rating, and says what should be safe by now. Another
/// program ends this at any moment, and checks what is on disk.
fn edit_until_killed(app: &mut App) -> Result<()> {
    command(app, Command::Develop)?;
    wait_until(app, "loading the first photo", |app| app.photo_ready())?;
    let (x, y) = slider_at(app, Slider::Exposure)?;
    for turn in 1.. {
        let to = x + (turn as f32 * 0.7).sin() * 60.0;
        drag(app, (x, y), (to, y))?;
        app.model.borrow_mut().rate((turn % 5) as u8 + 1, false);
        app.act()?;
        app.idle()?;
        // As long as it takes to reach for the power button.
        std::thread::sleep(Duration::from_millis(30));
        let model = app.model.borrow();
        let id = model.current().context("no photo")?.0;
        let steps = model.open_document().map_or(0, |d| d.history.steps().len());
        println!("safe {steps} {id} {} {}", model.settings().exposure, turn % 5 + 1);
        use std::io::Write as _;
        std::io::stdout().flush()?;
    }
    Ok(())
}

/// The same with 50,000 photos. All but the first few hundred are virtual
/// copies, each of which has a thumbnail of its own.
fn many_photos(app: &mut App, folder: &Path) -> Result<()> {
    const COUNT: usize = 50_000;
    // Real photos have had their thumbnails made in the background by the time
    // anyone looks. Only the ones that come into view matter here.
    let start = Instant::now();
    wait_until(app, "making the first thumbnails", |app| {
        app.cache.with_small().len() >= app.model.borrow().library.live().count()
    })?;
    println!("first thumbnails made after {:.0} ms", start.elapsed().as_secs_f64() * 1e3);
    app.model.borrow_mut().show_screen(Screen::Grid);
    let start = Instant::now();
    {
        let mut model = app.model.borrow_mut();
        let library = &mut model.library;
        let first: Vec<PhotoId> = library.live().map(|(p, _)| p.id).collect();
        for id in first.iter().cycle().take(COUNT - first.len()) {
            library.copy_photo(*id).context("no copy was made")?;
        }
        println!("50,000 photos: made in {:.0} ms", start.elapsed().as_secs_f64() * 1e3);
    }
    app.act()?;
    let (seen, source) = {
        let model = app.model.borrow();
        let all: Vec<PhotoId> = {
            let query = pm_catalog::Query { source: Source::All, ..model.query.clone() };
            model.library.list(&query).photos
        };
        let ends = all[..4000].iter().chain(&all[all.len() - 200..]);
        let first = |id: &PhotoId| {
            let file = model.library.photo(*id)?.file;
            model.library.versions(file).first().copied()
        };
        (ends.filter_map(|id| Some((*id, first(id)?))).collect::<Vec<_>>(), Source::All)
    };
    let mut ready = std::collections::HashMap::new();
    for (id, first) in seen {
        if let Some(small) = ready.entry(first).or_insert_with(|| app.cache.small(first)) {
            app.cache.keep(id, small, false);
        }
    }
    let time = |app: &mut App, what: &str, change: &dyn Fn(&mut Model)| -> Result<usize> {
        let start = Instant::now();
        change(&mut app.model.borrow_mut());
        app.act()?;
        app.idle()?;
        app.draw()?;
        app.wait_for_frame();
        let count = app.model.borrow().photos.len();
        println!(
            "50,000 photos: {what} in {:.0} ms ({count})",
            start.elapsed().as_secs_f64() * 1e3
        );
        Ok(count)
    };
    let all = time(app, "listed", &|m| m.browse_source(source.clone(), None))?;
    ensure!(all == COUNT, "{all} photos are listed");
    time(app, "filtered by stars", &|m| m.change_filter(|f| f.stars = 3))?;
    time(app, "searched", &|m| {
        m.change_filter(|f| {
            f.stars = 0;
            f.text = "canon".into();
        });
    })?;
    time(app, "shown again", &|m| m.change_filter(|f| *f = Default::default()))?;
    time(app, "one rated", &|m| m.rate(2, false))?;
    time(app, "all rated", &|m| {
        m.selection = (0..m.photos.len()).collect();
        m.rate(1, false);
    })?;
    time(app, "rating undone", &|m| m.undo())?;
    app.model.borrow_mut().selection = [0].into();
    memory(app, "with 50,000 photos")?;

    // Scroll through them as with a trackpad, once at a steady speed and once
    // about as fast as a hand can.
    let size = app.window.inner_size().to_logical::<f32>(app.ui_window.scale().into());
    let position = at(size.width / 2.0, size.height / 2.0);
    app.ui_window.send(UiEvent::PointerMoved { position });
    for (name, step) in [
        ("grid: 50,000 photos, steady, GPU done", -30.0),
        ("grid: 50,000 photos, fast, GPU done", -120.0),
    ] {
        wait_until(app, "loading thumbnails", |app| app.blank_cells == 0)?;
        let mut grid = Samples::new(name);
        let (mut blank_frames, mut most) = (0, 0);
        for _ in 0..240 {
            app.wait_for_frame();
            let frame = Instant::now();
            grid.time(|| {
                let event = UiEvent::PointerScrolled { position, delta_x: 0.0, delta_y: step };
                app.ui_window.send(event);
                app.act()?;
                app.idle()?;
                app.draw()?;
                app.wait_for_frame();
                Ok(())
            })?;
            blank_frames += usize::from(app.blank_cells > 0);
            most = most.max(app.blank_cells);
            std::thread::sleep(Duration::from_micros(16_667).saturating_sub(frame.elapsed()));
        }
        grid.report();
        println!("  frames with blank cells {blank_frames} of 240, at most {most} cells");
    }
    ensure!(app.model.borrow().scroll > 1000.0, "scrolling did not move the grid");
    // The far end, where nothing has been prepared.
    key(app, Key::End);
    app.idle()?;
    app.draw()?;
    let time = wait_until(app, "loading the last thumbnails", |app| app.blank_cells == 0)?;
    println!("50,000 photos: the last screen filled in {:.0} ms", time.as_secs_f64() * 1e3);
    screenshot(app, folder, "32-grid")?;
    // Ready for measuring how long it takes to start with this many.
    app.act()?;
    let first = app.model.borrow().photos.first().copied().context("no photos")?;
    app.saved_edit(first)?;
    Ok(())
}
