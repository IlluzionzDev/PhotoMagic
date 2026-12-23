//! Drives the real window with scripted input, measures it and saves
//! screenshots: `photomagic --self-test <results> <photos>`. Edits made here go
//! to a temporary folder, never to the user's own.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use pm_catalog::{EditStore, PhotoId};
use pm_edit::{Settings, Slider};
use pm_engine::THUMB;
use slint::platform::{Key, PointerEventButton, WindowEvent as UiEvent};
use slint::{ComponentHandle, LogicalPosition, Model as _};

use crate::app::App;
use crate::commands::Command;
use crate::model::{Dialog, LeftTab, Model, Section, Tool};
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

fn wait_until(app: &mut App, what: &str, done: impl Fn(&App) -> bool) -> Result<Duration> {
    let start = Instant::now();
    while !done(app) {
        ensure!(start.elapsed() < Duration::from_secs(10), "{what} took too long");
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
    let top = app.ui.get_sections_y() + (section + 1) as f32 * 32.0;
    Ok((window_width(app) - 150.0, top + row as f32 * 34.0 + 22.0))
}

fn window_width(app: &App) -> f32 {
    app.window.inner_size().to_logical::<f32>(app.window.scale_factor()).width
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
    screenshot(app, folder, "01-develop")?;
    memory(app, "in Develop")?;

    sliders(app, folder)?;
    presets(app, folder)?;
    history(app, folder)?;
    compare(app, folder)?;
    dialogs(app, folder)?;
    panels(app, folder)?;
    crop(app, folder)?;
    export(app, folder)?;
    next_photo(app, folder)?;
    library(app, folder)?;
    several(app, folder)?;
    saved(app)?;
    folders(app)?;
    many_photos(app, folder)?;
    println!("self-test passed");
    Ok(())
}

fn sliders(app: &mut App, folder: &Path) -> Result<()> {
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
    ensure!(!app.model.borrow().grid_view, "typing triggered a shortcut");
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
        model.browse_layout().rect(1).map(|v| v / model.scale)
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
    if app.model.borrow().files.len() > 1 {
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
    app.model.borrow_mut().left_tab = LeftTab::Folders;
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
    app.ui.global::<ui::Dialogs>().invoke_export(0);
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
    screenshot(app, folder, "28-exported")
}

fn next_photo(app: &mut App, folder: &Path) -> Result<()> {
    if app.model.borrow().files.len() > 1 {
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
    if app.model.borrow().files.len() > 6 {
        // The second cell of the second row.
        let (cell, columns) = {
            let model = app.model.borrow();
            let layout = model.grid_layout();
            let unit = |v: f32| v / model.scale;
            let at = (
                unit(layout.cell.0 * 1.5 + layout.gap * 2.0),
                unit(layout.cell.1 * 1.5 + layout.gap * 2.0 - model.scroll),
            );
            (at, layout.columns)
        };
        click(app, app.ui.get_photo_x() + cell.0, app.ui.get_photo_y() + cell.1)?;
        ensure!(app.model.borrow().index == columns + 1, "clicking chose the wrong photo");
    }
    Ok(())
}

/// Settings from one photo go to every selected one, and come back off again.
fn several(app: &mut App, folder: &Path) -> Result<()> {
    let count = app.model.borrow().files.len();
    if count < 3 {
        return Ok(());
    }
    app.model.borrow_mut().show_grid(true);
    let histogram = |app: &App| {
        app.ui.global::<ui::Adjust>().get_histogram().to_rgba8().map(|p| p.as_bytes().to_vec())
    };
    settle(app)?;
    let other = histogram(app);
    app.model.borrow_mut().actions.push(crate::model::Action::Show(0));
    app.act()?;
    wait_until(app, "loading the first photo", |app| app.photo_ready())?;
    wait_until(app, "measuring it in the library", |app| histogram(app) != other)?;
    app.model.borrow_mut().copy(&[pm_edit::Group::Light]);
    command(app, Command::SelectAll)?;
    let start = Instant::now();
    command(app, Command::PasteSettings)?;
    let light = settings(app).highlights;
    wait_until(app, "changing every photo", |app| {
        (0..count).all(|i| app.model.borrow().settings_of(i).highlights == light)
    })?;
    println!("paste to {count} photos in {:.0} ms", start.elapsed().as_secs_f64() * 1000.0);
    screenshot(app, folder, "31-selected")?;
    command(app, Command::Undo)?;
    ensure!(app.model.borrow().edited() == [0], "undo did not take it back from every photo");
    command(app, Command::SelectNone)
}

/// What is on disk should be what was on screen.
fn saved(app: &mut App) -> Result<()> {
    let expected = app.model.borrow().settings_of(0);
    let photo = app.model.borrow().files[0].clone();
    let store = EditStore::open(app.data().join("edits"))?;
    let id = PhotoId::of(&photo)?;
    let start = Instant::now();
    while store.load(&id)?.map(|e| e.settings).as_ref() != Some(&expected) {
        ensure!(start.elapsed() < Duration::from_secs(2), "the edit was not saved");
        std::thread::sleep(Duration::from_millis(10));
    }
    ensure!(expected != Settings::default(), "there was no edit to save");
    println!("autosave: the edit on disk matches the screen");
    Ok(())
}

/// Up a level and back again, by clicking the folder panel.
fn folders(app: &mut App) -> Result<()> {
    let (folder, count) = {
        let model = app.model.borrow();
        (model.folder.clone().context("no folder")?, model.files.len())
    };
    app.model.borrow_mut().left_tab = LeftTab::Folders;
    settle(app)?;
    let (x, y) = list_row(app, 0);
    click(app, x, y)?;
    let parent = app.model.borrow().folder.clone().context("no folder")?;
    ensure!(Some(parent.as_path()) == folder.parent(), "the first row did not go up a level");
    // The folders inside come after the parent and the folder itself.
    let inside = crate::folders::list(&parent)?.folders;
    let index = inside.iter().position(|f| *f == folder).context("the folder is not listed")?;
    if index < 15 {
        let (x, y) = list_row(app, index + 2);
        click(app, x, y)?;
    } else {
        app.open(&folder, None);
    }
    ensure!(app.model.borrow().files.len() == count, "coming back did not find the photos");
    wait_until(app, "finding saved edits", |app| app.model.borrow().is_edited(0))?;
    println!("folders: up and back, {count} photos, and the edit is still there");
    app.model.borrow_mut().show_grid(true);
    settle(app)
}

fn many_photos(app: &mut App, folder: &Path) -> Result<()> {
    // Scroll a 50,000-cell grid through the real window.
    app.model.borrow_mut().grid_count = 50_000;
    app.model.borrow_mut().dirty = true;
    app.draw()?;
    let (layout, height) = {
        let model = app.model.borrow();
        (model.grid_layout(), model.area.1)
    };
    let thumb: Vec<u8> = (0..THUMB * THUMB)
        .flat_map(|i| [(i % THUMB / 2) as u8, (i / THUMB / 2) as u8, 120, 255])
        .collect();
    let mut grid = Samples::new("grid: 50,000 cells, GPU done");
    let size = app.window.inner_size().to_logical::<f32>(app.window.scale_factor());
    let position = at(size.width / 2.0, size.height / 2.0);
    app.ui_window.send(UiEvent::PointerMoved { position });
    for _ in 0..150 {
        app.wait_for_frame();
        std::thread::sleep(Duration::from_millis(17));
        grid.time(|| {
            app.ui_window.send(UiEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -90.0 });
            let scroll = app.model.borrow().scroll;
            if let Some(grid) = &mut app.grid {
                for index in layout.visible(50_000, scroll, height) {
                    grid.insert(index, &thumb, 1.5);
                }
            }
            app.draw()?;
            app.wait_for_frame();
            Ok(())
        })?;
    }
    ensure!(app.model.borrow().scroll > 1000.0, "scrolling did not move the grid");
    println!("grid: blank cells at the end {}", app.blank_cells);
    grid.report();
    screenshot(app, folder, "32-grid")
}
