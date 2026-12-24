//! Reference frames and spatial layers: the frame's reference slots and held
//! references, single-reference syntax, motion-vector stacks and neighbours, and
//! the spatial layers' grids and temporal units.

use super::loop_filters::{CdefIndexSlots, CdefMemory, cdef_slots};
use super::mode_syntax::{
    comp_mode_context, intra_inter_context, last_only_ref_context, ref_count_contexts,
    ref_frame_bits,
};
use super::residual::CoeffContexts;
use super::{Av1Backend, CurrentBlock, MAX_NEAR_INDEX, QuantizerMode, coded_picture_size};
use crate::cdef_map::CdefMap;
use crate::modeinfo::{MI_LOG2, ModeInfo, ModeInfoGrid};
use crate::mvref::{LastOnly, MvStack, SingleRef, find_mv_stack};
use crate::obu::{
    FrameId, FrameKind, FrameSizeSyntax, ObuType, RestorationTool, SequenceTools,
    spatial_sequence_header, write_obu, write_obu_layer,
};
use crate::reference_store::HeldReference;
use crate::tx_partition::TxfmContexts;
use nc_encoder::{Block, MAX_REFERENCE_SLOTS, ReferenceChoice, SpatialConfig, SpatialLayerFrame};

/// Coding state that depends on the coded frame size: its size, mode-info and
/// context grids and CDEF state. Spatial SVC keeps one per layer and swaps
/// them whole when the coded layer changes, so switching layers inside a
/// temporal unit never reallocates.
#[derive(Debug)]
pub(super) struct LayerGrids {
    /// Coded frame size (`FrameWidth`, `FrameHeight`): under superres the
    /// width is the reduced one the engine codes.
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) mode_info: ModeInfoGrid,
    /// The coded 8x8 units of the frame being coded, which CDEF filters,
    /// recorded as each block codes its `skip`.
    pub(super) cdef_map: CdefMap,
    pub(super) contexts: CoeffContexts,
    /// Transform-size contexts of the coded neighbours.
    pub(super) txfm: TxfmContexts,
    pub(super) cdef_slots: Vec<Option<CdefIndexSlots>>,
    /// CDEF choices the current frame reuses from earlier frames and updates.
    pub(super) cdef_memory: CdefMemory,
    /// `cdef_memory` as the last committed frame left it (the recode
    /// contract: each coding of a frame starts from it).
    pub(super) committed_cdef_memory: CdefMemory,
    /// The kind of the last committed frame.
    pub(super) committed_kind: FrameKind,
}

impl LayerGrids {
    pub(super) fn new(width: usize, height: usize) -> Self {
        // The mode-info grid covers whole 8x8 luma units
        // (MiCols = 2 * ((frame_width + 7) >> 3), §7.21).
        let (coded_width, coded_height) = coded_picture_size(width, height);
        let mi_cols = coded_width >> MI_LOG2;
        let mi_rows = coded_height >> MI_LOG2;
        Self {
            width,
            height,
            mode_info: ModeInfoGrid::new(mi_cols, mi_rows),
            cdef_map: CdefMap::default(),
            contexts: CoeffContexts::new(mi_cols),
            txfm: TxfmContexts::new(2 * width.div_ceil(8)),
            cdef_slots: cdef_slots(coded_width, coded_height),
            cdef_memory: CdefMemory::default(),
            committed_cdef_memory: CdefMemory::default(),
            committed_kind: FrameKind::Key,
        }
    }
}

/// `(coded_size, render_size)` stored in one DPB reference slot.
type SlotDimensions = ((usize, usize), (usize, usize));

