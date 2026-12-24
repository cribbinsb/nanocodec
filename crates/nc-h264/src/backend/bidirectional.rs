//! Macroblocks of B slices, coded in a stream with a frame of delay between
//! the picture before (list 0, the engine's primary reference) and the one
//! after (list 1, its secondary): what their neighbours predict, the price
//! and coding of the average of both, and the syntax of every inter choice.
//!
//! A macroblock predicts from one list, in any partitioning, or averages both
//! with one vector each; motion equal to the derived one (`direct.rs`) is coded
//! as `B_Direct_16x16` or `B_Skip`, whichever way it was found.

use core::cell::Cell;

use nc_common::{Picture, PlaneIndex, PlaneView, Source};
use nc_encoder::{Block, Mv, PairTest};

use super::inter::inter_mv_bits;
use super::{H264Backend, InterMotion, MbChoice, PredictedVectors, SKIP_BITS};
use crate::direct::{BPredictors, StillQuadrants};
use crate::macroblock::{
    Prediction, Residual, average_chroma, average_luma, inter_residual_skip, predict_inter,
    predict_inter_chroma, write_chroma_prediction, write_luma_prediction,
};
use crate::mbinfo::{BVectors, LISTS, MbInfo, MbPartition};
use crate::mc::average_into;
use crate::syntax::CodedMb;
use crate::syntax::bidirectional::mb_type_bits_16x16;

/// Estimated bits of an inter macroblock beside its type and vectors: the
/// skip flag and a cheap coded block pattern (`INTER_16X16_OVERHEAD_BITS`
/// less the P type's bit).
const OVERHEAD_BITS: f32 = super::INTER_16X16_OVERHEAD_BITS - 1.0;

/// The state only B slices, and the pictures they predict from, use.
#[derive(Debug, Default)]
pub(super) struct BSliceState {
    /// Which quadrants of the following picture stand still
    /// (`colZeroFlag`): of the last committed picture shown later.
    still: StillQuadrants,
    /// Whether the current picture is shown later, so the next one reads it.
    records_still: bool,
    /// Whether the following picture's quadrants count (a short-term one).
    reads_still: bool,
    /// The macroblock being decided (`(col, row)`), which the three caches below are of.
    decided_mb: Cell<Option<(usize, usize)>>,
    /// What its neighbours predict.
    predictors: Cell<Option<BPredictors>>,
    /// Bits of its 16x16 `mb_type` from list 0, list 1 and both; a macroblock
    /// skipped before its decision needs none.
    type_bits: Cell<Option<[f32; 3]>>,
    /// Its predicted vectors in each list, which the engine asks for once per
    /// candidate.
    vectors: Cell<[Option<PredictedVectors>; LISTS]>,
    /// The prediction from the following picture, before the average.
    following: Option<Box<Prediction>>,
    /// The average of the skip being tested, and a buffer for its second half.
    skip: Option<Box<[Prediction; LISTS]>>,
}

impl BSliceState {
    /// Start a picture, or its recode.
    pub(super) fn begin_picture(&mut self) {
        self.decided_mb.set(None);
    }

    /// The picture's place: whether it is `shown_later` than the next, and
    /// whether the one it follows in list 1 is a short-term picture.
    pub(super) fn set_place(&mut self, shown_later: bool, following_is_short_term: bool) {
        self.records_still = shown_later;
        self.reads_still = following_is_short_term;
    }

    /// Keep what the next picture reads of the one just coded as `mbs`. Every
    /// picture between follows its following reference in coding order.
    pub(super) fn commit_picture(&mut self, mbs: &[Option<MbInfo>]) {
        if self.records_still {
            self.still.record(mbs);
        }
    }
}

impl H264Backend {
    /// What the neighbours of `block` predict, derived once per macroblock.
    fn b_predictors(&self, block: &Block) -> BPredictors {
        match self.b_slice.predictors.get() {
            Some(cached) if self.b_slice.decided_mb.get() == Some(Self::mb_index(block)) => cached,
            _ => self.derive_b_predictors(block),
        }
    }

    #[inline(never)]
    fn derive_b_predictors(&self, block: &Block) -> BPredictors {
        let index = Self::mb_index(block);
        let still = if self.b_slice.reads_still {
            self.b_slice
                .still
                .at(index.1 * self.params.mb_cols + index.0)
        } else {
            0
        };
        let predictors = BPredictors::derive(&self.neighbours(block), still);
        self.b_slice.decided_mb.set(Some(index));
        self.b_slice.predictors.set(Some(predictors));
        self.b_slice.type_bits.set(None);
        self.b_slice.vectors.set([None; LISTS]);
        predictors
    }

