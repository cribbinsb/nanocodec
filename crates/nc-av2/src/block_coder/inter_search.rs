//! Inter mode search: the skip mode and its ranking, the best inter coding
//! and its trial costs, and the final skip decisions.

use super::flex_mv::{WholeSamplePredictors, whole_sample_block};
use super::pixels::{
    PredictionError, copy_chroma_levels, plane_origin, prediction_distortion, sse, store,
    store_block, transfer_chroma_reconstruction,
};
use super::{
    BlockCoder, CHROMA_WHOLE_SAMPLE, Coded, InterBlock, LUMA, MotionSyntax, PRIMARY_RANK,
    Quantisation, RANDOM_SKIP_CHANCE, RANDOM_SKIP_MODE_CHANCE, RANDOM_WHOLE_SAMPLE_CHANCE,
    SKIP_ESTIMATE_AREA, SKIP_MODE_FILTER, Signal, block_edges, choose_signalling, codable_pair,
    kept_engine_mv, skipped_layout,
};
use crate::block_state::BlockInfo;
use crate::interp_filter;
use crate::interp_filter::FrameFilter;
use crate::intra_modes::Mode;
use crate::motion::MvPrecision;
use crate::mv_refs::{self, InterMode};
use crate::pre_tx_skip::LumaBlock;
use crate::tx_partition::Layout;
use crate::tx_type::TxType;
use nc_common::decode::Result;
use nc_common::{Picture, PlaneIndex, PlaneView, Source};

impl BlockCoder {
    /// Code an inter block of side `size` predicted with `mv` (row, column;
    /// eighth-pel luma) into `recon`, choosing the transform layout and
    /// dropping the residual when that is cheaper.
    /// # Errors
    /// Propagates prediction and syntax errors.
    pub fn encode_inter(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        mv: (i32, i32),
        source: &Source<'_>,
        reference: &Picture,
        recon: &mut Picture,
    ) -> Result<()> {
        self.state.check_order(x, y)?;
        self.leaf_choices.begin_block();
        self.inter_chroma_q9 = None;
        if self.armed_skip.take() == Some(((x, y), mv)) {
            return self.code_armed_skip((x, y), size, mv);
        }
        let predicted = self.predict_block((x, y), size, mv, source, reference)?;
        self.code_predicted(predicted, source, recon)
    }

    /// Code the inter block predicted in `self.prediction`, whose planes'
    /// errors are given with it, into `recon`.
    pub(super) fn code_predicted(
        &mut self,
        (block, plane_sse): (InterBlock, PredictionError),
        source: &Source<'_>,
        recon: &mut Picture,
    ) -> Result<()> {
        let (x, y, size) = (block.x, block.y, block.size);
        let skipped = plane_sse[LUMA] + self.weighted_chroma(plane_sse[1] + plane_sse[2]);
        let random_skip = self.random.as_mut().map(|r| r.chance(RANDOM_SKIP_CHANCE));
        // Speed heuristic (`av2.skip_estimate`): a prediction error this
        // small decides skip without residual trials or rate estimates. Most
        // P blocks end up skipped (69% / 72% / 85% of 16 / 32 / 64 blocks
        // over four clips) after paying for full coding; this settles the
        // clearest of them. Not exact: a few blocks that would have coded a
        // residual are skipped. At the default 4: P instructions -5.2%,
        // J_real proxy-6 -2.4% (quality +0.5% full / +0.8% low).
        // The summed error hides a chroma-only change (still luma, chroma
        // weighed at a fraction of luma: a chroma ramp 5 levels behind and a
        // chroma pan frozen 3 inputs in 4 at faster, `nc-cli` test
        // `static_chroma_veto`), so the estimate settles a block only where
        // the coder would itself take both chroma residuals as zero levels
        // without a transform; any other block goes to the trials, which
        // reuse the verdicts reached here.
        let mut chroma_verdicts = [None; 2];
        let estimated_skip = random_skip.is_none()
            && !self.lossless()
            && self.options.skip_estimate.is_some_and(|per_unit| {
                (skipped as f64)
                    < f64::from(per_unit) * self.lambda() * (size * size) as f64
                        / SKIP_ESTIMATE_AREA
            })
            && self.chroma_zero_as_coded((x, y), size, source, plane_sse, &mut chroma_verdicts);
        let best = if random_skip == Some(true) || estimated_skip {
            None
        } else {
            // Only the residual trials use the pre-transform skip test (its
            // zero test runs 8x8 variances over the whole block): blocks
            // settled above never pay for it.
            let luma_skipped = random_skip.is_none()
                && self.skips_luma_before_transform((x, y), size, source, plane_sse[LUMA]);
            self.best_inter_coding(
                &block,
                source,
                random_skip.is_some(),
                (plane_sse, luma_skipped, chroma_verdicts),
            )?
        };
        let best = match best {
            Some((cost, coded, layout))
                if self.beats_skip(&block, cost, skipped, random_skip)? =>
            {
                Some((coded, layout))
            }
            Some((_, coded, _)) => {
                self.recycle(coded);
                None
            }
            None => None,
        };
        let keep_zero = random_skip.is_some();
        let chosen = self.finish_inter_coding(best, (x, y), source, keep_zero)?;
        self.record_inter(
            &block,
            chosen.as_ref().map(|(coded, layout)| (coded, *layout)),
        )?;
        match chosen {
            Some((coded, _)) => {
                store_block(&self.quantizer.dsp, recon, (x, y), size, &coded);
                self.recycle(coded);
            }
            None => {
                for (plane, index) in PlaneIndex::ALL.into_iter().enumerate() {
                    let side = size >> usize::from(plane != 0);
                    store(
                        &self.quantizer.dsp,
                        recon,
                        index,
                        plane_origin(plane, (x, y)),
                        side,
                        &self.prediction[plane],
                    );
                }
            }
        }
        Ok(())
    }

