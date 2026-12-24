//! One block's coding: its prediction (intra, single or compound inter), chroma
//! choice, mode syntax and residual, as `encode_block` drives it.

use super::leaf_choices::IntraLeaf;
use super::luma_tx::LumaLeaves;
use super::mode_syntax::{CompoundInterMode, InterMode, intra_inter_context, skip_context};
use super::p_intra::InterFrameIntra;
use super::prediction::{CodedPrediction, Prediction, WarpedPrediction};
use super::residual::PlaneResidual;
use super::{Av1Backend, BlockLists, TxMode, to_av1_mv, to_engine_mv};
use crate::cfl::ChromaFromLuma;
use crate::intra::LumaIntra;
use crate::modeinfo::{Av1Mv, BlockMode, InterRefs, MI_LOG2, ModeInfo};
use crate::obu::FrameKind;
use crate::tx_partition::TxSplit;
use nc_common::{Picture, PlaneIndex, Source};
use nc_dsp::mc::av1::filter::Av1Filter;
use nc_encoder::{Block, BlockDecision, Mv, PredictionMode, ReferenceChoice};

impl Av1Backend {
    /// Code `block` at `block_q_idx` with its chosen prediction: residuals,
    /// mode syntax and mode info. Every block goes through here, so each
    /// coding step has this one caller.
    pub(super) fn code_block(
        &mut self,
        block: &Block,
        block_q_idx: u32,
        coded: &CodedPrediction<'_>,
        source: &Source<'_>,
        recon: &mut Picture,
    ) {
        let prediction = coded.prediction();
        let (intra_mode, single, compound) = match *coded {
            CodedPrediction::Intra(intra_mode) => (intra_mode, None, None),
            CodedPrediction::Single { reference, mv, .. } => {
                (LumaIntra::DC, Some((mv, reference)), None)
            }
            CodedPrediction::Compound(compound) => (LumaIntra::DC, None, Some(compound)),
            CodedPrediction::Warped(warped) => {
                (LumaIntra::DC, Some((warped.mv, warped.reference)), None)
            }
        };
        let is_inter = single.is_some() || compound.is_some();
        let still_skipped =
            single.is_some() && self.still_skipped.take() == Some((block.x, block.y));
        // CfL depends on reconstructed luma, so choose it after coding Y.
        // The engine has written a static skip's reconstruction (a copy of
        // the reference): its planes are neither predicted nor coded.
        let (luma, tx_split, luma_leaves) = if still_skipped {
            let luma = PlaneResidual::uncoded_plane(block, PlaneIndex::Y);
            (luma, TxSplit::NONE, LumaLeaves::EMPTY)
        } else {
            self.code_luma(block, &prediction, is_inter, source, recon)
        };
        let cfl = self.choose_block_chroma(block, coded, intra_mode, is_inter, source, recon);
        let chroma_prediction = cfl
            .as_ref()
            .map_or_else(|| coded.prediction(), Prediction::ChromaFromLuma);
        let [u, v] = if still_skipped && cfl.is_none() {
            [PlaneIndex::U, PlaneIndex::V].map(|plane| PlaneResidual::uncoded_plane(block, plane))
        } else {
            let skip_chroma = still_skipped || self.bypass_uv_residual(&luma);
            self.code_chroma(block, &chroma_prediction, source, recon, skip_chroma)
        };
        let mut residuals = [luma, u, v];
        if !tx_split.split {
            self.drop_unprofitable_luma_residual(block, &prediction, &mut residuals[0], recon);
        }
        if self.random.is_some() {
            let predictions = [&prediction, &chroma_prediction, &chroma_prediction];
            // Luma stays when chroma is CfL (predicted from it) or when it
            // is a transform tree (each leaf has its own residual).
            let keep_luma = cfl.is_some() || tx_split.split;
            self.random_residual_drops(block, predictions, &mut residuals, keep_luma, recon);
        }
        let skip = residuals.iter().all(|r| r.eob == 0);

        let (above, left) = self.neighbours(block);
        let skip_mode = self.write_skip_mode(block, compound, skip, (above, left));
        if !skip_mode {
            self.writer
                .write_bool(skip, &mut self.cdfs.skip[skip_context(above, left)]);
        }
        let area = (block.x, block.y, block.width(), block.height());
        let segment_cdfs = &mut self.cdfs.segment_id;
        (self.segments).write(&mut self.writer, segment_cdfs, area, block_q_idx, skip);
        self.write_cdef_index(block, skip);
        self.write_delta_qindex(block, block_q_idx, skip);
        let mut info = ModeInfo {
            skip,
            mode_detail: intra_mode.mode.symbol() as u8,
            ..ModeInfo::block(block.log2_width, block.log2_height)
        };
        if let Some(pair) = compound.filter(|_| skip_mode) {
            info.mv = pair.mvs[0];
            info.mode = BlockMode::SkipMode;
            info.mode_detail = InterRefs::LastLast2.code();
        } else {
            self.write_block_mode(
                block,
                coded,
                intra_mode,
                cfl.as_ref(),
                (above, left),
                &mut info,
            );
        }

        // A skipped block codes no tree: its transform is the block.
        let (tx_split, luma_leaves) = if skip {
            (TxSplit::NONE, LumaLeaves::EMPTY)
        } else {
            (tx_split, luma_leaves)
        };
        if self.tx_mode == TxMode::Select {
            self.write_tx_size(block, is_inter, skip, tx_split, above, left);
        }
        self.write_residuals(block, &residuals, skip, &luma_leaves, &info, intra_mode);
        let kept = self.kept_facts(coded, info.is_last2_only(), &residuals);
        self.kept_leaf = Some(super::KeptCoding {
            at: (block.x, block.y),
            leaf: kept,
        });
        if let Some(compound) = compound {
            self.grids.mode_info.fill_mv2(
                block.y >> MI_LOG2,
                block.x >> MI_LOG2,
                info.width_mi(),
                compound.mvs[1],
            );
        }
        self.record_block(block, info, tx_split);
        self.scratch.uv_mode = LumaIntra::DC;
        self.lists = BlockLists::default();
        self.active_ref = ReferenceChoice::Primary;
        self.use_block_qindex(self.frame_q_idx);
    }

