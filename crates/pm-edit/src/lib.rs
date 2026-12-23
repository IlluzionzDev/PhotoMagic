//! What an edit is: settings, crop geometry and undo. No GPU and no file access.

mod curve;
mod geometry;
mod history;
mod settings;

pub use curve::{CurvePoint, STRAIGHT, curve_table};
pub use geometry::{Canvas, Crop, Placement};
pub use history::History;
pub use settings::{PROCESS_VERSION, Settings, Slider, WhiteBalance};
