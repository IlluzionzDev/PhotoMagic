//! The tools that need trained models. They have to be there already, in the
//! folder that `PHOTOMAGIC_MODELS` names, so nothing is downloaded here.

use pm_ai::Skill;
use pm_edit::{Body, LocalSlider, Shape, SpotKind};

use super::retouch::{click_on, drag_over, set};
use super::*;
use crate::model::{Held, Row};

/// Models may take a while, above all on a busy computer.
pub fn wait_for_models(app: &mut App, what: &str) -> Result<()> {
    let start = Instant::now();
    settle(app)?;
    while !app.is_assisted() {
        ensure!(start.elapsed() < Duration::from_secs(120), "{what} took too long");
        app.idle()?;
        app.draw()?;
        std::thread::sleep(Duration::from_millis(5));
    }
    println!("{what}: {:.1} s", start.elapsed().as_secs_f64());
    settle(app)
}

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    let before = settings(app);
    asking(app, folder)?;
    masks(app, folder)?;
    removing(app, folder)?;
    blur(app, folder)?;
    memory(app, "with models at work")?;
    noise(app, folder)?;
    memory(app, "after removing noise")?;
    culling(app, folder)?;
    app.model.borrow_mut().edit("Test", "over", |s| *s = before);
    settle(app)
}

/// Without a model, its tool asks for it and changes nothing.
fn asking(app: &mut App, folder: &Path) -> Result<()> {
    let ready = std::mem::take(&mut app.model.borrow_mut().ai.ready);
    let masks = settings(app).masks.len();
    command(app, Command::Masks)?;
    command(app, Command::SkyMask)?;
    let asked = app.model.borrow().dialog == Some(Dialog::GetModel(Skill::Sky));
    ensure!(asked, "nobody was asked about the model");
    screenshot(app, folder, "90-asking")?;
    key(app, Key::Escape);
    settle(app)?;
    ensure!(app.model.borrow().dialog.is_none(), "the question stayed");
    ensure!(settings(app).masks.len() == masks, "there is a mask without its model");
    command(app, Command::Models)?;
    screenshot(app, folder, "91-models")?;
    key(app, Key::Escape);
    app.model.borrow_mut().ai.ready = ready;
    settle(app)
}

fn masks(app: &mut App, folder: &Path) -> Result<()> {
    let missing = {
        let model = app.model.borrow();
        pm_ai::Models::all().iter().any(|m| !model.ai.has(m.skill))
    };
    ensure!(!missing, "not all models are there: set PHOTOMAGIC_MODELS");
    command(app, Command::SkyMask)?;
    ensure!(settings(app).masks.len() == 1, "no mask for the sky");
    wait_for_models(app, "finding the sky")?;
    screenshot(app, folder, "92-sky")?;
    set(app, LocalSlider::Exposure, "-1.5");
    screenshot(app, folder, "93-sky-darker")?;

    command(app, Command::SubjectMask)?;
    wait_for_models(app, "finding the subject")?;
    screenshot(app, folder, "94-subject")?;

    command(app, Command::ObjectMask)?;
    click_on(app, 0.5, 0.75)?;
    ensure!(settings(app).masks.len() == 3, "a click made no object");
    wait_for_models(app, "finding an object")?;
    screenshot(app, folder, "95-object")?;
    app.model.borrow_mut().hold(Held { shift: true, ..Held::default() });
    click_on(app, 0.3, 0.8)?;
    app.model.borrow_mut().hold(Held::default());
    let picks = match &settings(app).masks[2].parts[0].shape {
        Shape::Object { picks, .. } => picks.len(),
        _ => 0,
    };
    ensure!(picks == 2, "Shift and a click gave the object {picks} places");
    wait_for_models(app, "finding more of it")?;
    screenshot(app, folder, "96-more-of-it")?;
    command(app, Command::ObjectMask)?;
    drag_over(app, (0.2, 0.3), (0.6, 0.8))?;
    wait_for_models(app, "finding an object in a box")?;
    screenshot(app, folder, "97-object-in-a-box")?;

    command(app, Command::PeopleMask)?;
    app.model.borrow_mut().toggle_body(Some(Body::Hair));
    wait_for_models(app, "finding hair")?;
    screenshot(app, folder, "98-hair")?;

    command(app, Command::DepthMask)?;
    wait_for_models(app, "telling near from far")?;
    app.model.borrow_mut().row_type(Row::DepthFar.id(), "30");
    screenshot(app, folder, "99-near")?;
    app.model.borrow_mut().toggle_picking();
    click_on(app, 0.5, 0.3)?;
    let range = match &settings(app).masks.last().context("no masks")?.parts[0].shape {
        Shape::Depth { range, .. } => *range,
        _ => [0.0; 2],
    };
    ensure!(range[1] - range[0] > 5.0 && range != [0.0, 30.0], "no distance was picked");
    screenshot(app, folder, "100-as-far-as-that")?;
    command(app, Command::Masks)
}

