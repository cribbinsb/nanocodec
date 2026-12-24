//! Blocks that average a frame's two references: the pairs of a block's
//! compound list, the signalling and price of any pair of vectors, and the
//! coding of the pair the engine chose.
//!
//! Only pictures shown between their two references have such blocks
//! ([`super::CoderOptions::compound`], AVM `reference_select`). A block
//! takes one of two syntaxes: a compound mode (`NEAR_NEARMV`,
//! `NEAR_NEWMV`, `NEW_NEARMV`, `GLOBAL_GLOBALMV`, `NEW_NEWMV`; AVM
//! `read_inter_compound_mode`), or skip mode, one flag and a list index,
//! which predicts with `MULTITAP_SHARP` whatever the frame's filter.

use super::inter_search::skip_mode_block;
use super::pixels::{PredictionError, plane_origin, prediction_distortion};
use super::{
    BlockCoder, CHROMA_WHOLE_SAMPLE, IS_INTER, InterBlock, LUMA, PRIMARY_RANK,
    RANDOM_SKIP_MODE_CHANCE, SINGLE_REF, SKIP_MODE_FILTER, Signal, codable_pair, is_quarter_sample,
};
use crate::interp_filter::{self, FrameFilter};
use crate::motion::{self, MvPrecision};
use crate::mv_refs::{
    self, Candidates, Pair, PairCandidates, PairMode, PairRates, PairSignal, SKIP_MODE,
};
use crate::prediction::InterpFilter;
use nc_common::decode::Result;
use nc_common::{Picture, PlaneIndex, Source};
use nc_encoder::symbol_cost::symbol_bits;

/// The reference rank of a pair's second vector.
const SECOND_RANK: u8 = 1;
/// AVM `default_comp_inter_cdf` (inverse): whether a block has two
/// references, by [`crate::block_state::BlockState::compound_context`].
const COMPOUND: [[u16; 2]; 5] = [[5844, 0], [7768, 0], [14819, 0], [19187, 0], [25734, 0]];

/// The key of a cached luma average ([`BlockCoder::cache_pair_luma`]).
#[derive(Debug, Clone, Copy)]
pub(super) struct CachedPair {
    block: ((usize, usize), usize),
    pair: Pair,
    filter: InterpFilter,
}

impl CachedPair {
    /// Whether these are `block`'s samples at `pair` with `filter`: every
    /// filter copies whole-sample vectors alike.
    fn predicts(&self, block: ((usize, usize), usize), pair: Pair, filter: InterpFilter) -> bool {
        self.block == block
            && self.pair == pair
            && (self.filter == filter || is_whole(pair.0) && is_whole(pair.1))
    }
}

/// What prices one block's vector pairs, read from the models once for the
/// many pairs the engine asks about.
#[derive(Debug, Clone, Copy)]
pub(super) struct PairPrices {
    block: ((usize, usize), usize),
    candidates: PairCandidates,
    /// Each reference's own list.
    singles: [Candidates; 2],
    rates: PairRates,
    /// The symbols before a compound mode.
    type_bits: f32,
    /// The precision symbol of a block with a coded difference.
    precision_bits: f32,
    /// The skip-mode flag; `None` where the frame has no skip mode.
    skip_mode_bits: Option<f32>,
}

