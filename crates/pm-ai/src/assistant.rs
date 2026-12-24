//! Brings a photo to what its settings ask for, wherever it is to be shown.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use pm_edit::Settings;
use pm_engine::{Develop, Map, Photo};
use pm_raw::RawPhoto;

use crate::find::{self, Studied, find};
use crate::picture::{self, Picture};
use crate::saved::{name, pack, unpack};
use crate::{Models, Report, Runtime, Saved, Skill, denoise};

/// Bytes that results may take up. A photo without noise needs about 25 MB.
const ROOM: u64 = 5 << 30;

/// Works out what a photo needs, or finds it among what was worked out before.
pub struct Assistant {
    pub runtime: Runtime,
    pub saved: Saved,
    studied: Studied,
}

/// What a photo's settings ask of the models.
pub fn needed(settings: &Settings) -> Vec<Skill> {
    let mut skills = Vec::new();
    if settings.denoise > 0.0 {
        skills.push(Skill::Denoise);
    }
    for skill in settings.finds().iter().map(find::skill) {
        if !skills.contains(&skill) {
            skills.push(skill);
        }
    }
    skills
}

/// Identifies a photo by its contents.
pub type Content = [u8; 16];

impl Assistant {
    pub fn new(runtime: Runtime, saved: Saved) -> Self {
        Self { runtime, saved, studied: Studied::default() }
    }

    /// With everything in its usual place: models stay with the library, and
    /// results where things go that can be made again.
    pub fn open(data: &Path, cache: &Path) -> Self {
        let models = Models::new(data.join("Models"));
        Self::new(Runtime::new(models), Saved::new(cache.join("AI"), ROOM))
    }

    fn denoised_name(&self, content: &Content, raw: &RawPhoto) -> String {
        // A smart preview has the contents of its original, but fewer pixels.
        let size = [raw.width.to_le_bytes(), raw.height.to_le_bytes()].concat();
        let iso = raw.info.iso.unwrap_or(0).to_le_bytes();
        name(&[content, b"denoise 1", Skill::Denoise.model().version().as_bytes(), &size, &iso])
    }

    /// Whether the photo without noise is there already.
    pub fn has_clean(&self, content: &Content, raw: &RawPhoto) -> bool {
        self.saved.has(&self.denoised_name(content, raw))
    }

    /// The photo's samples without noise.
    pub fn clean(&self, content: &Content, raw: &RawPhoto, report: Report<'_>) -> Result<Vec<u16>> {
        let name = self.denoised_name(content, raw);
        let count = raw.width as usize * raw.height as usize;
        if let Some(samples) = self.saved.load(&name).and_then(|b| unpack(&b, count).ok()) {
            return Ok(samples);
        }
        let samples = denoise(&self.runtime, raw, report)?;
        // Without room on the disk, it is only slower the next time.
        let _ = pack(&samples).and_then(|packed| self.saved.keep(&name, &packed));
        Ok(samples)
    }

    /// Lets go of all memory that is not needed right now.
    pub fn rest(&self) {
        self.runtime.clear();
        self.studied.forget();
    }

    /// Finds what the masks of these settings need, and adds it to the photo.
    /// Whatever else it had is dropped.
    pub fn add_maps(
        &self,
        develop: &Develop,
        content: &Content,
        photo: &mut Photo,
        settings: &Settings,
        report: Report<'_>,
    ) -> Result<()> {
        let known = photo.maps();
        let finds = settings.finds();
        let mut picture = None;
        let mut maps = Vec::new();
        for (i, what) in finds.iter().enumerate() {
            report(i as f32 / finds.len() as f32)?;
            if let Some((_, map)) = known.iter().find(|(of, _)| of == what) {
                maps.push((what.clone(), map.clone()));
                continue;
            }
            let version = find::skill(what).model().version();
            let name =
                name(&[content, b"find 1", version.as_bytes(), format!("{what:?}").as_bytes()]);
            let saved = self.saved.load(&name).and_then(|bytes| Map::from_bytes(&bytes).ok());
            let map = match saved {
                Some(map) => map,
                None => {
                    if picture.is_none() {
                        let small = develop.small(photo, picture::LONG_SIDE as u32)?;
                        picture = Some(Picture::new(&small)?);
                    }
                    let picture = picture.as_ref().expect("it was made just now");
                    let map = find(&self.runtime, &self.studied, content, picture, what)?;
                    let _ = self.saved.keep(&name, &map.to_bytes());
                    map
                }
            };
            maps.push((what.clone(), Arc::new(map)));
        }
        report(1.0)?;
        develop.set_maps(photo, maps)
    }

    /// Adds all that the settings ask for to a photo that was just loaded. Full
    /// resolution has to be added after this. For threads in the background.
    pub fn complete(
        &self,
        develop: &Develop,
        content: &Content,
        raw: &RawPhoto,
        mut photo: Photo,
        settings: &Settings,
        report: Report<'_>,
    ) -> Result<Photo> {
        // Things are looked for with the noise still there, so that they stay the
        // same whatever becomes of it.
        self.add_maps(develop, content, &mut photo, settings, report)
            .context("something that a mask is about was not found")?;
        if settings.denoise <= 0.0 || !photo.is_mosaic() {
            return Ok(photo);
        }
        let samples = self.clean(content, raw, report).context("the noise is still there")?;
        let clean = develop.upload_clean(&photo, &samples, true)?;
        Ok(develop.denoised(&photo, &clean, settings.denoise / 100.0, true))
    }
}
