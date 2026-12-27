//! PhotoMagic without a window. Run `pm` on its own for the list of commands.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail, ensure};
use half::f16;
use pm_ai::{Assistant, Models, Skill};
use pm_catalog::{
    ContentId, Edit, EditReader, Naming, cache_folder, data_folder, facts_of, is_finished,
    smart_copy, start_of,
};
use pm_edit::{
    Combine, Crop, Dab, Local, Mask, Part, Patch, Path as Line, Placement, Profile, Settings,
    Shape, Spot, Stroke, WhiteBalance,
};
use pm_engine::{
    Develop, DisplaySpace, Gpu, HistogramReader, Mark, Photo, PhotoRows, Scene, Show, Spacing,
    Still, StillRenderer, ThumbnailGrid, Tile, View,
};
use pm_export::{
    About, ColourSpace, Existing, ExportOptions, Exporter, Format, Job, Made, MarkKind, Medium,
    Metadata, Output, Sharpen, Size, Watermark, draw, encode,
};
use pm_merge::{
    Ghosts, HdrOptions, Kind, PanoramaOptions, Photos, Projection, merge_hdr, merge_panorama,
};
use pm_preset::{Preset, PresetLibrary, read_file};
use pm_profile::ProfileLibrary;
use pm_raw::{Mosaic, PhotoFile, Pixels, RawPhoto};

const HELP: &str = "\
pm export <raw>... --to <folder>    export with the edits made in PhotoMagic
    --format <name>                 jpeg, tiff, png, avif, jxl, heic, dng or original
    --8-bit                         instead of 16 bits, for tiff, png and jxl
    --long-edge <pixels>            make the longest side this size (never larger)
    --quality <1-100>               90 unless given
    --max-kb <size>                 lower the quality until files are no larger than this
    --colour <name>                 srgb, p3, adobe, prophoto, rec2020 or an .icc file
    --sharpen <for>                 screen, matte or glossy
    --watermark <text>              in the bottom right corner
    --name <pattern>                such as {date}-{number} or {name}-web
    --overwrite, --skip             if a file is there already, instead of a new name
    --no-metadata                   leave out all details
    --with-place                    include where it was taken
    --hdr                           bright highlights for photos that have them, in jpeg and avif
    --settings <file>               use a preset or settings file instead of the saved edits
pm hdr <raw>...                     merge exposures of one scene into a DNG next to the first
    --no-align                      for photos from a tripod
    --ghosts <off|low|medium|high>  how carefully to look for things that moved
pm panorama <raw>...                join photos taken side by side, likewise
    --projection <name>             perspective, cylindrical or spherical
    --no-crop                       keep the uneven edges
    --to <file>                     where to write, for both, and
    --no-auto                       without automatic light in the preview
pm render <raw> <out.png> [file]    a quick look with a preset or settings file, next to the
                                    camera's own version
pm presets <file or folder>...      show what Lightroom presets would bring, without adding them
pm models                           list the models that AI tools need, and which are here
pm models download <name>...        or all. They stay on this computer, as do your photos
pm models delete <name>...
pm assess <raw>...                  how sharp photos are, whose eyes are closed, and how
                                    much each looks like the one before
pm check <raw>...                   confirm that exports match the screen
pm check decoder <raw>...           confirm that the quick decoder reads what rawler reads
pm check demosaic <raw>...          how well missing colours are filled in: each photo is made
                                    smaller, laid out as a sensor sees it and filled in again
    --dump <folder>                 also write what was compared, to try other ways with
pm check pixels <raw>...            which pixels are mended as stuck, and which of them in many
                                    photos: those are the sensor's own
pm bench <open|sliders|masks|grid|export|all> <raw>...   measure speed
pm bench stages <raw>               how long each step of a frame takes on the graphics card
pm bench detail <raw>               how long each step of filling in full resolution takes
pm bench amount <raw>               how long a frame takes while the amount of noise removal changes
pm bench denoise <raw> [file]       how long removing noise takes. The clean samples go to the
                                    file, to compare two versions of PhotoMagic
pm bench regions <raw>              check that parts of a picture drawn on their own fit together
pm snapshot <raw> <folder>          draw a photo in many ways, to compare two versions of PhotoMagic
pm snapshot compare <folder> <folder>   tell how far two such sets of pictures are apart";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let paths = |from: usize| args[from..].iter().map(PathBuf::from).collect::<Vec<_>>();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["export", ..] if args.len() > 1 => export_all(&args[1..]),
        ["render", input, output] => render(Path::new(input), Path::new(output), None),
        ["render", input, output, settings] => {
            render(Path::new(input), Path::new(output), Some(Path::new(settings)))
        }
        [kind @ ("hdr" | "panorama"), _, ..] => merge(kind, &args[1..]),
        ["presets", _, ..] => presets(&paths(1)),
        ["models"] => {
            list_models(&assistant()?);
            Ok(())
        }
        ["models", what @ ("download" | "delete"), _, ..] => change_models(what, &args[2..]),
        ["assess", _, ..] => assess(&paths(1)),
        ["check", "decoder", _, ..] => check_decoder(&paths(2)),
        ["check", "demosaic", _, ..] => check_demosaic(&args[2..]),
        ["check", "pixels", _, ..] => check_pixels(&paths(2)),
        ["check", _, ..] => check(&paths(1)),
        ["bench", section @ ("open" | "sliders" | "masks" | "grid" | "export" | "all"), _, ..] => {
            bench(section, &paths(2))
        }
        ["bench", "stages", file] => bench_stages(Path::new(file)),
        ["bench", "detail", file] => bench_detail(Path::new(file)),
        ["bench", "amount", file] => bench_amount(Path::new(file)),
        ["bench", "denoise", file] => bench_denoise(Path::new(file), None),
        ["bench", "denoise", file, out] => bench_denoise(Path::new(file), Some(Path::new(out))),
        ["snapshot", "compare", a, b] => compare_snapshots(Path::new(a), Path::new(b)),
        ["bench", "regions", file] => region_error(Path::new(file)),
        ["snapshot", file, folder] => snapshot(Path::new(file), Path::new(folder)),
        _ => {
            println!("{HELP}");
            Ok(())
        }
    }
}

/// The engine, with the user's own profiles.
fn engine(gpu: &Gpu) -> Result<Arc<Develop>> {
    let profiles = ProfileLibrary::open(data_folder()?.join("profiles"));
    Ok(Arc::new(Develop::new(gpu, Arc::new(profiles))))
}

fn assistant() -> Result<Assistant> {
    let data = data_folder()?;
    Ok(Assistant::open(&data, &cache_folder(&data)))
}

fn list_models(assistant: &Assistant) {
    let models = assistant.runtime.models();
    for model in Models::all() {
        let here = if models.has(model.skill) { "here" } else { "not here" };
        let size = model.bytes() as f64 / 1e6;
        println!("{:<9} {size:>4.0} MB  {here:<9} {}", model.skill.folder(), model.about);
        println!("{:29}{} ({}), {}", "", model.by, model.licence, model.home);
    }
    println!("\nthey are kept in {}", models.folder().display());
}

fn change_models(what: &str, names: &[String]) -> Result<()> {
    let assistant = assistant()?;
    let skills: Vec<Skill> = if names == ["all"] {
        Models::all().iter().map(|m| m.skill).collect()
    } else {
        let find = |name: &String| {
            Skill::named(name).with_context(|| format!("there is no model called {name}"))
        };
        names.iter().map(find).collect::<Result<_>>()?
    };
    let models = assistant.runtime.models();
    for skill in skills {
        let title = skill.model().title;
        if what == "delete" {
            models.delete(skill)?;
            println!("{title} is gone");
            continue;
        }
        let shown = std::sync::atomic::AtomicU32::new(0);
        let report = |done: f32| {
            let tenth = (done * 10.0) as u32;
            if shown.swap(tenth, std::sync::atomic::Ordering::Relaxed) < tenth {
                eprintln!("{title}: {}%", tenth * 10);
            }
            Ok(())
        };
        models.fetch(skill, &report).with_context(|| format!("cannot download {title}"))?;
        println!("{title} is here");
    }
    Ok(())
}

/// Every frame changes how much of the noise is gone, as its slider does. The
/// photo's own samples stand in for clean ones: no model is needed for this.
fn bench_amount(file: &Path) -> Result<()> {
    let gpu = Gpu::headless()?;
    let develop = engine(&gpu)?;
    let raw = PhotoFile::open(file)?.decode()?;
    let megapixels = f64::from(raw.width * raw.height) / 1e6;
    let samples = &raw.mosaic().context("only RAW photos have noise to remove")?.samples;
    let mut photo = develop.load(&raw);
    let clean = develop.upload_clean(&photo, samples, true)?;
    gpu.wait();
    let target = gpu.photo_target(SCREEN);
    let histogram = HistogramReader::new(&gpu);
    let settings = Settings { exposure: 0.3, contrast: 30.0, ..Settings::default() };
    let mut drawing = View::default();
    for (zoom, name) in [(None, "fit"), (Some(1.0), "100%")] {
        let mut frame = |photo: &Photo| {
            let canvas = photo.canvas(&settings);
            let placement = match zoom {
                Some(zoom) => Placement::zoomed(canvas, area(SCREEN), zoom, [0.5, 0.5]),
                None => Placement::fitted(canvas, area(SCREEN), 0.0),
            };
            let scene = Scene {
                photo,
                settings: &settings,
                placement,
                space: DisplaySpace::DisplayP3,
                show: Show::Picture,
                headroom: 0.0,
            };
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            develop.render_changes(&mut encoder, &mut drawing, &scene, &target);
            let view = target.create_view(&Default::default());
            histogram.record(&mut encoder, &view, SCREEN);
            gpu.queue.submit([encoder.finish()]);
            gpu.wait();
        };
        Timings::collect(100, |i| {
            photo = develop.denoised(&photo, &clean, 0.5 + 0.5 * (i as f32 * 0.05).sin(), false);
            gpu.wait();
        })
        .report(&format!("amount of noise removal alone: {megapixels:.0} MP at {name}"), 16.0);
        Timings::collect(100, |i| {
            photo = develop.denoised(&photo, &clean, 0.5 + 0.5 * (i as f32 * 0.05).sin(), false);
            frame(&photo);
        })
        .report(
            &format!("amount of noise removal, with the frame: {megapixels:.0} MP at {name}"),
            16.0,
        );
    }
    Ok(())
}

