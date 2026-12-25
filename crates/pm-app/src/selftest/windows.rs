//! The second window, and the windows that help.

use super::*;
use crate::crash;

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    second_window(app, folder)?;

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

    // On a photo, a crash is an error like any other.
    let result: Result<()> = crash::guard(|| panic!("the self-test did this"));
    ensure!(result.is_err(), "a crash was not caught");
    println!("help: every window was shown");
    Ok(())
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
