//! Reference frames: the active and held references, scaled-reference vector
//! offsets, each block's reference pair and its bits, previous-frame vectors,
//! and the spatial layers' grids and held references.

use super::inter::to_vp9_mv;
use super::{ContextUse, Vp9Backend, coded_size};
use crate::contexts::EntropyContexts;
use crate::display_order::DecoderState;
use crate::header::FrameHeader;
use crate::inter_pred::BlockPosition;
use crate::mvref::MvRefs;
use crate::segmentation::{SegmentFeatures, SegmentMap};
use crate::types::{MI_LOG2, ModeInfoGrid, Mv};
use crate::{contexts, mvref, transform, tree};
use nc_common::{Picture, PlaneIndex};
use nc_encoder::Mv as EngineMv;
use nc_encoder::{
    Block, MAX_REFERENCE_SLOTS, MAX_SPATIAL_LAYERS, ReferenceChoice, SpatialLayerFrame,
};
use std::sync::Arc;

/// Coding state that depends on the coded frame size: its size, mode-info and
/// context grids, and segmentation state. Spatial SVC keeps one per layer and
/// swaps them whole when the coded layer changes, so switching layers inside a
/// temporal unit never reallocates.
#[derive(Debug)]
pub(super) struct LayerGrids {
    pub(super) width: usize,
    pub(super) height: usize,
    /// Segment ids of the last segmented frame (`last_frame_seg_map`).
    pub(super) segment_map: SegmentMap,
    /// The segment features of the last committed frame's header, which a
    /// frame that is not past-independent continues from.
    pub(super) committed_segment_features: SegmentFeatures,
    pub(super) grid: ModeInfoGrid,
    /// The previous frame's mode info, for its co-located vectors.
    pub(super) previous: Option<ModeInfoGrid>,
    /// Whether the previous frame was a key frame.
    pub(super) last_key: bool,
    pub(super) contexts: EntropyContexts,
}

impl LayerGrids {
    pub(super) fn new(width: usize, height: usize) -> Self {
        let (coded_width, coded_height) = coded_size(width, height);
        let (mi_cols, mi_rows) = (coded_width >> MI_LOG2, coded_height >> MI_LOG2);
        Self {
            width,
            height,
            segment_map: SegmentMap::cleared(mi_cols, mi_rows),
            committed_segment_features: SegmentFeatures::default(),
            grid: ModeInfoGrid::new(mi_cols, mi_rows),
            previous: None,
            last_key: true,
            contexts: EntropyContexts::new(mi_cols),
        }
    }
}

/// Normative reference picture and size (`RefFrameWidth`, `RefFrameHeight`,
/// VP9 §8.5.2.3) held for lower-layer (`S0`, and `S1` of three) slots so an
/// upper spatial layer predicts from the exact lower-layer reconstruction via
/// scaled convolution (`vp9_convolve_scaled`) while the engine's pool holds an
/// upscaled proxy for motion estimation.
#[derive(Debug, Clone)]
pub(super) struct HeldReference {
    picture: Arc<Picture>,
    width: usize,
    height: usize,
    spatial_id: u8,
}

impl HeldReference {
    pub(super) fn new(picture: Arc<Picture>, width: usize, height: usize, spatial_id: u8) -> Self {
        Self {
            picture,
            width,
            height,
            spatial_id,
        }
    }

    fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }
}

/// The held reference pictures by slot (`None`: the engine's is exact).
pub(super) type ReferenceStore = nc_encoder::HeldSlots<HeldReference>;