/// Takes the noise out of a photo twice: the first time, models are loaded.
fn bench_denoise(file: &Path, out: Option<&Path>) -> Result<()> {
    let assistant = assistant()?;
    let raw = PhotoFile::open(file)?.decode()?;
    let mut clean = Vec::new();
    for turn in ["first", "again"] {
        let start = Instant::now();
        clean = pm_ai::denoise(&assistant.runtime, &raw, &|_| Ok(()))?;
        println!("removing noise, {turn}: {:.2} s", start.elapsed().as_secs_f64());
    }
    if let Some(out) = out {
        let bytes: Vec<u8> = clean.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(out, bytes)?;
    }
    Ok(())
}

/// Tells how good photos are, and how much each looks like the one before.
fn assess(files: &[PathBuf]) -> Result<()> {
    let assistant = assistant()?;
    println!("sharp  faces  closed  like the last  file");
    let start = Instant::now();
    let mut last: Option<Vec<u8>> = None;
    for path in files {
        let file = PhotoFile::open(path)?;
        let picture = file.largest_preview()?.context("there is no picture inside")?;
        let size = file.size()?;
        let turns = file.quarter_turns();
        let long_side = size.0.max(size.1);
        let found = pm_ai::assess(&assistant.runtime, &picture, turns, long_side, &|_| Ok(()))?;
        let sharp = found.sharp.map_or("-".into(), |s| s.to_string());
        let like = last.map_or(0.0, |l| pm_ai::likeness(&l, &found.look));
        let (faces, closed) = (found.faces.len(), found.closed());
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        println!("{sharp:>5}  {faces:>5}  {closed:>6}  {like:>13.2}  {name}");
        last = Some(found.look);
    }
    let each = start.elapsed().as_millis() as usize / files.len().max(1);
    println!("{} photos, {each} ms each", files.len());
    Ok(())
}

fn merge(kind: &str, args: &[String]) -> Result<()> {
    let (mut hdr, mut wide) = (HdrOptions::default(), PanoramaOptions::default());
    let (mut files, mut to, mut auto) = (Vec::new(), None, true);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--no-align" => hdr.align = false,
            "--no-crop" => wide.crop = false,
            "--no-auto" => auto = false,
            "--to" => to = Some(PathBuf::from(value()?)),
            "--ghosts" => {
                hdr.ghosts = match value()?.as_str() {
                    "off" => Ghosts::Off,
                    "low" => Ghosts::Low,
                    "medium" => Ghosts::Medium,
                    "high" => Ghosts::High,
                    other => bail!("--ghosts cannot be {other}"),
                };
            }
            "--projection" => {
                wide.projection = match value()?.as_str() {
                    "perspective" => Projection::Perspective,
                    "cylindrical" => Projection::Cylindrical,
                    "spherical" => Projection::Spherical,
                    other => bail!("--projection cannot be {other}"),
                };
            }
            unknown if unknown.starts_with("--") => bail!("there is no {unknown}"),
            file => files.push(PathBuf::from(file)),
        }
    }
    let gpu = Gpu::headless()?;
    let photos = Photos::open(&gpu, engine(&gpu)?, files.clone())?;
    let start = Instant::now();
    let load = |i: usize| photos.load(i);
    let (kind, merged) = if kind == "hdr" {
        (Kind::Hdr, merge_hdr(&photos.shots, &load, hdr, &|_| Ok(()))?)
    } else {
        (Kind::Panorama, merge_panorama(&photos.shots, &load, wide, &|_| Ok(()))?)
    };
    let took = start.elapsed().as_secs_f32();
    for i in &merged.left_out {
        println!("left out, because it does not fit the others: {}", files[*i].display());
    }
    let (width, height) = (merged.light.width, merged.light.height);
    let path = match to {
        Some(path) => path,
        None => photos.free_name(kind)?,
    };
    let start = Instant::now();
    photos.save(merged, kind, auto, &path)?;
    let saved = start.elapsed().as_secs_f32();
    println!("{} ({width} × {height}, {took:.1} s, saved in {saved:.1} s)", path.display());
    Ok(())
}

/// A preset from a file: one of ours, one of Lightroom's, or just the settings
/// that matter.
fn preset_from(path: &Path) -> Result<Preset> {
    let about = || format!("cannot use {}", path.display());
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
        let text = std::fs::read_to_string(path).with_context(about)?;
        if let Ok(preset) = serde_json::from_str::<Preset>(&text) {
            return Ok(preset);
        }
        let settings = serde_json::from_str::<Patch>(&text).with_context(about)?;
        return Ok(Preset::new("", settings));
    }
    let found = read_file(path).with_context(about)?;
    let profile = found.profile.iter().map(|(name, _)| format!("the profile “{name}”"));
    for name in found.missing.iter().cloned().chain(profile) {
        eprintln!("{}: {name} is left out", path.display());
    }
    Ok(found.preset)
}

/// Imports into a library that is thrown away again.
fn presets(paths: &[PathBuf]) -> Result<()> {
    let folder = std::env::temp_dir().join(format!("photomagic-presets-{}", std::process::id()));
    let mut library = PresetLibrary::open(&folder);
    let report = library.import(paths, &ProfileLibrary::open(folder.join("profiles")));
    let _ = std::fs::remove_dir_all(&folder);
    for id in &report.added {
        println!("{id}");
    }
    println!("\n{} presets can be imported", report.added.len());
    for (name, count) in &report.missing {
        println!("  not supported in {count}: {name}");
    }
    for problem in &report.problems {
        println!("  cannot use {}: {}", problem.file.display(), problem.reason);
    }
    Ok(())
}

fn export_all(args: &[String]) -> Result<()> {
    let mut options = ExportOptions::default();
    let mut preset = None;
    let mut photos = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--to" => options.folder = Some(value()?.into()),
            "--format" => options.format = format_named(value()?)?,
            "--8-bit" => options.deep = false,
            "--long-edge" => {
                options.size = Size::LongEdge(value()?.parse().context("--long-edge")?);
            }
            "--quality" => options.quality = value()?.parse().context("--quality")?,
            "--max-kb" => {
                options.most_kilobytes = Some(value()?.parse().context("--max-kb")?);
            }
            "--colour" => {
                let name = value()?;
                options.space = match name.as_str() {
                    "srgb" => ColourSpace::Srgb,
                    "p3" => ColourSpace::DisplayP3,
                    "adobe" => ColourSpace::AdobeRgb,
                    "prophoto" => ColourSpace::ProPhoto,
                    "rec2020" => ColourSpace::Rec2020,
                    file => ColourSpace::Profile(file.into()),
                };
            }
            "--sharpen" => {
                let medium = match value()?.as_str() {
                    "screen" => Medium::Screen,
                    "matte" => Medium::Matte,
                    "glossy" => Medium::Glossy,
                    other => bail!("--sharpen is screen, matte or glossy, not {other}"),
                };
                options.sharpen = Some(Sharpen { medium, ..Default::default() });
            }
            "--watermark" => {
                let kind = MarkKind::Text(value()?.clone());
                options.watermark = Some(Watermark { kind, ..Default::default() });
            }
            "--name" => options.naming = value()?.clone(),
            "--overwrite" => options.existing = Existing::Overwrite,
            "--skip" => options.existing = Existing::Skip,
            "--no-metadata" => options.details = Metadata::Nothing,
            "--with-place" => options.without_place = false,
            "--hdr" => options.hdr = true,
            "--settings" => preset = Some(preset_from(Path::new(value()?))?),
            other if other.starts_with("--") => bail!("unknown option {other}\n\n{HELP}"),
            _ => photos.push(PathBuf::from(arg)),
        }
    }
    if photos.is_empty() || options.folder.is_none() {
        bail!("say which photos to export, and where with --to\n\n{HELP}");
    }
    // The app may be running, so this only ever reads.
    let catalog = data_folder()?.join(pm_catalog::CATALOG);
    let edits = if catalog.exists() { Some(EditReader::open(&catalog)?) } else { None };
    let gpu = Gpu::headless()?;
    let (send, outcomes) = std::sync::mpsc::channel();
    let exporter = Exporter::new(&gpu, engine(&gpu)?, move |outcome| {
        let _ = send.send(outcome);
    });
    let options = Arc::new(options);
    let assistant = Arc::new(assistant()?);
    let mut failed = 0;
    for (i, photo) in photos.iter().enumerate() {
        let edit = || -> Result<Edit> {
            let start = start_of(is_finished(photo));
            let Some(preset) = &preset else {
                let Some(edits) = &edits else {
                    return Ok(Edit { settings: start, ..Default::default() });
                };
                let id = edits.photo_at(&std::path::absolute(photo)?)?;
                let saved = id.map(|id| edits.read(id)).transpose()?.flatten();
                return Ok(saved.map_or_else(
                    || Edit { settings: start, ..Default::default() },
                    |(edit, _)| edit,
                ));
            };
            let iso = PhotoFile::open(photo)?.info()?.iso;
            Ok(Edit { settings: preset.apply(&start, 1.0, iso), ..Default::default() })
        };
        let add = || -> Result<()> {
            let edit = edit()?;
            let name = Naming(&options.naming).name(photo, &facts_of(photo)?, options.first + i);
            let path = photo.clone();
            let (assistant, settings) = (assistant.clone(), edit.settings.clone());
            let content = ContentId::of(photo)?.0;
            exporter.add(Job {
                tag: 0,
                source: photo.clone(),
                read: Box::new(move || PhotoFile::open(&path)?.decode()),
                complete: Some(Box::new(move |develop, raw, loaded| {
                    assistant.complete(develop, &content, raw, loaded, &settings, &|_| Ok(()))
                })),
                settings: edit.settings,
                about: About::default(),
                sidecar: None,
                outputs: vec![Output { name, options: options.clone(), check: None }],
            });
            Ok(())
        };
        if let Err(e) = add() {
            failed += 1;
            eprintln!("{}: {e:#}", photo.display());
        }
    }
    for outcome in outcomes.iter().take(photos.len() - failed) {
        match outcome.result {
            Ok(Made::File(path)) => println!("{}", path.display()),
            Ok(Made::Skipped(path)) => println!("{} was there already", path.display()),
            Err(e) => {
                failed += 1;
                eprintln!("{}: {e:#}", outcome.source.display());
            }
        }
    }
    if failed > 0 {
        bail!("{failed} of {} photos could not be exported", photos.len());
    }
    Ok(())
}

fn format_named(name: &str) -> Result<Format> {
    Ok(match name {
        "jpeg" | "jpg" => Format::Jpeg,
        "png" => Format::Png,
        "tiff" | "tif" => Format::Tiff,
        "avif" => Format::Avif,
        "jxl" => Format::JpegXl,
        "heic" => Format::Heic,
        "dng" => Format::Dng,
        "original" => Format::Original,
        _ => bail!("there is no format called {name}\n\n{HELP}"),
    })
}

fn area(size: (u32, u32)) -> [f32; 2] {
    [size.0 as f32, size.1 as f32]
}

