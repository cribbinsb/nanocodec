//! References and stream syntax: the active reference, motion-vector
//! predictors and the temporal MVP, the inter fallback, parameter sets and
//! the picture and slice headers.

use super::{ALF_APS_ID, VvcBackend};
use crate::motion::{Motion, Mv16};
use crate::{VvcParams, headers, inter, transform_tree};
use nc_common::{Picture, PlaneIndex, Source};
use nc_encoder::{Block, CodecBackend, EncoderConfig, Mv, holds_second_reference};

/// The SPS tools `params` configure, and whether the reference picture
/// lists hold the engine's long-term slot (`references.rs`): with a
/// long-term reference (`ltr.interval`), and with the second reference in
/// flat streams only: beside temporal layers the engine refuses
/// `refs.second` and its plan steps aside, so nothing is listed for it.
/// The long-term reference is a long-term entry
/// (`sps_long_term_ref_pics_flag`); a second reference held up to
/// `nc_encoder::MAX_REFERENCE_AGE` pictures, a short-term one, widens the
/// POC LSBs (`headers::LONG_POC_BITS`).
pub(super) fn sequence_tools(params: &VvcParams, config: &EncoderConfig) -> (bool, headers::Tools) {
    let long_term = nc_encoder::long_term_requested(config);
    let long_term_slot = long_term
        || (nc_encoder::uses_long_term_slot(&config.params) && config.temporal_layers == 1);
    let tools = headers::Tools {
        long_term_refs: long_term,
        // GDR pictures start the sweeps of an encoder created with intra
        // refresh; the engine refuses a sweep switched on later
        // (`intra_refresh_can_start`), which would code trailing pictures
        // without a recovery point (the SPS is built once).
        gdr: nc_encoder::RefreshParams::from_overrides(&config.params).period > 0.0,
        ..params
            .tools()
            .with_long_term_slot(long_term_slot, holds_second_reference(&config.params))
    };
    (long_term_slot, tools)
}

/// Reference index of the previous picture
/// (`ReferenceChoice::Primary.single_index()`).
pub(super) const PRIMARY_REF_IDX: u8 = 0;

/// The `merge_idx` of the first merge candidate equal to `mv` into the
/// reference of the predictors `p`.
#[inline]
pub(super) fn merge_position(p: &crate::motion::Predictors, mv: Mv16) -> Option<usize> {
    p.merge.position(mv, p.amvp_ref)
}

impl VvcBackend {
    /// The inter prediction of `plane` of CU `block` at `motion`: the
    /// engine's cached luma when it matches.
    pub(super) fn inter_prediction(
        &mut self,
        block: &Block,
        motion: &Motion,
        plane: PlaneIndex,
        reference: &Picture,
        prediction: &mut Vec<u8>,
    ) {
        if plane == PlaneIndex::Y
            && let Motion::Vector(mv) = motion
            && let Some(mv) = mv.quarter()
        {
            prediction.resize(block.area(), 0);
            if self.take_cached_luma(block, mv, prediction) {
                // The engine's exact ranking already interpolated it.
                return;
            }
        }
        inter::predict_cu_into(&self.dsp, reference, plane, block, motion, prediction);
    }

    /// The translational prediction of `planes` of CU `block` at `mv`
    /// (H.266 §8.5.6.3), written into `recon`: what a CU coded at `mv`
    /// with no residual reconstructs (`CodecBackend::predict_at`).
    pub(super) fn predict_skip_planes(
        &self,
        block: &Block,
        mv: nc_encoder::Mv,
        reference: &Picture,
        planes: nc_encoder::SkipPlanes,
        recon: &mut Picture,
    ) {
        let motion = Motion::Vector(Mv16::from_quarter(mv));
        for &plane in planes.planes() {
            let shift = usize::from(plane != PlaneIndex::Y);
            let mut out = recon
                .plane_mut(plane)
                .region_mut(
                    (block.x >> shift) as isize,
                    (block.y >> shift) as isize,
                    block.width() >> shift,
                    block.height() >> shift,
                )
                .expect("the CU is inside the reconstruction");
            inter::predict_cu_view(&self.dsp, reference, plane, block, &motion, &mut out);
        }
    }

    /// `block`'s predictors into the active reference: the cached ones when
    /// the engine is deciding it (the grid changes only when a CU is
    /// coded, which clears them).
    pub(super) fn predictors(&self, block: &Block) -> crate::motion::Predictors {
        self.current
            .filter(|(cached, _)| cached == block)
            .map_or_else(
                || self.motion.predictors(block, self.active_ref),
                |(_, p)| p,
            )
    }

    /// Make `ref_idx` the active reference. Cached predictors are into the
    /// active reference (`Predictors::amvp_ref`), so a change drops them:
    /// the cache stays keyed by the block alone, and a single-reference
    /// picture, whose reference never changes, compares no indices.
    pub(super) fn set_active_ref(&mut self, ref_idx: u8) {
        if ref_idx != self.active_ref {
            self.active_ref = ref_idx;
            self.current = None;
        }
    }

