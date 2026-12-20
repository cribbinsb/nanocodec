//! Flexible MV resolution (`enable_flex_mvres`, AVM §5.20.7.6) on the
//! encoder side: the precision a NEWMV block codes its difference at.
//!
//! The engine searches quarter-sample vectors. A NEWMV block of a sequence
//! with flexible resolution may instead code a whole-sample difference
//! from its predictor rounded to whole samples ([`motion::predictor_at`]):
//! fewer bits for the same vector where the vector is whole-sample
//! already, and a cheaper coding of a nearby vector where it is not. This
//! is SVT-AV2's cheap form (`av2_inject_flex_mv_candidates` at its
//! `flex_mv_level` 2: one precision below the frame's, never below whole
//! samples, the vector rounded and its DRL entry chosen again, no new
//! search; SVT-AV2 is BSD-3-Clause-Clear, ideas only, see
//! `THIRD_PARTY.md`). The quarter-sample frame's other reduced precisions
//! (four and eight samples) are not coded.
//!
//! Cost (`av2.flex_mv` 1, callgrind, 12 frames 720p medium CBR 600):
//! about 270 instructions per whole-sample NEWMV vector the engine prices
//! and 730 per coded NEWMV block, 0.39 % of the encode on
//! `crowd_mot17_09` and 0.13 % on `lowlight_city_night`; nothing for other
//! vectors and modes beyond a grid test.

use super::pixels::PredictionError;
use super::{BlockCoder, InterBlock, LUMA_WHOLE_SAMPLE, Signal, choose_signalling};
use crate::motion::{self, MvPrecision};
use crate::mv_refs::{Candidates, InterMode, MAX_STACK, mode_bits};
use nc_common::decode::Result;
use nc_common::{Picture, Source};
use std::cell::OnceCell;

/// How NEWMV blocks choose their precision in a sequence with flexible MV
/// resolution (`av2.flex_mv`, `av2.flex_mv_min_mvd`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FlexMvSearch {
    /// A whole-sample vector codes its difference at whole samples where
    /// that costs fewer bits (exact: the same prediction).
    pub whole_sample: bool,
    /// A fractional vector is also tried rounded to whole samples, by
    /// prediction error plus λ times its bits against the vector, where
    /// its quarter-sample difference is at least this many whole samples
    /// long (|row| + |column|); `None` never. Not adopted: a replayed
    /// coding (`Av2LeafChoices`) does not keep which vector won, so a replay
    /// may choose again with the first winner's filter.
    pub rounded_min_mvd: Option<f32>,
}

/// A block's DRL entries prepared once for pricing whole-sample NEWMV
/// differences: each predictor rounded to whole samples (any entry may
/// serve, odd eighth-sample projections included) with its mode and DRL
/// bits. The engine prices every whole-sample vector it searches against
/// one table per block, built at the first such vector (blocks that price
/// none never build it); nothing is rounded or looked up per vector.
#[derive(Debug, Clone)]
pub(crate) struct WholeSamplePredictors {
    candidates: Candidates,
    entries: OnceCell<[((i32, i32), f32); MAX_STACK]>,
}

impl WholeSamplePredictors {
    pub(crate) fn new(candidates: Candidates) -> Self {
        Self {
            candidates,
            entries: OnceCell::new(),
        }
    }

    fn entries(&self) -> &[((i32, i32), f32)] {
        let candidates = self.candidates;
        let count = candidates.derived().len();
        let entries = self.entries.get_or_init(|| {
            let mut entries = [((0, 0), 0.0); MAX_STACK];
            for (index, entry) in entries[..count].iter_mut().enumerate() {
                *entry = (
                    motion::predictor_at(candidates.vectors[index], MvPrecision::Integer),
                    mode_bits(candidates, InterMode::New, index),
                );
            }
            entries
        });
        &entries[..count]
    }

    /// The DRL entry a whole-sample difference of `mv` (eighths) codes
    /// most cheaply from and its approximate bits (mode, DRL and
    /// difference); `None` where that difference is beyond the coded range
    /// ([`motion::MAX_COMPONENT`], reached only by vectors far off their
    /// predictors in very wide pictures).
    pub(crate) fn cheapest(&self, mv: (i32, i32)) -> Option<(usize, f32)> {
        let prices = motion::ComponentPrices::at(MvPrecision::Integer);
        let mut best: Option<(usize, f32)> = None;
        let entries = self.entries();
        for (index, &(predictor, bits)) in entries.iter().enumerate() {
            let total = bits + prices.difference(mv, predictor);
            if best.is_none_or(|(_, least)| total < least) {
                best = Some((index, total));
            }
        }
        let (index, bits) = best?;
        let predictor = entries[index].0;
        let codable = |delta: i32| delta.abs() <= motion::MAX_COMPONENT;
        (codable(mv.0 - predictor.0) && codable(mv.1 - predictor.1)).then_some((index, bits))
    }
}