    /// Write the inter block `block` with its residual `chosen` (`None`:
    /// skipped) and record the state later blocks read from it: its leaf
    /// choices, delta-q, deblocking edges, block info and motion.
    pub(super) fn record_inter(
        &mut self,
        block: &InterBlock,
        chosen: Option<(&Coded, Layout)>,
    ) -> Result<()> {
        let (x, y, size) = (block.x, block.y, block.size);
        self.write_inter(block, chosen, MotionSyntax::Written)?;
        let skip = chosen.is_none();
        if let Some((coded, layout)) = chosen {
            self.leaf_choices.coded_layout(layout);
            coded.note_in(layout, &mut self.trial_summaries);
        }
        self.leaf_choices.end_block();
        self.last_inter_skipped = skip;
        // The kept coding's facts: one vector into the primary rank, and
        // the coded planes.
        let inter = match block.signal {
            Signal::Single { mv, .. } => nc_encoder::KeptInter {
                primary: block.reference == PRIMARY_RANK,
                mv: kept_engine_mv(mv),
            },
            Signal::Skip { pair, .. } | Signal::Pair { pair, .. } => nc_encoder::KeptInter {
                primary: false,
                mv: kept_engine_mv(pair.0),
            },
        };
        let residual = |planes: &[usize]| {
            chosen.is_some_and(|(coded, _)| planes.iter().any(|&p| !coded.plane_is_zero(p)))
        };
        let kept = nc_encoder::KeptLeaf {
            inter: Some(inter),
            luma_residual: residual(&[LUMA]),
            chroma_residual: residual(&[1, 2]),
        };
        self.kept_leaf = Some(((x, y), kept));
        self.commit_delta_q(size, skip);
        let layout = chosen.map_or_else(
            || skipped_layout(size.ilog2(), self.lossless()),
            |(_, layout)| layout,
        );
        self.state
            .edges
            .record(block_edges((x, y), self.quantizer.qindex, layout, skip));
        self.record_block(
            x,
            y,
            size,
            BlockInfo {
                is_inter: true,
                skip,
                luma_mode: Mode::Dc,
                filter: Some(block.filter),
                skip_mode: matches!(block.signal, Signal::Skip { .. }),
                reference: block.reference,
                compound: !matches!(block.signal, Signal::Single { .. }),
                chroma_mode: Mode::Dc,
                coarse_mv: matches!(
                    block.signal,
                    Signal::Single {
                        precision: MvPrecision::Integer,
                        ..
                    }
                ),
            },
        );
        self.state.motion.commit_motion(x, y, size, block.motion())
    }

