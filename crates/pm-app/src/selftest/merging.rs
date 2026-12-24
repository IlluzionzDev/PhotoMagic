//! Merging photos, with some that are made for it.

use image::{Rgb, RgbImage};

use super::*;

/// Something with plenty to recognise: many patches in many colours.
fn scene(width: u32, height: u32) -> RgbImage {
    let mut picture = RgbImage::from_fn(width, height, |x, y| {
        let sky = 150.0 - 90.0 * y as f32 / height as f32;
        Rgb([sky * 0.7, sky * 0.9, sky + 20.0 * x as f32 / width as f32].map(|v| v as u8))
    });
    let mut state = 12345u32;
    let mut below = |n: u32| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) % n
    };
    for _ in 0..1200 {
        let (x, y) = (below(width), below(height));
        let (w, h) = (6 + below(60), 6 + below(60));
        let colour = Rgb([below(200) as u8 + 20, below(200) as u8 + 20, below(200) as u8 + 20]);
        for v in y..(y + h).min(height) {
            for u in x..(x + w).min(width) {
                picture.put_pixel(u, v, colour);
            }
        }
    }
    picture
}

fn brighter(picture: &RgbImage, times: f32) -> RgbImage {
    let light = |v: u8| (f32::from(v) / 255.0).powf(2.2) * times;
    let mut out = picture.clone();
    for pixel in out.pixels_mut() {
        pixel.0 = pixel.0.map(|v| (light(v).min(1.0).powf(1.0 / 2.2) * 255.0).round() as u8);
    }
    out
}

fn current(app: &App) -> Result<(PhotoId, std::path::PathBuf)> {
    let model = app.model.borrow();
    let id = model.current().context("no photo")?;
    Ok((id, model.library.path(id).context("no path")?))
}

/// Merges everything that is listed, and returns the new file.
fn merge(app: &mut App, folder: &Path, with: Command, shot: &str) -> Result<std::path::PathBuf> {
    let before = app.model.borrow().photos.len();
    command(app, Command::SelectAll)?;
    command(app, with)?;
    let ui = app.ui.clone_strong();
    let merging = ui.global::<ui::Merging>();
    ensure!(merging.get_count() == before as i32, "{} photos to merge", merging.get_count());
    let start = Instant::now();
    if with == Command::MergePanorama {
        let ready = |app: &App| app.ui.global::<ui::Merging>().get_has_picture();
        wait_until(app, "a first look at the panorama", ready)?;
        println!("panorama: first look after {:.0} ms", start.elapsed().as_secs_f64() * 1e3);
    }
    screenshot(app, folder, shot)?;
    ensure!(!merging.get_has_problem(), "{}", merging.get_note());
    if with == Command::MergePanorama {
        // Another layout changes the picture, without loading anything again.
        let note = merging.get_note();
        let start = Instant::now();
        merging.invoke_choose_projection(3);
        app.act()?;
        let changed = |app: &App| app.ui.global::<ui::Merging>().get_note() != note;
        wait_until(app, "another layout", changed)?;
        println!("panorama: another layout after {:.0} ms", start.elapsed().as_secs_f64() * 1e3);
        merging.invoke_choose_projection(0);
        app.act()?;
    }
    let start = Instant::now();
    merging.invoke_merge();
    app.act()?;
    ensure!(app.model.borrow().dialog.is_none(), "the dialog is still there");
    wait_until(app, "merging", |app| !app.is_merging())?;
    settle(app)?;
    println!("{}: done after {:.0} ms", with.label(), start.elapsed().as_secs_f64() * 1e3);
    wait_until(app, "loading the result", |app| app.blank_cells == 0)?;
    let (id, path) = current(app)?;
    let model = app.model.borrow();
    let stack = model.library.photo(id).and_then(|p| p.stack).context("it is in no stack")?;
    ensure!(model.library.stack(stack).len() == before + 1, "not all photos are in the stack");
    Ok(path)
}

pub fn run(app: &mut App, folder: &Path) -> Result<()> {
    let picture = scene(2600, 1000);
    let (wide, bright) = (folder.join("for a panorama"), folder.join("for hdr"));
    std::fs::create_dir_all(&wide)?;
    std::fs::create_dir_all(&bright)?;
    for (i, left) in [0, 700, 1400].into_iter().enumerate() {
        let part = image::imageops::crop_imm(&picture, left, 0, 1200, 1000).to_image();
        part.save(wide.join(format!("part {}.png", i + 1)))?;
    }
    let part = image::imageops::crop_imm(&picture, 0, 0, 1200, 1000).to_image();
    for (i, times) in [0.4, 1.0, 2.5].into_iter().enumerate() {
        brighter(&part, times).save(bright.join(format!("exposure {}.png", i + 1)))?;
    }

    command(app, Command::Library)?;
    let look = |app: &mut App, photos: &Path| {
        app.open(photos, None);
        wait_until(app, "reading the photos to merge", |app| app.model.borrow().photos.len() == 3)?;
        settle(app)
    };
    look(app, &wide)?;
    let path = merge(app, folder, Command::MergePanorama, "60-panorama")?;
    let (width, height) = pm_raw::PhotoFile::open(&path)?.size()?;
    ensure!((2350..2800).contains(&width) && (850..1100).contains(&height), "{width} × {height}");
    screenshot(app, folder, "61-panorama-made")?;
    look(app, &bright)?;
    let path = merge(app, folder, Command::MergeHdr, "62-hdr")?;
    let size = pm_raw::PhotoFile::open(&path)?.size()?;
    ensure!(size == (1200, 1000), "{size:?}");
    command(app, Command::Develop)?;
    wait_until(app, "opening the merged photo", |app| app.photo_ready())?;
    screenshot(app, folder, "63-hdr-made")?;

    // Closing the dialog stops everything. A closed stack is only one photo.
    command(app, Command::Library)?;
    command(app, Command::ToggleStack)?;
    command(app, Command::SelectAll)?;
    command(app, Command::MergeHdr)?;
    ensure!(app.is_merging(), "nothing was started");
    app.ui.global::<ui::Merging>().invoke_close();
    app.act()?;
    settle(app)?;
    ensure!(!app.is_merging(), "it goes on without a dialog");
    Ok(())
}