impl PairPrices {
    /// The cheapest compound mode for `pair` and its bits; `None` where
    /// none expresses it.
    fn cheapest(&self, pair: Pair) -> Option<(PairSignal, f32)> {
        if !codable_pair(pair) {
            return None;
        }
        let mut best: Option<(PairSignal, f32)> = None;
        let mut offer = |mode: PairMode, indices: [usize; 2], entries: Pair, difference: f32| {
            let signal = PairSignal {
                mode,
                indices,
                entries,
            };
            let bits = self.rates.bits(signal) + difference;
            if best.is_none_or(|(_, least)| bits < least) {
                best = Some((signal, bits));
            }
        };
        if pair == ((0, 0), (0, 0)) {
            offer(PairMode::GlobalGlobal, [0; 2], pair, 0.0);
        }
        let [first_list, second_list] = &self.singles;
        let near = [
            first_list.derived().iter().position(|&mv| mv == pair.0),
            second_list.derived().iter().position(|&mv| mv == pair.1),
        ];
        let difference = |vector, predictor| {
            is_quarter_sample(predictor)
                .then(|| self.precision_bits + motion::difference_bits(vector, predictor))
        };
        match near {
            [Some(first), Some(second)] => {
                offer(PairMode::NearNear, [first, second], pair, 0.0);
            }
            [Some(first), None] => {
                for (index, &entry) in second_list.derived().iter().enumerate() {
                    if let Some(bits) = difference(pair.1, entry) {
                        offer(PairMode::NearNew, [first, index], (pair.0, entry), bits);
                    }
                }
            }
            [None, _] => {
                for (index, &entry) in self.listed().iter().enumerate() {
                    let Some(first_bits) = difference(pair.0, entry.0) else {
                        continue;
                    };
                    if entry.1 == pair.1 {
                        offer(PairMode::NewNear, [index; 2], entry, first_bits);
                    } else if let Some(second_bits) = difference(pair.1, entry.1) {
                        let bits = first_bits + second_bits - self.precision_bits;
                        offer(PairMode::NewNew, [index; 2], entry, bits);
                    }
                }
            }
        }
        best
    }

    /// The derived entries of the compound list.
    fn listed(&self) -> &[Pair] {
        &self.candidates.pairs[..usize::from(self.candidates.count)]
    }

    /// The skip-mode entry that names `pair`.
    fn skip_entry(&self, pair: Pair) -> Option<usize> {
        self.listed()
            .iter()
            .position(|&entry| entry == pair)
            .filter(|_| codable_pair(pair))
    }
}

impl BlockCoder {
    /// Whether this frame's blocks may average its two references.
    fn averages_references(&self) -> bool {
        self.options.compound
    }

    /// The `skip_mode` and compound flags of a block that takes neither, and
    /// its single-reference symbols, at the live models: with three ways to
    /// use two references these adapt far from their defaults, and singles
    /// are priced against pairs.
    pub(super) fn single_type_bits(&self, (x, y): (usize, usize), size: usize) -> f32 {
        let single = self.state.single_reference_context(x, y, size);
        let writer = &self.writer;
        self.two_reference_bits((x, y), size, false)
            + symbol_bits(
                &writer.current(&SINGLE_REF[single][0], |m| &m.single_ref[single][0]),
                usize::from(self.reference == PRIMARY_RANK),
            )
    }

    /// The bits of the symbols that say a block averages both references
    /// (`compound`) or predicts from one of them.
    fn two_reference_bits(&self, (x, y): (usize, usize), size: usize, compound: bool) -> f32 {
        let writer = &self.writer;
        let inter = self.state.intra_inter_context(x, y, size);
        let context = self.state.compound_context(x, y, size);
        self.skip_mode_flag_bits((x, y), size, false).unwrap_or(0.0)
            + symbol_bits(&writer.current(&IS_INTER[inter], |m| &m.is_inter[inter]), 1)
            + symbol_bits(
                &writer.current(&COMPOUND[context], |m| &m.compound[context]),
                usize::from(compound),
            )
    }

    /// The bits of the block's `skip_mode` flag at `taken`, in a frame with
    /// skip mode.
    fn skip_mode_flag_bits(&self, (x, y): (usize, usize), size: usize, taken: bool) -> Option<f32> {
        self.options.skip_mode?;
        let context = self.state.skip_mode_context(x, y, size);
        let model = self
            .writer
            .current(&SKIP_MODE[context], |m| &m.skip_mode[context]);
        Some(symbol_bits(&model, usize::from(taken)))
    }

    /// The compound list and prices of the block of side `size` at
    /// `(x, y)`, built once and kept until a block is coded.
    fn pair_prices(&mut self, (x, y): (usize, usize), size: usize) -> Result<&PairPrices> {
        let block = ((x, y), size);
        if !matches!(&self.pair_prices, Some(prices) if prices.block == block) {
            self.pair_prices = Some(self.price_pairs((x, y), size)?);
        }
        Ok(self.pair_prices.as_ref().expect("just priced"))
    }

