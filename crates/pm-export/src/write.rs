use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use pm_edit::Settings;
use pm_engine::{Photo, StillRenderer};
use pm_raw::PhotoInfo;

use crate::exif::{self, Details};
use crate::formats::{self, Extras, Pixels};
use crate::picture::{self, Picture};
use crate::{About, ColourSpace, Existing, ExportOptions, Format, watermark};

/// What came of one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Made {
    File(PathBuf),
    /// There was a file already, and it was to be left alone.
    Skipped(PathBuf),
}

impl Made {
    pub fn path(&self) -> &Path {
        match self {
            Self::File(path) | Self::Skipped(path) => path,
        }
    }
}

/// An edit to go next to a copied file, and how such files are named.
#[derive(Clone)]
pub struct Sidecar {
    pub text: String,
    pub name: fn(&Path) -> PathBuf,
}

/// Draws a photo in the way that suits the file it is for.
pub fn draw(
    renderer: &StillRenderer,
    photo: &Photo,
    settings: &Settings,
    options: &ExportOptions,
) -> Result<Pixels> {
    let space = options.colours();
    let canvas = photo.canvas(settings);
    let whole = (canvas.width as u32, canvas.height as u32);
    let size = options.size.of(whole, options.enlarge);
    if options.hdr && options.format.has_hdr() && settings.hdr > 0.0 {
        let peak = settings.hdr.exp2();
        let bright = renderer.render_bright(photo, settings, space.drawn_in())?;
        if options.format == Format::Avif {
            return Ok(Pixels::Bright(bright, peak));
        }
        let plain = renderer.render_deep(photo, settings, space.drawn_in())?;
        let half = |a: u32, b: u32| (a.min(b) / 2).max(1);
        let map = (half(size.0, whole.0), half(size.1, whole.1));
        return Ok(match picture::gain(&plain, &bright, peak, map) {
            Some(gain) => Pixels::Shining(plain, gain),
            None => Pixels::Sixteen(plain),
        });
    }
    // The engine's own rounding is what the screen shows, so nothing else is done
    // where nothing else is asked for.
    let plain = matches!(space, ColourSpace::Srgb | ColourSpace::DisplayP3)
        && size == whole
        && options.sharpen.is_none()
        && options.watermark.is_none()
        && !options.is_deep()
        && options.format != Format::Avif;
    if plain {
        return Ok(Pixels::Eight(renderer.render(photo, settings, space.drawn_in())?));
    }
    Ok(Pixels::Sixteen(renderer.render_deep(photo, settings, space.drawn_in())?))
}

/// Everything after drawing: size, sharpening, watermark, colours, then the file.
pub fn encode(
    pixels: Pixels,
    info: &PhotoInfo,
    about: &About,
    options: &ExportOptions,
) -> Result<Vec<u8>> {
    let space = options.colours();
    let pixels = match pixels {
        Pixels::Eight(still) => Pixels::Eight(still),
        Pixels::Sixteen(picture) => Pixels::Sixteen(worked_on(picture, 1.0, &space, options)?),
        Pixels::Shining(picture, gain) => {
            Pixels::Shining(worked_on(picture, 1.0, &space, options)?, gain)
        }
        Pixels::Bright(picture, peak) => {
            Pixels::Bright(worked_on(picture, peak, &space, options)?, peak)
        }
    };
    let mut details = Details::new(info, about, options);
    details.size = pixels.size();
    details.is_srgb = space == ColourSpace::Srgb;
    let extras = Extras {
        exif: exif::exif(&details),
        xmp: exif::xmp(&details),
        profile: picture::profile_bytes(&space)?,
        space,
        resolution: details.resolution,
    };
    formats::encode(pixels, &details, &extras, options)
}

/// `peak` is what the largest number stands for, where 1 is white.
fn worked_on(
    drawn: Picture,
    peak: f32,
    space: &ColourSpace,
    options: &ExportOptions,
) -> Result<Picture> {
    let whole = (drawn.width, drawn.height);
    let size = options.size.of(whole, options.enlarge);
    let deep = options.is_deep() || options.format == Format::Avif;
    let mut picture = picture::resized(drawn, size, deep)?;
    if let Some(sharpen) = options.sharpen {
        picture::sharpened(&mut picture, sharpen, options.resolution);
    }
    if let Some(mark) = &options.watermark {
        watermark::apply(&mut picture, mark, space, peak)?;
    }
    picture::convert(&mut picture, options)?;
    Ok(picture)
}

/// Copies the photo itself, or turns it into a DNG, with its edit next to it.
pub(crate) fn copy(
    source: &Path,
    name: &str,
    sidecar: Option<&Sidecar>,
    options: &ExportOptions,
) -> Result<Made> {
    let extension = source.extension().and_then(|e| e.to_str()).unwrap_or_default();
    let is_dng = extension.eq_ignore_ascii_case("dng");
    let made = if options.format == Format::Dng && !is_dng {
        let file = pm_raw::to_dng(source)?;
        store(source, name, options, |out| Ok(out.write_all(&file)?))?
    } else {
        store(source, name, options, |out| {
            let mut from = std::fs::File::open(source).context("the file is not there")?;
            std::io::copy(&mut from, out)?;
            Ok(())
        })?
    };
    if let (Made::File(path), Some(sidecar)) = (&made, sidecar) {
        let beside = (sidecar.name)(path);
        // Never over someone's notes. A free name for the photo has a free name here.
        if options.existing == Existing::Overwrite || !beside.exists() {
            std::fs::write(&beside, &sidecar.text)
                .with_context(|| format!("cannot write {}", beside.display()))?;
        }
    }
    Ok(made)
}