    /// The signalling of the inter block of side `size` at `(x, y)` that
    /// the engine gave the vector `mv`, its prediction in `self.prediction`
    /// and each plane's prediction error: the vector's single-reference
    /// signalling, or skip mode where that predicts more cheaply
    /// ([`Self::choose_skip_mode`]).
    fn predict_block(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        mv: (i32, i32),
        source: &Source<'_>,
        reference: &Picture,
    ) -> Result<(InterBlock, PredictionError)> {
        let reference_rank = self.reference;
        let candidates = self.candidates(x, y, size)?;
        // A vector no predictor can express (only possible beside a
        // projected odd eighth-sample predictor, `choose_signalling`) is
        // replaced by the always-expressible zero vector.
        let (mv, (mode, index)) = match choose_signalling(candidates, mv) {
            Some(signal) => (mv, signal),
            None => ((0, 0), (InterMode::Global, 0)),
        };
        let filter_context = self.filter_context_of((x, y), size, mode);
        let (filter, plane_sse) =
            self.predict_inter(reference, source, (x, y), size, mv, filter_context)?;
        let single = InterBlock {
            x,
            y,
            size,
            filter,
            reference: reference_rank,
            signal: Signal::Single {
                mv,
                mode,
                index,
                candidates,
                filter_context,
                precision: MvPrecision::Quarter,
            },
        };
        let (single, plane_sse) = match self.options.flex_mv {
            Some(search) if mode == InterMode::New => match self.random.as_mut() {
                // The syntax stress test codes a whole-sample vector at
                // either precision by chance.
                Some(random) => {
                    let whole =
                        MvPrecision::Integer.holds(mv) && random.chance(RANDOM_WHOLE_SAMPLE_CHANCE);
                    let cheapest = WholeSamplePredictors::new(candidates).cheapest(mv);
                    let block = match cheapest {
                        Some((index, _)) if whole => whole_sample_block(single, index),
                        _ => single,
                    };
                    (block, plane_sse)
                }
                None => self.choose_precision(single, plane_sse, search, (source, reference))?,
            },
            _ => (single, plane_sse),
        };
        Ok(
            match self.choose_skip_mode(&single, plane_sse, source, reference)? {
                Some(chosen) => {
                    std::mem::swap(&mut self.prediction, &mut self.skip_prediction);
                    chosen
                }
                None => (single, plane_sse),
            },
        )
    }

    /// The context a single-reference block of side `size` at `(x, y)`
    /// signalled with `mode` codes its filter in; `None` where it codes
    /// none (a fixed-filter frame, or a mode that codes no filter).
    pub(super) fn filter_context_of(
        &self,
        (x, y): (usize, usize),
        size: usize,
        mode: InterMode,
    ) -> Option<usize> {
        (self.options.filter == FrameFilter::Switchable && interp_filter::is_coded(mode))
            .then(|| self.state.filter_context(x, y, size, self.reference))
    }

    /// Skip mode for the armed skip `single` at `mv`
    /// ([`Self::code_armed_skip`]): the cheapest of the ranked skip-mode
    /// entries that pair `mv` with itself, where it costs fewer bits than
    /// `single`. Only for a vector that is whole-sample in every plane:
    /// such an entry averages two identical copies of the reference, the
    /// samples `single` reconstructs, so the bits alone decide and nothing
    /// is predicted or measured. Entries of other vectors are not
    /// considered, as [`Self::choose_skip_mode`] would by their errors:
    /// the block's reconstruction is already written.
    pub(super) fn copy_skip_mode(
        &mut self,
        single: &InterBlock,
        mv: (i32, i32),
    ) -> Result<Option<InterBlock>> {
        let whole = mv.0 % CHROMA_WHOLE_SAMPLE == 0 && mv.1 % CHROMA_WHOLE_SAMPLE == 0;
        let Some(ranked) = self.self_paired_skip_entries().filter(|_| whole) else {
            return Ok(None);
        };
        let candidates = self
            .state
            .motion
            .pair_candidates(single.x, single.y, single.size)?;
        let ranked = usize::from(candidates.count).min(ranked);
        let mut best: Option<(f64, InterBlock)> = None;
        for index in (0..ranked).filter(|&index| candidates.pair(index) == (mv, mv)) {
            let block = skip_mode_block(single, &candidates, index);
            let bits = self.skipped_bits(&block)?;
            if best.is_none_or(|(least, _)| bits < least) {
                best = Some((bits, block));
            }
        }
        let Some((bits, block)) = best else {
            return Ok(None);
        };
        Ok((bits < self.skipped_bits(single)?).then_some(block))
    }