    /// [`Self::pair_prices`], from the neighbours and the models.
    fn price_pairs(&self, (x, y): (usize, usize), size: usize) -> Result<PairPrices> {
        let motion = &self.state.motion;
        let candidates = motion.pair_candidates(x, y, size)?;
        let precision_bits = self.options.flex_mv.map_or(0.0, |_| {
            let context = self.state.precision_context(x, y, size);
            motion::precision_bits(&self.writer, context, MvPrecision::Quarter)
        });
        Ok(PairPrices {
            block: ((x, y), size),
            candidates,
            singles: [
                motion.candidates_for(x, y, size, PRIMARY_RANK)?,
                motion.candidates_for(x, y, size, SECOND_RANK)?,
            ],
            rates: PairRates::new(&self.writer, &candidates, motion.is_symmetric()),
            type_bits: self.two_reference_bits((x, y), size, true),
            precision_bits,
            skip_mode_bits: self.skip_mode_flag_bits((x, y), size, true),
        })
    }

    /// Bits of averaging the block's predictions at `pair`: its cheapest
    /// compound mode, or skip mode where it lists the pair; infinite where
    /// neither expresses it.
    /// # Errors
    /// Propagates candidate errors.
    pub fn pair_bits(&mut self, position: (usize, usize), size: usize, pair: Pair) -> Result<f32> {
        let prices = self.pair_prices(position, size)?;
        let coded = prices
            .cheapest(pair)
            .map_or(f32::INFINITY, |(_, bits)| prices.type_bits + bits);
        let skip = prices.skip_mode_bits.zip(prices.skip_entry(pair));
        let max_drl_bits = prices.candidates.max_drl_bits;
        Ok(skip.map_or(coded, |(flag, index)| {
            coded.min(flag + mv_refs::skip_drl_bits(&self.writer, max_drl_bits, index))
        }))
    }

    /// The pairs of the block that code no difference, for the engine to
    /// rank: the first `ranked` of its compound list, which skip mode names,
    /// the first vectors of the two single-reference lists together
    /// (`NEAR_NEARMV`), and the zero pair.
    /// # Errors
    /// Propagates candidate errors.
    pub fn listed_pairs(
        &mut self,
        position: (usize, usize),
        size: usize,
        ranked: usize,
        out: &mut Vec<Pair>,
    ) -> Result<()> {
        let prices = self.pair_prices(position, size)?;
        let listed = prices.listed();
        out.extend(&listed[..ranked.min(listed.len())]);
        let [first, second] = prices.singles.map(|list| list.vectors[0]);
        for pair in [(first, second), ((0, 0), (0, 0))] {
            if !out.contains(&pair) {
                out.push(pair);
            }
        }
        Ok(())
    }

    /// Code the block of side `size` at `position` as the average of
    /// `references` at `pair` (eighth-pel luma) into `recon`, as
    /// [`Self::encode_inter`] codes one vector.
    /// # Errors
    /// Propagates prediction and syntax errors.
    pub fn encode_pair(
        &mut self,
        position: (usize, usize),
        size: usize,
        pair: Pair,
        source: &Source<'_>,
        references: [&Picture; 2],
        recon: &mut Picture,
    ) -> Result<()> {
        debug_assert!(self.averages_references());
        self.state.check_order(position.0, position.1)?;
        self.leaf_choices.begin_block();
        self.inter_chroma_q9 = None;
        // What was kept for a single-reference prediction of this block.
        self.armed_skip = None;
        self.cached_luma = None;
        self.planned_luma = None;
        let predicted = self.predict_pair(position, size, pair, source, references);
        self.cached_pair = None;
        let predicted = predicted?;
        self.code_predicted(predicted, source, recon)
    }

