//! From photos in files to a merged one in a DNG file.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result, ensure};
use image::ImageEncoder;
use image::codecs::jpeg::JpegEncoder;
use pm_edit::Settings;
use pm_engine::{Develop, DisplaySpace, Gpu, Still, StillRenderer, lens_of};
use pm_raw::{LightPhoto, PhotoFile, PhotoInfo, Pixels, RawPhoto, pack, write_packed};

use crate::{Light, Merged, Shot};

/// Photos that will become one.
pub struct Photos {
    gpu: Gpu,
    develop: Arc<Develop>,
    files: Vec<PathBuf>,
    details: Vec<PhotoInfo>,
    pub shots: Vec<Shot>,
    /// What only an opened photo says, kept from when each was loaded, so that
    /// the one the result takes after is not opened again for it.
    colours: Mutex<Vec<Option<Colours>>>,
}

/// White balance, and the matrix from XYZ to the camera's own colours.
type Colours = ([f32; 3], [[f32; 3]; 3]);

/// What a merged photo is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Hdr,
    Panorama,
}

impl Kind {
    /// Goes at the end of the first photo's name.
    fn suffix(self) -> &'static str {
        match self {
            Self::Hdr => "HDR",
            Self::Panorama => "Pano",
        }
    }
}

/// Exposure time × ISO / aperture², and the same without ISO.
fn exposure(info: &PhotoInfo) -> Option<(f64, f64)> {
    let ratio = |r: Option<(u32, u32)>| {
        r.filter(|(n, d)| *n > 0 && *d > 0).map(|(n, d)| f64::from(n) / f64::from(d))
    };
    let time = ratio(info.capture.exposure_time)?;
    // Lenses without contacts do not say how far they are closed, but that is
    // hardly changed between the photos.
    let aperture = ratio(info.capture.aperture).unwrap_or(1.0);
    let gathered = time / (aperture * aperture);
    Some((gathered * f64::from(info.iso.unwrap_or(100)), gathered))
}

impl Photos {
    pub fn open(gpu: &Gpu, develop: Arc<Develop>, files: Vec<PathBuf>) -> Result<Self> {
        let (mut details, mut shots) = (Vec::new(), Vec::new());
        for path in &files {
            let file = PhotoFile::open(path)?;
            let info = file.info()?;
            let (focal, lens) = lens_of(&info);
            let exposure = exposure(&info);
            shots.push(Shot {
                quarter_turns: file.quarter_turns(),
                exposure: exposure.map(|e| e.0),
                gathered: exposure.map(|e| e.1),
                focal: focal.map(f64::from),
                // Whoever finished a picture took care of the lens already.
                lens: lens.filter(|_| !file.is_finished()),
                wb: [1.0; 3],
            });
            details.push(info);
        }
        let camera = |info: &PhotoInfo| info.capture.model.clone();
        let same = details.windows(2).all(|two| camera(&two[0]) == camera(&two[1]));
        ensure!(same, "The photos come from different cameras");
        let colours = Mutex::new(vec![None; files.len()]);
        Ok(Self { gpu: gpu.clone(), develop, files, details, shots, colours })
    }

    fn decode(&self, photo: usize) -> Result<RawPhoto> {
        let path = self.files.get(photo).context("no such photo")?;
        PhotoFile::open(path)?.decode().with_context(|| format!("cannot open {}", path.display()))
    }

    fn colours(&self) -> std::sync::MutexGuard<'_, Vec<Option<Colours>>> {
        self.colours.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn load(&self, photo: usize) -> Result<Light> {
        let raw = self.decode(photo)?;
        self.colours()[photo] = Some((raw.wb, raw.xyz_to_cam));
        Light::new(raw.width as usize, raw.height as usize, self.develop.light(&raw)?)
    }

    /// Where the result goes: next to the first photo, under a name that nothing
    /// has yet.
    pub fn free_name(&self, kind: Kind) -> Result<PathBuf> {
        let first = self.files.first().context("no photos")?;
        let stem = first.file_stem().unwrap_or_default().to_string_lossy();
        let name = |n: u32| match n {
            1 => format!("{stem}-{}.dng", kind.suffix()),
            n => format!("{stem}-{}-{n}.dng", kind.suffix()),
        };
        let mut all = (1..10_000).map(|n| first.with_file_name(name(n)));
        all.find(|path| !path.exists()).context("there is no free name for the photo")
    }

