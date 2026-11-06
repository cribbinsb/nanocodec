//! The interface between the shared engine and a codec.
//!
//! The engine decides *what* to code (frame type, partitioning, per-block
//! modes); a backend decides *how* it is written: syntax, entropy coding,
//! transforms, quantisation and reconstruction, all of which differ between
//! H.264, HEVC and AV1. `ENCODER_PLAN.md` §2.6 sketches where this trait is
//! heading (candidate lists, rate estimates, inter prediction); for intra
//! bring-up it carries only what DC-only intra frames need.
//!
//! Call order for one frame:
//!
//! ```text
//! begin_frame
//!   for each superblock (raster order):
//!     begin_superblock
//!     partition walk (depth first, children in raster order):
//!       write_partition for every node, then either recurse or encode_block
//! end_frame
//! ```

use nc_common::Picture;

use crate::config::{ConfigError, EncoderConfig};
use crate::partition::Block;

/// Kind of frame being coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameType {
    /// Intra-only random access point (AV1 `KEY_FRAME`, H.264/HEVC IDR).
    Key,
}

/// Engine-level decisions for one frame, handed to the backend up front.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramePlan {
    /// Index of the frame in coding (= display) order.
    pub index: u64,
    /// Frame type.
    pub frame_type: FrameType,
    /// Quantiser in the codec's native scale (see `EncoderConfig::quantizer`).
    pub quantizer: u32,
}

/// How a block is predicted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredictionMode {
    /// Intra DC prediction for luma and chroma.
    IntraDc,
}

/// Everything the engine decided about one leaf block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockDecision {
    /// Prediction mode.
    pub mode: PredictionMode,
}

/// A codec as seen by the engine.
pub trait CodecBackend {
    /// Create a backend for `config`, rejecting anything the codec (or this
    /// implementation of it) cannot code.
    ///
    /// # Errors
    ///
    /// A [`ConfigError`] naming the offending setting.
    fn new(config: &EncoderConfig) -> Result<Self, ConfigError>
    where
        Self: Sized;

    /// log2 of the top-level coding unit: AV1 superblock, HEVC CTU, H.264
    /// macroblock. The engine walks the frame in units of this size.
    fn superblock_log2(&self) -> u8;

    /// log2 of the smallest block the partition walk may produce.
    fn min_block_log2(&self) -> u8;

    /// The picture size the codec actually codes for a `width` x `height`
    /// input. Codecs whose syntax can only describe whole units larger than
    /// the minimum block (H.264 macroblocks) code a padded picture and
    /// signal a cropping window; the engine then pads the source by edge
    /// replication, walks the coded size, and crops the reconstruction back.
    /// The default is no padding.
    fn coded_size(&self, width: usize, height: usize) -> (usize, usize) {
        (width, height)
    }

    /// Start a frame. Resets frame-level state (entropy coder, contexts).
    fn begin_frame(&mut self, plan: &FramePlan);

    /// Start the superblock whose top-left luma sample is `(x, y)`.
    fn begin_superblock(&mut self, x: usize, y: usize);

    /// Record the partition decision for `node`: `split` into four square
    /// quadrants or not. Called for every node the walk visits, including
    /// leaves (`split == false`) and nodes whose split is forced by the
    /// frame edge; the backend writes whatever its syntax requires.
    fn write_partition(&mut self, node: &Block, split: bool);

    /// Code one leaf block: predict, transform, quantise, write its syntax
    /// and write the reconstruction of all three planes into `recon`.
    fn encode_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Picture,
        recon: &mut Picture,
    );

    /// Finish the frame and return its bitstream unit (one AV1 temporal
    /// unit, or the H.264/HEVC access unit's NAL units in Annex B form).
    fn end_frame(&mut self) -> Vec<u8>;
}