/// Spatial SVC state on [`Av1Backend`] (`2` or `3` spatial layers).
#[derive(Debug)]
pub(super) struct BackendSpatial {
    pub(super) config: SpatialConfig,
    /// The grids of the layers not currently being coded (the active one is
    /// [`Av1Backend::grids`]).
    pub(super) parked: [Option<LayerGrids>; nc_encoder::MAX_SPATIAL_LAYERS],
    pub(super) active_spatial_id: usize,
    pub(super) current_layer: SpatialLayerFrame,
    /// Coded and render dimensions stored in each DPB slot (`(coded, render)`).
    pub(super) slot_size: [Option<SlotDimensions>; MAX_REFERENCE_SLOTS],
    /// Spatial layer id (`0..config.layers`) of the picture currently occupying
    /// each DPB slot, so a layer distinguishes its own unscaled temporal slots
    /// from lower-layer inter-layer slots held in `store`.
    pub(super) slot_layer: [Option<u8>; MAX_REFERENCE_SLOTS],
}

impl Av1Backend {
    pub(super) fn is_secondary(&self) -> bool {
        matches!(self.active_ref, ReferenceChoice::Secondary)
    }

    /// Whether this frame enables per-block compound single/dual-reference
    /// selection (`reference_select = 1` in the frame header, AV1 §5.9.23).
    pub(super) fn frame_reference_select(&self) -> bool {
        self.references.secondary.is_some()
            && self.kind == FrameKind::Inter
            && self.params.compound >= 0.5
    }

    pub(super) fn single_ref_bits(
        &self,
        above: Option<ModeInfo>,
        left: Option<ModeInfo>,
        secondary_ref: bool,
    ) -> f32 {
        let comp_flag = if self.frame_reference_select() {
            self.cdfs.comp_mode[comp_mode_context(above, left)].bits(0)
        } else {
            0.0
        };
        comp_flag
            + ref_frame_bits(
                &self.cdfs,
                self.single_ref_contexts(above, left),
                secondary_ref,
            )
    }

    /// `(near, p4)` contexts of the single-reference symbols. Without a
    /// `LAST2_FRAME` reference this frame every inter neighbour uses
    /// `LAST_FRAME`, and libaom's contexts reduce to one (the single-layer
    /// path does no counting).
    pub(super) fn single_ref_contexts(
        &self,
        above: Option<ModeInfo>,
        left: Option<ModeInfo>,
    ) -> (usize, usize) {
        if self.references.secondary.is_none() {
            let ctx = last_only_ref_context(above, left);
            return (ctx, ctx);
        }
        let (near_ctx, p4_ctx, _) = ref_count_contexts(above, left);
        (near_ctx, p4_ctx)
    }

    /// The single-reference list of `block` for `LAST2_FRAME` when
    /// `secondary_ref`, else `LAST_FRAME`. A frame without `LAST2_FRAME`
    /// scans as it did before spatial SVC ([`LastOnly`]).
    #[allow(clippy::inline_always)]
    #[inline(always)]
    pub(super) fn single_ref_stack(&self, block: &Block, secondary_ref: bool) -> MvStack {
        let (grid, x, y, log2) = (&self.grids.mode_info, block.x, block.y, block.log2_size());
        if self.references.secondary.is_none() {
            find_mv_stack(grid, x, y, log2, LastOnly, self.frame_motion())
        } else {
            find_mv_stack(
                grid,
                x,
                y,
                log2,
                SingleRef {
                    last2: secondary_ref,
                    opposed: self.references_opposed(),
                },
                self.frame_motion(),
            )
        }
    }

    fn active_slot(&self) -> usize {
        if self.is_secondary() {
            self.references
                .secondary
                .expect("secondary reference present")
                .slot
        } else {
            self.references.reference.slot
        }
    }

    pub(super) fn switch_spatial_layer(&mut self, layer: SpatialLayerFrame) {
        let Some(mut sp) = self.spatial.take() else {
            return;
        };
        let target = usize::from(layer.spatial_id);
        if sp.active_spatial_id != target {
            let next = sp.parked[target]
                .take()
                .expect("target spatial layer grids parked");
            let prev = std::mem::replace(&mut self.grids, next);
            sp.parked[sp.active_spatial_id] = Some(prev);
            sp.active_spatial_id = target;
        }
        sp.current_layer = layer;
        self.spatial = Some(sp);
    }