    /// The result as an opened photo.
    fn as_photo(&self, light: Light, reference: usize, turns: u32, kind: Kind) -> Result<RawPhoto> {
        let known = self.colours().get(reference).copied().flatten();
        let (wb, xyz_to_cam) = match known {
            Some(colours) => colours,
            None => {
                let like = self.decode(reference)?;
                (like.wb, like.xyz_to_cam)
            }
        };
        let mut info = self.details[reference].clone();
        if kind == Kind::Panorama {
            // What the lens did is undone, and must not be undone again.
            info.lens.clear();
            (info.focal_length, info.capture.focal_length) = (None, None);
        }
        Ok(RawPhoto {
            width: light.width as u32,
            height: light.height as u32,
            pixels: Pixels::Light(light.pixels),
            wb,
            xyz_to_cam,
            quarter_turns: turns,
            reduced: 1.0,
            info,
        })
    }

    /// How a photo would look without any changes, or with automatic light, and
    /// the settings for that.
    fn picture(&self, raw: &RawPhoto, auto: bool, long_side: u32) -> Result<(Still, Settings)> {
        let photo = self.develop.load_patiently(raw);
        let mut settings = Settings::default();
        if auto {
            settings = photo.auto_light(&settings);
        }
        let renderer = StillRenderer::new(&self.gpu, self.develop.clone());
        Ok((renderer.small(&photo, &settings, long_side, DisplaySpace::Srgb)?, settings))
    }

    /// What a small version of a result looks like.
    pub fn look(
        &self,
        light: &Light,
        reference: usize,
        kind: Kind,
        auto: bool,
        long_side: u32,
    ) -> Result<Still> {
        let light = Light::new(light.width, light.height, light.pixels.clone())?;
        let raw = self.as_photo(light, reference, 0, kind)?;
        Ok(self.picture(&raw, auto, long_side)?.0)
    }

    /// Writes the result to a file, and returns the settings to begin with.
    pub fn save(&self, merged: Merged, kind: Kind, auto: bool, path: &Path) -> Result<Settings> {
        let raw = self.as_photo(merged.light, merged.reference, merged.quarter_turns, kind)?;
        let Pixels::Light(pixels) = &raw.pixels else { unreachable!("it was just made") };
        let photo = |preview| LightPhoto {
            width: raw.width,
            height: raw.height,
            pixels,
            wb: raw.wb,
            xyz_to_cam: raw.xyz_to_cam,
            quarter_turns: raw.quarter_turns,
            info: &raw.info,
            made_by: match kind {
                Kind::Hdr => "HDR merge",
                Kind::Panorama => "panorama",
            },
            preview,
        };
        let shown = || -> Result<_> {
            let (still, settings) = self.picture(&raw, auto, 1620)?;
            // Previews are stored the way the photo is, lying on its side or not.
            let still = lying(still, raw.quarter_turns);
            let mut jpeg = Vec::new();
            JpegEncoder::new_with_quality(&mut jpeg, 88).write_image(
                &still.rgb,
                still.width,
                still.height,
                image::ExtendedColorType::Rgb8,
            )?;
            Ok((jpeg, (still.width, still.height), settings))
        };
        // The pixels are packed for the file while the graphics card makes the
        // preview: neither needs the other, and each takes about as long.
        let (packed, shown) = std::thread::scope(|scope| {
            let packed = scope.spawn(|| pack(&photo(None)));
            let shown = shown();
            (packed.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)), shown)
        });
        let (packed, (jpeg, size, settings)) = (packed?, shown?);
        let photo = photo(Some((&jpeg, size)));
        // Nobody should find half a file under the final name.
        let part = path.with_extension("dng.part");
        let write = || -> Result<()> {
            let mut out = std::io::BufWriter::new(std::fs::File::create_new(&part)?);
            write_packed(&photo, &packed, &mut out)?;
            let file = out.into_inner().map_err(|e| e.into_error())?;
            file.sync_all()?;
            Ok(std::fs::rename(&part, path)?)
        };
        write().map_err(|e| {
            let _ = std::fs::remove_file(&part);
            e.context(format!("cannot write {}", path.display()))
        })?;
        Ok(settings)
    }
}

/// Undoes clockwise quarter turns.
fn lying(still: Still, quarter_turns: u32) -> Still {
    let turns = quarter_turns % 4;
    if turns == 0 {
        return still;
    }
    let (w, h) = (still.width as usize, still.height as usize);
    let (width, height) = if turns == 2 { (w, h) } else { (h, w) };
    let mut rgb = Vec::with_capacity(still.rgb.len());
    for y in 0..height {
        for x in 0..width {
            let (u, v) = match turns {
                1 => (w - 1 - y, x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (y, h - 1 - x),
            };
            rgb.extend(&still.rgb[(v * w + u) * 3..][..3]);
        }
    }
    Still { width: width as u32, height: height as u32, rgb }
}