    /// The bits of `block`'s 16x16 `mb_type` from list 0, list 1 and both;
    /// its predictors are derived.
    fn b_type_bits(&self, block: &Block) -> [f32; 3] {
        if let Some(bits) = self.b_slice.type_bits.get() {
            return bits;
        }
        let cabac = self.cabac.as_ref().expect("mode decision outside a frame");
        let bits = mb_type_bits_16x16(&cabac.bit_counter(&self.bin_costs), &self.neighbours(block));
        self.b_slice.type_bits.set(Some(bits));
        bits
    }

    /// [`Self::predicted_vectors`] in a B slice, for the selected list: the
    /// skip vector where the derived motion is one vector in that list alone.
    #[inline]
    pub(super) fn b_predicted_vectors(&self, block: &Block) -> PredictedVectors {
        let index = Self::mb_index(block);
        let list = usize::from(self.selected_ref);
        if self.b_slice.decided_mb.get() == Some(index)
            && let Some(vectors) = self.b_slice.vectors.get()[list]
        {
            return vectors;
        }
        self.compute_b_predicted_vectors(block)
    }

    #[inline(never)]
    fn compute_b_predicted_vectors(&self, block: &Block) -> PredictedVectors {
        let predictors = self.b_predictors(block);
        let type_bits = self.b_type_bits(block);
        let list = usize::from(self.selected_ref);
        let skip = predictors
            .uniform_direct()
            .filter(|direct| direct[1 - list].is_none())
            .and_then(|direct| direct[list]);
        let vectors = PredictedVectors {
            skip,
            mvp: predictors.mvp[list],
            ref_idx_bits: type_bits[list] + OVERHEAD_BITS - super::INTER_16X16_OVERHEAD_BITS,
        };
        let mut both = self.b_slice.vectors.get();
        both[list] = Some(vectors);
        self.b_slice.vectors.set(both);
        vectors
    }

    /// The derived motion's vector in each list, where it averages both with
    /// one vector each.
    pub(super) fn direct_pair(&self, block: &Block) -> Option<[Mv; LISTS]> {
        match self.b_predictors(block).uniform_direct()? {
            [Some(first), Some(second)] => Some([first, second]),
            _ => None,
        }
    }

    /// Estimated bits of averaging both lists at `mvs`; infinite where the
    /// level does not allow a vector (Table A-1).
    pub(super) fn pair_bits(&self, block: &Block, mvs: [Mv; LISTS]) -> f32 {
        if !mvs
            .iter()
            .all(|mv| self.mv_range.contains(i32::from(mv.x), i32::from(mv.y)))
        {
            return f32::INFINITY;
        }
        let predictors = self.b_predictors(block);
        if predictors.direct == mvs.map(|mv| Some([mv; 4])) {
            return SKIP_BITS;
        }
        let [.., both] = self.b_type_bits(block);
        let [mvp0, mvp1] = predictors.mvp;
        inter_mv_bits(mvs[0], mvp0, OVERHEAD_BITS + both) + inter_mv_bits(mvs[1], mvp1, 0.0)
    }

    /// The vectors of `motion` in each list.
    fn b_vectors(&self, motion: &InterMotion) -> BVectors {
        match (motion.following, self.selected_ref) {
            (Some(following), _) => [Some(motion.mvs), Some(following)],
            (None, 0) => [Some(motion.mvs), None],
            (None, _) => [None, Some(motion.mvs)],
        }
    }