    /// The encoder information metadata OBU, after a sequence header and
    /// before the frame (AV1 §7.5: metadata OBUs may follow the sequence
    /// header); without an extension, it applies to every operating point.
    pub(super) fn write_encoder_info(&self, unit: &mut Vec<u8>) {
        if let Some(metadata) = self.encoder_info.as_ref() {
            write_obu(unit, ObuType::Metadata, None, metadata);
        }
    }

    pub(super) fn write_spatial_unit(&self, frame_bytes: &[u8]) -> Vec<u8> {
        let sp = self.spatial.as_ref().expect("spatial mode active");
        let layer = sp.current_layer;
        let mut unit = Vec::with_capacity(frame_bytes.len() + 64);
        // The anchor unit before it started the unit of a base picture between
        // (`nc_encoder::SpatialFraming`).
        if layer.spatial_id == 0 && !self.references.secondary_follows() {
            write_obu_layer(&mut unit, ObuType::TemporalDelimiter, None, &[]);
            if layer.key_unit {
                let fixed_q =
                    (self.quantizer_mode == QuantizerMode::Fixed).then_some(self.base_q_idx);
                let seq = spatial_sequence_header(
                    &sp.config,
                    self.signal,
                    self.frame_rate,
                    SequenceTools {
                        filter_intra: self.filter_intra_enabled(),
                        film_grain: self.grain.is_some(),
                        superres: self.superres.is_some(),
                        restoration: RestorationTool::Disabled,
                        frame_ids: None,
                        warped_motion: self.local_warp.sequence,
                        order_hint: self.order.is_some(),
                    },
                    fixed_q,
                    layer.max_bitrate_bps,
                    self.random.is_some(),
                );
                write_obu_layer(&mut unit, ObuType::SequenceHeader, None, &seq);
                self.write_encoder_info(&mut unit);
            }
        }
        write_obu_layer(
            &mut unit,
            ObuType::Frame,
            Some((layer.temporal_id, layer.spatial_id)),
            frame_bytes,
        );
        unit
    }

    /// The frame's id syntax, in a stream that numbers its frames.
    pub(super) fn frame_id(&self) -> Option<FrameId> {
        let refs = &self.references;
        self.frame_ids.as_ref().map(|ids| {
            ids.syntax(
                self.kind,
                refs.reference.slot,
                refs.secondary.map(|link| link.slot),
                self.context_slot(),
            )
        })
    }

    /// The reference list of `block`, built once per block and kept until
    /// the block is coded.
    pub(super) fn stack_for(&mut self, block: &Block) -> MvStack {
        let secondary_ref = self.is_secondary();
        let list = usize::from(secondary_ref);
        if let Some(c) = &self.lists.single[list]
            && c.block == *block
        {
            return c.stack;
        }
        let stack = self.single_ref_stack(block, secondary_ref);
        let (above, left) = self.neighbours(block);
        let inter_base_bits = self.cdfs.intra_inter[intra_inter_context(above, left)].bits(1)
            + self.single_ref_bits(above, left, secondary_ref);
        let new_mv_ctx = stack.new_mv_context();
        let zero_mv_ctx = stack.zero_mv_context();
        let ref_mv_ctx = stack.ref_mv_context();
        let new_mv_0 = self.cdfs.new_mv[new_mv_ctx].bits(0);
        let new_mv_1 = self.cdfs.new_mv[new_mv_ctx].bits(1);
        let zero_mv_0 = self.cdfs.zero_mv[zero_mv_ctx].bits(0);
        let zero_mv_1 = self.cdfs.zero_mv[zero_mv_ctx].bits(1);
        let ref_mv_0 = self.cdfs.ref_mv[ref_mv_ctx].bits(0);
        let ref_mv_1 = self.cdfs.ref_mv[ref_mv_ctx].bits(1);
        let non_global = new_mv_1 + zero_mv_1;
        let nearest_total = inter_base_bits + (non_global + ref_mv_0);
        let global_total = inter_base_bits + (new_mv_1 + zero_mv_0);
        let new0_mode_bits = if stack.count > 1 {
            new_mv_0 + self.cdfs.drl[stack.drl_context(0)].bits(0)
        } else {
            new_mv_0
        };
        let near_base = non_global + ref_mv_1;
        let near_total = if stack.count > 2 {
            let drl1_ctx = stack.drl_context(1);
            let near1 = near_base + self.cdfs.drl[drl1_ctx].bits(0);
            let near2_base = near_base + self.cdfs.drl[drl1_ctx].bits(1);
            let (near2, near3) = if stack.count > 3 {
                let drl2_ctx = stack.drl_context(2);
                (
                    near2_base + self.cdfs.drl[drl2_ctx].bits(0),
                    near2_base + self.cdfs.drl[drl2_ctx].bits(1),
                )
            } else {
                (near2_base, near2_base)
            };
            [
                inter_base_bits + near1,
                inter_base_bits + near2,
                inter_base_bits + near3,
            ]
        } else {
            let t = inter_base_bits + near_base;
            [t; MAX_NEAR_INDEX]
        };
        self.lists.single[list] = Some(CurrentBlock {
            block: *block,
            stack,
            inter_base_bits,
            nearest_total,
            global_total,
            near_total,
            new0_mode_bits,
        });
        stack
    }