    /// Bits of `block` coded without residual, its motion signalling
    /// included.
    pub(super) fn skipped_bits(&mut self, block: &InterBlock) -> Result<f64> {
        self.trial_bits(block.x, block.y, block.size, |coder| {
            coder.write_inter(block, None, MotionSyntax::Written)
        })
    }

    /// The skip-mode entries to rank against a single-reference block,
    /// where its frame has skip mode and one reference, which it then
    /// pairs with itself. In a frame of two, skip mode averages both: a
    /// signalling of the engine's pairs ([`super::pair`]).
    fn self_paired_skip_entries(&self) -> Option<usize> {
        self.options
            .skip_mode
            .filter(|_| !self.lossless() && self.state.motion.reference_count() == 1)
    }

    /// Skip mode for the inter block `single` (whose prediction, in
    /// `self.prediction`, has errors `single_sse`) if one of its skip-mode
    /// entries predicts more cheaply by error plus signalling (λ · bits,
    /// neither with a residual): that block and its errors, its prediction
    /// in `self.skip_prediction`. Random-decision blocks take skip mode by
    /// chance, with any DRL index.
    fn choose_skip_mode(
        &mut self,
        single: &InterBlock,
        single_sse: PredictionError,
        source: &Source<'_>,
        reference: &Picture,
    ) -> Result<Option<(InterBlock, PredictionError)>> {
        let Some(ranked) = self.self_paired_skip_entries() else {
            return Ok(None);
        };
        let (x, y, size) = (single.x, single.y, single.size);
        let candidates = self.state.motion.pair_candidates(x, y, size)?;
        let skip_block = |index: usize| skip_mode_block(single, &candidates, index);
        if let Some(random) = self.random.as_mut() {
            if !random.chance(RANDOM_SKIP_MODE_CHANCE) {
                return Ok(None);
            }
            let index = random.below(u64::from(candidates.max_drl_bits) + 1) as usize;
            if !codable_pair(candidates.pair(index)) {
                return Ok(None);
            }
            let block = skip_block(index);
            let sse = self.predict_skip_mode(&block, source, [reference; 2])?;
            return Ok(Some((block, sse)));
        }
        let Signal::Single { mv, .. } = single.signal else {
            unreachable!("a single-reference block");
        };
        let single_cost = self.prediction_cost(single, single_sse.sse)?;
        let mut best = (single_cost, None);
        let ranked = usize::from(candidates.count).min(ranked);
        for index in (0..ranked).filter(|&index| codable_pair(candidates.pair(index))) {
            let block = skip_block(index);
            // Every plane's error and the bits only add to the luma error:
            // a luma error already at the best cost cannot win.
            let Some(sse) =
                self.rank_skip_mode(&block, (mv, single_sse.sse), source, reference, best.0)?
            else {
                continue;
            };
            let cost = self.prediction_cost(&block, sse)?;
            if cost < best.0 {
                best = (cost, Some(index));
            }
        }
        let Some(index) = best.1 else {
            return Ok(None);
        };
        let block = skip_block(index);
        let sse = self.predict_skip_mode(&block, source, [reference; 2])?;
        // The ranking was approximate: the exact prediction must still win.
        Ok((self.prediction_cost(&block, sse.sse)? < single_cost).then_some((block, sse)))
    }

