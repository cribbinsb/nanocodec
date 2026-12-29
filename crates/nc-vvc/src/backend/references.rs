//! References and stream syntax: the active reference, motion-vector
//! predictors and the temporal MVP, the inter fallback, parameter sets and
//! the picture and slice headers.

use super::{ALF_APS_ID, VvcBackend};
use crate::contexts::{Contexts, SliceKind};
use crate::motion::bi::BiPredictors;
use crate::motion::{Motion, Mv16};
use crate::syntax::{self, Direction, InterSyntax};
use crate::{VvcParams, headers, inter, transform_tree};
use nc_common::{Picture, PlaneIndex, Source};
use nc_encoder::{Block, CodecBackend, EncoderConfig, Mv, holds_second_reference};

/// The motion a cached luma prediction was made at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum CachedMotion {
    /// One vector into the reference of this index.
    Single(Mv, u8),
    /// A B picture's vectors into the preceding and the following picture.
    Pair([Mv; 2]),
}

/// The SPS tools `params` configure, and whether the reference picture
/// lists hold the engine's long-term slot (`references.rs`): with a
/// long-term reference (`ltr.interval`), and with the second reference in
/// flat streams only: beside temporal layers the engine refuses
/// `refs.second` and its plan steps aside, so nothing is listed for it.
/// With anchors (`ltr.anchor_interval`) the key is listed in any stream, as an
/// ordinary, short-term entry: a block may read it as either reference.
/// The long-term reference is a long-term entry
/// (`sps_long_term_ref_pics_flag`); a second reference held up to
/// `nc_encoder::MAX_REFERENCE_AGE` pictures, a short-term one, widens the
/// POC LSBs (`headers::LONG_POC_BITS`).
pub(super) fn sequence_tools(params: &VvcParams, config: &EncoderConfig) -> (bool, headers::Tools) {
    let long_term = nc_encoder::long_term_feedback_requested(config);
    let long_term_slot = long_term
        || nc_encoder::anchors_requested(&config.params)
        || (nc_encoder::uses_long_term_slot(&config.params) && config.temporal_layers == 1);
    let tools = headers::Tools {
        long_term_refs: long_term,
        output_delay: nc_encoder::delays_output(&config.params),
        keeps_anchor: nc_encoder::small_anchors_requested(&config.params),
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

/// The merge or AMVP motion of a coded pair, and its estimated bits.
pub(super) type PairSyntax = (InterSyntax, f32);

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
    /// The current slice's type: a picture between two others is a B slice.
    pub(super) fn slice_kind(&self) -> SliceKind {
        if !self.inter {
            SliceKind::Intra
        } else if self.references.syntax.following.is_some() {
            SliceKind::Bi
        } else {
            SliceKind::Predicted
        }
    }

    /// What the slice writer and the item pricing need of the slice.
    pub(super) fn slice_syntax(&self) -> crate::syntax::Slice {
        crate::syntax::Slice {
            kind: self.slice_kind(),
            references: self.references.syntax.active,
            tools: self.tools,
        }
    }

    /// The last picture's kind and, in coding order, its coding units with their
    /// transform units.
    #[cfg(all(test, feature = "analysis"))]
    pub(crate) fn coded_units(
        &self,
    ) -> (
        SliceKind,
        impl Iterator<Item = (&crate::syntax::Coding, crate::transform_tree::CodedUnits)>,
    ) {
        let max_tb = self.tools.max_tb_log2();
        let codings = self.items.iter().filter_map(move |item| {
            let crate::syntax::Item::Leaf { coding, .. } = item else {
                return None;
            };
            let units =
                crate::transform_tree::coded_units(&coding.cu, coding.isp, &coding.levels, max_tb);
            Some((coding, units))
        });
        (self.slice_kind(), codings)
    }

    /// The initial contexts of the current slice (§9.3.2.2).
    pub(super) fn slice_contexts(&self) -> Contexts {
        Contexts::for_slice(self.slice_kind(), self.qp)
            .with_dependent_quantization(self.tools.dep_quant)
    }

    /// Estimated bits naming the reference `ref_idx` of AMVP CU `cu`: its
    /// index in a P slice, its list in a B slice.
    pub(super) fn reference_bits(&self, cu: &Block, ref_idx: u8) -> f32 {
        match self.slice_kind() {
            SliceKind::Bi => {
                syntax::inter_direction_bits(&self.contexts, cu, Direction::One(ref_idx))
            }
            SliceKind::Intra | SliceKind::Predicted => {
                let references = self.references.syntax.active;
                syntax::ref_index_bits(&self.contexts, references, ref_idx)
            }
        }
    }

    /// The predictors of `block` in both lists of the current B picture.
    pub(super) fn both_predictors(&mut self, block: &Block) -> &BiPredictors {
        if self
            .current_both
            .as_ref()
            .is_none_or(|(cached, _)| cached != block)
        {
            self.current_both = Some((*block, self.motion.bi_predictors(block)));
        }
        &self.current_both.as_ref().expect("cached above").1
    }

    /// The cheapest syntax averaging both pictures of a B picture at `mvs`
    /// for CU `block`, with its bits from `cu_skip_flag` on (as a skip CU
    /// where a merge candidate has this motion, as `vector_bits` prices one
    /// vector).
    pub(super) fn pair_syntax(&mut self, block: &Block, mvs: [Mv16; 2]) -> PairSyntax {
        let contexts = self.cache_predictors(block).contexts();
        let both = *self.both_predictors(block);
        let c = &self.contexts;
        if let Some(index) = both.pair_position(mvs) {
            let bits = c.skip[contexts.skip_ctx].bits(true)
                + syntax::merge_index_bits(c, self.tools.merge_candidates, index);
            return (InterSyntax::Merge(index), bits);
        }
        let (amvr, mvp, motion_bits) = self.amvp_rates.pair_coding(&both.amvp, mvs);
        let mvd = std::array::from_fn(|list| {
            let predictor = both.amvp[list][amvr as usize][mvp[list]];
            syntax::mvd_of(mvs[list], predictor, amvr)
        });
        let bits = c.skip[contexts.skip_ctx].bits(false)
            + c.intra[contexts.intra_ctx].bits(false)
            + c.merge.bits(false)
            + syntax::inter_direction_bits(c, block, Direction::Both)
            + motion_bits;
        (InterSyntax::PairAmvp { mvp, amvr, mvd }, bits)
    }

    /// Keep the engine's exact luma `prediction` of `block` at `motion`.
    pub(super) fn keep_luma(&mut self, block: &Block, motion: CachedMotion, prediction: &[u8]) {
        self.cached_luma_samples.clear();
        self.cached_luma_samples.extend_from_slice(prediction);
        self.cached_luma = Some((*block, motion));
    }

    /// The inter prediction of `plane` of CU `block` at `motion`: the
    /// engine's cached luma when it matches, or the average of both
    /// `references`.
    pub(super) fn inter_prediction(
        &mut self,
        block: &Block,
        motion: &Motion,
        plane: PlaneIndex,
        references: [Option<&Picture>; 2],
        prediction: &mut Vec<u8>,
    ) {
        let reference = references[0].expect("inter frame reference");
        if let Motion::Pair(mvs) = *motion {
            if plane == PlaneIndex::Y
                && let [Some(first), Some(second)] = mvs.map(Mv16::quarter)
            {
                prediction.resize(block.area(), 0);
                if self.take_cached_luma(block, CachedMotion::Pair([first, second]), prediction) {
                    // The engine's ranking of merged pairs already averaged it.
                    return;
                }
            }
            let following = references[1].expect("a pair has two pictures");
            inter::predict_pair_into(
                &self.dsp,
                [reference, following],
                plane,
                block,
                mvs,
                (&mut self.pair_first, prediction),
            );
            return;
        }
        if plane == PlaneIndex::Y
            && let Motion::Vector(mv) = motion
            && let Some(mv) = mv.quarter()
        {
            prediction.resize(block.area(), 0);
            if self.take_cached_luma(block, CachedMotion::Single(mv, self.active_ref), prediction) {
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
            && self.references.plan.collocated_slot() < self.structure_slots
    }

    /// Forget the block being decided: the grid its predictors were read
    /// from changes.
    pub(super) fn forget_predictors(&mut self) {
        self.current = None;
        self.current_both = None;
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
            let list = self.active_ref;
            let predictors = if self.slice_kind() == SliceKind::Bi {
                let both = *self.both_predictors(block);
                self.motion.predictors_into_list(block, &both, list)
            } else {
                self.motion.predictors(block, list)
            };
            self.current = Some((*block, predictors));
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