    /// The block's signalling with its prediction in `self.prediction` and
    /// that prediction's errors: a compound mode or, where it costs less by
    /// error plus λ · bits, skip mode. Random-decision blocks take skip
    /// mode, with any entry, by chance.
    fn predict_pair(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        pair: Pair,
        source: &Source<'_>,
        references: [&Picture; 2],
    ) -> Result<(InterBlock, PredictionError)> {
        let prices = self.pair_prices((x, y), size)?;
        let candidates = prices.candidates;
        let (signal, _) = prices
            .cheapest(pair)
            .expect("the engine averages only pairs that were priced as codable");
        let listed_entry = prices.skip_entry(pair);
        let filter_context = (self.options.filter == FrameFilter::Switchable
            && signal.mode != PairMode::GlobalGlobal)
            .then(|| {
                interp_filter::COMPOUND_CONTEXT
                    + self.state.filter_context(x, y, size, PRIMARY_RANK)
            });
        let coded = InterBlock {
            x,
            y,
            size,
            filter: self.pair_filter(filter_context),
            reference: PRIMARY_RANK,
            signal: Signal::Pair {
                pair,
                signal,
                mode_context: candidates.mode_context,
                max_drl_bits: candidates.max_drl_bits,
                filter_context,
            },
        };
        let entry = match self.random.as_mut() {
            _ if self.options.skip_mode.is_none() => None,
            Some(random) => random
                .chance(RANDOM_SKIP_MODE_CHANCE)
                .then(|| random.below(u64::from(candidates.max_drl_bits) + 1) as usize)
                .filter(|&index| codable_pair(candidates.pair(index))),
            None => listed_entry,
        };
        let Some(entry) = entry else {
            let errors = self.predict_average(&coded, pair, source, references)?;
            return Ok((coded, errors));
        };
        let skip = skip_mode_block(&coded, &candidates, entry);
        let errors = self.predict_skip_mode(&skip, source, references)?;
        // Speed (exact): the sharp filter's samples are every filter's at
        // whole-sample vectors, so the bits alone decide.
        let same_samples = coded.filter == SKIP_MODE_FILTER || is_whole(pair.0) && is_whole(pair.1);
        let keeps_skip = self.random.is_some()
            || if same_samples {
                self.skipped_bits(&skip)? <= self.skipped_bits(&coded)?
            } else {
                let coded_errors = self.predict_average(&coded, pair, source, references)?;
                let skip_cost = self.prediction_cost(&skip, errors.sse)?;
                if self.prediction_cost(&coded, coded_errors.sse)? < skip_cost {
                    return Ok((coded, coded_errors));
                }
                true
            };
        std::mem::swap(&mut self.prediction, &mut self.skip_prediction);
        Ok((if keeps_skip { skip } else { coded }, errors))
    }

    /// The filter of a block averaging both references: the frame's; in a
    /// switchable frame regular, the one the engine ranked it with, without
    /// a search.
    fn pair_filter(&mut self, filter_context: Option<usize>) -> InterpFilter {
        match (self.options.filter, filter_context) {
            (FrameFilter::Fixed(filter), _) => filter,
            (FrameFilter::Switchable, None) => interp_filter::UNCODED,
            (FrameFilter::Switchable, Some(_)) => {
                let filter = self
                    .random
                    .as_mut()
                    .map_or(InterpFilter::Regular, |random| {
                        let filters = &InterpFilter::SWITCHABLE;
                        filters[random.below(filters.len() as u64) as usize]
                    });
                self.leaf_choices.coded_filter(filter);
                filter
            }
        }
    }

    /// Predict every plane of `block` at `pair` into `self.prediction`,
    /// returning the errors.
    fn predict_average(
        &mut self,
        block: &InterBlock,
        pair: Pair,
        source: &Source<'_>,
        references: [&Picture; 2],
    ) -> Result<PredictionError> {
        let (x, y, size) = (block.x, block.y, block.size);
        let mut planes = std::mem::take(&mut self.prediction);
        let predicted =
            self.average_planes((x, y), size, pair, block.filter, references, &mut planes);
        self.prediction = planes;
        predicted?;
        Ok(prediction_distortion(
            &self.quantizer.dsp,
            source,
            (x, y),
            size,
            &self.prediction,
            None,
        ))
    }