fn removing(app: &mut App, folder: &Path) -> Result<()> {
    app.model.borrow_mut().edit("Test", "without masks", |s| s.masks.clear());
    command(app, Command::Heal)?;
    app.model.borrow_mut().set_heal_kind(SpotKind::Remove);
    app.model.borrow_mut().row_type(Row::SpotSize.id(), "12");
    screenshot(app, folder, "104-something-to-remove")?;
    // Nobody paints the moment the tool is in hand. The model is loaded while
    // they aim.
    let aiming = Instant::now();
    while aiming.elapsed() < Duration::from_secs(5) {
        settle(app)?;
    }
    drag_over(app, (0.498, 0.46), (0.498, 0.60))?;
    // The next one can be painted while the first is being filled.
    drag_over(app, (0.2, 0.8), (0.3, 0.8))?;
    ensure!(settings(app).spots.len() == 2, "two things were not marked");
    screenshot(app, folder, "105-removing")?;
    wait_for_models(app, "removing two things")?;
    app.model.borrow_mut().row_type(Row::SpotSize.id(), "10");
    wait_for_models(app, "removing one of them again")?;
    command(app, Command::Heal)?;
    screenshot(app, folder, "106-removed")?;
    command(app, Command::Zoom)?;
    screenshot(app, folder, "107-removed-close")?;
    command(app, Command::Zoom)?;
    app.model.borrow_mut().edit("Test", "without spots", |s| s.spots.clear());
    settle(app)
}

fn blur(app: &mut App, folder: &Path) -> Result<()> {
    app.model.borrow_mut().open_sections = [Section::Blur].into();
    let row = Row::Slider(Slider::BlurAmount).id();
    app.model.borrow_mut().row_type(row, "100");
    wait_for_models(app, "distances for lens blur")?;
    screenshot(app, folder, "108-lens-blur")?;
    let mut slide = Samples::new("lens blur slider: event to GPU done");
    app.model.borrow_mut().row_grab(row);
    for i in 0..40 {
        app.wait_for_frame();
        std::thread::sleep(Duration::from_millis(17));
        slide.time(|| {
            app.model.borrow_mut().row_drag(0.5 + (i as f32 * 0.1).sin() * 0.3);
            app.idle()?;
            app.draw()?;
            app.wait_for_frame();
            Ok(())
        })?;
    }
    app.model.borrow_mut().let_go();
    slide.report();
    app.model.borrow_mut().row_type(row, "100");
    command(app, Command::PickFocus)?;
    click_on(app, 0.5, 0.85)?;
    let focus = settings(app).blur_focus;
    ensure!(focus > 0.0 && focus < 50.0, "the water in front is at {focus}");
    command(app, Command::PickFocus)?;
    screenshot(app, folder, "109-focus-in-front")?;
    // Something else, with the blur in place.
    let exposure = Row::Slider(Slider::Exposure).id();
    let mut slide = Samples::new("exposure with lens blur: event to GPU done");
    app.model.borrow_mut().row_grab(exposure);
    for i in 0..40 {
        app.wait_for_frame();
        std::thread::sleep(Duration::from_millis(17));
        slide.time(|| {
            app.model.borrow_mut().row_drag(0.5 + (i as f32 * 0.1).sin() * 0.1);
            app.idle()?;
            app.draw()?;
            app.wait_for_frame();
            Ok(())
        })?;
    }
    app.model.borrow_mut().let_go();
    slide.report();
    app.model.borrow_mut().edit("Test", "without blur", |s| {
        (s.blur_amount, s.exposure) = (0.0, 0.0);
    });
    settle(app)
}

