//! Frame analysis for the shared encoder engine (`docs/ARCHITECTURE.md`
//! §5 "Source analysis"): everything measured on an input picture before
//! any codec-specific decision, against the encoder's reconstruction of its
//! reference and the 2x2-mean half level of that reference's source.
//!
//! - [`pyramid`]: half/quarter-resolution luma for hierarchical search.
//! - [`preanalysis`]: per-8x8 statistics, static detection.
//! - [`motion`]: SVT-AV1-style motion search per 64x64 superblock
//!   (zero-vector gates, quarter-resolution HME, full-pel window), giving
//!   the best vector of every square block from 8x8 to 64x64.
//! - [`global`]: camera motion (translation + zoom) fitted to the 64x64 field.
//! - [`noise`]: sensor-noise level from flat blocks' best matches.
//! - [`grain`]: film grain noise model (AR filter, strength per intensity)
//!   of the texture coding removed.
//! - [`still`]: persistent stillness (static runs plus a calm
//!   neighbourhood) for the static-content levers.
//! - [`scene_change`]: the scene's own change, source against source at
//!   the half level (static flags, static share, the temporal hint).
//! - [`link`]: which reference slot a frame is searched against.
//! - [`Analyzer`]: runs all of the above frame by frame.
//! - `source_chain` (feature `source-chain`, off in every encoder build):
//!   drives an analyzer where no encoder does (tools, tests).
//!
//! All vectors here are whole-sample and measured against the encoder's
//! reconstruction in the frame's reference slot (one path, every codec and
//! preset). Codecs refine them.

#![forbid(unsafe_code)]

mod analyzer;
pub mod cell_stats;
pub mod chroma_cells;
pub mod gate_net;
mod gate_net_weights;
pub mod global;
pub mod grain;
pub mod grid;
pub mod linear_threshold;
pub mod link;
pub mod motion;
mod motion_analysis;
pub mod mv;
pub mod net_inputs;
pub mod noise;
pub mod picture_input;
pub mod preanalysis;
pub mod pyramid;
pub mod refined;
pub mod row_marks;
pub mod scene_change;
#[cfg(feature = "source-chain")]
pub mod source_chain;
pub mod still;
pub mod still_change;
mod views;

pub use analyzer::{
    Analyzer, FrameAnalysis, MotionAnalysis, NO_REFERENCE_PICTURES, NoTimer, ReferencePictures,
    SceneBlocks, Stage, StageTimer, StartupProfile,
};
pub use grid::Grid;
pub use link::{FrameLink, ReferenceLink, SlotMask};
pub use motion_analysis::SceneBlock;
pub use mv::Mv;
pub use picture_input::{analyze_picture, pre_analyze_picture, with_picture_input};
#[cfg(feature = "source-chain")]
pub use source_chain::SourceChain;
pub use views::{RefinedCells, RefinedRow, Residual, ResidualSad, Scene, SceneSad};