    /// The mode info above and to the left of `block`, where they exist in
    /// the tile (AV1 `AvailU` / `AvailL`).
    pub(super) fn neighbours(&self, block: &Block) -> (Option<ModeInfo>, Option<ModeInfo>) {
        let (mi_row, mi_col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        (
            (mi_row > 0).then(|| *self.grids.mode_info.at(mi_row - 1, mi_col)),
            (mi_col > 0).then(|| *self.grids.mode_info.at(mi_row, mi_col - 1)),
        )
    }

    /// How the frame header signals this frame's size (§5.9.5 – §5.9.7):
    /// the stream size, or under a coded-size switch its own size, copied
    /// from the reference when that has it (`found_ref`). Superres frames
    /// keep the stream's upscaled size; spatial SVC layers signal their own
    /// display size as `RenderWidth` × `RenderHeight`.
    pub(super) fn frame_size_syntax(&self) -> FrameSizeSyntax {
        let size = (self.grids.width, self.grids.height);
        if let Some(sp) = &self.spatial {
            let stream = sp.config.full_size;
            let override_size = size != stream;
            let found_ref = override_size
                && self.kind == FrameKind::Inter
                && sp.slot_size[self.references.reference.slot] == Some((size, size));
            return FrameSizeSyntax {
                stream,
                render: size,
                override_size,
                found_ref,
            };
        }
        let override_size = self.superres.is_none() && size != self.stream_size;
        let found_ref = override_size
            && self.kind == FrameKind::Inter
            && self.held_reference().is_none_or(|held| held.size() == size);
        FrameSizeSyntax {
            stream: self.stream_size,
            render: self.stream_size,
            override_size,
            found_ref,
        }
    }

    /// The normative picture of this inter frame's active reference when the
    /// backend holds it (`reference_store.rs`): blocks then predict from it
    /// scaled instead of from the engine's reconstruction.
    #[inline]
    pub(super) fn held_reference(&self) -> Option<&HeldReference> {
        if self.spatial.is_none() && !self.reference_held {
            return None;
        }
        self.held_reference_for_slot_slow(self.active_slot())
    }

    #[inline]
    pub(super) fn held_reference_for_slot(&self, slot: usize) -> Option<&HeldReference> {
        if self.spatial.is_none() && !self.reference_held {
            return None;
        }
        self.held_reference_for_slot_slow(slot)
    }

    #[inline(never)]
    fn held_reference_for_slot_slow(&self, slot: usize) -> Option<&HeldReference> {
        if let Some(sp) = &self.spatial {
            if sp.current_layer.spatial_id == 0
                || self.kind != FrameKind::Inter
                || sp.slot_layer[slot] == Some(sp.current_layer.spatial_id)
            {
                return None;
            }
            return self.store.held(slot);
        }
        self.store.held(slot)
    }
}
