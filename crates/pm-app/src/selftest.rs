//! Drives the real window with scripted input, measures it and saves
//! screenshots: `photomagic --self-test <results> <photos>`. Edits made here go
//! to a temporary folder, never to the user's own.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use pm_catalog::{EditStore, PhotoId};
use pm_edit::{Settings, Slider};
use pm_engine::THUMB;
use slint::LogicalPosition;
use slint::platform::{Key, PointerEventButton, WindowEvent as UiEvent};

use crate::app::App;
use crate::model::{Model, Tool};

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
    for _ in 0..12 {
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

/// The middle of a slider's row.
fn slider_at(app: &App, slider: Slider) -> (f32, f32) {
    let index = Slider::ALL.iter().position(|s| *s == slider).unwrap_or_default();
    // A heading comes before the 1st, 3rd and 9th rows.
    let headings = 1 + usize::from(index >= 2) + usize::from(index >= 8);
    let width = app.window.inner_size().to_logical::<f32>(app.window.scale_factor()).width;
    (width - 140.0, app.ui.get_sliders_y() + headings as f32 * 30.0 + index as f32 * 36.0 + 24.0)
}

fn memory(app: &App, when: &str) {
    if let Some(mb) = pm_engine::memory_in_use_mb() {
        println!("memory {when}: {mb} MB, of which photos {} MB", app.photo_bytes() >> 20);
    }
}

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    let physical = app.window.inner_size();
    println!("window {}x{} pixels, {:?}", physical.width, physical.height, app.display);
    screenshot(app, folder, "01-develop")?;
    memory(app, "in Develop");

    sliders(app, folder)?;
    crop(app, folder)?;
    export(app, folder)?;
    next_photo(app, folder)?;
    library(app, folder)?;
    saved(app)?;
    folders(app)?;
    many_photos(app, folder)?;
    println!("self-test passed");
    Ok(())
}

fn sliders(app: &mut App, folder: &Path) -> Result<()> {
    // Drag the Exposure slider exactly as a hand would.
    let (x, y) = slider_at(app, Slider::Exposure);
    app.ui_window.send(UiEvent::PointerMoved { position: at(x, y) });
    app.ui_window.send(UiEvent::PointerPressed { position: at(x, y), button: LEFT });
    let mut work = Samples::new("slider: event, interface, photo, GPU done");
    let mut submit = Samples::new("slider: event to frame handed over (vsync)");
    for i in 0..300 {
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
    work.report();
    submit.report();
    app.ui_window.send(UiEvent::PointerReleased { position: at(x, y), button: LEFT });
    settle(app)?;
    let exposure = settings(app).exposure;
    ensure!(exposure != 0.0, "dragging did not move the slider");

    // The menu's undo and redo, and the whole drag as one step.
    app.ui_window.send_shortcut("z", false, false);
    settle(app)?;
    ensure!(settings(app) == Settings::default(), "undo did not undo the drag");
    app.ui_window.send_shortcut("z", true, false);
    settle(app)?;
    ensure!(settings(app).exposure == exposure, "redo did not bring it back");

    // Type a value: click the number, replace it, press Return.
    let (x, y) = slider_at(app, Slider::Shadows);
    click(app, x + 118.0, y - 12.0)?;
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
    click(app, x + 118.0, y - 12.0)?;
    key(app, "7");
    let photo = (app.ui.get_photo_x() + 40.0, app.ui.get_photo_y() + 4.0);
    click(app, photo.0, photo.1)?;
    ensure!(settings(app).shadows == 7.0, "clicking away lost the typed value");

    // Scrolling the panel must not touch the sliders.
    let before = settings(app);
    let position = at(x, y);
    app.ui_window.send(UiEvent::PointerMoved { position });
    app.ui_window.send(UiEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -200.0 });
    settle(app)?;
    ensure!(settings(app) == before, "scrolling the panel changed a slider");
    ensure!(slider_at(app, Slider::Shadows).1 < y - 100.0, "the panel did not scroll");
    app.ui_window.send(UiEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 900.0 });
    settle(app)?;

    // White balance: W, then click the middle of the photo.
    key(app, "w");
    let middle = (app.ui.get_photo_width() / 2.0, app.ui.get_photo_height() / 2.0);
    click(app, app.ui.get_photo_x() + middle.0, app.ui.get_photo_y() + middle.1)?;
    let light = settings(app).white_balance.context("the picker did nothing")?;
    println!("picker: {:.0} K, tint {:+.0}", light.kelvin, light.tint);
    ensure!(app.model.borrow().tool == Tool::None, "the picker stayed on");
    app.model.borrow_mut().use_as_shot();
    settle(app)?;

    // A curve and a few more adjustments.
    {
        let mut model = app.model.borrow_mut();
        let row = |slider| Slider::ALL.iter().position(|s| *s == slider).unwrap_or_default();
        model.row_type(row(Slider::Exposure), "0.3");
        model.row_type(row(Slider::Highlights), "-60");
        model.row_type(row(Slider::Clarity), "25");
        model.row_type(row(Slider::Vibrance), "30");
        model.curve_press(0.25, 0.25);
        model.curve_drag(0.25, 0.3);
        model.let_go();
    }
    screenshot(app, folder, "04-edited")
}

