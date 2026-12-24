//! Coding of one leaf (VP9 §6.4.3 `decode_block`): its prediction, residual,
//! mode info and tokens, and what the engine reads back of it.

use super::residual_skip::{ResidualDrop, TrialPlanes};
use super::{ArmedSkip, LeafPrediction, MV_PER_ENGINE_MV, Vp9Backend, Vp9LeafChoices};
use crate::inter_pred::BlockPosition;
use crate::mvref::MvRefs;
use crate::stress::RandomSyntax;
use crate::types::{InterMode, IntraMode, ModeInfo, Mv, max_tx_size};
use nc_common::{Picture, PlaneIndex, Source};
use nc_encoder::Mv as EngineMv;
use nc_encoder::{Block, BlockDecision, PredictionMode, ReferenceChoice};

/// How an inter leaf is coded.
#[derive(Debug, Clone, Copy)]
pub(super) struct InterCoding {
    pub(super) mode: InterMode,
    /// The vector into the block's reference, `LAST_FRAME` of an averaged one.
    pub(super) mv: Mv,
    /// An averaged block's vector into `GOLDEN_FRAME`.
    pub(super) golden_mv: Option<Mv>,
    /// The reference vectors of `mv` and, in an averaged block, of `golden_mv`.
    pub(super) refs: [MvRefs; 2],
    pub(super) filter: nc_dsp::Vp9Filter,
}

impl Vp9Backend {
    /// Code `block` as `decision`: from the first of the references, or
    /// as the average of both where the decision is a compound one.
    pub(super) fn code_leaf(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Source<'_>,
        [first, second]: [Option<&Picture>; 2],
        recon: &mut Picture,
    ) {
        self.active_ref = decision.reference;
        let secondary_ref = self.active_ref == ReferenceChoice::Secondary;
        let position = self.position(block);
        let (row, col) = (position.row, position.col);
        let block_segment = self.block_segment(decision.qp_offset);
        let tx = self.largest_tx(block, decision);
        let replayed = self.replay_choices.take();
        let (forced_inter, forced_modes) = LeafPrediction::forced(replayed);
        let armed = self.take_armed_skip(block);
        let inter = self.predict_leaf(
            (block, &position),
            decision,
            (forced_inter, armed),
            source,
            [first, second],
            recon,
        );
        let intra_modes = inter
            .is_none()
            .then(|| forced_modes.unwrap_or_else(|| self.intra_modes(block, tx, source, recon)));
        let drop_residual = armed.is_some()
            || self
                .random
                .as_mut()
                .is_some_and(RandomSyntax::drop_residual);
        // An inter block's prediction is already saved in
        // `scratch.prediction` (predicted there, then copied into `recon`).
        let (tx, known_bits) = if let (Some(replayed), false) = (replayed, drop_residual) {
            self.code_replayed_residuals(block, replayed.tx, intra_modes, source, recon)
        } else if inter.is_some() && !drop_residual {
            self.code_inter_residuals(block, tx, source, recon)
        } else if let (Some(modes), false) = (intra_modes, drop_residual) {
            (
                self.code_intra_residuals(block, tx, modes, source, recon),
                None,
            )
        } else {
            let dropped = if drop_residual {
                ResidualDrop::All
            } else {
                ResidualDrop::None
            };
            self.code_residuals(
                block,
                (tx, TrialPlanes::All),
                intra_modes,
                dropped,
                source,
                recon,
            );
            (tx, None)
        };
        if inter.is_some() && self.params.residual_rd >= 0.5 {
            self.drop_unprofitable_residual(block, source, recon, known_bits);
        }
        let skip = self.scratch.coded.iter().all(|c| !c.eob_nonzero);
        let (segment_id, segment_predicted) =
            self.segment_of(row, col, block.log2_size(), block_segment.unwrap_or(0));
        let info = ModeInfo {
            size_log2: block.log2_size(),
            inter: inter.map(|coded| (coded.mode, coded.mv.into())),
            secondary_ref: inter.is_some() && secondary_ref,
            golden_mv: inter.and_then(|coded| coded.golden_mv).map(Into::into),
            y_mode: intra_modes.map_or(IntraMode::Dc, |(y, _)| y),
            uv_mode: intra_modes.map_or(IntraMode::Dc, |(_, uv)| uv),
            skip,
            // A skipped inter block codes no size: the decoder takes the
            // largest (its residual is empty either way).
            tx_size: if skip && inter.is_some() {
                max_tx_size(block.log2_size())
            } else {
                tx
            },
            segment_id,
            segment_predicted,
            filter: inter.map_or(nc_dsp::Vp9Filter::Regular, |coded| coded.filter),
        };
        let kept = self.kept_facts(&info);
        self.kept_leaf = Some(((block.x, block.y), kept));
        let coded_inter = inter.map(|coded| (coded.mv, coded.filter));
        self.coded_choices = Some(Vp9LeafChoices::coded(tx, coded_inter, intra_modes));
        let refs = inter.map(|coded| coded.refs);
        let references = usize::from(info.is_inter()) + usize::from(info.is_compound());
        let refs = refs.as_ref().map_or(&[][..], |refs| &refs[..references]);
        self.write_mode_info(row, col, &info, refs);
        if skip {
            self.grids
                .contexts
                .clear_block(block.x, block.y, block.size());
        } else {
            self.write_tokens(info.is_inter());
        }
        self.grids.grid.fill(row, col, info);
        // A skip CU: no residual, predicted from a candidate vector
        // (`NEARESTMV`, `NEARMV`, `ZEROMV`; VP9 §6.4.16).
        self.last_block_skipped =
            skip && info.inter.is_some_and(|(mode, _)| mode != InterMode::New);
        self.refs = [None; 2];
        self.ranked_luma = None;
        self.planned_luma = None;
        self.active_ref = ReferenceChoice::Primary;
        self.coding_q_idx = self.header.base_q_idx;
    }

