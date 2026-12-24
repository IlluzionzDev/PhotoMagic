//! Brings a photo to what its settings ask for, wherever it is to be shown.

use std::path::Path;

use anyhow::{Context, Result};
use pm_edit::Settings;
use pm_engine::{Develop, Photo};
use pm_raw::RawPhoto;

use crate::saved::{name, pack, unpack};
use crate::{Models, Report, Runtime, Saved, Skill, denoise};

/// Bytes that results may take up. A photo without noise needs about 25 MB.
const ROOM: u64 = 5 << 30;

/// Works out what a photo needs, or finds it among what was worked out before.
pub struct Assistant {
    pub runtime: Runtime,
    pub saved: Saved,
}

/// What a photo's settings ask of the models.
pub fn needed(settings: &Settings) -> Vec<Skill> {
    let mut skills = Vec::new();
    if settings.denoise > 0.0 {
        skills.push(Skill::Denoise);
    }
    skills
}

/// Identifies a photo by its contents.
pub type Content = [u8; 16];

impl Assistant {
    pub fn new(runtime: Runtime, saved: Saved) -> Self {
        Self { runtime, saved }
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

    /// Adds all that the settings ask for to a photo that was just loaded. Full
    /// resolution has to be added after this. For threads in the background.
    pub fn complete(
        &self,
        develop: &Develop,
        content: &Content,
        raw: &RawPhoto,
        photo: Photo,
        settings: &Settings,
        report: Report<'_>,
    ) -> Result<Photo> {
        if settings.denoise <= 0.0 || !photo.is_mosaic() {
            return Ok(photo);
        }
        let samples = self.clean(content, raw, report).context("the noise is still there")?;
        let clean = develop.upload_clean(&photo, &samples, true)?;
        Ok(develop.denoised(&photo, &clean, settings.denoise / 100.0, true))
    }
}
