//! Brings a photo to what its settings ask for, wherever it is to be shown.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use pm_edit::Find;

use anyhow::{Context, Result};
use pm_edit::{Settings, SpotKind};
use pm_engine::{Develop, Fill, Map, Photo, Removal};
use pm_raw::RawPhoto;

use crate::find::{self, Studied, find};
use crate::net::IDLE;
use crate::picture::{self, Picture};
use crate::saved::{name, pack, pack_bytes, unpack, unpack_bytes};
use crate::{Models, Report, Runtime, Saved, Skill, denoise, remove};

/// About how many bytes a photo without its noise takes up.
pub const CLEAN_BYTES: u64 = 25_000_000;
/// Bytes that results may take up at least.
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
    for skill in settings.finds().iter().flat_map(find::skills) {
        if !skills.contains(skill) {
            skills.push(*skill);
        }
    }
    if settings.spots.iter().any(|s| s.kind == SpotKind::Remove) {
        skills.push(Skill::Remove);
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
        models.tidy();
        Self::new(Runtime::new(models), Saved::growing(cache.join("AI"), ROOM))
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

    /// Whether one more photo without noise can be kept, next to all that is still needed.
    pub fn has_room(&self) -> bool {
        self.saved.has_room(CLEAN_BYTES)
    }

    /// The photo's samples without noise.
    pub fn clean(&self, content: &Content, raw: &RawPhoto, report: Report<'_>) -> Result<Vec<u16>> {
        self.clean_to(content, raw, false, report)
    }

    /// `ends` if there is nothing more to do with the photo after this.
    fn clean_to(
        &self,
        content: &Content,
        raw: &RawPhoto,
        ends: bool,
        report: Report<'_>,
    ) -> Result<Vec<u16>> {
        let name = self.denoised_name(content, raw);
        let count = raw.width as usize * raw.height as usize;
        let known = if ends { self.saved.load_last(&name) } else { self.saved.load(&name) };
        if let Some(samples) = known.and_then(|b| unpack(&b, count).ok()) {
            return Ok(samples);
        }
        let samples = denoise(&self.runtime, raw, report)?;
        let keep = if ends { Saved::keep_spare } else { Saved::keep };
        // Without room on the disk, it is only slower the next time.
        let _ = pack(&samples).and_then(|packed| keep(&self.saved, &name, &packed));
        Ok(samples)
    }

    /// Lets go of all memory that is not needed right now, or about to be.
    pub fn rest(&self) {
        self.runtime.clear();
        self.studied.forget(IDLE);
    }

    /// Lets go of what nobody has used for a while.
    pub fn tidy(&self) {
        self.runtime.tidy();
        self.studied.forget(IDLE);
    }

    /// How long something that was got ready waits for whoever needs it.
    pub const PATIENCE: Duration = IDLE;

    /// Gets ready what a tool is about to need, while somebody is still pointing
    /// at the photo with it: after that there is little left to wait for. Call
    /// [`Self::tidy`] once [`Self::PATIENCE`] is over, in case nobody came.
    pub fn get_ready(
        &self,
        develop: &Develop,
        content: &Content,
        photo: &Photo,
        skill: Skill,
    ) -> Result<()> {
        if !self.runtime.models().has(skill) {
            return Ok(());
        }
        match skill {
            // Loading this model takes longer than using it.
            Skill::Remove => self.runtime.get_ready(Skill::Remove, remove::FILE),
            // The photo is studied once, and then every click is quick.
            Skill::Objects if self.studied.knows(content) => Ok(()),
            Skill::Objects => {
                let small = develop.small(photo, picture::LONG_SIDE as u32)?;
                find::study(&self.runtime, &self.studied, content, &Picture::new(&small)?)?;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn map_name(content: &Content, what: &Find) -> String {
        let version: String = find::skills(what).iter().map(|s| s.model().version()).collect();
        name(&[content, b"find 3", version.as_bytes(), format!("{what:?}").as_bytes()])
    }

    fn saved_map(&self, content: &Content, what: &Find) -> Option<Map> {
        Map::from_bytes(&self.saved.load(&Self::map_name(content, what))?).ok()
    }

    fn fill_name(content: &Content, photo: &Photo, removal: &Removal) -> String {
        let version = Skill::Remove.model().version();
        let what = format!("{:?} {removal:?}", photo.size(0));
        name(&[content, b"remove 1", version.as_bytes(), what.as_bytes()])
    }

    fn saved_fill(&self, content: &Content, photo: &Photo, removal: &Removal) -> Option<Fill> {
        let packed = self.saved.load(&Self::fill_name(content, photo, removal))?;
        Fill::from_bytes(&unpack_bytes(&packed).ok()?).ok()
    }

    /// Fills the place of removed things. Whatever else was filled is dropped.
    pub fn add_fills(
        &self,
        develop: &Develop,
        content: &Content,
        photo: &mut Photo,
        removals: &[Removal],
        small: bool,
        report: Report<'_>,
    ) -> Result<()> {
        let known = photo.fills();
        // The same whatever the amount is set to.
        let mut clean = None;
        let mut fills: Vec<(Removal, Arc<Fill>)> = Vec::new();
        for (i, removal) in removals.iter().enumerate() {
            let share = |part: f32| report((i as f32 + part) / removals.len() as f32);
            share(0.0)?;
            if let Some((_, fill)) = known.iter().find(|(of, _)| of == removal) {
                fills.push((removal.clone(), fill.clone()));
                continue;
            }
            let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
            // For a thumbnail, one that was made without the noise is just as good.
            let other = removal.with_noise(false);
            let saved = self
                .saved_fill(content, photo, removal)
                .or_else(|| self.saved_fill(content, photo, &other).filter(|_| small));
            let fill = match saved {
                Some(fill) => fill,
                None => {
                    if clean.is_none()
                        && removal.clean
                        && let Some(samples) = photo.clean()
                    {
                        clean = Some(develop.denoised(photo, &samples, 1.0, true));
                    }
                    let photo = clean.as_ref().unwrap_or(photo);
                    let earlier: Vec<_> =
                        removal.earlier.iter().map(|j| (&fills[*j].0, &*fills[*j].1)).collect();
                    let fill =
                        remove::fill(&self.runtime, develop, photo, removal, &earlier, &share)
                            .context("the place of a removed thing could not be filled")?;
                    let name = Self::fill_name(content, photo, removal);
                    let _ = pack_bytes(&fill.to_bytes())
                        .and_then(|packed| self.saved.keep(&name, &packed));
                    fill
                }
            };
            fills.push((removal.clone(), Arc::new(fill)));
        }
        develop.set_fills(photo, fills)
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
            photo = develop.denoised(&photo, &clean, settings.denoise / 100.0, true);
        }
        let fills = photo.removals(settings).into_iter().filter_map(|removal| {
            let fill = self.saved_fill(content, &photo, &removal)?;
            Some((removal, Arc::new(fill)))
        });
        let fills = fills.collect();
        let _ = develop.set_fills(&mut photo, fills);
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
        if settings.denoise > 0.0 && photo.is_mosaic() {
            let samples = self.clean_to(content, raw, true, report);
            let samples = samples.context("the noise is still there")?;
            let clean = develop.upload_clean(&photo, &samples, true)?;
            photo = develop.denoised(&photo, &clean, settings.denoise / 100.0, true);
        }
        let removals = photo.removals(settings);
        self.add_fills(develop, content, &mut photo, &removals, false, report)?;
        Ok(photo)
    }
}
