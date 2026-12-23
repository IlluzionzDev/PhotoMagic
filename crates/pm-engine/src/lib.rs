//! The GPU image engine. It knows nothing about the interface.

pub mod color;
mod develop;
mod gpu;
mod grid;
mod histogram;
mod memory;
mod present;
mod still;

pub use develop::{Develop, Photo, PreviewImage, needs_detail};
pub use gpu::Gpu;
pub use grid::{GridLayout, THUMB, ThumbnailGrid};
pub use histogram::{Histogram, HistogramReader};
pub use memory::{memory_in_use_mb, release_freed_memory};
pub use present::{DisplaySpace, Presenter, Warnings, choose_surface};
pub use still::{Still, StillRenderer};

/// Every view renders into this format before the final display pass.
pub const PHOTO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
