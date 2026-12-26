//! The goal of exporting: 500 photos of many kinds, unattended, while someone
//! keeps on editing. `PHOTOMAGIC_MORE` names a second folder of photos, and
//! `PHOTOMAGIC_COUNT` another number of them.

use std::collections::HashSet;
use std::path::PathBuf;

use pm_edit::{Crop, Group, Patch};
use pm_engine::{DisplaySpace, StillRenderer};
use rayon::prelude::*;

use super::*;
use crate::model::{Action, Change, ExportScope};

/// What should become of a photo.
struct Expected {
    source: PathBuf,
    settings: Settings,
    file: PathBuf,
    size: Option<(u32, u32)>,
}

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    let count = std::env::var("PHOTOMAGIC_COUNT").ok().and_then(|c| c.parse().ok());
    let count = count.unwrap_or(500);
    if let Some(more) = std::env::var_os("PHOTOMAGIC_MORE") {
        add(app, more.into())?;
    }
    command(app, Command::Library)?;
    app.model.borrow_mut().browse_source(Source::All, None);
    app.act()?;
    settle(app)?;
    let all = app.model.borrow().photos.len();
    ensure!(all >= count, "{all} photos are not enough");
    app.model.borrow_mut().skip_rejected = false;
    edit_all(app, count)?;
    damage(app, folder)?;

    let broken: Vec<usize> = {
        let model = app.model.borrow();
        let all = model.photos.iter().enumerate();
        all.filter(|(_, id)| is_broken(&model, **id)).map(|(i, _)| i).collect()
    };
    ensure!(broken.len() == 3, "{} photos are broken", broken.len());
    let whole = (0..).filter(|i| !broken.contains(i)).take(count - broken.len());
    let chosen = whole.chain(broken.iter().copied()).collect();
    app.model.borrow_mut().index = if broken.contains(&0) { broken.len() } else { 0 };
    app.model.borrow_mut().selection = chosen;
    let out = folder.join("batch");
    app.model.borrow_mut().export.folder = Some(out.clone());
    let expected = expected(app, &out, count)?;
    let start = Instant::now();
    app.model.borrow_mut().actions.push(Action::Export(ExportScope::SelectedPhotos));
    app.act()?;
    ensure!(app.is_exporting(), "nothing is exported");
    keep_editing(app, start)?;
    let time = start.elapsed().as_secs_f64();
    println!("batch: {count} photos in {time:.0} s, {:.0} ms each", time * 1e3 / count as f64);
    println!("batch: “{}”", app.ui.get_status());
    memory(app, "after the batch")?;
    let report = match &app.model.borrow().dialog {
        Some(Dialog::Report(r)) => format!("{}\n{}", r.title, r.lines.join("\n")),
        _ => anyhow::bail!("there is no report of the damaged photos"),
    };
    println!("{report}");
    screenshot(app, folder, "70-batch-report")?;
    app.model.borrow_mut().close_dialog();
    check(app, &expected)
}

fn add(app: &mut App, more: PathBuf) -> Result<()> {
    app.model.borrow_mut().look_in(more);
    wait_until(app, "looking for more photos", |app| !app.model.borrow().import.looking)?;
    app.model.borrow_mut().import.plan.handling = Handling::Add;
    app.ui.global::<ui::Importing>().invoke_start();
    app.act()?;
    settle(app)?;
    let start = Instant::now();
    while app.is_importing() {
        ensure!(start.elapsed() < Duration::from_secs(60), "importing takes too long");
        settle(app)?;
    }
    println!("more photos imported in {:.1} s", start.elapsed().as_secs_f64());
    Ok(())
}

fn is_broken(model: &Model, photo: PhotoId) -> bool {
    model.library.path(photo).is_some_and(|p| crate::folders::name(&p).starts_with("broken"))
}