    /// The chroma of `block` coded with `coded`, its luma reconstructed:
    /// `CfL`'s slopes, or `None` with the plain chroma mode in
    /// `scratch.uv_mode` (DC unless [`Self::choose_key_chroma`] chose one).
    fn choose_block_chroma(
        &mut self,
        block: &Block,
        coded: &CodedPrediction<'_>,
        intra_mode: LumaIntra,
        is_inter: bool,
        source: &Source<'_>,
        recon: &mut Picture,
    ) -> Option<ChromaFromLuma> {
        match *coded {
            CodedPrediction::Intra(luma) if self.chooses_key_chroma() => {
                self.choose_key_chroma(block, luma, source, recon)
            }
            CodedPrediction::Compound(_) => None,
            _ => self.choose_cfl(block, intra_mode.mode, !is_inter, source, recon),
        }
    }

    /// The mode syntax of a block coded with `coded` (intra modes, or its
    /// references and vectors), recording the inter choice in `info`.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn write_block_mode(
        &mut self,
        block: &Block,
        coded: &CodedPrediction<'_>,
        intra_mode: LumaIntra,
        cfl: Option<&ChromaFromLuma>,
        (above, left): (Option<ModeInfo>, Option<ModeInfo>),
        info: &mut ModeInfo,
    ) {
        match (self.kind, *coded) {
            (FrameKind::Key, _) => {
                self.write_key_frame_intra_modes(block, intra_mode, cfl);
            }
            (FrameKind::Inter, CodedPrediction::Intra(_)) => {
                self.writer.write_bool(
                    false,
                    &mut self.cdfs.intra_inter[intra_inter_context(above, left)],
                );
                self.write_intra_modes(block, intra_mode, cfl);
            }
            (
                FrameKind::Inter,
                CodedPrediction::Single { mv, .. }
                | CodedPrediction::Warped(&WarpedPrediction { mv, .. }),
            ) => {
                self.writer.write_bool(
                    true,
                    &mut self.cdfs.intra_inter[intra_inter_context(above, left)],
                );
                let secondary_ref = self.is_secondary();
                self.write_ref_frame(above, left, secondary_ref);
                let stack = self.stack_for(block);
                let mode = self.choose_inter_mode(&stack, mv);
                self.write_inter_mode(&stack, mv, mode);
                if self.local_warp.frame {
                    let warped = matches!(coded, CodedPrediction::Warped(_));
                    self.write_motion_mode(block, warped);
                }
                // Warped blocks code no filter and keep regular's
                // (`av1_is_interp_needed`), the cell's default.
                if let CodedPrediction::Single { filter, .. } = *coded {
                    self.write_interp_filter(block, filter, false, mode == InterMode::Global, info);
                }
                info.mv = mv;
                info.mode = mode.block_mode();
                info.mode_detail = InterRefs::single(secondary_ref).code();
            }
            (FrameKind::Inter, CodedPrediction::Compound(compound)) => {
                self.writer.write_bool(
                    true,
                    &mut self.cdfs.intra_inter[intra_inter_context(above, left)],
                );
                self.write_comp_ref_frame(above, left);
                let stack = self.compound_for(block).stack;
                let mode = self.choose_compound_inter_mode(&stack, compound.mvs);
                self.write_compound_inter_mode(&stack, compound.mvs, mode);
                let global = mode == CompoundInterMode::GlobalGlobal;
                self.write_interp_filter(block, Av1Filter::Regular, true, global, info);
                info.mv = compound.mvs[0];
                info.mode = mode.block_mode();
                info.mode_detail = InterRefs::LastLast2.code();
            }
        }
    }

    #[allow(clippy::inline_always)]
    #[inline(always)]
    /// The single-reference prediction of `planes` of `block` at `mv`
    /// with the regular filter, written into `recon`
    /// (`CodecBackend::predict_at`).
    pub(super) fn predict_skip_planes(
        &mut self,
        block: &Block,
        mv: Mv,
        reference: &Picture,
        planes: nc_encoder::SkipPlanes,
        recon: &mut Picture,
    ) {
        let prediction = Prediction::Inter {
            reference,
            mv: to_av1_mv(mv),
            filter: Av1Filter::Regular,
        };
        for &plane in planes.planes() {
            self.predict_plane(block, plane, &prediction, recon);
        }
    }

    pub(super) fn choose_block_prediction<'a>(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Source<'_>,
        reference: Option<&'a Picture>,
        recon: &mut Picture,
    ) -> (Option<(Av1Mv, &'a Picture)>, LumaIntra) {
        match decision.mode {
            PredictionMode::Inter(mv) => {
                let reference = reference.expect("inter blocks need a reference");
                (Some((to_av1_mv(mv), reference)), LumaIntra::DC)
            }
            PredictionMode::IntraDc if self.kind == FrameKind::Key || self.random.is_some() => {
                (None, self.choose_intra_mode(block, source, recon))
            }
            PredictionMode::IntraDc => {
                let coded = match self.leaf_choices.replayed_intra() {
                    Some(IntraLeaf::Luma(luma)) => InterFrameIntra::Intra(luma),
                    Some(IntraLeaf::Inter(mv)) => InterFrameIntra::Inter(
                        mv,
                        reference.expect("a replayed vector had a reference"),
                    ),
                    None => self.inter_frame_intra(
                        block,
                        decision.intra_fallback,
                        source,
                        reference,
                        recon,
                    ),
                };
                match coded {
                    InterFrameIntra::Intra(luma) => {
                        self.leaf_choices.coded_intra(IntraLeaf::Luma(luma));
                        (None, luma)
                    }
                    InterFrameIntra::Inter(mv, reference) => {
                        self.leaf_choices.coded_intra(IntraLeaf::Inter(mv));
                        (Some((mv, reference)), LumaIntra::DC)
                    }
                }
            }
        }
    }
}

