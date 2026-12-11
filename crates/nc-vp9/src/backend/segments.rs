//! Segmentation: the frame's segment plan and tree probabilities, each block's
//! segment, and the block-QP segments' quantizers.

use super::{PENDING_TREE_PROBS, Vp9Backend};
use crate::segmentation;
use crate::segmentation::{SegmentFeatures, Segmentation};
use crate::types::MI_LOG2;

impl Vp9Backend {
    /// This frame's segmentation: the block quantizers' segments, the stress
    /// test's random one, else none.
    pub(super) fn plan_segmentation(&mut self, state: SegmentFeatures) -> Segmentation {
        if self.block_qp.is_some() && !self.lossless {
            return self.block_qp_segmentation(state);
        }
        match &mut self.random {
            Some(random) => random.segmentation(state, self.header.key),
            None => Segmentation::disabled(state),
        }
    }

    /// Whether this frame's segment ids are coded with its own tree
    /// probabilities, set once the tile is known (`end_frame`): always but
    /// in the syntax stress test, whose header probabilities are random.
    pub(super) fn own_segment_tree_probs(&self) -> bool {
        self.header.segmentation.enabled && self.random.is_none()
    }

    /// The segment of a block (its block-quantizer segment, `planned`) and
    /// whether it is coded as predicted from the last map.
    pub(super) fn segment_of(
        &mut self,
        row: usize,
        col: usize,
        log2: u8,
        planned: u8,
    ) -> (u8, bool) {
        let segmentation = self.header.segmentation;
        if !segmentation.enabled {
            return (0, false);
        }
        let id = match &mut self.random {
            Some(random) if self.block_qp.is_none() => random.segment_id(),
            _ => planned,
        };
        let predicted = segmentation.temporal.is_some()
            && id
                == self
                    .grids
                    .segment_map
                    .predicted(row, col, 1 << (log2 - MI_LOG2));
        (id, predicted)
    }

    /// The segmentation of a frame with block quantizers: always on, so
    /// any block can take a segment; the quantizer features are filled in
    /// once the frame's offsets are known (`finish_segment_quantizers`).
    /// In the stress test the tree and prediction probabilities and the
    /// loop-filter features stay random.
    fn block_qp_segmentation(&mut self, state: SegmentFeatures) -> Segmentation {
        let key = self.header.key;
        match self.random.as_mut().map(|r| r.segmentation(state, key)) {
            Some(random) if random.enabled => random,
            _ => Segmentation {
                enabled: true,
                tree_probs: PENDING_TREE_PROBS,
                // Ids are coded explicitly, not predicted from the last map.
                temporal: None,
                update_data: false,
                features: SegmentFeatures {
                    quantizer: [None; segmentation::MAX_SEGMENTS],
                    ..state
                },
            },
        }
    }

    /// Whether the block being coded is quantised finer than the frame (a
    /// block-QP refinement, `nc_encoder` `reuse.rs`).
    pub(super) fn refining_block(&self) -> bool {
        self.coding_q_idx < self.header.base_q_idx
    }

    /// Whether the picture is an enhancement layer coded from the same
    /// instant's upscaled base only (a key or repair unit's S1): its residual
    /// is the detail the base lacks, all high frequencies, so it keeps every
    /// frequency as a refined block does (as `nc-av1`'s). With
    /// `vp9.partial_forward` (VP9 L2 Fast) still content stayed at the
    /// blurred base: the undisturbed static half of
    /// `nc-cli/tests/static_recovery.rs` `vp9_svc_presets_recover` at 32.4 dB,
    /// 43.2 exact.
    pub(super) fn coding_from_base_only(&self) -> bool {
        self.spatial
            .as_ref()
            .is_some_and(|sp| sp.current_layer.from_base_only)
    }

    /// The segment of a block coded `offset` from the frame quantizer
    /// (the engine asked `block_qp_offset` first, so it is in use), or
    /// `None` without block quantizers; sets the block's coding qindex.
    pub(super) fn block_segment(&mut self, offset: i16) -> Option<u8> {
        let segments = self.block_qp.as_mut()?;
        if !self.header.segmentation.enabled {
            return None;
        }
        let (segment, coded) = segments.assign(offset);
        debug_assert_eq!(coded, offset, "offsets come from block_qp_offset");
        self.coding_q_idx = (i16::from(self.header.base_q_idx) + coded) as u8;
        Some(segment)
    }

    /// Write the frame's segment quantizers into its features, sending them
    /// when they changed; on a frame where no block took a non-zero offset,
    /// turn segmentation off so the header and tile omit the tree
    /// probabilities and every block's segment id (the features in force
    /// stay as they were: VP9 §7.2.10 reads none on a frame without
    /// segmentation). Ids are coded explicitly on such a frame (no temporal
    /// prediction, `block_qp_segmentation`), so no later frame reads its map.
    /// The ids cost 48 bits a 320x240 picture: they overran a strict buffer
    /// through a 1 s rate dip coded wholly at qindex 255 with in-frame
    /// steering on (`rc_stability` `videos283` VP9 medium L1T2
    /// 124k-dip15for1s).
    pub(super) fn finish_segment_quantizers(&mut self) {
        let (Some(segments), true) = (&self.block_qp, self.header.segmentation.enabled) else {
            return;
        };
        let segmentation = &mut self.header.segmentation;
        segmentation.features.quantizer = segments.feature_data(segmentation.features.absolute);
        let idle = segmentation.features.quantizer.iter().all(Option::is_none);
        if self.random.is_none() && idle {
            *segmentation = Segmentation::disabled(self.segment_state);
            return;
        }
        segmentation.update_data |= segmentation.features != self.segment_state;
    }
}
