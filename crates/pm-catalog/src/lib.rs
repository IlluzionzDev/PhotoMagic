//! Where edits are kept. Until the catalog arrives in Phase 3, each edited
//! photo has one small JSON file in the app's own data folder. Nothing is ever
//! written next to the photos.

mod saver;
mod store;

pub use saver::{SaveRequest, Saver};
pub use store::{Edit, EditStore, PhotoId, data_folder, write_whole};