fn crop(app: &mut App, folder: &Path) -> Result<()> {
    let frame = |model: &Model| model.crop_frame().map(|f| f.map(|v| v / model.scale));
    key(app, "r");
    settle(app)?;
    ensure!(app.ui.get_cropping(), "R did not start cropping");

    ensure!(app.ui.get_ratio() == 1, "an uncropped photo should start as Original");

    // Choose a square, the third shape in the list.
    let width = app.window.inner_size().to_logical::<f32>(app.window.scale_factor()).width;
    click(app, width - 200.0, app.ui.get_ratio_y())?;
    screenshot(app, folder, "05-popup")?;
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
    screenshot(app, folder, "06-crop")?;
    key(app, Key::Return);
    settle(app)?;
    ensure!(app.model.borrow().tool == Tool::None, "Return did not finish cropping");
    println!("crop: {:?}", settings(app).crop);
    screenshot(app, folder, "07-cropped")
}

fn export(app: &mut App, folder: &Path) -> Result<()> {
    app.ui_window.send_shortcut("e", true, false);
    screenshot(app, folder, "08-export")?;
    ensure!(app.ui.get_export_open(), "the export panel did not open");
    app.model.borrow_mut().export.folder = Some(folder.join("exports"));
    let start = Instant::now();
    app.ui.invoke_export(true);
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
    screenshot(app, folder, "09-exported")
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
    screenshot(app, folder, "10-zoomed")?;
    memory(app, "zoomed in, neighbours loaded");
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
    for _ in 0..60 {
        settle(app)?;
    }
    screenshot(app, folder, "11-library")?;
    memory(app, "in the library");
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

/// What is on disk should be what was on screen.
fn saved(app: &mut App) -> Result<()> {
    let expected = app.model.borrow().settings_of(0);
    let photo = app.model.borrow().files[0].clone();
    let store = EditStore::open(app.data().join("edits"))?;
    let id = PhotoId::of(&photo)?;
    let start = Instant::now();
    while store.load(&id)?.as_ref() != Some(&expected) {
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
    let row = |app: &App, index: usize| (60.0, app.ui.get_folders_y() + 24.0 * index as f32 + 12.0);
    let (x, y) = row(app, 0);
    click(app, x, y)?;
    let parent = app.model.borrow().folder.clone().context("no folder")?;
    ensure!(Some(parent.as_path()) == folder.parent(), "the first row did not go up a level");
    // The folders inside come after the parent and the folder itself.
    let inside = crate::folders::list(&parent)?.folders;
    let index = inside.iter().position(|f| *f == folder).context("the folder is not listed")?;
    if index < 15 {
        let (x, y) = row(app, index + 2);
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
    for _ in 0..200 {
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
    screenshot(app, folder, "12-grid")
}
