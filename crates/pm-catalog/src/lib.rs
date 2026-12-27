//! The library: which photos there are, what is known about them, and their
//! edits. Nothing here draws anything.

mod catalog;
mod db;
mod edit;
mod ids;
mod import;
mod legacy;
mod library;
pub mod lightroom;
mod previews;
mod query;
mod rules;
mod scan;
#[cfg(test)]
mod scratch;
mod smart;
#[cfg(test)]
mod tests;
pub mod time;
pub mod xmp;

pub use catalog::{
    CATALOG, Catalog, Opened, back_up, cache_folder, data_folder, within_days, write_whole,
};
pub use db::EditReader;
pub use edit::{Edit, look_of, start_of};
pub use ids::{CollectionId, ContentId, FileId, FolderId, KeywordId, PhotoId, StackId};
pub use import::{
    FromLightroom, Handling, ImportEvent, ImportJob, ImportPlan, Known, Layout, NAMES, Naming,
    Reader, forget_unfinished, unfinished,
};
pub use legacy::OldEdits;
pub use library::{
    Added, Arrival, Collection, ExportState, Exported, Facts, File, Flag, Keyword, Kind, Label,
    Library, Looked, Photo, QUICK, Stamp, Step, Upkeep, Words, Write, drive_is_there,
};
pub use lightroom::{Arrangement, Lightroom, Overview, Root};
pub use previews::{PreviewCache, Small};
pub use query::{
    Column, Compare, Filter, FolderRow, InStack, Listing, Query, Sort, SortBy, Source, Value,
};
pub use rules::{Field, Rule, Rules, Test};
pub use scan::{
    FolderCheck, Found, beside_raw, check_folder, facts_of, find_photos, is_finished, is_same_file,
    list_folders, size_and_time,
};
pub use smart::{SmartPreviews, open_either, smart_copy};
pub use xmp::{Notes, sidecar_of};
