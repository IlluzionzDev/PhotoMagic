//! Masks and healing, by mouse and keyboard as a person would use them.

use pm_edit::{LocalSlider, SpotKind};

use super::*;
use crate::model::{Row, ShapeKind};

/// A place in the photo area, from 0 to 1 on both axes.
fn spot(app: &App, x: f32, y: f32) -> (f32, f32) {
    let (width, height) = (app.ui.get_photo_width(), app.ui.get_photo_height());
    (app.ui.get_photo_x() + width * x, app.ui.get_photo_y() + height * y)
}

pub(super) fn drag_over(app: &mut App, from: (f32, f32), to: (f32, f32)) -> Result<()> {
    let (from, to) = (spot(app, from.0, from.1), spot(app, to.0, to.1));
    drag(app, from, to)
}

pub(super) fn click_on(app: &mut App, x: f32, y: f32) -> Result<()> {
    let (x, y) = spot(app, x, y);
    click(app, x, y)
}

pub(super) fn set(app: &mut App, slider: LocalSlider, value: &str) {
    app.model.borrow_mut().row_type(Row::Local(slider).id(), value);
}

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    let before = settings(app);
    masks(app, folder)?;
    speed(app)?;
    healing(app, folder)?;
    memory(app, "after masking and healing")?;
    app.model.borrow_mut().edit("Test", "over", |s| *s = before);
    settle(app)
}

fn masks(app: &mut App, folder: &Path) -> Result<()> {
    command(app, Command::Masks)?;
    screenshot(app, folder, "50-no-masks")?;
    key(app, "k");
    drag_over(app, (0.3, 0.4), (0.5, 0.6))?;
    ensure!(settings(app).masks.len() == 1, "painting made no mask");
    screenshot(app, folder, "51-painted")?;
    set(app, LocalSlider::Exposure, "1.5");
    set(app, LocalSlider::Temperature, "40");
    screenshot(app, folder, "52-brightened")?;

    // A darker sky, but only its bright parts.
    key(app, "m");
    drag_over(app, (0.5, 0.15), (0.52, 0.5))?;
    ensure!(settings(app).masks.len() == 2, "dragging made no gradient");
    set(app, LocalSlider::Exposure, "-1.2");
    let brightness = ShapeKind::LISTED.iter().position(|k| *k == ShapeKind::Luminance);
    app.ui.global::<ui::Retouch>().invoke_join_shape(brightness.unwrap() as i32, 2);
    settle(app)?;
    click_on(app, 0.5, 0.2)?;
    let parts = settings(app).masks[1].parts.len();
    ensure!(parts == 2, "picking a brightness left the mask with {parts} shapes");
    key(app, "o");
    screenshot(app, folder, "53-gradient-and-range")?;
    app.ui.global::<ui::Retouch>().invoke_choose_part(0);
    settle(app)?;
    screenshot(app, folder, "54-gradient")?;
    key(app, "o");

    app.ui_window.send_shortcut("m", false, false, true);
    drag_over(app, (0.6, 0.6), (0.75, 0.8))?;
    ensure!(settings(app).masks.len() == 3, "dragging made no ellipse");
    set(app, LocalSlider::Saturation, "-100");
    app.model.borrow_mut().invert_mask();
    screenshot(app, folder, "55-ellipse")?;

    app.ui_window.send_shortcut("j", false, false, true);
    settle(app)?;
    screenshot(app, folder, "56-picking-a-colour")?;
    click_on(app, 0.4, 0.5)?;
    ensure!(settings(app).masks.len() == 4, "clicking picked no colour");
    screenshot(app, folder, "57-colour")?;

    // Before and after, with the panel still open.
    command(app, Command::SideBySide)?;
    screenshot(app, folder, "58-side-by-side")?;
    command(app, Command::SideBySide)?;
    ensure!(app.model.borrow().mask_tool().is_some(), "comparing closed the masks");

    // Everything is still there in another version of the photo.
    command(app, Command::RotateRight)?;
    screenshot(app, folder, "59-turned")?;
    command(app, Command::RotateLeft)
}

/// Times painting and a slider of a mask, event by event.
fn speed(app: &mut App) -> Result<()> {
    key(app, "k");
    settle(app)?;
    let mut paint = Samples::new("painting: event, interface, photo, GPU done");
    let from = spot(app, 0.2, 0.3);
    app.ui_window.send(UiEvent::PointerMoved { position: at(from.0, from.1) });
    app.ui_window.send(UiEvent::PointerPressed { position: at(from.0, from.1), button: LEFT });
    let mut step = |app: &mut App, position| {
        app.wait_for_frame();
        std::thread::sleep(Duration::from_millis(17));
        paint.time(|| {
            app.ui_window.send(UiEvent::PointerMoved { position });
            app.draw()?;
            app.wait_for_frame();
            Ok(())
        })?;
        app.idle().map(|_| ())
    };
    for i in 0..100 {
        let t = i as f32 / 100.0;
        let to = spot(app, 0.2 + 0.6 * t, 0.5 + 0.2 * (t * 18.0).sin());
        step(app, at(to.0, to.1))?;
    }
    app.ui_window.send(UiEvent::PointerReleased { position: at(from.0, from.1), button: LEFT });
    settle(app)?;
    paint.report();

    let mut slide = Samples::new("slider of a mask: event to GPU done");
    app.model.borrow_mut().row_grab(Row::Local(LocalSlider::Shadows).id());
    for i in 0..60 {
        app.wait_for_frame();
        std::thread::sleep(Duration::from_millis(17));
        slide.time(|| {
            app.model.borrow_mut().row_drag((i as f32 * 0.1).sin() * 0.3);
            app.draw()?;
            app.wait_for_frame();
            Ok(())
        })?;
        app.idle()?;
    }
    app.model.borrow_mut().let_go();
    settle(app)?;
    slide.report();
    Ok(())
}

fn healing(app: &mut App, folder: &Path) -> Result<()> {
    key(app, "q");
    settle(app)?;
    let start = Instant::now();
    click_on(app, 0.35, 0.35)?;
    println!("healing a spot: {:.0} ms, settling included", start.elapsed().as_secs_f64() * 1e3);
    ensure!(settings(app).spots.len() == 1, "clicking healed nothing");
    let first = settings(app).spots[0].offset;
    key(app, "/");
    settle(app)?;
    ensure!(settings(app).spots[0].offset != first, "there is no other source");
    drag_over(app, (0.55, 0.3), (0.75, 0.35))?;
    ensure!(settings(app).spots.len() == 2, "painting healed nothing");
    screenshot(app, folder, "60-healed")?;
    key(app, "a");
    settle(app)?;
    screenshot(app, folder, "61-dust")?;
    key(app, "a");
    app.model.borrow_mut().set_heal_kind(SpotKind::RedEye);
    click_on(app, 0.5, 0.7)?;
    ensure!(settings(app).spots.len() == 3, "clicking changed no eye");
    key(app, Key::Backspace);
    settle(app)?;
    ensure!(settings(app).spots.len() == 2, "Backspace did not delete the spot");
    key(app, "z");
    settle(app)?;
    screenshot(app, folder, "62-zoomed")?;
    key(app, "z");
    key(app, Key::Return);
    settle(app)?;
    ensure!(app.model.borrow().tool == Tool::None, "Return did not close healing");
    Ok(())
}