/// Draws a view the way the window does, as 8-bit RGB.
fn on_screen(
    gpu: &Gpu,
    develop: &Develop,
    photo: &Photo,
    settings: &Settings,
    placement: Placement,
    size: (u32, u32),
) -> Result<Still> {
    let target = gpu.photo_target(size);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let scene = Scene {
        photo,
        settings,
        placement,
        space: DisplaySpace::Srgb,
        show: Show::Picture,
        headroom: 0.0,
    };
    develop.render(&mut encoder, &mut View::default(), &scene, &target);
    gpu.queue.submit([encoder.finish()]);
    let rgb = gpu
        .read_texture(&target)?
        .as_chunks::<8>()
        .0
        .iter()
        .flat_map(|p| {
            [0, 2, 4].map(|i| {
                let v = f16::from_le_bytes([p[i], p[i + 1]]).to_f32();
                (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
            })
        })
        .collect();
    Ok(Still { width: size.0, height: size.1, rgb })
}

/// The whole picture, with its longest side at the given size.
fn fitted(
    gpu: &Gpu,
    develop: &Develop,
    photo: &Photo,
    settings: &Settings,
    longest: u32,
) -> Result<Still> {
    let canvas = photo.canvas(settings);
    let scale = longest as f32 / canvas.width.max(canvas.height);
    let size = ((canvas.width * scale).round() as u32, (canvas.height * scale).round() as u32);
    on_screen(gpu, develop, photo, settings, Placement::fitted(canvas, area(size), 0.0), size)
}

/// Renders at 1600 pixels, next to the camera's own preview.
fn render(input: &Path, output: &Path, preset: Option<&Path>) -> Result<()> {
    let gpu = Gpu::headless()?;
    let file = PhotoFile::open(input)?;
    let raw = file.decode()?;
    println!(
        "{:?}\n{}x{} wb {:?} turns {}",
        raw.info, raw.width, raw.height, raw.wb, raw.quarter_turns
    );
    match &raw.pixels {
        Pixels::Mosaic(m) => println!("cfa {:?} black {:?} white {:?}", m.cfa, m.black, m.white),
        Pixels::Light(_) => println!("light in every colour"),
        Pixels::Finished(_) => println!("a finished picture"),
    }
    let develop = engine(&gpu)?;
    let mut photo = develop.load(&raw);
    println!("as shot {:?}", photo.as_shot());
    println!("lens    {}", photo.lens().unwrap_or("not measured"));
    let preset = preset.map(preset_from).transpose()?.unwrap_or_default();
    let mut settings = preset.apply(&start_of(file.is_finished()), 1.0, raw.info.iso);
    photo.measure_upright(&mut settings);
    if !pm_ai::needed(&settings).is_empty() {
        let start = Instant::now();
        let content = ContentId::of(input)?.0;
        photo = assistant()?.complete(&develop, &content, &raw, photo, &settings, &|_| Ok(()))?;
        println!("AI tools took {:.1} s", start.elapsed().as_secs_f32());
    }
    let still = fitted(&gpu, &develop, &photo, &settings, 1600)?;
    let ours = image::RgbImage::from_raw(still.width, still.height, still.rgb).context("size")?;
    ours.save(output)?;
    println!("ours   mean {:?}", mean(&ours));
    if let Some(p) = file.preview()? {
        let camera = image::RgbaImage::from_raw(p.width, p.height, p.rgba).context("size")?;
        let camera = image::DynamicImage::from(camera).into_rgb8();
        println!("camera mean {:?}  ({}x{})", mean(&camera), p.width, p.height);
        camera.save(output.with_extension("camera.png"))?;
    }
    Ok(())
}

/// A strong edit that uses every stage, for tests on real photos.
fn everything(size: (u32, u32)) -> Settings {
    Settings {
        white_balance: Some(WhiteBalance { kelvin: 6200.0, tint: 8.0 }),
        exposure: 0.3,
        contrast: 15.0,
        highlights: -60.0,
        shadows: 50.0,
        whites: 10.0,
        blacks: 5.0,
        texture: 30.0,
        clarity: 30.0,
        dehaze: 20.0,
        vibrance: 25.0,
        curve: vec![[0.0, 0.0].into(), [0.25, 0.3].into(), [1.0, 1.0].into()],
        profile: Some(Profile { name: "Warm print".into(), amount: 70.0 }),
        mixer_saturation: [10.0, 10.0, 0.0, -20.0, 0.0, 30.0, 0.0, 0.0],
        grade_shadows: [220.0, 20.0, 0.0],
        grade_highlights: [40.0, 15.0, 0.0],
        noise_luminance: 25.0,
        perspective_vertical: 15.0,
        vignette_amount: -25.0,
        crop: Some(Crop { width: 0.7, height: 0.7, ..Crop::FULL }.with_angle(3.0, size)),
        ..Default::default()
    }
}

/// How a smart preview compares with its original at the same size on screen,
/// where one of the preview's pixels fills `zoom` of them: the average difference in brightness and
/// colour, and how much fine detail it shows for each part in the original.
fn compare_smart(
    gpu: &Gpu,
    develop: &Develop,
    original: &Photo,
    smart: &Photo,
    settings: &Settings,
    zoom: f32,
) -> Result<(f32, f32)> {
    let ratio = smart.size(0).0 as f32 / original.size(0).0 as f32;
    let size = (1600, 1000);
    let see = |photo: &Photo, zoom: f32| {
        let place = Placement::zoomed(photo.canvas(settings), area(size), zoom, [0.5, 0.5]);
        on_screen(gpu, develop, photo, settings, place, size)
    };
    let (a, b) = (see(original, ratio * zoom)?, see(smart, zoom)?);
    let (colour_a, colour_b) = (blocks(&a.rgb, size.0), blocks(&b.rgb, size.0));
    let off: f32 = colour_a.iter().zip(&colour_b).map(|(a, b)| (a - b).abs()).sum();
    let detail = |rgb: &[u8]| {
        let steps = rgb.as_chunks::<3>().0.windows(2).map(|p| u64::from(p[0][1].abs_diff(p[1][1])));
        steps.sum::<u64>().max(1) as f32
    };
    Ok((off / colour_a.len() as f32, detail(&b.rgb) / detail(&a.rgb)))
}

/// Compares exports with what the window would show, in two ways:
/// - At 100%, every pixel should be the same.
/// - Fitted to the window, brightness and colour should be the same. This reads
///   back a real JPEG and compares averages of 8x8 blocks, because shrinking a
///   photo before or after editing it changes the finest texture.
///
/// Also compares the photo with its smart preview.
/// Decodes every file the quick way and by rawler alone. Both must give the same
/// photo, down to the last sample.
fn check_decoder(files: &[PathBuf]) -> Result<()> {
    let (mut quick, mut differing) = (0, 0);
    let mut times: [Vec<f64>; 2] = Default::default();
    for path in files {
        // So that neither way has to wait for the disk.
        drop(std::fs::read(path));
        let file = PhotoFile::open(path)?;
        let timed = |careful: bool| {
            let start = Instant::now();
            let photo = if careful { file.decode_carefully() } else { file.decode() };
            (photo, start.elapsed().as_secs_f64() * 1000.0)
        };
        let ((new, new_time), (old, old_time)) = (timed(false), timed(true));
        let same = match (&new, &old) {
            (Ok(new), Ok(old)) => {
                let mosaic = |photo: &RawPhoto| match &photo.pixels {
                    Pixels::Mosaic(m) => Some((m.samples.clone(), m.cfa, m.black, m.white)),
                    _ => None,
                };
                let rest = |p: &RawPhoto| (p.width, p.height, p.wb, p.xyz_to_cam, p.quarter_turns);
                mosaic(new).is_some() && mosaic(new) == mosaic(old) && rest(new) == rest(old)
            }
            (Err(new), Err(old)) => format!("{new:#}") == format!("{old:#}"),
            _ => false,
        };
        if file.is_decoded_quickly() {
            quick += 1;
            times[0].push(new_time);
            times[1].push(old_time);
        }
        if !same {
            differing += 1;
            println!("DIFFERENT {}", path.display());
        }
    }
    for (name, times) in ["the quick decoder", "rawler alone"].iter().zip(&mut times) {
        times.sort_by(f64::total_cmp);
        if let Some(median) = times.get(times.len() / 2) {
            println!("{name:<18} median {median:7.2} ms");
        }
    }
    println!("{} files, {quick} of them decoded the quick way", files.len());
    ensure!(differing == 0, "{differing} files come out differently");
    println!("every file comes out the same both ways");
    Ok(())
}

/// A picture whose every colour is known, as a sensor would have recorded it.
struct Trial {
    name: &'static str,
    width: usize,
    height: usize,
    /// White-balanced, three numbers a pixel.
    truth: Vec<f32>,
    photo: RawPhoto,
}

/// Numbers that follow one another without a pattern (xorshift), from 0 to 1.
struct Chance(u64);

impl Chance {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Spread like noise is, around 0 with a deviation of 1 (Box and Muller).
    fn bell(&mut self) -> f32 {
        let (a, b) = (self.next().max(1e-7), self.next());
        (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
    }
}

/// A quarter of the size in each direction, straight from what the sensor
/// measured: each colour is the mean of its own readings in a block of sixteen,
/// weighted so that all three colours sit at the middle of the block. Nothing in
/// it was filled in, so it does not depend on what is being checked.
fn known_picture(raw: &RawPhoto) -> Result<(usize, usize, Vec<f32>)> {
    let mosaic = raw.mosaic().context("this needs a RAW file from a camera")?;
    let (width, height) = (raw.width as usize / 4, raw.height as usize / 4);
    let weight = |at: usize| 1.0 - (at as f32 - 1.5).abs() / 2.0;
    let mut truth = vec![0.0f32; width * height * 3];
    for (y, row) in truth.chunks_exact_mut(width * 3).enumerate() {
        for (x, out) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let (mut sum, mut weights) = ([0.0f32; 3], [0.0f32; 3]);
            for dy in 0..4 {
                for dx in 0..4 {
                    let place = (dy & 1) * 2 + (dx & 1);
                    let colour = mosaic.cfa[place] as usize;
                    let sample = mosaic.samples[(y * 4 + dy) * raw.width as usize + x * 4 + dx];
                    let level = (sample as f32 - mosaic.black[place])
                        / (mosaic.white[place] - mosaic.black[place]);
                    let share = weight(dx) * weight(dy);
                    sum[colour] += share * level.clamp(-0.05, 1.0) * raw.wb[colour];
                    weights[colour] += share;
                }
            }
            for c in 0..3 {
                out[c] = (sum[c] / weights[c]).max(0.0);
            }
        }
    }
    Ok((width, height, truth))
}

/// Softens a picture as a lens and the filter before a sensor do.
fn softened(truth: &[f32], width: usize, height: usize, spread: f32) -> Vec<f32> {
    let weights: Vec<f32> = (-3..=3).map(|i| (-0.5 * (i as f32 / spread).powi(2)).exp()).collect();
    let total: f32 = weights.iter().sum();
    let at = |i: isize, last: usize| i.clamp(0, last as isize - 1) as usize;
    let mut across = vec![0.0f32; truth.len()];
    for y in 0..height {
        for x in 0..width {
            for c in 0..3 {
                let sum: f32 = (0..7)
                    .map(|k| {
                        weights[k]
                            * truth[(y * width + at(x as isize + k as isize - 3, width)) * 3 + c]
                    })
                    .sum();
                across[(y * width + x) * 3 + c] = sum / total;
            }
        }
    }
    let mut both = vec![0.0f32; truth.len()];
    for y in 0..height {
        for x in 0..width {
            for c in 0..3 {
                let sum: f32 = (0..7)
                    .map(|k| {
                        weights[k]
                            * across[(at(y as isize + k as isize - 3, height) * width + x) * 3 + c]
                    })
                    .sum();
                both[(y * width + x) * 3 + c] = sum / total;
            }
        }
    }
    both
}

/// What a sensor like the one of `raw` would have stored of a known picture.
/// `noise` is how much of it grows with the light, and how much is always there.
fn as_a_sensor_sees(
    raw: &RawPhoto,
    name: &'static str,
    (width, height, truth): (usize, usize, Vec<f32>),
    noise: [f32; 2],
) -> Result<Trial> {
    let mosaic = raw.mosaic().context("this needs a RAW file from a camera")?;
    let mut chance = Chance(0x9E37_79B9_7F4A_7C15);
    let mut samples = vec![0u16; width * height];
    for y in 0..height {
        for x in 0..width {
            let place = (y & 1) * 2 + (x & 1);
            let colour = mosaic.cfa[place] as usize;
            let mut level = truth[(y * width + x) * 3 + colour] / raw.wb[colour];
            if noise != [0.0; 2] {
                level += (noise[0] * level.max(0.0) + noise[1]).sqrt() * chance.bell();
            }
            let stored = mosaic.black[place] + level * (mosaic.white[place] - mosaic.black[place]);
            samples[y * width + x] = stored.round().clamp(0.0, 65535.0) as u16;
        }
    }
    let pixels = Pixels::Mosaic(Mosaic { samples, ..mosaic.clone() });
    let (w, h) = (width as u32, height as u32);
    let photo = RawPhoto { width: w, height: h, pixels, info: raw.info.clone(), ..*raw };
    Ok(Trial { name, width, height, truth, photo })
}

/// How far a filled-in picture is from the known one, as signal to noise in
/// decibels: of all colours, of brightness alone, and of colour alone. The last
/// number is the colour error that one pixel in a hundred exceeds, in 8-bit steps.
fn closeness(trial: &Trial, filled: &[[f16; 4]]) -> [f64; 4] {
    let (width, height) = (trial.width, trial.height);
    let wb = trial.photo.wb;
    let mean: f64 = trial
        .truth
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| (p[0] + 2.0 * p[1] + p[2]) as f64 / 4.0)
        .sum();
    let gain = (0.18 / (mean / (width * height) as f64).max(1e-6)) as f32;
    let seen = |v: f32| (v * gain).clamp(0.0, 1.0).powf(1.0 / 2.2);
    let (mut all, mut light, mut colour, mut count) = (0.0f64, 0.0f64, 0.0f64, 0usize);
    let mut colours = Vec::new();
    // The edges have less to go by, in every way of filling in.
    for y in 12..height - 12 {
        for x in 12..width - 12 {
            let i = y * width + x;
            let known: [f32; 3] = std::array::from_fn(|c| seen(trial.truth[i * 3 + c]));
            let made: [f32; 3] = std::array::from_fn(|c| seen(filled[i][c].to_f32() * wb[c]));
            let off: [f32; 3] = std::array::from_fn(|c| made[c] - known[c]);
            all += off.iter().map(|o| (o * o) as f64).sum::<f64>() / 3.0;
            let grey = 0.25 * off[0] + 0.5 * off[1] + 0.25 * off[2];
            light += (grey * grey) as f64;
            let tint = [off[0] - off[1], off[2] - off[1]];
            let size = tint[0] * tint[0] + tint[1] * tint[1];
            colour += size as f64 / 2.0;
            colours.push(size.sqrt());
            count += 1;
        }
    }
    let decibels = |sum: f64| -10.0 * (sum / count as f64).max(1e-12).log10();
    colours.sort_by(f32::total_cmp);
    let rare = colours[colours.len() * 99 / 100] as f64 * 255.0;
    [decibels(all), decibels(light), decibels(colour), rare]
}