    /// Each plane's error of the skip-mode block `block` for ranking, its
    /// prediction in `self.skip_prediction`; `None` (chroma not predicted)
    /// once the luma error reaches `bound`. An approximation of the exact
    /// prediction ([`Self::predict_skip_mode`]), for ranking only:
    /// - each plane averages the two vectors' final 8-bit predictions (the
    ///   shared SIMD kernels) instead of their compound-precision ones
    ///   (within one sample value);
    /// - a vector equal to the single-reference choice's (`single_mv`)
    ///   reuses that prediction (`self.prediction`, the frame filter
    ///   instead of skip mode's sharp one), and a pair of equal vectors is
    ///   predicted once. When both vectors are the single choice's, the
    ///   errors are its errors `single_sse` and nothing is predicted.
    ///   Skipping these predictions removes about half of the ranking's
    ///   (`crowd_mot17_09` 720p CBR 600: 22% of first entries are the single
    ///   vector twice, 36% hold it once, 11% another vector twice).
    fn rank_skip_mode(
        &mut self,
        block: &InterBlock,
        (single_mv, single_sse): ((i32, i32), [u64; 3]),
        source: &Source<'_>,
        reference: &Picture,
        bound: f64,
    ) -> Result<Option<[u64; 3]>> {
        let Signal::Skip { pair, .. } = block.signal else {
            unreachable!("a skip-mode block");
        };
        if pair == (single_mv, single_mv) {
            return Ok(((single_sse[LUMA] as f64) < bound).then_some(single_sse));
        }
        // The vector to predict besides the other one, which is the single
        // choice's (`Some(true)`), the same vector again (`Some(false)`),
        // or predicted too (`None`).
        let (first, second, shared) = if pair.1 == single_mv {
            (pair.0, pair.1, Some(true))
        } else if pair.0 == single_mv {
            (pair.1, pair.0, Some(true))
        } else if pair.0 == pair.1 {
            (pair.0, pair.1, Some(false))
        } else {
            (pair.0, pair.1, None)
        };
        let (x, y, size) = (block.x, block.y, block.size);
        let dsp = &self.quantizer.dsp;
        let mut errors = [0; 3];
        for (plane, index) in PlaneIndex::ALL.into_iter().enumerate() {
            let subsample = u8::from(plane != 0);
            let side = size >> subsample;
            let (px, py) = plane_origin(plane, (x, y));
            let samples = &mut self.skip_prediction[plane];
            samples.resize(side * side, 0);
            let reference = reference.plane(index);
            crate::prediction::predict(
                dsp,
                SKIP_MODE_FILTER,
                reference,
                px,
                py,
                first,
                subsample,
                samples,
            )?;
            let other: &[u8] = match shared {
                Some(true) => &self.prediction[plane],
                Some(false) => &[],
                None => {
                    let other = &mut self.skip_second;
                    other.resize(side * side, 0);
                    crate::prediction::predict(
                        dsp,
                        SKIP_MODE_FILTER,
                        reference,
                        px,
                        py,
                        second,
                        subsample,
                        other,
                    )?;
                    other
                }
            };
            for (a, &b) in samples.iter_mut().zip(other) {
                *a = ((u16::from(*a) + u16::from(b) + 1) >> 1) as u8;
            }
            errors[plane] = sse(dsp, source, index, (px, py), side, samples);
            if plane == LUMA && errors[LUMA] as f64 >= bound {
                return Ok(None);
            }
        }
        Ok(Some(errors))
    }

    /// Predict the skip-mode block `block` exactly (compound precision),
    /// averaging `references`, into `self.skip_prediction`, returning each
    /// plane's prediction error.
    pub(super) fn predict_skip_mode(
        &mut self,
        block: &InterBlock,
        source: &Source<'_>,
        references: [&Picture; 2],
    ) -> Result<PredictionError> {
        let Signal::Skip { pair, .. } = block.signal else {
            unreachable!("a skip-mode block");
        };
        let (x, y, size) = (block.x, block.y, block.size);
        let mut planes = std::mem::take(&mut self.skip_prediction);
        let predicted = self.average_planes(
            (x, y),
            size,
            pair,
            SKIP_MODE_FILTER,
            references,
            &mut planes,
        );
        self.skip_prediction = planes;
        predicted?;
        Ok(prediction_distortion(
            &self.quantizer.dsp,
            source,
            (x, y),
            size,
            &self.skip_prediction,
            None,
        ))
    }

