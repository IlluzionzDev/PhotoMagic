//! What an edit is: settings, partial edits, geometry and history. No GPU and
//! no file access.

mod curve;
mod geometry;
mod history;
mod identity;
mod mask;
mod patch;
mod path;
mod settings;
mod spot;
mod warp;

pub use curve::{CurvePoint, STRAIGHT, curve_table, curve_tables, look_up, region_points};
pub use geometry::{Canvas, Crop, Placement};
pub use history::{History, HistoryRecord, Snapshot, Step, StepRecord};
pub use identity::new_id;
pub use mask::{
    Body, Combine, Find, Local, LocalSlider, MOST_MASKS, MOST_PARTS, MOST_PICKS, MOST_SAMPLES,
    MOST_STROKE, Mask, Part, Pick, Shape, Stroke,
};
pub use patch::{Group, Patch};
pub use path::{Dab, Path};
pub use settings::{
    COLOURS, MOST_POINTS, PROCESS_VERSION, PointColour, Profile, Settings, Slider, Upright,
    UprightMode, WhiteBalance,
};
pub use spot::{MOST_SPOTS, SPOT_SIZES, Spot, SpotKind};
pub use warp::{LENS_REACH, LENS_STEPS, LensCurve, Warp, camera_turn};