/// Which pixels of the sensor are mended as stuck in each photo, and which of
/// them in many: those are the sensor's, the rest are chance.
fn check_pixels(files: &[PathBuf]) -> Result<()> {
    let mut seen: HashMap<(u32, u32), usize> = HashMap::new();
    let (mut all, mut read) = (0, 0);
    for file in files {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let started = Instant::now();
        let found = match PhotoFile::open(file).and_then(|photo| photo.stuck_pixels()) {
            Ok(found) => found,
            Err(e) => {
                println!("{name}: {e:#}");
                continue;
            }
        };
        let took = started.elapsed().as_secs_f64() * 1000.0;
        println!("{name}: {} mended   (found with decoding in {took:.0} ms)", found.len());
        if files.len() == 1 {
            for stuck in &found {
                println!(
                    "  {:>5}, {:<5}  {} became {}",
                    stuck.x, stuck.y, stuck.was, stuck.instead
                );
            }
        }
        for stuck in &found {
            *seen.entry((stuck.x, stuck.y)).or_default() += 1;
        }
        all += found.len();
        read += 1;
    }
    if read < 2 {
        return Ok(());
    }
    let mut often: Vec<_> = seen.iter().filter(|(_, times)| **times * 10 >= read).collect();
    often.sort_by_key(|(place, times)| (std::cmp::Reverse(**times), **place));
    let theirs: usize = often.iter().map(|(_, times)| **times).sum();
    println!("\n{read} photos, {:.1} pixels mended in each on average", all as f64 / read as f64);
    println!("{} places in a tenth of the photos or more:", often.len());
    for ((x, y), times) in often.iter().take(40) {
        println!("  {x:>5}, {y:<5}  in {times}");
    }
    println!("{:.1} in each photo are at other places", (all - theirs) as f64 / read as f64);
    Ok(())
}

fn check_demosaic(args: &[String]) -> Result<()> {
    let dump = args.iter().position(|a| a == "--dump").map(|i| PathBuf::from(&args[i + 1]));
    let files: Vec<&String> = match args.iter().position(|a| a == "--dump") {
        Some(i) => args[..i].iter().chain(&args[i + 2..]).collect(),
        None => args.iter().collect(),
    };
    let gpu = Gpu::headless()?;
    let develop = engine(&gpu)?;
    let mut sums: Vec<(&str, [f64; 4], f64)> = Vec::new();
    println!(
        "{:<26}{:>10}{:>10}{:>10}{:>12}{:>9}",
        "", "all dB", "light dB", "colour dB", "rare colour", "ms"
    );
    for (number, file) in files.iter().enumerate() {
        let raw = PhotoFile::open(Path::new(file))?.decode()?;
        let (width, height, sharp) = known_picture(&raw)?;
        let soft = softened(&sharp, width, height, 0.7);
        let middling = softened(&sharp, width, height, 0.45);
        let trials = [
            as_a_sensor_sees(&raw, "sharp", (width, height, sharp), [0.0; 2])?,
            as_a_sensor_sees(&raw, "middling", (width, height, middling), [0.0; 2])?,
            as_a_sensor_sees(&raw, "soft", (width, height, soft.clone()), [0.0; 2])?,
            as_a_sensor_sees(&raw, "soft, noisy", (width, height, soft.clone()), [1e-4, 1e-6])?,
            as_a_sensor_sees(&raw, "soft, very noisy", (width, height, soft), [8e-4, 1e-5])?,
        ];
        for trial in &trials {
            // Once to have everything built, then for the time.
            develop.light(&trial.photo)?;
            let start = Instant::now();
            let filled = develop.light(&trial.photo)?;
            let time = start.elapsed().as_secs_f64() * 1000.0;
            let close = closeness(trial, &filled);
            println!(
                "{:<8}{:<18}{:>10.2}{:>10.2}{:>10.2}{:>12.2}{:>9.1}",
                number + 1,
                trial.name,
                close[0],
                close[1],
                close[2],
                close[3],
                time
            );
            match sums.iter_mut().find(|(name, ..)| *name == trial.name) {
                Some((_, sum, times)) => {
                    (0..4).for_each(|i| sum[i] += close[i]);
                    *times += time;
                }
                None => sums.push((trial.name, close, time)),
            }
            if let Some(folder) = &dump {
                std::fs::create_dir_all(folder)?;
                let mosaic = trial.photo.mosaic().context("made as a mosaic")?;
                let mut bytes = Vec::new();
                bytes.extend(
                    [trial.width as u32, trial.height as u32].iter().flat_map(|v| v.to_le_bytes()),
                );
                bytes.extend(mosaic.cfa.iter().flat_map(|v| v.to_le_bytes()));
                bytes.extend(mosaic.black.iter().flat_map(|v| v.to_le_bytes()));
                bytes.extend(mosaic.white.iter().flat_map(|v| v.to_le_bytes()));
                bytes.extend(trial.photo.wb.iter().flat_map(|v| v.to_le_bytes()));
                bytes.extend(mosaic.samples.iter().flat_map(|v| v.to_le_bytes()));
                bytes.extend(trial.truth.iter().flat_map(|v| v.to_le_bytes()));
                bytes.extend(filled.iter().flat_map(|p| {
                    let p: [f32; 3] = std::array::from_fn(|c| p[c].to_f32());
                    p.into_iter().flat_map(f32::to_le_bytes)
                }));
                let name = format!("{}-{}.bin", number + 1, trial.name.replace([',', ' '], ""));
                std::fs::write(folder.join(name), bytes)?;
            }
        }
    }
    let count = files.len().max(1) as f64;
    for (name, sum, time) in sums {
        println!(
            "{:<8}{:<18}{:>10.2}{:>10.2}{:>10.2}{:>12.2}{:>9.1}",
            "mean",
            name,
            sum[0] / count,
            sum[1] / count,
            sum[2] / count,
            sum[3] / count,
            time / count
        );
    }
    Ok(())
}

