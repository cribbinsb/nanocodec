//! The small coded picture that leaves in place of a dropped one between two
//! anchors (`CodecBackend::drop_between`).
//!
//! The anchor coded before it is output right after the next picture output at once
//! (AV2 §7.21.3), so without one it would wait for a picture of the next pair. A header
//! alone (`show_existing_frame` with an explicit order hint) would do by the
//! specification, but dav2d (237229e) rejects it. So this is an inter frame, output at
//! once at the dropped picture's display place, every block a skipped copy of the
//! anchor: the anchor is shown in the dropped picture's turn, as VP9's and AV1's is,
//! and again in its own. The picture shown before would be the other choice, but no
//! slot need hold it (after a top-layer picture of L1T2 or L1T3 none does).
//!
//! The frame refreshes no slot, so it leaves a decoder no picture, CDFs or motion, and
//! it is coded from `&self`, so it leaves the encoder nothing either.

use super::Av2Backend;
use crate::block_coder::{BlockCoder, CdefMode, CoderOptions, FinishedTile};
use crate::ccso::CcsoParams;
use crate::cdef::CdefParams;
use crate::coeff::LevelCoding;
use crate::deblock::DeblockParams;
use crate::frame_header::InterHeader;
use crate::interp_filter::FrameFilter;
use crate::packet;
use crate::prediction::InterpFilter;
use crate::transform::{FLAT_QM_LEVEL, QuantDeltas};
use nc_common::decode::Result;
use nc_encoder::{Block, CodecBackend};

impl Av2Backend {
    /// The temporal unit that copies the anchor, the last picture coded, at its
    /// quantizer, which only the header carries.
    pub(super) fn repeat_anchor(&self) -> Result<Vec<u8>> {
        debug_assert!(self.references.shown_later());
        let size = (self.coded_width, self.coded_height);
        // Whole-sample copies: every filter gives the same samples, and a fixed one
        // costs no block a symbol.
        let filter = FrameFilter::Fixed(InterpFilter::Regular);
        let options = CoderOptions {
            levels: LevelCoding::Plain,
            quant_deltas: QuantDeltas::NONE,
            qm_levels: [FLAT_QM_LEVEL; 2],
            delta_q: false,
            filter,
            skip_mode: None,
            compound: false,
            // No filter: no strengths or flags to choose or defer.
            cdef: CdefMode::Model(1),
            ccso: false,
            ..self.coder_options()
        };
        let anchor = self.av2_slot(self.references.refresh.0.trailing_zeros() as usize);
        let context = self.slot_contexts[usize::from(anchor)]
            .as_deref()
            .filter(|_| self.cross_frame_cdf());
        let mut coder = BlockCoder::new(size, self.qindex, false, &options, context, None)?;
        let side = 1 << self.superblock_log2();
        for y in (0..size.1).step_by(side) {
            for x in (0..size.0).step_by(side) {
                coder.begin_superblock(x, y)?;
                self.copy_node(&mut coder, &Block::square(x, y, self.superblock_log2()))?;
            }
        }
        let FinishedTile { bytes: tile, .. } = coder.finish();
        let header = InterHeader {
            order_hint: self.order_hint_at(self.place_between()),
            shown_later: false,
            quantizer: self.qindex,
            quant_deltas: options.quant_deltas,
            transform_select: self.qindex != 0,
            tx_set: self.tx_set,
            levels: options.levels,
            refresh_flags: 0,
            reference: Some(anchor),
            second_reference: None,
            adaptive_cdf: options.adaptive_cdf,
            context_reference: context.map(|_| 0),
            compound: options.compound,
            derived_primary: false,
            deblock: DeblockParams::OFF,
            cdef: CdefParams::OFF,
            ccso: CcsoParams::OFF,
            filter,
            screen_content: false,
            skip_mode: false,
            delta_q: None,
        };
        let temporal_id = self.references.temporal_id();
        packet::inter_with_qm(
            &self.sequence,
            temporal_id,
            header,
            options.qm_levels,
            &tile,
        )
    }

    /// Code `node` as the largest copies the picture allows.
    fn copy_node(&self, coder: &mut BlockCoder, node: &Block) -> Result<()> {
        let (width, height) = (self.coded_width, self.coded_height);
        if node.x >= width || node.y >= height {
            return Ok(());
        }
        let split = node.log2_size() > self.max_leaf_log2()
            || (node.log2_size() > self.min_block_log2() && !node.is_inside(width, height));
        coder.write_partition(node.x, node.y, node.size(), split)?;
        if !split {
            return coder.code_copy((node.x, node.y), node.size());
        }
        node.quadrants()
            .iter()
            .try_for_each(|child| self.copy_node(coder, child))
    }
}
