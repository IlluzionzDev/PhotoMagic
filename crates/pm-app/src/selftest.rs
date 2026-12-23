//! Drives the real window with scripted input, measures it and saves
//! screenshots: `photomagic --self-test <folder> <photos>`.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use slint::LogicalPosition;
use slint::platform::{Key, PointerEventButton, WindowEvent as UiEvent};

use crate::app::App;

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

fn click(app: &mut App, x: f32, y: f32) -> Result<()> {
    let position = LogicalPosition::new(x, y);
    app.ui_window.send(UiEvent::PointerMoved { position });
    app.ui_window.send(UiEvent::PointerPressed { position, button: LEFT });
    app.ui_window.send(UiEvent::PointerReleased { position, button: LEFT });
    settle(app)
}

fn key(app: &mut App, text: impl Into<slint::SharedString>) {
    let text = text.into();
    app.ui_window.send(UiEvent::KeyPressed { text: text.clone() });
    app.ui_window.send(UiEvent::KeyReleased { text });
}

/// Lets animations and background results finish.
fn settle(app: &mut App) -> Result<()> {
    for _ in 0..25 {
        app.idle()?;
        app.draw()?;
        std::thread::sleep(Duration::from_millis(8));
    }
    Ok(())
}

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    let size = app.window.inner_size().to_logical::<f32>(app.window.scale_factor());
    let physical = app.window.inner_size();
    println!("window {}x{} pixels, {:?}", physical.width, physical.height, app.display);
    settle(app)?;
    app.screenshot()?.save(folder.join("1-develop.png"))?;

    // Drag the Exposure slider exactly as a hand would.
    let (x, y) = (size.width - 140.0, 40.0 + 116.0 + 30.0 + 36.0 * 2.5);
    app.ui_window.send(UiEvent::PointerMoved { position: LogicalPosition::new(x, y) });
    app.ui_window
        .send(UiEvent::PointerPressed { position: LogicalPosition::new(x, y), button: LEFT });
    let mut work = Samples::new("slider: event, interface, photo, GPU done");
    let mut submit = Samples::new("slider: event to frame handed over (vsync)");
    for i in 0..300 {
        let position = LogicalPosition::new(x + (i as f32 * 0.07).sin() * 60.0, y);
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
    ensure!(app.model.borrow().values[2] != 0.0, "dragging did not move the slider");
    app.ui_window
        .send(UiEvent::PointerReleased { position: LogicalPosition::new(x, y), button: LEFT });

    // Curve: press in the shadows and pull up.
    app.model.borrow_mut().reset();
    app.model.borrow_mut().curve_press(0.25, 0.25);
    app.model.borrow_mut().curve_drag(0.25, 0.4);
    for (index, value) in [(4, -60.0), (5, 60.0), (8, 40.0), (9, 30.0)] {
        app.model.borrow_mut().adjust(index, value);
    }
    settle(app)?;
    app.screenshot()?.save(folder.join("2-edited.png"))?;

    // Popups and typing.
    let profile_y = app.ui.get_profile_y();
    click(app, 110.0, profile_y)?;
    app.screenshot()?.save(folder.join("3-popup.png"))?;
    key(app, Key::DownArrow);
    key(app, Key::Return);
    settle(app)?;
    println!("popup: profile is now {:?}", app.ui.get_profile());
    ensure!(app.ui.get_profile() == "PhotoMagic Neutral", "the popup did not change the profile");

    let preset_y = app.ui.get_preset_y();
    click(app, 110.0, preset_y)?;
    for letter in "Golden hour é".chars() {
        key(app, letter);
    }
    settle(app)?;
    println!("typing: preset name is {:?}", app.ui.get_preset_name());
    ensure!(app.ui.get_preset_name() == "Golden hour é", "typing did not reach the text field");
    ensure!(!app.model.borrow().grid_view, "typing triggered a shortcut");
    app.screenshot()?.save(folder.join("4-typing.png"))?;
    key(app, Key::Return);

    // Next photo, already loaded in the background.
    if app.model.borrow().files.len() > 1 {
        std::thread::sleep(Duration::from_millis(900));
        let mut wake = Samples::new("same photo after a pause");
        wake.time(|| {
            app.model.borrow_mut().dirty = true;
            app.draw()?;
            app.wait_for_frame();
            Ok(())
        })?;
        wake.report();
        for (name, direction) in [
            ("next photo (starts another load)", Key::RightArrow),
            ("back again (nothing to load)", Key::LeftArrow),
            ("next photo (starts another load)", Key::RightArrow),
            ("back again (nothing to load)", Key::LeftArrow),
            ("next photo (starts another load)", Key::RightArrow),
        ] {
            std::thread::sleep(Duration::from_millis(900));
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
    }
    settle(app)?;
    app.screenshot()?.save(folder.join("5-next.png"))?;
    key(app, "z");
    settle(app)?;
    app.screenshot()?.save(folder.join("7-zoomed.png"))?;
    key(app, "z");

    // The library, with the folder's own thumbnails.
    key(app, "g");
    let start = Instant::now();
    loop {
        app.idle()?;
        app.model.borrow_mut().dirty = true;
        app.draw()?;
        if app.blank_cells == 0 {
            break;
        }
        ensure!(start.elapsed() < Duration::from_secs(10), "thumbnails did not load");
    }
    println!(
        "library: first screen of thumbnails in {:.0} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
    app.screenshot()?.save(folder.join("6-library.png"))?;
    if app.model.borrow().files.len() > 5 {
        // The second cell of the second row, then back with a double click.
        let (cell, columns) = {
            let model = app.model.borrow();
            let layout = model.grid_layout();
            let unit = |v: f32| v / model.scale;
            let at = (unit(layout.cell.0 * 1.5 + layout.gap * 2.0), unit(layout.cell.1 * 1.5));
            (at, layout.columns)
        };
        click(app, app.ui.get_photo_x() + cell.0, app.ui.get_photo_y() + cell.1)?;
        println!("library: clicked photo {}, showing {}", columns + 1, app.model.borrow().index);
        ensure!(app.model.borrow().index == columns + 1, "clicking chose the wrong photo");
    }

    // Scroll a 50,000-cell grid through the real window.
    app.model.borrow_mut().grid_count = 50_000;
    app.draw()?;
    let (layout, height) = {
        let model = app.model.borrow();
        (model.grid_layout(), model.area.1)
    };
    let thumb: Vec<u8> =
        (0..256 * 256u32).flat_map(|i| [(i % 256) as u8, (i / 256) as u8, 120, 255]).collect();
    let mut grid = Samples::new("grid: 50,000 cells, GPU done");
    let position = LogicalPosition::new(size.width / 2.0, size.height / 2.0);
    app.ui_window.send(UiEvent::PointerMoved { position });
    for _ in 0..200 {
        app.wait_for_frame();
        std::thread::sleep(Duration::from_millis(17));
        grid.time(|| {
            app.ui_window.send(UiEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -90.0 });
            let scroll = app.model.borrow().scroll;
            for index in layout.visible(50_000, scroll, height) {
                app.grid.insert(index, &thumb, 1.5);
            }
            app.draw()?;
            app.wait_for_frame();
            Ok(())
        })?;
    }
    println!(
        "grid scrolled {:.0} rows, blank cells {}",
        app.model.borrow().scroll / (layout.cell.1 + layout.gap),
        app.blank_cells
    );
    ensure!(app.model.borrow().scroll > 1000.0, "scrolling did not move the grid");
    grid.report();
    app.screenshot()?.save(folder.join("8-grid.png"))?;

    if let Some(mb) = pm_engine::memory_in_use_mb() {
        println!("memory in use {mb} MB, with three 24 MP photos on the GPU");
    }
    println!("self-test passed");
    Ok(())
}