fn check(files: &[PathBuf]) -> Result<()> {
    let gpu = Gpu::headless()?;
    let renderer = StillRenderer::new(&gpu, engine(&gpu)?);
    let develop = &renderer.develop;
    let mut bad = 0;
    for path in files {
        let raw = PhotoFile::open(path)?.decode()?;
        let mut photo = renderer.develop.load(&raw);
        renderer.develop.add_detail(&mut photo, None);
        let mut smart = develop.load(&smart_copy(&raw)?);
        develop.add_detail(&mut smart, None);
        let retouched = Settings {
            masks: ten_masks(),
            spots: sixty_spots(),
            sharpen_amount: 40.0,
            ..Default::default()
        };
        let all = [
            ("unedited", start_of(raw.is_finished())),
            ("edited", everything(photo.size(0))),
            ("retouched", retouched),
        ];
        for (name, settings) in all {
            // Fitted to a window, and at 100%, where a smart preview is softer.
            let smart_at = |zoom| compare_smart(&gpu, develop, &photo, &smart, &settings, zoom);
            let ((colour, _), (_, detail)) = (smart_at(0.45)?, smart_at(1.0)?);
            let still = renderer.render(&photo, &settings, DisplaySpace::Srgb)?;

            let size = (still.width.min(1600), still.height.min(1000));
            let canvas = photo.canvas(&settings);
            let middle = Placement::zoomed(canvas, area(size), 1.0, [0.5, 0.5]);
            let screen = on_screen(&gpu, develop, &photo, &settings, middle, size)?;
            let (left, top) = (-middle.origin[0] as usize, -middle.origin[1] as usize);
            // Sharpening looks a little beyond each pixel, which the window cannot
            // do along its own edges. Those are left out.
            const EDGE: usize = 48;
            let mut exact = 0;
            for y in EDGE..size.1 as usize - EDGE {
                let width = size.0 as usize - 2 * EDGE;
                let row = &still.rgb[((top + y) * still.width as usize + left + EDGE) * 3..];
                let shown = &screen.rgb[(y * size.0 as usize + EDGE) * 3..][..width * 3];
                exact = shown.iter().zip(row).map(|(a, b)| a.abs_diff(*b)).fold(exact, u8::max);
            }

            let size = Size::LongEdge(1600);
            let options = ExportOptions { size, quality: 95, ..Default::default() };
            let screen = fitted(&gpu, develop, &photo, &settings, 1600)?;
            let drawn = draw(&renderer, &photo, &settings, &options)?;
            let file = encode(drawn, &raw.info, &About::default(), &options)?;
            let file = image::load_from_memory(&file)?.into_rgb8();
            if file.dimensions() != (screen.width, screen.height) {
                bail!("sizes differ: {:?}, {}x{}", file.dimensions(), screen.width, screen.height);
            }
            let (a, b) = (blocks(file.as_raw(), screen.width), blocks(&screen.rgb, screen.width));
            let mut off: Vec<f32> = a.iter().zip(&b).map(|(a, b)| (a - b).abs()).collect();
            off.sort_by(f32::total_cmp);
            let (average, p99) =
                (off.iter().sum::<f32>() / off.len() as f32, off[off.len() * 99 / 100]);

            let ok = exact <= 2 && average < 1.0 && p99 < 8.0 && colour < 1.0;
            bad += u32::from(!ok);
            println!(
                "{} {} {name:<9}  100%: within {exact}   fitted: average {average:.2}, 99% within \
                 {p99:.1}   smart preview: average {colour:.2}, detail {:.0}%   (of 255)",
                if ok { "ok  " } else { "MISS" },
                path.file_name().unwrap_or_default().to_string_lossy(),
                detail * 100.0,
            );
        }
    }
    if bad > 0 {
        bail!("{bad} comparisons differ too much");
    }
    Ok(())
}

/// The average of every whole 8x8 block, for each channel.
fn blocks(rgb: &[u8], width: u32) -> Vec<f32> {
    let width = width as usize;
    let (across, down) = (width / 8, rgb.len() / 3 / width / 8);
    let mut sums = vec![0u32; across * down * 3];
    for y in 0..down * 8 {
        for x in 0..across * 8 {
            for c in 0..3 {
                sums[(y / 8 * across + x / 8) * 3 + c] += u32::from(rgb[(y * width + x) * 3 + c]);
            }
        }
    }
    sums.into_iter().map(|s| s as f32 / 64.0).collect()
}

fn mean(image: &image::RgbImage) -> [f32; 3] {
    let mut sum = [0u64; 3];
    for p in image.pixels() {
        for i in 0..3 {
            sum[i] += u64::from(p.0[i]);
        }
    }
    sum.map(|s| s as f32 / (image.width() * image.height()) as f32)
}

struct Timings(Vec<f64>);

