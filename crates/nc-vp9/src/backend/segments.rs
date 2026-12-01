//! Segmentation: the frame's segment plan and tree probabilities, each block's
//! segment, and the block-QP segments' quantizers.

use super::{MAX_FILTER_DELTA, PENDING_TREE_PROBS, SKIP_SEGMENT, Vp9Backend};
use crate::segmentation;
use crate::segmentation::{SegmentFeatures, Segmentation};
use crate::types::MI_LOG2;

impl Vp9Backend {
    /// This frame's segmentation. With `vp9.skip_filter_off`, inter
    /// frames put skipped inter blocks in segment 1, whose loop-filter
    /// level is 0: the samples they copy were filtered in the frame they
    /// come from, and filtering them again every frame smooths texture into
    /// bands. Off by default: `crowd_pp22_051` q226 gains VMAF 54.3 -> 56.5
    /// (cambi 0.90 -> 0.58), but the explicit segment map (redundant with
    /// the skip flag) costs +12% bytes there and +20% on `bodycam_airport`;
    /// without the map the same filtering change costs only +2%, and
    /// temporal map prediction costs more still.
    pub(super) fn plan_segmentation(&mut self, state: SegmentFeatures) -> Segmentation {
        if self.block_qp.is_some() && !self.lossless {
            return self.block_qp_segmentation(state);
        }
        if let Some(random) = &mut self.random {
            return random.segmentation(state, self.header.key);
        }
        let header = &self.header;
        if header.key
            || header.filter_level == 0
            || self.lossless
            || self.params.skip_filter_off < 0.5
        {
            return Segmentation::disabled(state);
        }
        let mut features = SegmentFeatures::default();
        features.filter[SKIP_SEGMENT] = Some(-(MAX_FILTER_DELTA));
        Segmentation {
            enabled: true,
            tree_probs: PENDING_TREE_PROBS,
            // Skip patterns change too much between frames for predicted
            // ids to pay: crowd 107.7k -> 112.0k bytes, airport 42.2k ->
            // 45.8k with temporal_update (150 frames).
            temporal: None,
            update_data: features != state,
            features,
        }
    }

    /// Whether this frame's segment ids are coded with its own tree
    /// probabilities, set once the tile is known (`end_frame`): always but
    /// in the syntax stress test, whose header probabilities are random.
    pub(super) fn own_segment_tree_probs(&self) -> bool {
        self.header.segmentation.enabled && self.random.is_none()
    }

    /// The segment of a block (skipped inter blocks to the filter-off
    /// segment) and whether it is coded as predicted from the last map.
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
    /// It replaces `vp9.skip_filter_off`'s use of the segments. In the
    /// stress test the tree and prediction probabilities and the
    /// loop-filter features stay random.
    fn block_qp_segmentation(&mut self, state: SegmentFeatures) -> Segmentation {
        let key = self.header.key;
        match self.random.as_mut().map(|r| r.segmentation(state, key)) {
            Some(random) if random.enabled => random,
            _ => Segmentation {
                enabled: true,
                tree_probs: PENDING_TREE_PROBS,
                // As for skip segments, ids are coded explicitly.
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
    /// when they changed; on a spatial frame where no block took a non-default
    /// feature (`SegmentFeatures::default`), turn segmentation off so the
    /// header and tile omit `Segmentation::standalone`'s empty table and map.
    pub(super) fn finish_segment_quantizers(&mut self) {
        let (Some(segments), true) = (&self.block_qp, self.header.segmentation.enabled) else {
            return;
        };
        let segmentation = &mut self.header.segmentation;
        segmentation.features.quantizer = segments.feature_data(segmentation.features.absolute);
        if self.spatial.is_some()
            && self.random.is_none()
            && segmentation.features == SegmentFeatures::default()
        {
            *segmentation = Segmentation::disabled(self.segment_state);
            return;
        }
        segmentation.update_data |= segmentation.features != self.segment_state;
    }
}
