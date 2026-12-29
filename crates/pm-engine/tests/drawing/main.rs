//! Everything that draws made-up photos and looks at what they turn into. Skipped without
//! a GPU.
//!
//! This is one program, and its tests share one [`common::studio`]: before anything can be
//! drawn, dozens of steps have to be built, which takes longer than most of the tests do.

mod changes;
mod common;
mod detail;
mod finished;
mod masks;
mod render;
mod spots;
