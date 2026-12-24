//! Pictures with one reference on each side, whose blocks may average the
//! two (`block_coder/pair.rs`): when they do, and the pairs of vectors the
//! engine ranks.

use super::{Av2Backend, to_av2, to_engine};
use crate::interp_filter::FrameFilter;
use crate::prediction::InterpFilter;
use nc_encoder::{Block, Mv, ReferenceChoice};

impl Av2Backend {
    /// Whether the current frame's blocks may average its two references
    /// (`reference_select`).
    pub(super) fn averages_references(&self) -> bool {
        !self.key && self.references.secondary_follows()
    }

    /// Bits of averaging `block` from the two references at the vector pair
    /// `mvs`, infinite where no syntax expresses it.
    pub(super) fn pair_bits(&mut self, block: &Block, mvs: (Mv, Mv)) -> f32 {
        self.coder()
            .pair_bits(
                (block.x, block.y),
                block.size(),
                (to_av2(mvs.0), to_av2(mvs.1)),
            )
            .unwrap_or(f32::INFINITY)
    }

    /// The filter the engine ranks blocks with: the frame's; in a switchable
    /// frame regular, where a block's filter search starts and which a block
    /// averaging both references takes.
    pub(super) fn ranking_filter(&self) -> InterpFilter {
        match self.frame_filter {
            FrameFilter::Fixed(filter) => filter,
            FrameFilter::Switchable => InterpFilter::Regular,
        }
    }

    /// Keep the engine's average of `block` at the vectors `mvs`, the pair it
    /// is about to code (`CodecBackend::cache_pair_luma`): made with
    /// [`Self::ranking_filter`]'s kernel at compound precision, so exact (the
    /// engine ranks with another where that kernel has none).
    pub(super) fn keep_pair_luma(&mut self, block: &Block, mvs: (Mv, Mv), prediction: &[u8]) {
        let filter = self.ranking_filter();
        if !filter.kernel().has_compound() {
            return;
        }
        self.coder().cache_pair_luma(
            (block.x, block.y),
            block.size(),
            (to_av2(mvs.0), to_av2(mvs.1)),
            filter,
            prediction,
        );
    }

    /// The pairs of `block` its lists name (`BlockCoder::listed_pairs`),
    /// `av2.drl_ranked_entries` of the compound one.
    pub(super) fn listed_pairs(&mut self, block: &Block, out: &mut Vec<(Mv, ReferenceChoice)>) {
        let ranked = self.ranked_drl_entries();
        let mut pairs = Vec::new();
        let position = (block.x, block.y);
        let listed = self
            .coder()
            .listed_pairs(position, block.size(), ranked, &mut pairs);
        if listed.is_err() {
            return;
        }
        out.extend(pairs.into_iter().map(|(first, second)| {
            let secondary_mv = to_engine(second);
            (to_engine(first), ReferenceChoice::Compound { secondary_mv })
        }));
    }
}
