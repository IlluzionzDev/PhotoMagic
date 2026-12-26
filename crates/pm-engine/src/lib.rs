//! The GPU image engine. It knows nothing about the interface.

mod blur;
mod brush;
pub mod color;
mod curve;
mod develop;
mod fill;
mod found;
mod gpu;
mod grid;
mod histogram;
mod look;
mod masks;
mod measure;
mod memory;
mod output;
mod photo;
mod present;
mod profile;
mod repair;
mod rows;
mod spill;
mod still;
mod upright;
mod view;

pub use develop::{Develop, needs_detail};
pub use fill::{FILL_SIDE, Fill, Removal};
pub use found::{Map, Small};
pub use gpu::Gpu;
pub use grid::{Mark, ThumbnailGrid, Tile, mark_unit};
pub use histogram::{Histogram, HistogramReader};
pub use memory::{memory_in_use_mb, release_freed_memory};
pub use output::{Output, Proof, ProofLook};
pub use photo::{Clean, Photo, PreviewImage, lens_of};
pub use present::{
    Clipping, DisplaySpace, Presenter, ScreenRange, Strip, Warnings, choose_bright_surface,
    choose_surface,
};
pub use rows::{PhotoRows, Spacing};
pub use still::{Still, StillRenderer};
pub use view::{Overlay, Scene, Show, View};

/// Every view renders into this format before the final display pass.
pub const PHOTO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