    /// Whether the residual coding of `block` that costs `cost` (rate and
    /// distortion) is kept over skipping the block, whose prediction error
    /// (chroma weighted) is `skipped`. Lossless blocks and random decisions
    /// that keep their residual always code it.
    ///
    /// Speed (exact): the skip syntax is priced only here, once a coding
    /// competes with it, not for every block that runs residual trials:
    /// about half of those quantize to nothing and are skipped unpriced
    /// (`crowd_mot17_09` 720p CBR 600, AV2 Fast: 516 of 970 per P frame).
    fn beats_skip(
        &mut self,
        block: &InterBlock,
        cost: f64,
        skipped: u64,
        random_skip: Option<bool>,
    ) -> Result<bool> {
        if self.lossless() || random_skip == Some(false) {
            return Ok(true);
        }
        let skip_cost = self.trial_bits(block.x, block.y, block.size, |coder| {
            coder.write_inter(block, None, MotionSyntax::Omitted)
        })? * self.lambda()
            + skipped as f64;
        Ok(cost <= skip_cost)
    }

    /// Rate-distortion cost of coding `block` without residual: its
    /// prediction errors `sse` (chroma weighted) plus λ · its bits.
    pub(super) fn prediction_cost(&mut self, block: &InterBlock, sse: [u64; 3]) -> Result<f64> {
        let distortion = sse[LUMA] + self.weighted_chroma(sse[1] + sse[2]);
        let bits = self.skipped_bits(block)?;
        Ok(bits * self.lambda() + distortion as f64)
    }

    /// The cheapest residual coding of an inter block over its luma layouts,
    /// with its rate-distortion cost. An all-zero residual is dropped (it
    /// reconstructs as the skipped block, more cheaply) unless `keep_zero`.
    /// `plane_sse` are the prediction's errors; `luma_skipped` codes no luma
    /// residual and tries only the unsplit layout
    /// ([`Self::skips_luma_before_transform`]); `chroma_verdicts` are the
    /// coder's zero verdicts the skip estimate already reached for this
    /// prediction ([`Self::chroma_zero_as_coded`]).
    fn best_inter_coding(
        &mut self,
        block: &InterBlock,
        source: &Source<'_>,
        keep_zero: bool,
        (plane_sse, luma_skipped, chroma_verdicts): (PredictionError, bool, [Option<bool>; 2]),
    ) -> Result<Option<(f64, Coded, Layout)>> {
        let (x, y, size) = (block.x, block.y, block.size);
        let luma_sse = plane_sse[LUMA];
        let layouts = self.layouts(size.ilog2());
        let first = layouts[0].expect("at least one layout");
        let min_nonzero = self.options.inter_split_min_nonzero;
        if !keep_zero
            && (layouts[1].is_none() || luma_skipped || min_nonzero != 0)
            && self.inter_zero_from_sse(first, plane_sse.sse, luma_skipped)
        {
            return Ok(None);
        }
        let mut coded =
            self.code_inter_chroma(first, (x, y), (source, plane_sse), chroma_verdicts)?;
        if luma_skipped && !keep_zero && coded.is_zero() {
            self.recycle(coded);
            return Ok(None);
        }
        // The first candidate owns the chroma coding. A block with one
        // eligible layout needs no separate chroma buffer or level copies.
        let chroma_error = coded.distortion;
        let luma_error = if luma_skipped {
            coded.levels[LUMA].fill(0);
            coded.pixels[LUMA].copy_from_slice(&self.prediction[LUMA]);
            luma_sse
        } else {
            self.code_inter_luma(&mut coded, first, (x, y), (source, luma_sse))?
        };
        coded.distortion = luma_error + chroma_error;
        let split = layouts[1].filter(|_| {
            !luma_skipped
                && (self.random.is_some()
                    || min_nonzero == 0
                    || (!coded.plane_is_zero(LUMA)
                        && coded.levels[LUMA]
                            .iter()
                            .map(|&l| u32::from(l != 0))
                            .sum::<u32>() as usize
                            >= min_nonzero))
        });
        let mut layout = first;
        let mut cost = (keep_zero || !coded.is_zero())
            .then(|| self.inter_trial_cost(block, &coded, layout))
            .transpose()?;
        if let Some(split) = split {
            let mut trial = self.take_coded(split);
            let luma_error = self.code_inter_luma(&mut trial, split, (x, y), (source, luma_sse))?;
            trial.distortion = luma_error + chroma_error;
            copy_chroma_levels(&mut trial, &coded);
            let trial_cost = (keep_zero || !trial.is_zero())
                .then(|| self.inter_trial_cost(block, &trial, split))
                .transpose()?;
            if let Some(trial_cost) = trial_cost
                && !cost.is_some_and(|first_cost| first_cost <= trial_cost)
            {
                transfer_chroma_reconstruction(&mut trial, &mut coded);
                std::mem::swap(&mut trial, &mut coded);
                cost = Some(trial_cost);
                layout = split;
            }
            self.recycle(trial);
        }
        let Some(cost) = cost else {
            self.recycle(coded);
            return Ok(None);
        };
        Ok(Some((cost, coded, layout)))
    }

