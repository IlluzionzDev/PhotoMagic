//! The GPU image engine. It knows nothing about the interface.

pub mod color;
mod curve;
mod develop;
mod gpu;
mod grid;
mod histogram;
mod present;

pub use curve::{CurvePoint, curve_table};
pub use develop::{Develop, Photo, Settings, View};
pub use gpu::Gpu;
pub use grid::{GridLayout, ThumbnailGrid};
pub use histogram::{Histogram, HistogramReader};
pub use present::{DisplaySpace, Presenter, choose_surface};

/// Every view renders into this format before the final display pass.
pub const PHOTO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
