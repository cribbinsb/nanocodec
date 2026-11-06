//! Source-frame analysis for the shared encoder engine (`ENCODER_PLAN.md` §2.1,
//! §2.4): everything computed from the input pictures alone, before any
//! codec-specific decision.
//!
//! - [`pyramid`]: half/quarter-resolution luma for coarse search.
//! - [`preanalysis`]: per-8x8 statistics, static detection, noise level.
//! - [`motion`]: coarse (quarter-res) and fine (8x8, full-res) motion search.
//! - [`global`]: camera motion (translation + zoom) fitted to the coarse field.
//! - [`aggregate`]: 16/32/64 motion costs built from the 8x8 field.
//! - [`Analyzer`]: runs all of the above frame by frame.
//!
//! All vectors here are whole-sample and measured against the previous
//! *source* frame. Codecs refine against their own reconstructions.

#![forbid(unsafe_code)]

pub mod aggregate;
mod analyzer;
pub mod global;
pub mod grid;
pub mod motion;
pub mod mv;
pub mod preanalysis;
pub mod pyramid;
mod search;

pub use analyzer::{Analyzer, FrameAnalysis, MotionAnalysis, NoTimer, Stage, StageTimer};
pub use grid::Grid;
pub use mv::Mv;