/// Adds photos of which only the first part is there by the time they are exported.
fn damage(app: &mut App, folder: &Path) -> Result<()> {
    let place = folder.join("damaged");
    std::fs::create_dir_all(&place)?;
    // Later than all others, so that nobody comes across them while editing.
    let taken = || "2090:01:01 00:00:00".to_string();
    let sample =
        |seed: u32| pm_raw::sample::Sample { seed, taken: taken(), ..Default::default() }.dng();
    let files: Vec<_> =
        (1..=3).map(|n| (place.join(format!("broken-{n}.dng")), sample(n))).collect();
    for (path, bytes) in &files {
        std::fs::write(path, bytes)?;
    }
    add(app, place)?;
    app.model.borrow_mut().browse_source(Source::All, None);
    app.act()?;
    settle(app)?;
    for (path, bytes) in &files {
        std::fs::write(path, &bytes[..bytes.len() / 2])?;
    }
    Ok(())
}

/// Every eighth photo stays as it is. The rest get presets, crops and turns.
fn edit_all(app: &mut App, count: usize) -> Result<()> {
    let presets: Vec<String> = {
        let model = app.model.borrow();
        let entries = model.presets.entries();
        entries.iter().step_by((entries.len() / 6).max(1)).take(6).map(|e| e.id()).collect()
    };
    let every = |n: usize, at: usize| (at..count).step_by(n).collect::<Vec<_>>();
    for (i, id) in presets.iter().enumerate() {
        app.model.borrow_mut().selection = every(8, i + 1).into_iter().collect();
        app.model.borrow_mut().apply_preset(id);
        app.model.borrow_mut().finish_pending();
    }
    let crop = Crop { x: 0.45, y: 0.55, width: 0.6, height: 0.5, angle: 0.0 };
    let cropped = Settings { crop: Some(crop), ..Default::default() };
    let photos: Vec<PhotoId> = {
        let model = app.model.borrow();
        every(5, 3).into_iter().map(|i| model.photos[i]).collect()
    };
    let patch = Patch::copy(&cropped, &[Group::Crop]);
    let change = Change::Patch { label: "Crop".into(), patch, before: None };
    app.model.borrow_mut().change_many(&photos, &change);
    app.model.borrow_mut().finish_pending();
    app.model.borrow_mut().selection = every(9, 4).into_iter().collect();
    app.command(Command::RotateRight);
    app.model.borrow_mut().finish_pending();
    settle(app)
}

fn expected(app: &App, out: &Path, count: usize) -> Result<Vec<Expected>> {
    let mut model = app.model.borrow_mut();
    let photos = model.photos_of(ExportScope::SelectedPhotos);
    ensure!(photos.len() == count, "{} photos are selected", photos.len());
    let batch = model.export_batch(&photos, model.export_outputs());
    let mut names = HashSet::new();
    photos
        .iter()
        .map(|id| {
            let name = format!("{}.jpg", batch.names[id][0]);
            ensure!(names.insert(name.to_lowercase()), "{name} would be made twice");
            Ok(Expected {
                source: model.library.path(*id).context("a photo has no file")?,
                settings: model.settings_for(*id).context("an edit cannot be read")?,
                file: out.join(name),
                size: model.exported_size(*id, &batch.outputs[0]),
            })
        })
        .collect()
}

