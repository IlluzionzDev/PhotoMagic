//! The GPU image engine. It knows nothing about the interface.

pub mod color;
mod curve;
mod develop;
mod gpu;
mod grid;
mod histogram;
mod memory;
mod present;

pub use curve::{CurvePoint, STRAIGHT, curve_table};
pub use develop::{Develop, Photo, PreviewImage, Settings, View};
pub use gpu::Gpu;
pub use grid::{GridLayout, THUMB, ThumbnailGrid};
pub use histogram::{Histogram, HistogramReader};
pub use memory::memory_in_use_mb;
pub use present::{DisplaySpace, Presenter, choose_surface};

/// Every view renders into this format before the final display pass.
pub const PHOTO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
