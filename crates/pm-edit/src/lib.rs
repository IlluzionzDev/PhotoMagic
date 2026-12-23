//! What an edit is: settings, partial edits, geometry and history. No GPU and
//! no file access.

mod curve;
mod geometry;
mod history;
mod patch;
mod settings;
mod warp;

pub use curve::{CurvePoint, STRAIGHT, curve_table, curve_tables, look_up, region_points};
pub use geometry::{Canvas, Crop, Placement};
pub use history::{History, HistoryRecord, Snapshot, Step, StepRecord};
pub use patch::{Group, Patch};
pub use settings::{
    COLOURS, MOST_POINTS, PROCESS_VERSION, PointColour, Profile, Settings, Slider, Upright,
    UprightMode, WhiteBalance,
};
pub use warp::{LENS_REACH, LENS_STEPS, LensCurve, Warp, camera_turn};