impl BlockCoder {
    /// `single` (a NEWMV block at the engine's vector, predicted into
    /// `self.prediction` with errors `single_sse`) coded at the precision
    /// [`FlexMvSearch`] prefers, with its prediction in `self.prediction`
    /// and its errors.
    pub(super) fn choose_precision(
        &mut self,
        single: InterBlock,
        single_sse: PredictionError,
        search: FlexMvSearch,
        (source, reference): (&Source<'_>, &Picture),
    ) -> Result<(InterBlock, PredictionError)> {
        let Signal::Single { mv, candidates, .. } = single.signal else {
            return Ok((single, single_sse));
        };
        if MvPrecision::Integer.holds(mv) {
            let block = if search.whole_sample {
                self.cheaper_whole_sample(single)
            } else {
                single
            };
            return Ok((block, single_sse));
        }
        let Some(min_mvd) = search.rounded_min_mvd else {
            return Ok((single, single_sse));
        };
        // Speed heuristic (`av2.flex_mv_min_mvd`): a short difference
        // saves few bits at whole samples, so the rounded vector's
        // prediction is not paid for. Safe: the engine's vector stands.
        // Measured on the first (unoptimised) version only, medium fast loop
        // 2026-12-20: min 1 against 0, dJ -0.83 % against -0.97 %,
        // instructions +0.09 % against +0.52 % (not fairly tested).
        if quarter_difference_samples(&single) < min_mvd {
            return Ok((single, single_sse));
        }
        let rounded = motion::round_to(mv, MvPrecision::Integer);
        // The rounded vector may be a DRL entry or zero, coded without a
        // difference; `None` only for a vector out of the stored range.
        let Some((mode, index)) = choose_signalling(candidates, rounded) else {
            return Ok((single, single_sse));
        };
        let (x, y, size) = (single.x, single.y, single.size);
        let filter_context = self.filter_context_of((x, y), size, mode);
        let single_cost = self.prediction_cost(&single, single_sse.sse)?;
        std::mem::swap(&mut self.prediction, &mut self.skip_prediction);
        let (filter, rounded_sse) =
            self.predict_inter(reference, source, (x, y), size, rounded, filter_context)?;
        let mut block = InterBlock {
            filter,
            signal: Signal::Single {
                mv: rounded,
                mode,
                index,
                candidates,
                filter_context,
                precision: MvPrecision::Quarter,
            },
            ..single
        };
        if mode == InterMode::New {
            block = self.cheaper_whole_sample(block);
        }
        if self.prediction_cost(&block, rounded_sse.sse)? < single_cost {
            self.record_filter(&block);
            return Ok((block, rounded_sse));
        }
        std::mem::swap(&mut self.prediction, &mut self.skip_prediction);
        self.record_filter(&single);
        Ok((single, single_sse))
    }

    /// The NEWMV block `block` at a whole-sample vector coded at whole
    /// samples (from its cheapest DRL entry) where that costs fewer bits
    /// than at quarter samples, else as it is. Only the DRL index, the
    /// precision symbols and the difference differ between the two, so
    /// those alone are priced (the difference approximately, as the
    /// engine prices it; the precision symbols with the tile's live
    /// models), without trial writes of the block.
    pub(super) fn cheaper_whole_sample(&self, block: InterBlock) -> InterBlock {
        let Signal::Single {
            mv,
            index,
            candidates,
            ..
        } = block.signal
        else {
            return block;
        };
        let Some((whole_index, whole_bits)) = WholeSamplePredictors::new(candidates).cheapest(mv)
        else {
            return block;
        };
        let context = self.state.precision_context(block.x, block.y, block.size);
        let precision_bits = |precision| motion::precision_bits(&self.writer, context, precision);
        let quarter_bits = mode_bits(candidates, InterMode::New, index)
            + motion::difference_bits(mv, candidates.vectors[index])
            + precision_bits(MvPrecision::Quarter);
        if whole_bits + precision_bits(MvPrecision::Integer) < quarter_bits {
            whole_sample_block(block, whole_index)
        } else {
            block
        }
    }

    /// Record the filter of the chosen block for a replayed coding, once
    /// the precision search has predicted with two vectors.
    fn record_filter(&mut self, block: &InterBlock) {
        if let Signal::Single {
            filter_context: Some(_),
            ..
        } = block.signal
        {
            self.leaf_choices.coded_filter(block.filter);
        }
    }
}

/// `block` (a NEWMV block at a whole-sample vector) coded at whole samples
/// from DRL entry `index`.
pub(super) fn whole_sample_block(block: InterBlock, index: usize) -> InterBlock {
    let Signal::Single {
        mv,
        mode,
        candidates,
        filter_context,
        ..
    } = block.signal
    else {
        return block;
    };
    InterBlock {
        signal: Signal::Single {
            mv,
            mode,
            index,
            candidates,
            filter_context,
            precision: MvPrecision::Integer,
        },
        ..block
    }
}

/// The length (|row| + |column|, whole samples) of the quarter-sample
/// difference `block` codes: the bits a whole-sample one can save grow
/// with it.
fn quarter_difference_samples(block: &InterBlock) -> f32 {
    let Signal::Single {
        mv,
        index,
        candidates,
        ..
    } = block.signal
    else {
        return 0.0;
    };
    let predictor = candidates.vectors[index];
    ((mv.0 - predictor.0).abs() + (mv.1 - predictor.1).abs()) as f32 / LUMA_WHOLE_SAMPLE as f32
}
