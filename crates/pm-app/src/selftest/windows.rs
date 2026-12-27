//! The second window, and the windows that help.

use super::*;
use crate::crash;
use crate::model::Row;

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    second_window(app, folder)?;
    resized_while_busy(app)?;
    command(app, Command::Develop)?;
    wait_until(app, "the photo", |app| app.photo_ready())?;

    command(app, Command::Welcome)?;
    screenshot(app, folder, "130-welcome")?;
    command(app, Command::Welcome)?;
    ensure!(app.model.borrow().dialog.is_none(), "the menu did not close the welcome");

    key(app, Key::F1);
    settle(app)?;
    ensure!(app.model.borrow().dialog == Some(Dialog::Help(3)), "F1 did not open the help");
    screenshot(app, folder, "131-help")?;
    key(app, Key::Escape);
    settle(app)?;
    command(app, Command::About)?;
    screenshot(app, folder, "132-about")?;
    command(app, Command::ReportProblem)?;
    ensure!(crash::about().contains("Graphics: "), "the report does not name the graphics chip");
    screenshot(app, folder, "133-problem")?;
    key(app, Key::Escape);
    settle(app)?;

    keyboard(app, folder)?;
    larger(app, folder)?;
    everything_rests(app)?;

    // On a photo, a crash is an error like any other.
    let result: Result<()> = crash::guard(|| panic!("the self-test did this"));
    ensure!(result.is_err(), "a crash was not caught");
    println!("help: every window was shown");
    Ok(())
}

/// Somebody drags the corner of the window while other threads keep the graphics chip
/// busy.
pub fn resized_while_busy(app: &mut App) -> Result<()> {
    command(app, Command::Library)?;
    let all = app.model.borrow().photos.len();
    super::looks::choose(app, 0..all.min(60))?;
    command(app, Command::AutoTone)?;
    let start = Instant::now();
    let mut times = 0;
    while app.is_working() && start.elapsed() < Duration::from_secs(40) {
        times += 1;
        let more = (times % 40) as f32 * 4.0;
        super::states::resize_only(app, 1200.0 + more, 760.0 + more / 2.0)?;
        app.act()?;
        app.idle()?;
        app.draw()?;
    }
    ensure!(times > 20, "it was over after {times} sizes");
    println!("resized {times} times while photos were changed");
    app.wait_for_frame();
    super::states::resize(app, 1280.0, 780.0)?;
    wait_until(app, "the rest", |app| !app.is_working())?;
    command(app, Command::Undo)
}

/// When nobody does anything, nothing is drawn, whatever is on screen.
pub fn everything_rests(app: &mut App) -> Result<()> {
    use Command as C;
    const SCREENS: [Command; 5] = [C::Library, C::Loupe, C::CompareTwo, C::Survey, C::Develop];
    const WINDOWS: [Command; 14] = [
        C::Welcome,
        C::Help,
        C::About,
        C::ReportProblem,
        C::Palette,
        C::Shortcuts,
        C::Settings,
        C::Models,
        C::Export,
        C::CopySettings,
        C::Keywords,
        C::NewCollection,
        C::NewSmartCollection,
        C::AssistCulling,
    ];
    let mut restless = Vec::new();
    let quick = app.model.borrow().target_collection();
    for source in [Source::All, Source::Collection(quick)] {
        app.model.borrow_mut().browse_source(source, None);
        let count = app.model.borrow().photos.len();
        for screen in SCREENS {
            command(app, screen)?;
            if !rests(app)? {
                restless.push(format!("{screen:?} with {count} photos"));
            }
        }
        command(app, C::Library)?;
        for window in WINDOWS {
            command(app, window)?;
            let name = format!("{window:?} with {count} photos");
            if !rests(app)? {
                restless.push(name);
            }
            app.model.borrow_mut().close_dialog();
            settle(app)?;
        }
    }
    app.model.borrow_mut().browse_source(Source::All, None);
    // Each of these is switched off by a second time.
    const TOOLS: [Command; 9] = [
        C::Crop,
        C::Heal,
        C::Masks,
        C::PickWhite,
        C::GuidedUpright,
        C::SoftProof,
        C::SideBySide,
        C::Clipping,
        C::BrowsePresets,
    ];
    command(app, C::Develop)?;
    for tool in TOOLS {
        command(app, tool)?;
        if !rests(app)? {
            restless.push(format!("{tool:?}"));
        }
        command(app, tool)?;
    }
    ensure!(restless.is_empty(), "these are drawn without end: {}", restless.join(", "));
    println!("everything rests when nobody does anything");
    settle(app)
}

