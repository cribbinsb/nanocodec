//! Source-frame analysis for the shared encoder engine (`ENCODER_PLAN.md` §2.1,
//! §2.4): everything computed from the input pictures alone, before any
//! codec-specific decision.
//!
//! - [`pyramid`]: half/quarter-resolution luma for hierarchical search.
//! - [`preanalysis`]: per-8x8 statistics, static detection.
//! - [`motion`]: SVT-AV1-style motion search per 64x64 superblock
//!   (zero-vector gates, quarter-resolution HME, full-pel window), giving
//!   the best vector of every square block from 8x8 to 64x64.
//! - [`global`]: camera motion (translation + zoom) fitted to the 16x16 field.
//! - [`noise`]: sensor-noise level from flat blocks' best matches.
//! - [`Analyzer`]: runs all of the above frame by frame.
//!
//! All vectors here are whole-sample and measured against the previous
//! *source* frame. Codecs refine against their own reconstructions.

#![forbid(unsafe_code)]

mod analyzer;
pub mod effort;
pub mod global;
pub mod grid;
pub mod motion;
pub mod mv;
pub mod noise;
pub mod preanalysis;
pub mod pyramid;

pub use analyzer::{Analyzer, FrameAnalysis, MotionAnalysis, NoTimer, Stage, StageTimer};
pub use grid::Grid;
pub use mv::Mv;