/// Multi-layer (`2` or `3`) spatial SVC and K-SVC state on [`Vp9Backend`]
/// (structure after libvpx `vp9/encoder/vp9_svc_layercontext.c`,
/// `INTER_LAYER_PRED_ON` and `INTER_LAYER_PRED_OFF_NONKEY`, BSD-3-Clause,
/// `THIRD_PARTY.md`).
#[derive(Debug)]
pub(super) struct BackendSpatial {
    pub(super) num_layers: u8,
    /// The grids of the layers not currently being coded (the active layer is
    /// [`Vp9Backend::grids`]).
    pub(super) parked: [Option<LayerGrids>; MAX_SPATIAL_LAYERS],
    pub(super) active_spatial_id: u8,
    pub(super) current_layer: SpatialLayerFrame,
    /// The size of the picture in each reference slot (the decoder's
    /// `RefFrameWidth` / `RefFrameHeight`).
    pub(super) slot_sizes: [Option<(usize, usize)>; MAX_REFERENCE_SLOTS],
    /// Precomputed `EngineMv` scaled-reference phase offsets (`[primary, secondary]`)
    /// for the current frame (`VP9 §8.5.2.3`).
    pub(super) scaled_mv_offsets: [EngineMv; 2],
}

impl BackendSpatial {
    pub(super) fn scaled_mv_offset(&self, choice: ReferenceChoice) -> EngineMv {
        self.scaled_mv_offsets[usize::from(choice == ReferenceChoice::Secondary)]
    }

    pub(super) fn to_vp9_mv(&self, choice: ReferenceChoice, mv: EngineMv) -> Mv {
        let offset = self.scaled_mv_offset(choice);
        to_vp9_mv(EngineMv {
            x: mv.x.saturating_add(offset.x),
            y: mv.y.saturating_add(offset.y),
        })
    }

    /// Advance the reference-size state past a committed frame.
    pub(super) fn committed(&mut self, header: &FrameHeader) {
        for (slot, size) in self.slot_sizes.iter_mut().enumerate() {
            if header.refresh & (1 << slot) != 0 {
                *size = Some((header.width, header.height));
            }
        }
    }
}

/// One block's reference vectors and inter reference bits under each
/// reference, cached for the mode decision's candidates.
#[derive(Debug, Clone, Copy)]
pub(super) struct BlockRefs {
    /// `(row, col, size_log2)`.
    pub(super) key: (usize, usize, u8),
    pub(super) refs: MvRefs,
    /// [`Vp9Backend::reference_bits`].
    pub(super) reference_bits: f32,
}

impl Vp9Backend {
    /// Normative reference picture (when held in `self.store` for a lower
    /// spatial layer's slot referenced by an upper layer) and
    /// `(RefFrameWidth, RefFrameHeight)` for the active reference (`LAST_FRAME`
    /// or `GOLDEN_FRAME`).
    pub(super) fn active_reference(&self) -> (Option<Arc<Picture>>, (usize, usize)) {
        let own_size = (self.grids.width, self.grids.height);
        if let Some(sp) = &self.spatial
            && sp.active_spatial_id > 0
        {
            let slot = if self.active_ref == ReferenceChoice::Secondary {
                usize::from(self.header.ref_slots[1])
            } else {
                usize::from(self.header.ref_slots[0])
            };
            if let Some(held) = self.store.held(slot)
                && held.spatial_id != sp.active_spatial_id
            {
                return (Some(Arc::clone(&held.picture)), held.size());
            }
        }
        (None, own_size)
    }