impl Av1Backend {
    /// The kept coding's facts (`CodecBackend::kept_leaf`): primary is
    /// `LAST_FRAME` alone (`last2`: `LAST2_FRAME`), translated, not against
    /// a held (scaled) reference; a luma residual is a non-zero coefficient
    /// (the luma plane's EOB, which for a transform tree is non-zero only
    /// where some leaf's is, `luma_tx.rs`: a tree whose leaves all have EOB
    /// 0 codes none, AV1 §5.11.39).
    fn kept_facts(
        &self,
        coded: &CodedPrediction<'_>,
        last2: bool,
        residuals: &[PlaneResidual; 3],
    ) -> nc_encoder::KeptLeaf {
        let kept = |primary, mv| {
            Some(nc_encoder::KeptInter {
                primary,
                mv: to_engine_mv(mv),
            })
        };
        let inter = match *coded {
            CodedPrediction::Single { mv, .. } => {
                kept(!last2 && self.held_reference().is_none(), mv)
            }
            CodedPrediction::Compound(compound) => kept(false, compound.mvs[0]),
            CodedPrediction::Warped(warped) => kept(false, warped.mv),
            CodedPrediction::Intra(_) => None,
        };
        nc_encoder::KeptLeaf {
            inter,
            luma_residual: residuals[0].eob != 0,
            chroma_residual: residuals[1].eob != 0 || residuals[2].eob != 0,
        }
    }
}