    /// Parameter sets repeated at every key for independent extraction and recovery.
    pub(super) fn write_parameter_sets(&self, out: &mut Vec<u8>) {
        headers::nal(
            headers::SPS_NUT,
            &headers::sps_layered(
                &self.geometry,
                self.colour,
                &self.chroma_qp,
                self.tools,
                Some(self.timing),
                self.level_idc,
                self.temporal_layers,
            ),
            out,
        );
        headers::nal(
            headers::PPS_NUT,
            &headers::pps(
                &self.geometry,
                headers::PpsTools {
                    block_qp: self.block_qp.is_some(),
                    deblock: self.deblock_offsets,
                    slice_chroma_offsets: self.moves_chroma_offset(),
                },
            ),
            out,
        );
    }

    /// How the current picture is coded: an inter picture starting an
    /// intra-refresh sweep is a GDR picture when the SPS enables them and
    /// the POC distance to its recovery fits the POC LSBs (§7.4.3.8).
    pub(super) fn picture_kind(&self) -> headers::PictureKind {
        if !self.inter {
            return headers::PictureKind::Idr;
        }
        self.refresh
            .as_ref()
            .filter(|w| w.sweep_start && self.tools.gdr)
            .map(|w| w.recovery_frames)
            .filter(|&frames| frames < 1 << self.tools.poc_bits)
            .map_or(headers::PictureKind::Trailing, |recovery_poc_cnt| {
                headers::PictureKind::Gdr { recovery_poc_cnt }
            })
    }

    /// The current picture's slice header (with its picture header).
    pub(super) fn slice_header(&self) -> Vec<u8> {
        headers::slice_layered(
            self.qp,
            self.picture_kind(),
            self.poc,
            self.tools.alf.then(|| self.alf.slice_syntax(ALF_APS_ID)),
            headers::SliceQp {
                block_qp: self.block_qp.is_some(),
                chroma_offset: self.moves_chroma_offset().then_some(self.chroma_qp_offset),
            },
            self.tools.temporal_mvp.then(|| self.temporal_mvp()),
            &self.references.syntax,
        )
    }

    /// Whether the current picture uses temporal candidates
    /// (`ph_temporal_mvp_enabled_flag`). Not under intra refresh: after a
    /// loss the decoder's collocated motion differs from the encoder's, so
    /// a merge index would select a different vector and the clean region
    /// would not recover (as HEVC's backend). Nor on a loss-recovery
    /// picture, whose collocated picture, the long-term slot's, keeps no
    /// motion field (`commit_frame` stores the structure's slots' only).
    pub(super) fn temporal_mvp(&self) -> bool {
        self.tools.temporal_mvp
            && self.inter
            && self.refresh.is_none()
            && self.references.plan.reference.slot
                < nc_encoder::reference_slots(self.temporal_layers)
    }

    /// `block`'s predictors into the active reference, kept for the
    /// engine's following calls about it (`current` is cleared whenever a
    /// CU is coded).
    pub(super) fn cache_predictors(&mut self, block: &Block) -> &crate::motion::Predictors {
        if self
            .current
            .as_ref()
            .is_none_or(|(cached, _)| cached != block)
        {
            self.current = Some((*block, self.motion.predictors(block, self.active_ref)));
        }
        debug_assert_eq!(
            self.current.as_ref().map(|(_, p)| p.amvp_ref),
            Some(self.active_ref)
        );
        &self.current.as_ref().expect("cached above").1
    }

    /// The inter vector to code intra leaf `block` with after all: the one
    /// the engine's directional estimate beat (`BlockDecision::intra_fallback`)
    /// where its luma rate-distortion cost (`inter_leaf_cost`) is below the
    /// intra direction's (`luma`, priced on the first transform unit and
    /// scaled to the CU's area). A CU whose search is DC only falls back
    /// unconditionally: the estimate promised a direction it cannot use.
    pub(super) fn inter_fallback(
        &self,
        block: &Block,
        fallback: Option<Mv>,
        luma: Option<crate::intra::LumaChoice>,
        source: &Source<'_>,
        reference: Option<&Picture>,
    ) -> Option<Mv> {
        let mv = fallback?;
        let reference = reference?;
        let Some(crate::intra::LumaChoice {
            cost: intra_cost, ..
        }) = luma
        else {
            return Some(mv);
        };
        // `intra::choose` prices a 64x64 CU on its 32x32 quadrant, with
        // or without 64-point transforms.
        let unit = transform_tree::units(block, transform_tree::MAX_TB_LOG2)
            .next()
            .expect("a CU has a transform unit");
        let intra_cost = intra_cost * (block.area() / unit.area()) as f32;
        let inter_cost = self.inter_leaf_cost(source, reference, block, mv)?;
        (inter_cost < intra_cost).then_some(mv)
    }
}