    /// The average of `references` at `pair` with `filter`, every plane, into
    /// `planes`: luma from the engine's ranking where it kept these samples
    /// ([`Self::cache_pair_luma`]).
    pub(super) fn average_planes(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        pair: Pair,
        filter: InterpFilter,
        references: [&Picture; 2],
        planes: &mut [Vec<u8>; 3],
    ) -> Result<()> {
        let kept = self
            .cached_pair
            .is_some_and(|cached| cached.predicts(((x, y), size), pair, filter));
        for (plane, index) in PlaneIndex::ALL.into_iter().enumerate() {
            let subsample = u8::from(plane != 0);
            let side = size >> subsample;
            let samples = &mut planes[plane];
            if plane == LUMA && kept {
                samples.clear();
                samples.extend_from_slice(&self.cached_luma_samples);
                if !cfg!(debug_assertions) {
                    continue;
                }
            }
            samples.resize(side * side, 0);
            crate::prediction::predict_compound(
                &self.quantizer.dsp,
                filter,
                references.map(|picture| picture.plane(index)),
                plane_origin(plane, (x, y)),
                [pair.0, pair.1],
                subsample,
                &mut self.compound,
                samples,
            )?;
            debug_assert!(plane != LUMA || !kept || *samples == self.cached_luma_samples);
        }
        Ok(())
    }

    /// Keep the engine's exact luma average of the block of side `size` at
    /// `position` at `pair`, ranked with `filter` (tightly packed), for the
    /// block's coding, as [`Self::cache_luma`] keeps one reference's.
    pub fn cache_pair_luma(
        &mut self,
        position: (usize, usize),
        size: usize,
        pair: Pair,
        filter: InterpFilter,
        samples: &[u8],
    ) {
        self.cached_luma_samples.clear();
        self.cached_luma_samples.extend_from_slice(samples);
        self.cached_luma = None;
        self.cached_pair = Some(CachedPair {
            block: (position, size),
            pair,
            filter,
        });
    }

    /// The flag that a block has two references, where the frame's blocks
    /// may (AVM `read_block_reference_mode`; every block here is at least
    /// 8×8, the least that codes it).
    pub(super) fn write_compound_flag(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        compound: bool,
    ) -> Result<()> {
        if !self.averages_references() {
            return Ok(());
        }
        let context = self.state.compound_context(x, y, size);
        self.writer
            .model(usize::from(compound), &COMPOUND[context], |m| {
                &mut m.compound[context]
            })
    }

    /// The mode, list indices and coded differences of a compound block
    /// (AVM `read_inter_block_mode_info`): both differences' magnitudes,
    /// then their signs. A frame with two references names no others, so
    /// the references themselves need no symbol.
    pub(super) fn write_pair(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        (pair, signal): (Pair, PairSignal),
        (mode_context, max_drl_bits): (u8, u8),
    ) -> Result<()> {
        let symmetric = self.state.motion.is_symmetric();
        signal.write(&mut self.writer, (mode_context, max_drl_bits), symmetric)?;
        let new = signal.mode.new_vectors();
        if signal.mode.has_difference() && self.options.flex_mv.is_some() {
            let context = self.state.precision_context(x, y, size);
            motion::write_precision(&mut self.writer, context, MvPrecision::Quarter)?;
        }
        let difference = |vector: (i32, i32), predictor: (i32, i32)| {
            (vector.0 - predictor.0, vector.1 - predictor.1)
        };
        let differences = [
            new.has(0).then(|| difference(pair.0, signal.entries.0)),
            new.has(1).then(|| difference(pair.1, signal.entries.1)),
        ];
        for &difference in differences.iter().flatten() {
            motion::write_magnitude(&mut self.writer, difference, MvPrecision::Quarter)?;
        }
        for &difference in differences.iter().flatten() {
            motion::write_signs(&mut self.writer, difference)?;
        }
        Ok(())
    }
}

/// Whether a vector is whole-sample in every plane.
fn is_whole(mv: (i32, i32)) -> bool {
    mv.0 % CHROMA_WHOLE_SAMPLE == 0 && mv.1 % CHROMA_WHOLE_SAMPLE == 0
}
