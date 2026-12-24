//! Blocks that average two references, in the picture shown between them
//! (`crate::display_order`; compound prediction, VP9 §6.4.17-19 and §8.5.2).
//!
//! `LAST_FRAME` is the preceding picture and `GOLDEN_FRAME` the following one,
//! whose `ref_frame_sign_bias` is 1: it is then the fixed compound
//! reference, and the variable one is coded `LAST_FRAME` (§6.3.18). One mode names both
//! vectors, each from the list of its own reference: NEARESTMV the first of
//! both lists, NEARMV the second, ZEROMV none, and NEWMV codes both
//! differences.
//!
//! The interpolation filter is not searched: a block takes the frame's, or the
//! regular one where blocks choose. The average hides most of the difference
//! between filters, and each more would cost two predictions. Not measured.

use super::Vp9Backend;
use super::inter::{LISTED_MODES, cheapest_mode, names, new_mv_codable, to_engine_mv};
use super::intra::RankedLuma;
use super::leaf::InterCoding;
use super::residual::copy_block_in;
use super::residual_skip::TrialPlanes;
use crate::inter_pred::BlockPosition;
use crate::mvref::MvRefs;
use crate::types::{InterMode, MI_LOG2, Mv};
use crate::{contexts, recon, tree};
use nc_common::Picture;
use nc_encoder::Mv as EngineMv;
use nc_encoder::{Block, ReferenceChoice};

impl Vp9Backend {
    /// The reference vectors of `block` into both references.
    fn pair_refs(&mut self, block: &Block) -> [MvRefs; 2] {
        [false, true].map(|golden| self.refs_into(block, golden))
    }

    /// Bits of saying that `block` averages its two references: inter, both, and
    /// `LAST_FRAME` as the variable one.
    fn pair_reference_bits(&self, block: &Block) -> f32 {
        let (row, col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        let (fc, grid) = (&self.context, &self.grids.grid);
        tree::bit_cost(true, fc.intra_inter[contexts::intra_inter(grid, row, col)])
            + tree::bit_cost(true, fc.comp_inter[contexts::comp_inter(grid, row, col)])
            + tree::bit_cost(false, fc.comp_ref[contexts::comp_ref(grid, row, col)])
    }

    /// Bits of averaging `block` from its two references at `mvs`; infinite
    /// where no mode codes them.
    pub(super) fn pair_bits(&mut self, block: &Block, mvs: [EngineMv; 2]) -> f32 {
        let refs = self.pair_refs(block);
        let vectors = [
            (&refs[0], self.coded_vector(&refs[0], mvs[0])),
            (&refs[1], self.coded_vector(&refs[1], mvs[1])),
        ];
        self.pair_reference_bits(block)
            + cheapest_mode(&self.mode_costs, vectors, self.header.allow_hp).1
    }

    /// The pairs NEARESTMV, NEARMV and ZEROMV name for `block`, each once.
    pub(super) fn listed_pairs(
        &mut self,
        block: &Block,
        out: &mut Vec<(EngineMv, ReferenceChoice)>,
    ) {
        let [last, golden] = self.pair_refs(block);
        for [first, second] in [
            [last.nearest, golden.nearest],
            [last.near, golden.near],
            [Mv::ZERO; 2],
        ] {
            let secondary_mv = to_engine_mv(second);
            let pair = (
                to_engine_mv(first),
                ReferenceChoice::Compound { secondary_mv },
            );
            if !out.contains(&pair) {
                out.push(pair);
            }
        }
    }

    /// Predict `block` as the average of `references` at the engine's `mvs`
    /// into the saved prediction and `recon`, with the filter of a `replayed`
    /// coding, and say how it is coded.
    pub(super) fn predict_pair_block(
        &mut self,
        block: &Block,
        position: &BlockPosition,
        (mvs, replayed): ([EngineMv; 2], Option<nc_dsp::Vp9Filter>),
        references: [&Picture; 2],
        recon: &mut Picture,
    ) -> InterCoding {
        debug_assert!(self.header.between);
        let refs = self.pair_refs(block);
        let mut mvs = [
            self.coded_vector(&refs[0], mvs[0]),
            self.coded_vector(&refs[1], mvs[1]),
        ];
        let vectors = [(&refs[0], mvs[0]), (&refs[1], mvs[1])];
        let allow_hp = self.header.allow_hp;
        let new_codable = vectors
            .iter()
            .all(|&(refs, mv)| new_mv_codable(refs, mv, allow_hp));
        let mut mode = match &mut self.random {
            Some(random) => {
                let listed = LISTED_MODES
                    .into_iter()
                    .filter(|&mode| names(mode, vectors));
                let new = new_codable.then_some(InterMode::New);
                random.any_mode(&listed.chain(new).collect::<Vec<_>>())
            }
            None => cheapest_mode(&self.mode_costs, vectors, allow_hp).0,
        };
        // As for one reference (`predict_inter_block`): vectors no mode codes
        // are replaced before they predict anything.
        if mode == InterMode::New && !new_codable {
            (mode, mvs) = (InterMode::Nearest, refs.map(|refs| refs.nearest));
        }
        let filter = match (self.header.interp_filter, replayed, &mut self.random) {
            (Some(filter), _, _) | (None, Some(filter), _) => filter,
            (None, None, Some(random)) => random.block_filter(),
            (None, None, None) => nc_dsp::Vp9Filter::Regular,
        };
        self.scratch.prediction_luma = None;
        let ranked = self.ranked_luma == Some(RankedLuma::for_pair(position, mvs, filter));
        let luma = ranked.then(|| &self.ranked_luma_samples[..block.size() * block.size()]);
        recon::predict_average(
            &self.dsp,
            &mut self.inter,
            &mut self.scratch.prediction,
            (references, position),
            (mvs, filter),
            luma,
        );
        copy_block_in(
            &self.dsp,
            block,
            &self.scratch.prediction,
            recon,
            TrialPlanes::All,
        );
        InterCoding {
            mode,
            mv: mvs[0],
            golden_mv: Some(mvs[1]),
            refs,
            filter,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_dsp::Vp9Filter;

    #[test]
    fn a_ranked_average_is_reused_for_its_block_vectors_and_filter_alone() {
        let at = |col| BlockPosition {
            row: 2,
            col,
            size: 2,
            rows: 16,
            cols: 16,
            width: 128,
            height: 128,
        };
        let mvs = [Mv { row: 3, col: -8 }, Mv { row: -2, col: 8 }];
        let ranked = RankedLuma::for_pair(&at(2), mvs, Vp9Filter::Regular);
        assert_eq!(
            ranked,
            RankedLuma::for_pair(&at(2), mvs, Vp9Filter::Regular)
        );
        let single =
            RankedLuma::for_block(&at(2), ReferenceChoice::Primary, mvs[0], Vp9Filter::Regular);
        for other in [
            single,
            RankedLuma::for_pair(&at(4), mvs, Vp9Filter::Regular),
            RankedLuma::for_pair(&at(2), [mvs[0], Mv::ZERO], Vp9Filter::Regular),
            RankedLuma::for_pair(&at(2), [Mv::ZERO, mvs[1]], Vp9Filter::Regular),
            RankedLuma::for_pair(&at(2), mvs, Vp9Filter::Sharp),
        ] {
            assert_ne!(ranked, other);
        }
    }
}