    /// Use the same SSE bound as the quantizer before allocating codings
    /// for a residual already known to have zero levels.
    fn inter_zero_from_sse(&self, layout: Layout, plane_sse: [u64; 3], luma_skipped: bool) -> bool {
        plane_sse.into_iter().enumerate().all(|(plane, sse)| {
            if plane == LUMA && luma_skipped {
                return true;
            }
            let tx = layout.tx(plane);
            tx.log2() == layout.plane_log2(plane)
                && self.quantizer.sse_zero_test_applies(PlaneIndex::ALL[plane])
                && sse < self.quantizer.zero_sse[plane][tx.index()]
        })
    }

    /// Chroma squared error `sse` in luma units for the block decisions.
    pub(super) fn weighted_chroma(&self, sse: u64) -> u64 {
        (sse as f64 * self.chroma_weight).round() as u64
    }

    /// Rate-distortion cost of an eligible inter trial, excluding motion
    /// syntax shared by the skip and residual paths.
    fn inter_trial_cost(
        &mut self,
        block: &InterBlock,
        coded: &Coded,
        layout: Layout,
    ) -> Result<f64> {
        let bits = self.trial_bits(block.x, block.y, block.size, |coder| {
            coder.write_inter(block, Some((coded, layout)), MotionSyntax::Omitted)
        })?;
        Ok(bits * self.lambda() + coded.distortion as f64)
    }

    /// The residual coding of an inter block at `(x, y)`: the `chosen` one
    /// (mode decision kept it over skipping), each trellised plane that has
    /// levels coded again with [`Quantisation::Final`]. `None` codes the
    /// block as skipped, also when the trellis leaves no level and
    /// `keep_zero` is false (skipping reconstructs the same prediction with
    /// less syntax). Mode decision is over, so `coded.distortion` is left as
    /// it was.
    fn finish_inter_coding(
        &mut self,
        chosen: Option<(Coded, Layout)>,
        (x, y): (usize, usize),
        source: &Source<'_>,
        keep_zero: bool,
    ) -> Result<Option<(Coded, Layout)>> {
        let Some((mut coded, layout)) = chosen else {
            return Ok(None);
        };
        for plane in 0..coded.levels.len() {
            if self.final_coding_skips(&coded, plane) {
                continue;
            }
            self.code_inter_plane(
                &mut coded,
                layout,
                plane,
                (x, y),
                (source, Quantisation::Final, None),
                None,
            )?;
        }
        if coded.is_zero() && !keep_zero {
            self.recycle(coded);
            return Ok(None);
        }
        Ok(Some((coded, layout)))
    }