    /// Quarter-sample (`EngineMv`) offset aligning the engine's centre-mapped
    /// resampling proxy (`PlaneResampler`, `in = (out + 0.5) * r - 0.5`) with
    /// VP9's top-left-mapped scaled reference (`VP9 §8.5.2.3`,
    /// `in = (out + mv / 8) * r`; `libvpx` `vp9_pickmode.c` `(-4, -4)` at
    /// `2:1`). Cached per frame in [`BackendSpatial::scaled_mv_offsets`] so
    /// single-layer `mode_bits` never runs it.
    /// Measured (11 VAL clips `[8 chart clips]`): `VP9 SVC L3T1` `720p`
    /// `+36.2% -> +34.7%` (`[+37.6% -> +35.3%]`), `360p` `+25.2% -> +24.2%`;
    /// `VP9 SVC L2T1` `720p` `+24.2% -> +23.0%` (`[+25.3% -> +23.8%]`).
    pub(super) fn slot_scaled_mv_offset(&self, slot: usize) -> EngineMv {
        let Some(sp) = &self.spatial else {
            return EngineMv { x: 0, y: 0 };
        };
        if sp.active_spatial_id == 0 {
            return EngineMv { x: 0, y: 0 };
        }
        let Some(held) = self
            .store
            .held(slot)
            .filter(|h| h.spatial_id != sp.active_spatial_id)
        else {
            return EngineMv { x: 0, y: 0 };
        };
        let (ref_w, ref_h) = held.size();
        let (own_w, own_h) = (self.grids.width, self.grids.height);
        if (ref_w, ref_h) == (own_w, own_h) {
            return EngineMv { x: 0, y: 0 };
        }
        let delta = |ref_s: usize, own_s: usize| -> i16 {
            let num = 2 * (ref_s as i64 - own_s as i64);
            let half = ref_s as i64 / 2;
            let rounded = if num >= 0 {
                (num + half) / ref_s as i64
            } else {
                (num - half) / ref_s as i64
            };
            rounded as i16
        };
        EngineMv {
            x: delta(ref_w, own_w),
            y: delta(ref_h, own_h),
        }
    }

    /// Quantizer steps of `plane` for the block being coded.
    pub(super) fn block_steps(&self, plane: PlaneIndex) -> transform::Steps {
        self.header.steps_at(self.coding_q_idx, plane)
    }

    pub(super) fn position(&self, block: &Block) -> BlockPosition {
        BlockPosition {
            row: block.y >> MI_LOG2,
            col: block.x >> MI_LOG2,
            size: block.size() >> MI_LOG2,
            rows: self.grids.grid.rows,
            cols: self.grids.grid.cols,
            width: self.grids.width,
            height: self.grids.height,
        }
    }

    /// The block's reference vectors, cached until it is coded.
    pub(super) fn refs_for(&mut self, block: &Block) -> MvRefs {
        self.refs_into(block, self.active_ref == ReferenceChoice::Secondary)
    }

    /// [`Self::refs_for`] into the `secondary` reference or the primary one.
    pub(super) fn refs_into(&mut self, block: &Block, secondary: bool) -> MvRefs {
        if let Some(cached) = self.cached_refs(block, secondary) {
            return cached.refs;
        }
        let found = self.block_refs(block, secondary);
        self.refs[usize::from(secondary)] = Some(found);
        found.refs
    }

    /// The cached [`BlockRefs`] of `block` under the `secondary` reference or
    /// the primary one.
    pub(super) fn cached_refs(&self, block: &Block, secondary: bool) -> Option<BlockRefs> {
        self.refs[usize::from(secondary)].filter(|r| r.key == refs_key(block))
    }

    /// The [`BlockRefs`] of `block`, computed.
    pub(super) fn block_refs(&self, block: &Block, secondary: bool) -> BlockRefs {
        BlockRefs {
            key: refs_key(block),
            refs: self.find_refs(block, secondary),
            reference_bits: self.reference_bits(block, secondary),
        }
    }

