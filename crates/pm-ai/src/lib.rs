//! Tools that rely on trained models.
//!
//! Everything runs on this computer, and no photo ever leaves it. The models are
//! not part of the app: each is downloaded when its tool is first used, and only
//! if the user agrees.

mod assess;
mod assistant;
mod denoise;
mod disk;
mod download;
mod find;
mod models;
mod net;
mod picture;
mod refine;
mod remove;
mod saved;
#[cfg(test)]
mod scratch;

pub use assess::{ASSESSMENT, Assessment, Face, assess, likeness};
pub use assistant::{Assistant, CLEAN_BYTES, Content, needed};
pub use denoise::denoise;
pub use find::skills;
pub use models::{Model, Models, Skill};
pub use net::Runtime;
pub use saved::{Room, Saved};

/// Hears how much is done, from 0 to 1. An error from it stops the work.
pub type Report<'a> = &'a (dyn Fn(f32) -> anyhow::Result<()> + Sync);
