//! Brings a photo to what its settings ask for, wherever it is to be shown.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use pm_edit::Find;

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
    /// Held while looking for something.
    turn: Mutex<()>,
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
        Self { runtime, saved, studied: Studied::default(), turn: Mutex::default() }
    }

    /// With everything in its usual place: models stay with the library, and
    /// results where things go that can be made again. `PHOTOMAGIC_MODELS` names
    /// another folder for the models.
    pub fn open(data: &Path, cache: &Path) -> Self {
        let elsewhere = std::env::var_os("PHOTOMAGIC_MODELS").map(PathBuf::from);
        let models = Models::new(elsewhere.unwrap_or_else(|| data.join("Models")));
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

    fn map_name(content: &Content, what: &Find) -> String {
        let version = find::skill(what).model().version();
        name(&[content, b"find 1", version.as_bytes(), format!("{what:?}").as_bytes()])
    }

    fn saved_map(&self, content: &Content, what: &Find) -> Option<Map> {
        Map::from_bytes(&self.saved.load(&Self::map_name(content, what))?).ok()
    }

    /// Adds what was worked out before, which takes no model and not much time.
    /// Full resolution has to be added after this.
    pub fn add_saved(
        &self,
        develop: &Develop,
        content: &Content,
        raw: &RawPhoto,
        mut photo: Photo,
        settings: &Settings,
    ) -> Photo {
        let maps = settings.finds().into_iter().filter_map(|what| {
            let map = self.saved_map(content, &what)?;
            Some((what, Arc::new(map)))
        });
        // Maps that do not fit together are found again.
        let _ = develop.set_maps(&mut photo, maps.collect());
        if settings.denoise > 0.0
            && photo.is_mosaic()
            && self.has_clean(content, raw)
            && let Ok(samples) = self.clean(content, raw, &|_| Ok(()))
            && let Ok(clean) = develop.upload_clean(&photo, &samples, true)
        {
            return develop.denoised(&photo, &clean, settings.denoise / 100.0, true);
        }
        photo
    }

    /// Finds these things and adds them to the photo. Whatever else it had is
    /// dropped.
    pub fn add_maps(
        &self,
        develop: &Develop,
        content: &Content,
        photo: &mut Photo,
        finds: &[Find],
        report: Report<'_>,
    ) -> Result<()> {
        let known = photo.maps();
        let mut picture = None;
        let mut maps = Vec::new();
        for (i, what) in finds.iter().enumerate() {
            report(i as f32 / finds.len() as f32)?;
            if let Some((_, map)) = known.iter().find(|(of, _)| of == what) {
                maps.push((what.clone(), map.clone()));
                continue;
            }
            let map = match self.saved_map(content, what) {
                Some(map) => map,
                None => {
                    // Somebody else may be looking for the same thing right now.
                    let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(map) = self.saved_map(content, what) {
                        maps.push((what.clone(), Arc::new(map)));
                        continue;
                    }
                    if picture.is_none() {
                        let small = develop.small(photo, picture::LONG_SIDE as u32)?;
                        picture = Some(Picture::new(&small)?);
                    }
                    let picture = picture.as_ref().expect("it was made just now");
                    let map = find(&self.runtime, &self.studied, content, picture, what)?;
                    let _ = self.saved.keep(&Self::map_name(content, what), &map.to_bytes());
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
        self.add_maps(develop, content, &mut photo, &settings.finds(), report)
            .context("something that a mask is about was not found")?;
        if settings.denoise <= 0.0 || !photo.is_mosaic() {
            return Ok(photo);
        }
        let samples = self.clean(content, raw, report).context("the noise is still there")?;
        let clean = develop.upload_clean(&photo, &samples, true)?;
        Ok(develop.denoised(&photo, &clean, settings.denoise / 100.0, true))
    }
}
