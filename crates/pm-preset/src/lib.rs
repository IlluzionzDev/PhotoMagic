//! Presets: named partial edits, kept as one readable file each, and the
//! importer for Lightroom's.

mod builtin;
mod import;
mod library;
mod lua;
mod masks;
mod preset;

pub use import::{Imported, read_file, read_template, read_xmp};
pub use library::{Entry, ImportReport, PresetLibrary, Problem};
pub use preset::{IsoStep, Preset};