    /// Which contexts the frame loads and saves, and whether it resets them and
    /// reads no previous vectors.
    pub(super) fn context_use(
        &self,
        key: bool,
        references: &nc_encoder::FrameReferences,
    ) -> ContextUse {
        match (&self.spatial, &self.order) {
            // Every spatial layer frame is shown (`superframe.rs`), so the
            // frame decoded before it differs by receiver (the lower layer of
            // the same unit, or the receiver's own layer of the unit before):
            // `use_prev_frame_mvs` (VP9 §7.2) and the adapted contexts would
            // too. Error resilience makes every frame decode the same on any
            // receiver, as libvpx's SVC (`g_error_resilient`, which WebRTC
            // sets for VP9 SVC) does.
            //
            // Not the picture between two anchors, which could not average them
            // (`DecoderState::needs_reset`): it starts from context 0, the default
            // since the frame before it reset them all, saves none, and no
            // decoder reads previous vectors for it. The frame before is a
            // hidden anchor of its own layer, or a lower layer's, of another size.
            (Some(_), _) => ContextUse {
                error_resilient: !references.secondary_follows(),
                index: 0,
                refresh: false,
            },
            // A frame that does not predict from the frame coded before it
            // is error resilient: that frame may be one a receiver dropped
            // (a higher temporal layer's, or a lost one), and without the
            // flag this frame would read its vectors (`use_prev_frame_mvs`
            // is derived, not signalled, VP9 §7.2) and the contexts it
            // adapted. A frame at distance 1 needs no flag, layered or not:
            // whoever decodes it decoded its reference, the frame before
            // it, and the contexts it loads were last reset by an error
            // resilient frame or written by frames between that one and
            // this, each the reference of the next. A frame nothing
            // references is always followed by an error resilient frame
            // (the next one predicts from an older frame), which resets
            // whatever it adapted. So a layered stream pays the reset on
            // its base frames only, and the layers above stay droppable
            // (landing conformance decodes every operating point).
            //
            // With a frame of delay pictures are not coded in the order they
            // are shown, so the distance does not tell: `DecoderState` does.
            (None, Some(order)) => ContextUse {
                error_resilient: !key && order.needs_reset(references),
                index: 0,
                refresh: key || !DecoderState::is_apart(references),
            },
            (None, None) => ContextUse {
                error_resilient: !key && references.reference.distance != 1,
                index: 0,
                refresh: true,
            },
        }
    }

    /// The reference vectors of `block` under one reference (`mvref::find`).
    fn find_refs(&self, block: &Block, secondary: bool) -> MvRefs {
        mvref::find(
            &self.grids.grid,
            self.previous_vectors(),
            &self.position(block),
            block.log2_size(),
            self.header.allow_hp,
            (secondary, self.header.between),
        )
    }

    /// Bits of coding `block` as inter with one reference: the
    /// intra/inter flag, where blocks may average two the choice not to, and the
    /// single-reference bits (VP9 §6.4.17-18).
    fn reference_bits(&self, block: &Block, secondary: bool) -> f32 {
        let (row, col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        let (fc, grid) = (&self.context, &self.grids.grid);
        let intra_inter = fc.intra_inter[contexts::intra_inter(grid, row, col)];
        let p1 = fc.single_ref[contexts::single_ref_p1(grid, row, col)][0];
        let reference = if secondary {
            let p2 = fc.single_ref[contexts::single_ref_p2(grid, row, col)][1];
            tree::bit_cost(true, p1) + tree::bit_cost(false, p2)
        } else {
            tree::bit_cost(false, p1)
        };
        let single = tree::bit_cost(true, intra_inter) + reference;
        if self.header.between {
            let one = fc.comp_inter[contexts::comp_inter(grid, row, col)];
            single + tree::bit_cost(false, one)
        } else {
            single
        }
    }

    /// The previous frame's mode info when this frame may read its
    /// vectors (`use_prev_frame_mvs`: an inter frame after a shown inter frame).
    fn previous_vectors(&self) -> Option<&ModeInfoGrid> {
        self.grids
            .previous
            .as_ref()
            // Spatial layer frames are error resilient (`begin_frame`).
            .filter(|_| {
                self.spatial.is_none()
                    && !self.header.key
                    && !self.header.error_resilient
                    && !self.grids.last_key
                    && !self.order.as_ref().is_some_and(|order| order.last_hidden)
            })
    }
}

/// The [`BlockRefs`] key of `block`.
fn refs_key(block: &Block) -> (usize, usize, u8) {
    (block.y >> MI_LOG2, block.x >> MI_LOG2, block.log2_size())
}