    /// Predict an inter leaf into the saved prediction and `recon`; `None` for an
    /// intra one.
    fn predict_leaf(
        &mut self,
        (block, position): (&Block, &BlockPosition),
        decision: &BlockDecision,
        (forced, armed): (Option<(Mv, nc_dsp::Vp9Filter)>, Option<ArmedSkip>),
        source: &Source<'_>,
        [first, second]: [Option<&Picture>; 2],
        recon: &mut Picture,
    ) -> Option<InterCoding> {
        let PredictionMode::Inter(mv) = decision.mode else {
            return None;
        };
        let reference = first.expect("inter blocks need a reference");
        if let (ReferenceChoice::Compound { secondary_mv }, Some(second)) =
            (decision.reference, second)
        {
            let filter = forced.map(|(_, filter)| filter);
            return Some(self.predict_pair_block(
                block,
                position,
                ([mv, secondary_mv], filter),
                [reference, second],
                recon,
            ));
        }
        let (mode, mv, refs, filter) = self.predict_inter_block(
            block,
            position,
            (mv, forced, armed),
            source,
            reference,
            recon,
        );
        Some(InterCoding {
            mode,
            mv,
            golden_mv: None,
            refs: [refs; 2],
            filter,
        })
    }

    /// The kept coding's facts (`CodecBackend::kept_leaf`), from the coded
    /// block `info` (its vector after the 1/8 refinement) and its transform
    /// blocks: the primary reference is `LAST_FRAME` alone at
    /// this layer's own size (not a held lower layer).
    fn kept_facts(&self, info: &ModeInfo) -> nc_encoder::KeptLeaf {
        let primary =
            !info.secondary_ref && !info.is_compound() && self.active_reference().0.is_none();
        let coded = |luma: bool| {
            (self.scratch.coded.iter()).any(|c| c.eob_nonzero && (c.plane == PlaneIndex::Y) == luma)
        };
        nc_encoder::KeptLeaf {
            inter: info.inter.map(|(_, mv)| nc_encoder::KeptInter {
                primary,
                mv: kept_engine_mv(mv.into()),
            }),
            luma_residual: coded(true),
            chroma_residual: coded(false),
        }
    }
}

/// A coded VP9 vector in engine quarter samples for
/// [`nc_encoder::KeptInter::mv`]: an odd (1/8) component rounds away from
/// zero, so a refined vector one eighth off zero is never reported as zero.
fn kept_engine_mv(mv: Mv) -> EngineMv {
    let quarter = |eighths: i32| ((eighths + eighths.signum()) / MV_PER_ENGINE_MV) as i16;
    EngineMv {
        x: quarter(mv.col),
        y: quarter(mv.row),
    }
}