    /// The chosen intra coding `coded` with `layout` and the `modes` (luma,
    /// chroma), each trellised plane that has levels predicted and coded
    /// again with [`Quantisation::Final`] into `recon` (unchanged without a
    /// trellis). Mode decision is over, so `coded.distortion` is left as it
    /// was.
    pub(super) fn finish_intra_coding(
        &mut self,
        mut coded: Coded,
        layout: Layout,
        (x, y): (usize, usize),
        (luma, chroma): (Mode, Mode),
        (source, recon): (&Source<'_>, &mut Picture),
    ) -> Result<Coded> {
        if self.quantizer.trellis.is_none() {
            return Ok(coded);
        }
        for plane in 0..coded.levels.len() {
            if self.final_coding_skips(&coded, plane) {
                continue;
            }
            let mode = if plane == LUMA { luma } else { chroma };
            self.code_intra_plane::<false, false>(
                &mut coded,
                layout,
                plane,
                (mode, TxType::DctDct),
                (x, y),
                (source, recon),
                Quantisation::Final,
            )?;
        }
        Ok(coded)
    }

    /// Whether the final coding leaves `plane` of `coded` as the trials
    /// coded it: the trellis does not run on it, it has no level, or it is
    /// TCQ luma (which every coding searches). The trellis searches only the
    /// plain quantiser's span, so an empty plane stays empty (and a luma
    /// skipped before its transform stays skipped).
    fn final_coding_skips(&self, coded: &Coded, plane: usize) -> bool {
        !self.trellises(plane, Quantisation::Final)
            || coded.plane_is_zero(plane)
            || self.searches_tcq(plane)
    }

    /// Whether the current inter prediction's luma at `(x, y)` (prediction
    /// error `luma_sse`) is coded without residual, skipping the luma
    /// transform trials (`av2.pre_tx_skip`).
    /// Whether the coder would take both chroma residuals of the block as
    /// all-zero levels without transforming them
    /// ([`super::quantizer::Quantizer::dct_zero_without_transform`]: its
    /// SSE proof at the active matrix, steps and rounding, then its texture
    /// test where enabled), or a plane has no error at all. Inter chroma is
    /// one `DCT_DCT` transform per plane (`Layout::lossy`). No sample is
    /// read unless the SSE proof fails and the texture test is on. Each
    /// verdict it reaches goes into `verdicts` (U, V; a plane without
    /// error or not reached stays `None`), for the chroma trial that
    /// follows when the block is not settled here.
    fn chroma_zero_as_coded(
        &self,
        (x, y): (usize, usize),
        size: usize,
        source: &Source<'_>,
        plane_sse: PredictionError,
        verdicts: &mut [Option<bool>; 2],
    ) -> bool {
        let layout = Layout::lossy(size.ilog2(), false);
        let side = size >> 1;
        let (px, py) = plane_origin(1, (x, y));
        [PlaneIndex::U, PlaneIndex::V]
            .into_iter()
            .zip(1..)
            .all(|(plane, index)| {
                let (sse, sum) = plane_sse.of(index);
                if sse == 0 {
                    return true;
                }
                let tx = layout.tx(index);
                if tx.log2() != layout.plane_log2(index) {
                    return false;
                }
                let views = || {
                    let prediction = PlaneView::new(&self.prediction[index], side, side, side)
                        .expect("square prediction");
                    (source.plane(plane).block(px, py, side, side), prediction)
                };
                let zero = self
                    .quantizer
                    .dct_zero_without_transform(plane, tx, views, (sse, sum));
                verdicts[index - 1] = Some(zero);
                zero
            })
    }

    fn skips_luma_before_transform(
        &self,
        (x, y): (usize, usize),
        size: usize,
        source: &Source<'_>,
        luma_sse: u64,
    ) -> bool {
        let Some(policy) = self.options.pre_tx_skip else {
            return false;
        };
        if self.lossless() {
            return false;
        }
        let block = LumaBlock {
            side: size,
            source: source.plane(PlaneIndex::Y).block(x, y, size, size),
            prediction: PlaneView::new(&self.prediction[LUMA], size, size, size)
                .expect("square prediction"),
            sse: luma_sse,
            both_neighbours_skip: self.state.above_and_left_skip(x, y),
        };
        let tx = Layout::lossy(size.ilog2(), false).luma;
        policy.skips_luma(
            &self.quantizer.dsp,
            &block,
            self.quantizer.qindex.luma,
            self.options.rounding.luma[tx.index()],
        )
    }
}

/// The block `single` signalled instead as entry `index` of its skip-mode
/// list `candidates` (AVM `skip_mode`: the pair's compound prediction with
/// [`SKIP_MODE_FILTER`]).
pub(super) fn skip_mode_block(
    single: &InterBlock,
    candidates: &mv_refs::PairCandidates,
    index: usize,
) -> InterBlock {
    InterBlock {
        filter: SKIP_MODE_FILTER,
        signal: Signal::Skip {
            index,
            pair: candidates.pair(index),
            max_drl_bits: candidates.max_drl_bits,
        },
        ..*single
    }
}