impl Timings {
    fn collect(count: usize, mut f: impl FnMut(usize)) -> Self {
        let mut samples: Vec<f64> = (0..count)
            .map(|i| {
                let start = Instant::now();
                f(i);
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        samples.sort_by(f64::total_cmp);
        Self(samples)
    }

    fn at(&self, fraction: f64) -> f64 {
        self.0[((self.0.len() - 1) as f64 * fraction).round() as usize]
    }

    fn report(&self, name: &str, target: f64) {
        let p95 = self.at(0.95);
        println!(
            "{} {name:<44} median {:>7.2} ms   p95 {p95:>7.2} ms   target {target:>5.0} ms",
            if p95 <= target { "ok  " } else { "MISS" },
            self.at(0.5),
        );
    }
}

const SCREEN: (u32, u32) = (2560, 1600);

fn bench(section: &str, files: &[PathBuf]) -> Result<()> {
    let gpu = Gpu::headless()?;
    let info = gpu.adapter.get_info();
    println!("{} ({:?})", info.name, info.backend);
    let develop = engine(&gpu)?;
    let runs = |name| section == name || section == "all";
    if runs("open") {
        bench_open(&gpu, &develop, files)?;
    }
    if runs("sliders") {
        let raw = PhotoFile::open(&files[0])?.decode()?;
        bench_sliders(&gpu, &develop, &raw);
        bench_sliders(&gpu, &develop, &enlarge(&raw, 8192, 5464)?);
    }
    if runs("masks") {
        let raw = PhotoFile::open(&files[0])?.decode()?;
        bench_masks(&gpu, &develop, &enlarge(&raw, 8192, 5464)?);
    }
    if runs("grid") {
        bench_grid(&gpu, &gpu.photo_target(SCREEN), SCREEN);
    }
    if runs("export") {
        bench_export(&gpu, develop.clone(), files)?;
    }
    Ok(())
}

/// Exports to memory, so the disk does not colour the result.
fn bench_export(gpu: &Gpu, develop: Arc<Develop>, files: &[PathBuf]) -> Result<()> {
    let renderer = StillRenderer::new(gpu, develop);
    let mut steps: [Vec<f64>; 6] = Default::default();
    let web = Size::LongEdge(2048);
    for (kind, size, format) in [
        ("full JPEG", Size::Full, Format::Jpeg),
        ("2048 px JPEG", web, Format::Jpeg),
        ("16-bit TIFF", Size::Full, Format::Tiff),
        ("2048 px AVIF", web, Format::Avif),
    ] {
        let options = ExportOptions { size, format, ..Default::default() };
        for path in files.iter().cycle().take(files.len().max(8)) {
            let start = Instant::now();
            let lap = || start.elapsed().as_secs_f64() * 1000.0;
            let raw = PhotoFile::open(path)?.decode()?;
            let decoded = lap();
            let mut photo = renderer.develop.load_patiently(&raw);
            gpu.wait();
            let loaded = lap();
            renderer.add_detail(&mut photo);
            gpu.wait();
            let detailed = lap();
            let drawn = draw(&renderer, &photo, &everything(photo.size(0)), &options)?;
            let rendered = lap();
            renderer.recycle(photo);
            encode(drawn, &raw.info, &About::default(), &options)?;
            let encoded = lap();
            let parts = [
                decoded,
                loaded - decoded,
                detailed - loaded,
                rendered - detailed,
                encoded - rendered,
                encoded,
            ];
            for (step, value) in steps.iter_mut().zip(parts) {
                step.push(value);
            }
        }
        let names = ["decode", "load", "full detail", "draw", "encode", "whole photo"];
        for (name, step) in names.iter().zip(&mut steps) {
            let mut samples = std::mem::take(step);
            samples.sort_by(f64::total_cmp);
            Timings(samples).report(&format!("export {kind}: {name}"), 1000.0);
        }
    }
    Ok(())
}

fn bench_open(gpu: &Gpu, develop: &Develop, files: &[PathBuf]) -> Result<()> {
    // Files are visited in turn so that no run repeats the last one.
    let rounds = files.len().max(30);
    let mut failure = None;
    let mut each = |name: &str, target: f64, f: &dyn Fn(&PhotoFile) -> Result<()>| {
        Timings::collect(rounds, |i| {
            if let Err(e) = PhotoFile::open(&files[i % files.len()]).and_then(|file| f(&file)) {
                failure = Some(e);
            }
        })
        .report(name, target);
    };
    each("open: embedded preview", 50.0, &|file| file.preview().map(drop));
    each("open: decode RAW (CPU)", 400.0, &|file| file.decode().map(drop));
    each("open: full RAW ready, end to end", 400.0, &|file| {
        develop.load(&file.decode()?);
        gpu.wait();
        Ok(())
    });
    if let Some(e) = failure {
        return Err(e);
    }
    let raw = PhotoFile::open(&files[0])?.decode()?;
    Timings::collect(rounds, |_| {
        develop.load(&raw);
        gpu.wait();
    })
    .report("of which: upload, demosaic, analyse (GPU)", 400.0);
    let mut photo = develop.load(&raw);
    gpu.wait();
    Timings::collect(rounds, |_| {
        let reuse = photo.take_detail();
        develop.add_detail(&mut photo, reuse);
        gpu.wait();
    })
    .report("then: full resolution for zooming (GPU)", 100.0);
    Ok(())
}

/// Every frame changes settings and waits for the GPU to finish.
fn bench_sliders(gpu: &Gpu, develop: &Develop, raw: &RawPhoto) {
    let megapixels = f64::from(raw.width * raw.height) / 1e6;
    let mut photo = develop.load(raw);
    develop.add_detail(&mut photo, None);
    gpu.wait();
    // Kept from frame to frame, as the window keeps it.
    let target = gpu.photo_target(SCREEN);
    let histogram = HistogramReader::new(gpu);
    let busy = Settings {
        white_balance: Some(WhiteBalance { kelvin: 5900.0, tint: 5.0 }),
        contrast: 30.0,
        clarity: 50.0,
        noise_luminance: 30.0,
        ..everything(photo.size(0))
    };
    let mut drawing = View::default();
    // Sliders that belong to different stages, and so repeat more or less work.
    type Move = fn(&mut Settings, f32);
    let moves: [(&str, Move); 4] = [
        ("exposure", |s, t| s.exposure = t),
        ("vignette", |s, t| s.vignette_amount = 50.0 * t),
        ("noise reduction", |s, t| s.noise_luminance = 50.0 + 40.0 * t),
        ("perspective", |s, t| s.perspective_vertical = 50.0 * t),
    ];
    for (zoom, name) in [(None, "fit"), (Some(1.0), "100%")] {
        for (slider, change) in moves {
            Timings::collect(200, |i| {
                let mut settings = busy.clone();
                change(&mut settings, (i as f32 * 0.05).sin());
                let canvas = photo.canvas(&settings);
                let placement = match zoom {
                    Some(zoom) => Placement::zoomed(canvas, area(SCREEN), zoom, [0.5, 0.5]),
                    None => Placement::fitted(canvas, area(SCREEN), 0.0),
                };
                let space = DisplaySpace::DisplayP3;
                let show = Show::Picture;
                let scene = Scene {
                    photo: &photo,
                    settings: &settings,
                    placement,
                    space,
                    show,
                    headroom: 0.0,
                };
                let mut encoder = gpu.device.create_command_encoder(&Default::default());
                develop.render_changes(&mut encoder, &mut drawing, &scene, &target);
                let view = target.create_view(&Default::default());
                histogram.record(&mut encoder, &view, SCREEN);
                gpu.queue.submit([encoder.finish()]);
                gpu.wait();
            })
            .report(&format!("{slider}: {megapixels:.0} MP at {name}"), 16.0);
        }
    }
    if let Some(mb) = pm_engine::memory_in_use_mb() {
        println!("     memory in use {mb} MB with one {megapixels:.0} MP photo");
    }
}

/// Ten masks of every kind, four of them painted with forty strokes each.
fn ten_masks() -> Vec<Mask> {
    let painted = |seed: usize| {
        let stroke = |i: usize| {
            let turn = (seed * 7 + i) as f32;
            let dab = |j: usize| {
                let t = j as f32 / 60.0;
                let x = 0.5 + 0.45 * (turn * 1.7 + 2.0 * t).sin();
                let y = 0.5 + 0.45 * (turn * 2.3 + 3.0 * t).cos();
                Dab::new([x, y], 0.6 + 0.4 * (t * 9.0).sin())
            };
            Stroke {
                size: 0.02 + 0.02 * (i % 5) as f32,
                flow: 60.0,
                erase: i % 8 == 7,
                path: (0..60).map(dab).collect(),
                ..Stroke::default()
            }
        };
        Shape::Brush { strokes: (0..40).map(stroke).collect() }
    };
    let radial =
        |x: f32| Shape::Radial { centre: [x, 0.5], radius: [0.3, 0.2], angle: 30.0, feather: 60.0 };
    let light = Shape::Luminance { range: [50.0, 90.0], falloff: [20.0, 10.0] };
    let colour = Shape::Colour { samples: vec![[0.6, -0.05, -0.1]; 3], range: 50.0 };
    let shapes = [
        painted(1),
        painted(2),
        painted(3),
        painted(4),
        Shape::Linear { from: [0.5, 0.1], to: [0.5, 0.5] },
        Shape::Linear { from: [0.2, 0.9], to: [0.4, 0.6] },
        radial(0.3),
        radial(0.7),
        light.clone(),
        colour,
    ];
    let mask = |(i, shape): (usize, Shape)| {
        let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
        let both = Part { how: Combine::Intersect, inverted: false, shape: light.clone() };
        Mask {
            parts: if i == 4 { vec![shape.into(), both] } else { vec![shape.into()] },
            adjust: Local {
                exposure: 0.4 * sign,
                temperature: 20.0 * sign,
                highlights: -30.0,
                clarity: 20.0 * sign,
                saturation: 15.0,
                texture: 20.0 * sign,
                sharpness: 20.0,
                ..Local::default()
            },
            ..Mask::default()
        }
    };
    shapes.into_iter().enumerate().map(mask).collect()
}

/// Sixty healed specks and a long healed line.
fn sixty_spots() -> Vec<Spot> {
    let speck = |i: usize| {
        let at = [0.1 + 0.08 * (i % 11) as f32, 0.1 + 0.13 * (i / 11) as f32];
        Spot { path: Line::point(at), size: 0.004 + 0.001 * (i % 9) as f32, ..Spot::default() }
    };
    let wire = (0..12).map(|i| Dab::new([0.05 + 0.08 * i as f32, 0.45], 1.0)).collect();
    let line = Spot { path: wire, offset: [0.0, 0.06], size: 0.008, ..Spot::default() };
    (0..60).map(speck).chain([line]).collect()
}

/// The whole of a strong edit with ten masks, while something about them moves.
fn bench_masks(gpu: &Gpu, develop: &Develop, raw: &RawPhoto) {
    let megapixels = f64::from(raw.width * raw.height) / 1e6;
    let mut photo = develop.load(raw);
    develop.add_detail(&mut photo, None);
    gpu.wait();
    // Kept from frame to frame, as the window keeps it.
    let target = gpu.photo_target(SCREEN);
    let histogram = HistogramReader::new(gpu);
    let busy = Settings { masks: ten_masks(), ..everything(photo.size(0)) };
    // What moves, and how fine the photo has to be: the settings, then the
    // middle of the picture.
    type Move = fn(&mut Settings, &mut [f32; 2], usize);
    let moves: [(&str, Move); 10] = [
        ("exposure, without masks", |s, _, i| {
            s.masks.clear();
            s.exposure = (i as f32 * 0.05).sin();
        }),
        ("exposure of the photo", |s, _, i| s.exposure = (i as f32 * 0.05).sin()),
        ("exposure of a mask", |s, _, i| s.masks[3].adjust.exposure = (i as f32 * 0.05).sin()),
        ("amount of a mask", |s, _, i| s.masks[5].amount = 50.0 + (i % 100) as f32),
        ("texture of a mask", |s, _, i| s.masks[0].adjust.texture = (i % 100) as f32),
        ("moving a gradient", |s, _, i| {
            s.masks[4].parts[0].shape =
                Shape::Linear { from: [0.5, 0.1], to: [0.5, 0.3 + 0.001 * i as f32] };
        }),
        ("painting", |s, _, i| {
            let dab = |j: usize| {
                Dab::new([0.2 + 0.003 * j as f32, 0.5 + 0.1 * (j as f32 * 0.1).sin()], 1.0)
            };
            let path = (0..=i).map(dab).collect();
            if let Shape::Brush { strokes } = &mut s.masks[1].parts[0].shape {
                strokes.push(Stroke { size: 0.06, path, ..Stroke::default() });
            }
        }),
        ("panning", |_, middle, i| middle[0] = 0.5 + 0.2 * (i as f32 * 0.05).sin()),
        ("panning, only healing", |s, middle, i| {
            *s = Settings { spots: sixty_spots(), ..Settings::default() };
            middle[0] = 0.5 + 0.2 * (i as f32 * 0.05).sin();
        }),
        ("moving a healed spot", |s, _, i| {
            *s = Settings { spots: sixty_spots(), ..Settings::default() };
            s.spots[7].path = Line::point([0.3 + 0.001 * i as f32, 0.5]);
        }),
    ];
    let mut drawing = View::default();
    for (zoom, name) in [(None, "fit"), (Some(1.0), "100%")] {
        for (what, change) in moves {
            if what.starts_with("panning") && zoom.is_none() {
                continue;
            }
            let mut frame = |i: usize| {
                let mut settings = busy.clone();
                let mut middle = [0.5; 2];
                change(&mut settings, &mut middle, i);
                let canvas = photo.canvas(&settings);
                let placement = match zoom {
                    Some(zoom) => Placement::zoomed(canvas, area(SCREEN), zoom, middle),
                    None => Placement::fitted(canvas, area(SCREEN), 0.0),
                };
                let space = DisplaySpace::DisplayP3;
                let show = Show::Picture;
                let scene = Scene {
                    photo: &photo,
                    settings: &settings,
                    placement,
                    space,
                    show,
                    headroom: 0.0,
                };
                let mut encoder = gpu.device.create_command_encoder(&Default::default());
                develop.render_changes(&mut encoder, &mut drawing, &scene, &target);
                let view = target.create_view(&Default::default());
                histogram.record(&mut encoder, &view, SCREEN);
                gpu.queue.submit([encoder.finish()]);
                gpu.wait();
            };
            // The first frame does whatever the last test left to do. When the masks
            // appear, it paints them all.
            let first = Timings::collect(1, &mut frame).at(0.0);
            let timings = Timings::collect(80, &mut frame);
            timings.report(&format!("{what}: {megapixels:.0} MP at {name}"), 16.0);
            if what == "exposure of the photo" {
                println!("     the first frame took {first:.0} ms");
            }
        }
    }
    println!("     {} MB for the picture and its masks", drawing.bytes() / 1_000_000);
}

/// A view as the window draws it, with 16 bits for each colour.
fn drawn(
    gpu: &Gpu,
    develop: &Develop,
    view: &mut View,
    scene: &Scene<'_>,
    size: (u32, u32),
) -> Result<Vec<u16>> {
    drawn_part(gpu, develop, view, scene, [0, 0], size)
}

/// The same for the part of a view that begins at `from`.
fn drawn_part(
    gpu: &Gpu,
    develop: &Develop,
    view: &mut View,
    scene: &Scene<'_>,
    from: [i32; 2],
    size: (u32, u32),
) -> Result<Vec<u16>> {
    let target = gpu.photo_target(size);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    develop.render_part(&mut encoder, view, scene, from, &target);
    gpu.queue.submit([encoder.finish()]);
    let texels = gpu.read_texture(&target)?;
    let whole = |p: &[u8; 8]| {
        [0, 2, 4].map(|i| {
            let v = f16::from_le_bytes([p[i], p[i + 1]]).to_f32();
            (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16
        })
    };
    Ok(texels.as_chunks::<8>().0.iter().flat_map(whole).collect())
}

/// Draws parts of a view of a real photo on their own, with as much around them
/// as the engine says it needs, and tells how far they are from the same pixels
/// of the whole view: nothing, or the tiles of an export would not fit together
/// and a picture that is moved would show where. With half as much around them
/// there should be a difference, or more is drawn than has to be.
fn region_error(file: &Path) -> Result<()> {
    let gpu = Gpu::headless()?;
    let develop = engine(&gpu)?;
    let raw = PhotoFile::open(file)?.decode()?;
    let mut photo = develop.load(&raw);
    develop.add_detail(&mut photo, None);
    // At even and at odd places: half-size steps must not depend on that.
    let regions = [(600u32, 400u32, 256u32, 256u32), (1301, 701, 160, 480), (1800, 301, 512, 96)];
    let mut wrong = 0;
    println!("edit        zoom  reach   off with it   off with half of it  (8-bit steps)");
    for (name, mut settings) in edits(&photo, raw.is_finished()) {
        photo.measure_upright(&mut settings);
        let canvas = photo.canvas(&settings);
        for zoom in [0.4, 0.75, 1.0, 2.0, 4.0] {
            let placement = Placement::zoomed(canvas, area(SCREEN), zoom, [0.45, 0.55]);
            let scene = Scene {
                photo: &photo,
                settings: &settings,
                placement,
                space: DisplaySpace::DisplayP3,
                show: Show::Picture,
                headroom: 0.0,
            };
            let whole = drawn(&gpu, &develop, &mut View::default(), &scene, SCREEN)?;
            let reach = develop.reach(&scene);
            let mut off = [0.0; 2];
            for (margin, off) in [reach, reach / 2].into_iter().zip(&mut off) {
                let mut most = 0u16;
                for (x, y, w, h) in regions {
                    let size = (w + 2 * margin, h + 2 * margin);
                    let from = [x as i32 - margin as i32, y as i32 - margin as i32];
                    let pixels =
                        drawn_part(&gpu, &develop, &mut View::default(), &scene, from, size)?;
                    for row in 0..h {
                        let a = ((row + margin) * size.0 + margin) as usize * 3;
                        let b = ((row + y) * SCREEN.0 + x) as usize * 3;
                        let (a, b) =
                            (&pixels[a..a + w as usize * 3], &whole[b..b + w as usize * 3]);
                        most = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).fold(most, u16::max);
                    }
                }
                *off = f64::from(most) / 257.0;
            }
            wrong += usize::from(off[0] > 0.0);
            println!("{name:<10} {zoom:>5} {reach:>6} {:>13.3} {:>21.3}", off[0], off[1]);
        }
    }
    ensure!(wrong == 0, "{wrong} parts differ from the whole");
    println!("every part is the same as in the whole");
    Ok(())
}

/// Edits that between them use every part of the engine.
fn edits(photo: &Photo, finished: bool) -> Vec<(&'static str, Settings)> {
    let size = photo.size(0);
    let plain = start_of(finished);
    let strong = Settings {
        white_balance: Some(WhiteBalance { kelvin: 5900.0, tint: 5.0 }),
        contrast: 30.0,
        clarity: 50.0,
        noise_luminance: 30.0,
        ..everything(size)
    };
    let looks = Settings {
        monochrome: true,
        grey_mix: [20.0, -10.0, 0.0, 30.0, 0.0, -40.0, 10.0, 0.0],
        grain_amount: 40.0,
        vignette_amount: 30.0,
        blacks: -30.0,
        whites: 25.0,
        sharpen_amount: 80.0,
        sharpen_masking: 40.0,
        noise_colour: 60.0,
        texture: -40.0,
        dehaze: -20.0,
        ..plain.clone()
    };
    let colours = Settings {
        saturation: 20.0,
        vibrance: -30.0,
        mixer_hue: [10.0, -20.0, 30.0, 0.0, -15.0, 0.0, 25.0, 0.0],
        mixer_luminance: [-20.0, 0.0, 15.0, 0.0, 30.0, -25.0, 0.0, 10.0],
        calibrate_red: [10.0, -10.0],
        calibrate_shadows: 20.0,
        defringe_purple: 8.0,
        distortion: 20.0,
        hdr: 2.0,
        turns: 1,
        ..plain.clone()
    };
    let retouched = Settings {
        masks: ten_masks(),
        spots: sixty_spots(),
        sharpen_amount: 40.0,
        ..plain.clone()
    };
    vec![
        ("plain", plain.clone()),
        ("strong", strong.clone()),
        ("looks", looks),
        ("colours", colours),
        ("masks", Settings { masks: ten_masks(), ..strong }),
        ("healed", Settings { spots: sixty_spots(), ..plain }),
        ("retouched", retouched),
    ]
}

const SNAPSHOT: (u32, u32) = (1200, 800);

/// Draws a photo with several edits, in several views, and as exports. Each
/// picture becomes a file of 16-bit numbers that `compare_snapshots` reads.
fn snapshot(file: &Path, folder: &Path) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    let gpu = Gpu::headless()?;
    let renderer = StillRenderer::new(&gpu, engine(&gpu)?);
    let develop = &renderer.develop;
    let raw = PhotoFile::open(file)?.decode()?;
    let mut photo = develop.load(&raw);
    develop.add_detail(&mut photo, None);
    let save = |name: &str, size: (u32, u32), pixels: &[u16]| -> Result<()> {
        let mut bytes = Vec::with_capacity(8 + pixels.len() * 2);
        bytes.extend(size.0.to_le_bytes());
        bytes.extend(size.1.to_le_bytes());
        bytes.extend(pixels.iter().flat_map(|v| v.to_le_bytes()));
        Ok(std::fs::write(folder.join(format!("{name}.bin")), bytes)?)
    };
    for (name, mut settings) in edits(&photo, raw.is_finished()) {
        photo.measure_upright(&mut settings);
        let canvas = photo.canvas(&settings);
        let room = area(SNAPSHOT);
        let views = [
            ("fit", Placement::fitted(canvas, room, 0.0)),
            ("full", Placement::zoomed(canvas, room, 1.0, [0.5, 0.5])),
            ("corner", Placement::zoomed(canvas, room, 1.0, [0.1, 0.85])),
            ("double", Placement::zoomed(canvas, room, 2.0, [0.4, 0.6])),
            ("third", Placement::zoomed(canvas, room, 0.3, [0.5, 0.5])),
        ];
        for (view, placement) in views {
            let scene = Scene {
                photo: &photo,
                settings: &settings,
                placement,
                space: DisplaySpace::DisplayP3,
                show: Show::Picture,
                headroom: if settings.hdr > 0.0 { 1.5 } else { 0.0 },
            };
            let pixels = drawn(&gpu, develop, &mut View::default(), &scene, SNAPSHOT)?;
            save(&format!("{name}-{view}"), SNAPSHOT, &pixels)?;
        }
        // What is shown instead of the picture.
        let shows: &[(&str, Show)] = match name {
            "retouched" => &[
                ("mask", Show::Mask(1, pm_engine::Overlay::Red)),
                ("range", Show::Mask(8, pm_engine::Overlay::WhiteOnBlack)),
                ("dust", Show::Dust(60)),
            ],
            "looks" => &[("sharpening", Show::SharpeningMask), ("whole", Show::WholePhoto)],
            _ => &[],
        };
        for (shown, show) in shows {
            let placement = Placement::zoomed(canvas, room, 1.0, [0.5, 0.5]);
            let scene = Scene {
                photo: &photo,
                settings: &settings,
                placement,
                space: DisplaySpace::Srgb,
                show: *show,
                headroom: 0.0,
            };
            let pixels = drawn(&gpu, develop, &mut View::default(), &scene, SNAPSHOT)?;
            save(&format!("{name}-{shown}"), SNAPSHOT, &pixels)?;
        }
        // As files: whole, small, and with the highlights of HDR.
        let srgb = DisplaySpace::Srgb;
        if matches!(name, "plain" | "retouched") {
            let whole = renderer.render_deep(&photo, &settings, srgb)?;
            save(&format!("{name}-whole"), (whole.width, whole.height), &whole.rgb)?;
        } else {
            let whole = renderer.render(&photo, &settings, srgb)?;
            save(&format!("{name}-whole"), (whole.width, whole.height), &wide(&whole.rgb))?;
        }
        if settings.hdr > 0.0 {
            let bright = renderer.render_bright(&photo, &settings, DisplaySpace::DisplayP3)?;
            save(&format!("{name}-bright"), (bright.width, bright.height), &bright.rgb)?;
        }
        let thumb = renderer.small(&photo, &settings, 512, srgb)?;
        save(&format!("{name}-thumb"), (thumb.width, thumb.height), &wide(&thumb.rgb))?;
        println!("{name}");
    }
    Ok(())
}

fn wide(eight: &[u8]) -> Vec<u16> {
    eight.iter().map(|v| u16::from(*v) * 257).collect()
}

/// How far the pictures of two snapshots are apart, in steps of 8 bits.
fn compare_snapshots(a: &Path, b: &Path) -> Result<()> {
    let read = |path: &Path| -> Result<((u32, u32), Vec<u16>)> {
        let bytes =
            std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
        anyhow::ensure!(bytes.len() >= 8, "{} is no snapshot", path.display());
        let side = |at: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| bytes[at + i]));
        let pixels = bytes[8..].as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes(*p));
        Ok(((side(0), side(4)), pixels.collect()))
    };
    let mut names: Vec<_> = std::fs::read_dir(a)?
        .filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().into_owned()))
        .filter(|n| n.ends_with(".bin"))
        .collect();
    names.sort();
    let (mut worst, mut differ) = (0.0f64, 0);
    println!(
        "{:<24} {:>9} {:>9} {:>9} {:>12}",
        "picture", "average", "99.9%", "most", "over 1 step"
    );
    for name in &names {
        let ((size, old), (other, new)) = (read(&a.join(name))?, read(&b.join(name))?);
        if size != other || old.len() != new.len() {
            println!("{name:<24} sizes differ: {size:?} and {other:?}");
            differ += 1;
            continue;
        }
        // Counted, as sorting a whole photo takes long.
        let mut counts = vec![0u64; 65536];
        for (a, b) in old.iter().zip(&new) {
            counts[usize::from(a.abs_diff(*b))] += 1;
        }
        let all = old.len().max(1) as u64;
        let sum: u64 = counts.iter().enumerate().map(|(off, n)| off as u64 * n).sum();
        let steps = |v: f64| v / 257.0;
        let over: u64 = counts[258..].iter().sum();
        let largest = counts.iter().rposition(|n| *n > 0).unwrap_or(0);
        let mut seen = 0;
        let at = counts.iter().position(|n| {
            seen += n;
            seen * 1000 >= all * 999
        });
        let most = steps(largest as f64);
        let nearly = steps(at.unwrap_or(0) as f64);
        let average = steps(sum as f64 / all as f64);
        worst = worst.max(most);
        if most == 0.0 {
            continue;
        }
        differ += 1;
        // Where they differ, to find out why.
        let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
        let mut worst_at = (0, 0, [0u16; 3], [0u16; 3]);
        for (at, (a, b)) in old.as_chunks::<3>().0.iter().zip(new.as_chunks::<3>().0).enumerate() {
            if a != b {
                let (x, y) = (at as u32 % size.0, at as u32 / size.0);
                (left, top) = (left.min(x), top.min(y));
                (right, bottom) = (right.max(x), bottom.max(y));
                if (0..3).any(|i| usize::from(a[i].abs_diff(b[i])) == largest) {
                    worst_at = (x, y, *a, *b);
                }
            }
        }
        println!(
            "{:<24} {average:>9.4} {nearly:>9.3} {most:>9.2} {:>11.4}%   in {left},{top} to {right},{bottom} of {}x{}, most at {},{}: {:?} and {:?}",
            name.trim_end_matches(".bin"),
            over as f64 * 100.0 / all as f64,
            size.0,
            size.1,
            worst_at.0,
            worst_at.1,
            worst_at.2.map(|v| v / 257),
            worst_at.3.map(|v| v / 257),
        );
    }
    println!("{differ} of {} pictures differ, by {worst:.2} steps at most", names.len());
    Ok(())
}