fn noise(app: &mut App, folder: &Path) -> Result<()> {
    let row = Row::Slider(Slider::Denoise).id();
    app.model.borrow_mut().open_sections = [Section::Detail].into();
    app.model.borrow_mut().tabs.insert(Section::Detail, 1);
    app.model.borrow_mut().row_type(row, "60");
    settle(app)?;
    screenshot(app, folder, "101-removing-noise")?;
    wait_for_models(app, "removing noise")?;
    command(app, Command::Zoom)?;
    screenshot(app, folder, "102-without-noise")?;
    // From now on it follows the slider.
    let mut slide = Samples::new("denoise slider: event to GPU done");
    app.model.borrow_mut().row_grab(row);
    for i in 0..40 {
        app.wait_for_frame();
        std::thread::sleep(Duration::from_millis(17));
        slide.time(|| {
            app.model.borrow_mut().row_drag((i as f32 * 0.1).sin() * 0.3);
            app.idle()?;
            app.draw()?;
            app.wait_for_frame();
            Ok(())
        })?;
    }
    app.model.borrow_mut().let_go();
    slide.report();
    command(app, Command::SideBySide)?;
    screenshot(app, folder, "103-with-and-without")?;
    command(app, Command::SideBySide)?;
    command(app, Command::ZoomFit)
}

/// Suggests what to leave out. Everything is taken back at the end.
pub fn culling(app: &mut App, folder: &Path) -> Result<()> {
    command(app, Command::Library)?;
    app.model.borrow_mut().selection.clear();
    command(app, Command::AssistCulling)?;
    ensure!(app.model.borrow().dialog == Some(Dialog::Culling), "no dialog for culling");
    screenshot(app, folder, "110-culling")?;
    let start = Instant::now();
    let count = app.model.borrow().cull_form.found.unseen.len();
    app.model.borrow_mut().look_at_photos();
    app.idle()?;
    let mut slowest = Duration::ZERO;
    let mut pictured = false;
    while app.is_culling() {
        ensure!(start.elapsed() < Duration::from_secs(400), "looking at photos took too long");
        let frame = Instant::now();
        app.idle()?;
        app.draw()?;
        slowest = slowest.max(frame.elapsed());
        if !pictured && start.elapsed() > Duration::from_secs(3) {
            pictured = true;
            screenshot(app, folder, "111-culling-going-on")?;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let each = start.elapsed().as_secs_f64() * 1000.0 / count.max(1) as f64;
    println!(
        "looking at {count} photos: {:.1} s, {each:.0} ms each, slowest frame {:.0} ms",
        start.elapsed().as_secs_f64(),
        slowest.as_secs_f64() * 1000.0
    );
    settle(app)?;
    app.model.borrow_mut().change_culling(|o| o.repeats = true);
    screenshot(app, folder, "112-culling-found")?;
    {
        let model = app.model.borrow();
        let found = &model.cull_form.found;
        println!(
            "{} out of focus, {} with eyes closed, {} similar in {} groups, {} left alone",
            found.soft.len(),
            found.closed.len(),
            found.repeats(),
            found.groups.len(),
            found.spared
        );
        ensure!(found.unseen.is_empty(), "{} photos were left out", found.unseen.len());
    }
    let groups = app.model.borrow().cull_form.found.groups.len();
    app.model.borrow_mut().stack_found();
    settle(app)?;
    screenshot(app, folder, "113-culling-stacks")?;
    if groups > 0 {
        app.model.borrow_mut().undo();
        settle(app)?;
    }
    command(app, Command::AssistCulling)?;
    app.model.borrow_mut().select_found();
    settle(app)?;
    screenshot(app, folder, "114-culling-selected")?;
    let bar = std::mem::replace(&mut app.model.borrow_mut().filter_bar, true);
    app.model.borrow_mut().look_for_flaws(1);
    settle(app)?;
    screenshot(app, folder, "115-out-of-focus")?;
    app.model.borrow_mut().filter_bar = bar;
    app.model.borrow_mut().change_filter(|f| *f = pm_catalog::Filter::default());
    command(app, Command::Develop)
}