    /// [`Self::inter_syntax`] in a B slice.
    #[inline(never)]
    pub(super) fn b_syntax<'r>(
        &self,
        block: &Block,
        motion: &InterMotion,
        residual: &'r Residual,
    ) -> CodedMb<'r> {
        let vectors = self.b_vectors(motion);
        let BPredictors { direct, mvp } = self.b_predictors(block);
        if vectors != direct {
            return CodedMb::Bidirectional {
                partition: motion.partition,
                vectors,
                mvp,
                residual,
            };
        }
        if residual.is_empty() && !self.keeps_skips_coded() {
            CodedMb::DirectSkip(vectors)
        } else {
            CodedMb::Direct { vectors, residual }
        }
    }

    /// Code macroblock `block` as the average of `references` (before,
    /// after) at `mvs`.
    pub(super) fn code_pair(
        &mut self,
        block: &Block,
        mvs: [Mv; LISTS],
        source: &Source<'_>,
        references: [&Picture; LISTS],
        recon: &mut Picture,
    ) {
        let mut quadrants = mvs.map(|mv| [mv; 4]);
        let mut partition = MbPartition::P16x16;
        if self.random.is_some()
            && let Some(direct) = self.random_direct_pair(block)
        {
            (partition, quadrants) = (MbPartition::P8x8, direct);
        }
        let (x, y) = (block.x, block.y);
        let take = |buffer: &mut Option<Box<Prediction>>| {
            buffer.take().unwrap_or_else(|| Box::new(Prediction::ZERO))
        };
        let mut pred = take(&mut self.mb_pred);
        let mut following = take(&mut self.b_slice.following);
        // The ranking may have averaged this very pair (`cache_pair_luma`).
        let averaged = self.exact_luma.take().filter(|cached| {
            partition == MbPartition::P16x16
                && (cached.origin, cached.mv, cached.following) == ((x, y), mvs[0], Some(mvs[1]))
        });
        if let Some(averaged) = averaged {
            pred.luma = averaged.pixels;
            predict_inter_chroma(&self.mc, references[0], x, y, mvs[0], &mut pred);
            predict_inter_chroma(&self.mc, references[1], x, y, mvs[1], &mut following);
        } else {
            predict_inter(&self.mc, references[0], x, y, &quadrants[0], &mut pred);
            predict_inter(&self.mc, references[1], x, y, &quadrants[1], &mut following);
            average_luma(self.dsp.block_copies(), &following, &mut pred);
        }
        average_chroma(self.dsp.block_copies(), &following, &mut pred);
        self.b_slice.following = Some(following);
        let zero = match self.random.as_mut() {
            Some(random) => random.residual(),
            None => inter_residual_skip(&self.dsp, source, &pred, x, y, &self.quantizers),
        };
        let motion = InterMotion {
            partition,
            mvs: quadrants[0],
            following: Some(quadrants[1]),
        };
        self.code_chosen(block, &MbChoice::Inter(motion), zero, source, &pred, recon);
        self.mb_pred = Some(pred);
    }

    /// Code macroblock `block` as `B_Skip` where the derived motion averages
    /// both `references` with one vector each and `accepts` passes it.
    pub(super) fn code_direct_skip(
        &mut self,
        block: &Block,
        references: [&Picture; LISTS],
        recon: &mut Picture,
        accepts: &mut PairTest<'_>,
    ) -> Option<[Mv; LISTS]> {
        let mvs = self.direct_pair(block)?;
        let (x, y) = (block.x, block.y);
        let mut pred = self
            .b_slice
            .skip
            .take()
            .unwrap_or_else(|| Box::new([Prediction::ZERO; LISTS]));
        let [averaged, scratch] = &mut *pred;
        let kernels = (&self.mc, self.dsp.block_copies());
        let [before, after] = references;
        let luma = PlaneIndex::Y;
        self.mc
            .luma_16x16(before.plane(luma), x, y, mvs[0], &mut averaged.luma);
        let (from, into) = (after.plane(luma), (&mut *scratch, &mut averaged.luma[..]));
        average_into::<16>(kernels, from, (x, y), mvs[1], into);
        let luma_view = PlaneView::new(&averaged.luma, 16, 16, 16).expect("a 16x16 buffer");
        let mut accepted = accepts(luma, &luma_view);
        for (plane, pred) in [PlaneIndex::U, PlaneIndex::V]
            .into_iter()
            .zip(&mut averaged.chroma)
        {
            if !accepted {
                break;
            }
            let at = (x / 2, y / 2);
            self.mc
                .chroma_8x8(before.plane(plane), at.0, at.1, mvs[0], pred);
            let into = (&mut *scratch, &mut pred[..]);
            average_into::<8>(kernels, after.plane(plane), at, mvs[1], into);
            let view = PlaneView::new(pred, 8, 8, 8).expect("an 8x8 buffer");
            accepted = accepts(plane, &view);
        }
        if accepted {
            write_luma_prediction(recon, averaged, x, y);
            write_chroma_prediction(recon, averaged, x, y);
        }
        self.b_slice.skip = Some(pred);
        accepted.then(|| {
            let skip = CodedMb::DirectSkip(mvs.map(|mv| Some([mv; 4])));
            self.write_coded(&skip, Self::mb_index(block));
            self.last_coded = Some(Self::mb_index(block));
            mvs
        })
    }

    /// The syntax of a macroblock armed as a skip at `mv` (`arm_skip`).
    pub(super) fn armed_skip_syntax(&self, block: &Block, mv: Mv) -> CodedMb<'static> {
        self.inter_syntax(block, &InterMotion::unsplit(mv), &Residual::EMPTY_INTER)
    }

    /// Random decisions: the derived motion of `block`, taken by chance where
    /// it reads only the selected list.
    pub(super) fn random_direct(&mut self, block: &Block) -> Option<[Mv; 4]> {
        let direct = self.b_predictors(block).direct;
        let list = usize::from(self.selected_ref);
        let taken = self.random.as_mut()?.takes_direct();
        direct[list].filter(|_| taken && direct[1 - list].is_none())
    }

    /// Random decisions: the derived motion of `block`, taken by chance where
    /// it averages both lists.
    fn random_direct_pair(&mut self, block: &Block) -> Option<[[Mv; 4]; LISTS]> {
        let direct = self.b_predictors(block).direct;
        let taken = self.random.as_mut()?.takes_direct();
        match direct {
            [Some(first), Some(second)] if taken => Some([first, second]),
            _ => None,
        }
    }
}