/// Draws frames in which everything changes, and tells how long each step took
/// on the graphics card, on average. The rest of a frame is the time that
/// recording it takes, and waiting.
fn bench_detail(file: &Path) -> Result<()> {
    let gpu = Gpu::headless_timed()?;
    let develop = engine(&gpu)?;
    let raw = PhotoFile::open(file)?.decode()?;
    let mut photo = develop.load(&raw);
    develop.add_detail(&mut photo, None);
    gpu.wait();
    let mut sums: Vec<(String, f64)> = Vec::new();
    const ROUNDS: usize = 10;
    for round in 0..=ROUNDS {
        let reuse = photo.take_detail();
        develop.add_detail(&mut photo, reuse);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        gpu.end_timed_frame(&mut encoder);
        gpu.queue.submit([encoder.finish()]);
        gpu.wait();
        // The first round counts what was drawn before it too.
        for (name, time) in gpu.times() {
            if round == 0 {
                continue;
            }
            match sums.iter_mut().find(|(known, _)| *known == name) {
                Some((_, sum)) => *sum += time,
                None => sums.push((name, time)),
            }
        }
    }
    let total: f64 = sums.iter().map(|(_, sum)| sum).sum();
    for (name, sum) in &sums {
        println!("{name:<28}{:>8.2} ms", sum / ROUNDS as f64);
    }
    println!("{:<28}{:>8.2} ms", "all", total / ROUNDS as f64);
    Ok(())
}