/// Goes on with the first photos until the export is done.
fn keep_editing(app: &mut App, start: Instant) -> Result<()> {
    command(app, Command::Develop)?;
    wait_until(app, "loading a photo", |app| app.photo_ready())?;
    let mut frames = Samples::new("slider while exporting: event to GPU done");
    let mut switches = Samples::new("next photo while exporting, until it is sharp");
    let (mut most, mut said) = (0, 0);
    while app.is_exporting() {
        ensure!(start.elapsed() < Duration::from_secs(1500), "the export takes too long");
        let (x, y) = slider_at(app, Slider::Exposure)?;
        app.ui_window.send(UiEvent::PointerMoved { position: at(x, y) });
        app.ui_window.send(UiEvent::PointerPressed { position: at(x, y), button: LEFT });
        for i in 0..120 {
            let position = at(x + (i as f32 * 0.07).sin() * 60.0, y);
            app.wait_for_frame();
            std::thread::sleep(Duration::from_millis(17));
            let mut drawn = Duration::ZERO;
            let begun = Instant::now();
            frames.time(|| {
                app.ui_window.send(UiEvent::PointerMoved { position });
                app.draw()?;
                drawn = begun.elapsed();
                app.wait_for_frame();
                Ok(())
            })?;
            if begun.elapsed() > Duration::from_millis(100) {
                let ms = |d: Duration| d.as_secs_f64() * 1e3;
                let (all, at) = (ms(begun.elapsed()), start.elapsed().as_secs_f64());
                println!(
                    "a frame of {all:.0} ms after {at:.1} s, {:.0} until handed over",
                    ms(drawn)
                );
            }
            app.idle()?;
        }
        app.ui_window.send(UiEvent::PointerReleased { position: at(x, y), button: LEFT });
        settle(app)?;
        most = most.max(pm_engine::memory_in_use_mb().unwrap_or_default());
        switches.time(|| {
            key(app, Key::RightArrow);
            app.act()?;
            wait_until(app, "loading the next photo", |app| app.photo_ready()).map(|_| ())
        })?;
        let done = app.exported_files() / 100;
        if done > said {
            said = done;
            println!("{} files after {:.0} s", done * 100, start.elapsed().as_secs_f64());
        }
    }
    frames.report();
    switches.report();
    println!("memory while exporting: {most} MB at most");
    Ok(())
}

/// Every file has to be there, whole, of the right size and of the right moment.
/// One in twelve is also compared with the photo, drawn afresh.
fn check(app: &App, expected: &[Expected]) -> Result<()> {
    let start = Instant::now();
    let is_broken = |e: &Expected| crate::folders::name(&e.source).starts_with("broken");
    let (broken, sound): (Vec<_>, Vec<_>) = expected.iter().partition(|e| is_broken(e));
    for one in &broken {
        ensure!(!one.file.exists(), "a broken photo was exported");
    }
    let wrong: Vec<String> = sound
        .par_iter()
        .filter_map(|one| {
            file_is_right(one).err().map(|e| format!("{}: {e:#}", one.file.display()))
        })
        .collect();
    ensure!(wrong.is_empty(), "{} files are wrong. {}", wrong.len(), wrong[..1].join(""));

    let renderer = StillRenderer::new(&app.gpu, app.develop());
    let mut worst = (0.0, PathBuf::new());
    let sample: Vec<_> = sound.iter().step_by(12).collect();
    for one in &sample {
        let raw = pm_raw::PhotoFile::open(&one.source)?.decode()?;
        let mut photo = renderer.develop.load(&raw);
        renderer.develop.add_detail(&mut photo, None);
        let fresh = renderer.render(&photo, &one.settings, DisplaySpace::Srgb)?;
        let made = image::open(&one.file)?.into_rgb8();
        ensure!(made.dimensions() == (fresh.width, fresh.height), "not the same size");
        let far = made.as_raw().par_iter().zip(&fresh.rgb).map(|(a, b)| u64::from(a.abs_diff(*b)));
        let far = far.sum::<u64>() as f64 / fresh.rgb.len() as f64;
        if far > worst.0 {
            worst = (far, one.file.clone());
        }
    }
    println!(
        "batch: {} files are whole and right, {} broken photos were left out",
        sound.len(),
        broken.len()
    );
    println!(
        "batch: {} compared pixel by pixel, at most {:.2} of 255 apart on average ({}), checked in {:.0} s",
        sample.len(),
        worst.0,
        crate::folders::name(&worst.1),
        start.elapsed().as_secs_f64()
    );
    // What JPEG takes away from the finest detail.
    ensure!(worst.0 < 3.0, "an export does not look like its photo");
    Ok(())
}

fn file_is_right(one: &Expected) -> Result<()> {
    let picture = image::open(&one.file)?.into_rgb8();
    let size = picture.dimensions();
    if let Some(wanted) = one.size {
        ensure!(size == wanted, "{size:?} instead of {wanted:?}");
    }
    let taken = |path: &Path| -> Result<Option<String>> {
        Ok(pm_raw::PhotoFile::open(path)?.info()?.capture.taken)
    };
    let (theirs, ours) = (taken(&one.source)?, taken(&one.file)?);
    ensure!(theirs == ours, "taken at {ours:?} instead of {theirs:?}");
    Ok(())
}