/// The file a photo is going to be, before looking for a free name.
pub fn wanted_path(source: &Path, name: &str, options: &ExportOptions) -> Option<PathBuf> {
    let own = source.extension().and_then(|e| e.to_str()).unwrap_or_default();
    let extension = options.format.extension().unwrap_or(own);
    Some(options.target()?.join(format!("{name}.{extension}")))
}

/// `name.jpg`, or `name-2.jpg` and so on if that is taken.
fn free(wanted: &Path) -> PathBuf {
    if !wanted.exists() {
        return wanted.to_owned();
    }
    let stem = wanted.file_stem().unwrap_or_default().to_string_lossy();
    let extension = wanted.extension().unwrap_or_default().to_string_lossy();
    (2..)
        .map(|n| wanted.with_file_name(format!("{stem}-{n}.{extension}")))
        .find(|p| !p.exists())
        .expect("some number is always free")
}

/// Writes a file under its final name, or not at all.
pub(crate) fn store(
    source: &Path,
    name: &str,
    options: &ExportOptions,
    write: impl FnOnce(&mut std::fs::File) -> Result<()>,
) -> Result<Made> {
    let folder = options.target().context("no export folder has been chosen")?;
    let wanted = wanted_path(source, name, options).context("no export folder has been chosen")?;
    if options.existing == Existing::Skip && wanted.exists() {
        return Ok(Made::Skipped(wanted));
    }
    std::fs::create_dir_all(&folder)
        .with_context(|| format!("cannot create {}", folder.display()))?;
    // Written under another name first, so a partial file never looks finished.
    let temporary = folder.join(format!(".{name}.{}.part", std::process::id()));
    let finish = || -> Result<PathBuf> {
        let mut file = std::fs::File::create(&temporary)?;
        write(&mut file)?;
        file.flush()?;
        drop(file);
        // The photo itself is never replaced, whatever was asked for.
        let is_source = same_file(&wanted, source);
        let path = match options.existing {
            Existing::Overwrite if !is_source => wanted.clone(),
            _ => free(&wanted),
        };
        std::fs::rename(&temporary, &path)?;
        Ok(path)
    };
    let made = finish().map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        e.context(format!("cannot write to {}", folder.display()))
    })?;
    ensure!(made.exists(), "the file disappeared from {}", folder.display());
    Ok(Made::File(made))
}

fn same_file(a: &Path, b: &Path) -> bool {
    let whole = |p: &Path| std::fs::canonicalize(p).ok();
    whole(a).is_some_and(|a| whole(b) == Some(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("pm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn existing_files_are_treated_as_asked() {
        let folder = scratch("existing");
        let source = folder.join("a.jpg");
        std::fs::write(&source, b"the photo").unwrap();
        let put = |existing: Existing, text: &str| {
            let options =
                ExportOptions { folder: Some(folder.clone()), existing, ..Default::default() };
            let made = store(&source, "a", &options, |f| Ok(f.write_all(text.as_bytes())?));
            made.unwrap()
        };
        let named = |n: &str| Made::File(folder.join(n));
        assert_eq!(put(Existing::Rename, "2"), named("a-2.jpg"));
        assert_eq!(put(Existing::Rename, "3"), named("a-3.jpg"));
        assert_eq!(put(Existing::Skip, "4"), Made::Skipped(source.clone()));
        // It would be the photo itself.
        assert_eq!(put(Existing::Overwrite, "5"), named("a-4.jpg"));
        assert_eq!(std::fs::read(&source).unwrap(), b"the photo");
        // Any other file is replaced.
        let options = ExportOptions {
            folder: Some(folder.clone()),
            existing: Existing::Overwrite,
            ..Default::default()
        };
        store(&source, "a-2", &options, |f| Ok(f.write_all(b"new")?)).unwrap();
        assert_eq!(std::fs::read(folder.join("a-2.jpg")).unwrap(), b"new");
        // Nothing half done is left behind.
        let failed = store(&source, "b", &options, |_| anyhow::bail!("no more room"));
        assert!(format!("{:#}", failed.unwrap_err()).contains("no more room"));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 4);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn originals_are_copied_with_their_edit() {
        let (folder, from) = (scratch("copies"), scratch("copied"));
        let source = from.join("a.cr3");
        std::fs::write(&source, b"raw data").unwrap();
        let options = ExportOptions {
            folder: Some(folder.clone()),
            format: Format::Original,
            ..Default::default()
        };
        let sidecar = Sidecar { text: "<edit/>".into(), name: |p| p.with_extension("xmp") };
        for expected in ["a", "a-2"] {
            copy(&source, "a", Some(&sidecar), &options).unwrap();
            let made = folder.join(format!("{expected}.cr3"));
            assert_eq!(std::fs::read(&made).unwrap(), b"raw data");
            assert_eq!(std::fs::read(made.with_extension("xmp")).unwrap(), b"<edit/>");
        }
        std::fs::remove_dir_all(&folder).unwrap();
        std::fs::remove_dir_all(&from).unwrap();
    }
}