fn bench_stages(file: &Path) -> Result<()> {
    let gpu = Gpu::headless_timed()?;
    let develop = engine(&gpu)?;
    let raw = PhotoFile::open(file)?.decode()?;
    let mut photo = develop.load(&raw);
    develop.add_detail(&mut photo, None);
    gpu.wait();
    let strong = Settings {
        white_balance: Some(WhiteBalance { kelvin: 5900.0, tint: 5.0 }),
        contrast: 30.0,
        clarity: 50.0,
        noise_luminance: 30.0,
        ..everything(photo.size(0))
    };
    let plain = start_of(false);
    let masked = Settings { masks: ten_masks(), ..strong.clone() };
    let healed = Settings { spots: sixty_spots(), ..plain.clone() };
    // What changes from frame to frame: the settings, then the middle of the
    // picture.
    type Move = fn(&mut Settings, &mut [f32; 2], usize);
    // Enough to make every step start again, too little to change the work.
    let everything: Move = |s, _, i| s.perspective_vertical += 0.001 * (i % 7) as f32;
    let paint: Move = |s, _, i| {
        let dab =
            |j: usize| Dab::new([0.2 + 0.003 * j as f32, 0.5 + 0.1 * (j as f32 * 0.1).sin()], 1.0);
        if let Shape::Brush { strokes } = &mut s.masks[1].parts[0].shape {
            strokes.push(Stroke {
                size: 0.06,
                path: (0..=i).map(dab).collect(),
                ..Stroke::default()
            });
        }
    };
    let pan: Move = |_, middle, i| middle[0] = 0.5 + 0.2 * (i as f32 * 0.05).sin();
    let through: Move = |s, _, i| s.spots[7].path = Line::point([0.3 + 0.001 * i as f32, 0.5]);
    let alone: Move = |s, _, i| s.spots[7].path = Line::point([0.45 + 0.001 * i as f32, 0.6]);
    let all: [(&str, &Settings, Move, &[Option<f32>]); 9] = [
        ("unedited", &plain, everything, &[None, Some(1.0)]),
        ("strong edit", &strong, everything, &[None, Some(1.0)]),
        ("ten masks", &masked, everything, &[None, Some(1.0)]),
        ("healed", &healed, everything, &[None, Some(1.0)]),
        ("painting", &masked, paint, &[None, Some(1.0)]),
        ("panning, ten masks", &masked, pan, &[Some(1.0), Some(4.0)]),
        ("panning, healed", &healed, pan, &[Some(1.0)]),
        ("moving a spot through what a line is healed from", &healed, through, &[None, Some(1.0)]),
        ("moving a spot on its own", &healed, alone, &[None, Some(1.0)]),
    ];
    let histogram = HistogramReader::new(&gpu);
    for (name, settings, change, zooms) in all {
        for zoom in zooms {
            let target = gpu.photo_target(SCREEN);
            let mut drawing = View::default();
            let mut sums: Vec<(String, f64)> = Vec::new();
            let (mut recording, mut whole) = (0.0, 0.0);
            const FRAMES: usize = 40;
            for i in 0..FRAMES + 1 {
                let mut settings = settings.clone();
                let mut middle = [0.5; 2];
                change(&mut settings, &mut middle, i);
                let canvas = photo.canvas(&settings);
                let placement = match zoom {
                    Some(zoom) => Placement::zoomed(canvas, area(SCREEN), *zoom, middle),
                    None => Placement::fitted(canvas, area(SCREEN), 0.0),
                };
                let scene = Scene {
                    photo: &photo,
                    settings: &settings,
                    placement,
                    space: DisplaySpace::DisplayP3,
                    show: Show::Picture,
                    headroom: 0.0,
                };
                let start = Instant::now();
                let mut encoder = gpu.device.create_command_encoder(&Default::default());
                develop.render_changes(&mut encoder, &mut drawing, &scene, &target);
                let view = target.create_view(&Default::default());
                histogram.record(&mut encoder, &view, SCREEN);
                gpu.end_timed_frame(&mut encoder);
                gpu.queue.submit([encoder.finish()]);
                let recorded = start.elapsed().as_secs_f64() * 1000.0;
                gpu.wait();
                let done = start.elapsed().as_secs_f64() * 1000.0;
                let times = gpu.times();
                // The first frame also makes room for everything.
                if i == 0 {
                    continue;
                }
                recording += recorded;
                whole += done;
                // The same step can come more than once in a frame.
                for (step, ms) in times {
                    match sums.iter_mut().find(|s| s.0 == step) {
                        Some(sum) => sum.1 += ms,
                        None => sums.push((step, ms)),
                    }
                }
            }
            let frames = FRAMES as f64;
            let on_card: f64 = sums.iter().map(|s| s.1).sum::<f64>() / frames;
            println!(
                "{name}, {}: {:.2} ms a frame, {:.2} of them recording and {on_card:.2} drawing",
                zoom.map_or("fit".to_string(), |z| format!("{:.0}%", z * 100.0)),
                whole / frames,
                recording / frames,
            );
            for (step, ms) in &sums {
                println!("    {step:<28} {:>6.2} ms", ms / frames);
            }
        }
    }
    Ok(())
}

/// Repeats a photo to stand in for a larger sensor. Copying by whole Bayer
/// tiles keeps the colours in step.
fn enlarge(raw: &RawPhoto, width: u32, height: u32) -> Result<RawPhoto> {
    let mosaic = raw.mosaic().context("this needs a RAW file from a camera")?;
    let (w, h) = (raw.width as usize & !1, raw.height as usize & !1);
    let samples = (0..height as usize)
        .flat_map(|y| {
            let row = &mosaic.samples[(y % h) * raw.width as usize..][..w];
            row.iter().cycle().take(width as usize)
        })
        .copied()
        .collect();
    let pixels = Pixels::Mosaic(Mosaic { samples, ..mosaic.clone() });
    Ok(RawPhoto { width, height, pixels, info: raw.info.clone(), ..*raw })
}

/// Scrolls 50,000 cells quickly, loading thumbnails as they appear.
fn bench_grid(gpu: &Gpu, target: &wgpu::Texture, size: (u32, u32)) {
    const COUNT: usize = 50_000;
    const SIDE: u32 = 256;
    let shape = |i: usize| if i % 5 == 3 { 2.0 / 3.0 } else { 1.5 };
    let spacing = Spacing { height: 175.0, gap: 12.0, caption: 17.0 };
    let layout = PhotoRows::new((0..COUNT).map(shape), size.0 as f32, spacing);
    let most = layout.visible(0.0, size.1 as f32).len() * 2;
    let mut grid = ThumbnailGrid::new(gpu, DisplaySpace::DisplayP3, SIDE, most as u32);
    let end = layout.height() - size.1 as f32;
    let bytes = (SIDE * SIDE * 4) as usize;
    let thumbs: Vec<Vec<u8>> = (0..16u8).map(|i| vec![i * 15; bytes]).collect();
    // Four rows a frame is 240 rows a second, far faster than anyone can look.
    let step = (spacing.height + spacing.gap) * 4.0;
    let mut blank = 0;
    let timings = Timings::collect(600, |i| {
        let scroll = (i as f32 * step) % end;
        let visible = layout.visible(scroll, size.1 as f32);
        for index in visible.clone() {
            grid.insert(index as i64, Some(0), &thumbs[index % thumbs.len()], shape(index));
        }
        let tile = |index: usize| {
            let [x, y, w, h] = layout.rect(index);
            let edited = index.is_multiple_of(7);
            let mark =
                Mark { current: index == 3, edited, stars: (index % 6) as u8, ..Mark::default() };
            Tile { key: index as i64, rect: [x, y - scroll, w, h], frame: 5.0, footer: 17.0, mark }
        };
        let tiles: Vec<Tile> = visible.map(tile).collect();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        blank += grid.render(&mut encoder, &tiles, target);
        gpu.queue.submit([encoder.finish()]);
        gpu.wait();
    });
    let shown = layout.visible(0.0, size.1 as f32).len();
    timings.report(&format!("grid: 50,000 cells, {shown} visible"), 16.0);
    println!("     blank cells {blank}");
}