/// Waits until nothing was drawn for a while, or for too long. What never rests asks
/// to be drawn every single time, while a blinking cursor leaves pauses, even where
/// drawing is slow.
fn rests(app: &mut App) -> Result<bool> {
    let start = Instant::now();
    let (mut quiet, mut longest, mut drawn) = (0, 0, 0);
    while quiet < 25 {
        if start.elapsed() > Duration::from_secs(6) {
            println!("in 6 s it was drawn {drawn} times, and at most {longest} times it was not");
            return Ok(longest >= 5);
        }
        app.idle()?;
        if app.is_waiting_to_draw() {
            (quiet, drawn) = (0, drawn + 1);
        } else {
            quiet += 1;
            longest = longest.max(quiet);
        }
        app.draw()?;
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(true)
}

/// Presses Tab, and says where the keyboard is now.
fn tab(app: &mut App) -> Result<(f32, f32)> {
    key(app, Key::Tab);
    app.act()?;
    app.draw()?;
    // Scrolling to it takes a moment.
    let start = Instant::now();
    while app.ui_window.is_animating() {
        ensure!(start.elapsed() < Duration::from_secs(2), "the interface does not come to rest");
        std::thread::sleep(Duration::from_millis(4));
        app.idle()?;
        app.draw()?;
    }
    app.ui_window.keyboard_at().context("nothing has the keyboard")
}

/// Everything without the mouse.
fn keyboard(app: &mut App, folder: &Path) -> Result<()> {
    command(app, Command::Help)?;
    app.model.borrow_mut().dialog = Some(Dialog::Help(3));
    settle(app)?;
    let first = tab(app)?;
    let second = tab(app)?;
    ensure!(second.0 == first.0 && second.1 > first.1, "Tab went from {first:?} to {second:?}");
    key(app, " ");
    settle(app)?;
    ensure!(app.model.borrow().dialog == Some(Dialog::Help(1)), "Space did not choose the topic");
    screenshot(app, folder, "134-keyboard-help")?;
    // Once around, without ever leaving the window in front.
    let mut stops = 0;
    while tab(app)? != second {
        stops += 1;
        ensure!(stops < 40, "Tab does not come back to where it started");
        ensure!(app.model.borrow().left_panel, "Tab hid the panels behind the help");
    }
    ensure!(stops >= 10, "only {stops} controls in the help can be reached");
    key(app, Key::Escape);
    settle(app)?;
    ensure!(app.model.borrow().dialog.is_none(), "Escape did not close the help");

    // The same in the main window, but only when asked for.
    command(app, Command::WalkControls)?;
    let first = app.ui_window.keyboard_at().context("nothing has the keyboard")?;
    let window = app.window.inner_size().to_logical::<f32>(app.ui_window.scale().into());
    let (mut stops, mut exposure) = (1, None);
    loop {
        let at = tab(app)?;
        if at == first {
            break;
        }
        stops += 1;
        ensure!(stops < 400, "Tab does not come back to where it started");
        let inside = (0.0..window.width).contains(&at.0) && (0.0..window.height).contains(&at.1);
        ensure!(inside, "the keyboard is outside the window, at {at:?}");
        if exposure.is_none() && app.model.borrow().selected == Some(Row::Slider(Slider::Exposure))
        {
            exposure = Some(stops);
        }
    }
    println!("keyboard: {stops} controls in Develop can be reached with Tab");
    for _ in 1..exposure.context("Tab never came to the exposure")? {
        tab(app)?;
    }
    key(app, Key::UpArrow);
    settle(app)?;
    ensure!(settings(app).exposure > 0.0, "the arrow key did not change the exposure");
    screenshot(app, folder, "135-keyboard-slider")?;
    key(app, Key::Return);
    settle(app)?;
    type_text(app, "1.5")?;
    key(app, Key::Return);
    settle(app)?;
    ensure!(settings(app).exposure == 1.5, "typing gave {}", settings(app).exposure);
    key(app, Key::DownArrow);
    settle(app)?;
    let now = settings(app).exposure;
    ensure!((1.0..1.5).contains(&now), "the slider lost the keyboard after typing: {now}");
    key(app, Key::Escape);
    settle(app)?;
    key(app, Key::Tab);
    settle(app)?;
    ensure!(!app.model.borrow().left_panel, "Tab does not hide the panels any more");
    key(app, Key::Tab);
    settle(app)?;
    command(app, Command::Reset)
}

fn larger(app: &mut App, folder: &Path) -> Result<()> {
    // What the panels leave for the photo. The window may grow to fit it all.
    let fits = |app: &App, scale: f32| {
        let window = app.ui.window().size().width as f32;
        // They are narrower where there is little room, and one goes where there is less.
        let panels = match window / scale {
            ..1000.0 => 268.0,
            ..1100.0 => 224.0 + 268.0,
            _ => 248.0 + 300.0,
        };
        let (found, expected) = (app.photo_width(), window - panels * scale);
        ensure!((found - expected).abs() < 2.0, "{found} pixels for the photo, not {expected}");
        Ok(())
    };
    let scale = app.window.scale_factor() as f32;
    fits(app, scale)?;
    let inset = app.ui.get_titlebar_inset();
    ensure!(inset > 70.0 || !cfg!(target_os = "macos"), "buttons on top of each other: {inset}");
    app.model.borrow_mut().set_interface_size(160);
    settle(app)?;
    fits(app, scale * 1.6)?;
    screenshot(app, folder, "136-large-develop")?;
    let dialogs = [Command::Settings, Command::Export, Command::Help];
    for (at, wanted) in dialogs.into_iter().enumerate() {
        command(app, wanted)?;
        screenshot(app, folder, &format!("{}-large-dialog", 137 + at))?;
        key(app, Key::Escape);
        settle(app)?;
    }
    command(app, Command::Library)?;
    screenshot(app, folder, "140-large-grid")?;
    command(app, Command::Develop)?;
    app.model.borrow_mut().set_interface_size(100);
    settle(app)?;
    fits(app, scale)
}

fn second_window(app: &mut App, folder: &Path) -> Result<()> {
    app.second_screenshot()?.save(folder.join("127-second.png"))?;
    let mean = |app: &App| -> Result<f64> {
        let picture = app.second_screenshot()?;
        Ok(picture.iter().map(|v| f64::from(*v)).sum::<f64>() / picture.len() as f64)
    };
    let before = mean(app)?;
    let mut samples = Samples::new("exposure with a second window: GPU done");
    for i in 0..60 {
        samples.time(|| {
            app.model
                .borrow_mut()
                .row_type(Slider::Exposure.index(), &format!("{}", i as f32 / 30.0));
            app.act()?;
            app.draw()?;
            app.draw_second()?;
            app.wait_for_frame();
            Ok(())
        })?;
    }
    samples.report();
    ensure!(mean(app)? > before + 5.0, "the second window does not follow the edit");
    app.second_screenshot()?.save(folder.join("128-second-edited.png"))?;

    // The first shows the grid, the second goes on showing the photo.
    command(app, Command::Library)?;
    let bright = mean(app)?;
    command(app, Command::NextPhoto)?;
    wait_until(app, "loading a photo for the second window", |app| app.photo_ready())?;
    app.draw_second()?;
    ensure!(
        (mean(app)? - bright).abs() > 0.5,
        "the second window did not follow to the next photo"
    );
    app.second_screenshot()?.save(folder.join("129-second-next.png"))?;
    memory(app, "with a second window")?;
    command(app, Command::PreviousPhoto)?;
    command(app, Command::Develop)?;
    wait_until(app, "going back", |app| app.photo_ready())?;
    command(app, Command::Reset)
}
