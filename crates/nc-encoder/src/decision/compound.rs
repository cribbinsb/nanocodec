//! Two-hypothesis inter trials: the equal-weight average of two block
//! predictions, either from the frame's two references
//! ([`ReferenceChoice::Compound`](crate::backend::ReferenceChoice), AV1
//! §7.11.3.15) or from the primary reference at two vectors
//! ([`ReferenceChoice::PrimaryPair`](crate::backend::ReferenceChoice):
//! low-delay bi-prediction, HEVC/VVC generalised B slices whose two lists
//! hold past pictures only), with the search for the pair's second vector.
//!
//! Both halves are predicted at the codec filter family's compound precision
//! and averaged with its rounding ([`Dsp::average_compound_for`]), or as
//! samples where the codec averages those ([`HalfFilter`]), so a candidate is
//! ranked on the samples the codec reconstructs.

use super::intra_choice::{Psy, ranking_distortion, uncounted_dc_error};
use super::measurer::{BlockTrial, MeasureSetup};
use super::ranking::holds;
use super::{Choice, DecidedMode, DecisionScratch, PricingHint};
use crate::backend::{CodecBackend, PredictionMode, ReferenceChoice};
use crate::mv::{MV_UNITS_PER_SAMPLE, Mv};
use crate::params::DecisionParams;
use crate::partition::Block;
use crate::refresh::RefreshWindow;
use nc_analysis::preanalysis::PreAnalysis;
use nc_common::{Picture, PlaneView, PlaneViewMut, Source};
use nc_dsp::{Dsp, Filter, Variance};

/// One quarter-sample step, the second vector's refinement step.
const QUARTER: i16 = 1;
/// One whole sample in vector units, the second vector's coarse seed step.
const SAMPLE: i16 = MV_UNITS_PER_SAMPLE as i16;

/// One prediction of a two-hypothesis trial, in the precision its codec
/// averages ([`HalfFilter`]).
#[derive(Debug, Default)]
pub(crate) struct Half {
    wide: Vec<i16>,
    samples: Vec<u8>,
}

/// How a codec predicts and averages the two halves.
#[derive(Debug, Clone, Copy)]
enum HalfFilter {
    /// In the compound precision of the filter's family, rounded once.
    Wide(Filter),
    /// Each in samples, then their rounded average (H.264 §8.4.2.3.1).
    Samples(Filter),
}

impl HalfFilter {
    /// The backend's luma filter in its compound precision; a codec whose
    /// filter has none averages samples.
    fn of<B: CodecBackend>(backend: &B) -> Self {
        let filter = backend
            .luma_filter()
            .or_else(|| backend.exact_luma_filter())
            .expect("a codec with two-hypothesis prediction names its luma filter");
        if filter.has_compound() {
            Self::Wide(filter)
        } else {
            Self::Samples(filter)
        }
    }

    /// Predict the measurer's block at `mv` into `half`.
    fn predict(self, measurer: &BlockTrial<'_>, mv: Mv, half: &mut Half) {
        let (w, h) = measurer.extent();
        let area = w * h;
        match self {
            Self::Wide(filter) => {
                reserve(&mut half.wide, area);
                measurer.predict_compound_into(filter, mv, &mut half.wide[..area]);
            }
            Self::Samples(filter) => {
                reserve(&mut half.samples, area);
                measurer.predict_samples_into(filter, mv, &mut half.samples[..area]);
            }
        }
    }

    /// The average of `first` and `second`, predictions of the measurer's
    /// block, to `average`.
    fn average(
        self,
        dsp: &Dsp,
        measurer: &BlockTrial<'_>,
        (first, second): (&Half, &Half),
        average: &mut [u8],
    ) {
        let (w, h) = measurer.extent();
        let area = w * h;
        match self {
            Self::Wide(filter) => {
                let halves = (&first.wide[..area], &second.wide[..area]);
                let mut view = PlaneViewMut::new(average, w, w, h).expect("block fits");
                dsp.average_compound_for(filter, measurer.size, halves, w, &mut view);
            }
            Self::Samples(_) => {
                average.copy_from_slice(&first.samples[..area]);
                let other = &second.samples[..area];
                dsp.block_copies()
                    .copy_rect(other, w, average, w, (w, h), true);
            }
        }
    }
}

/// The second reference's measurer setup: `refresh` and the row step only
/// (no prediction energy: the psy term reads the primary's).
fn rows_only<'a>(params: &DecisionParams, refresh: Option<&'a RefreshWindow>) -> MeasureSetup<'a> {
    MeasureSetup {
        refresh,
        row_step: params.distortion_row_step,
        ..MeasureSetup::default()
    }
}

/// Grow `buffer` to hold at least `len` values.
fn reserve<T: Copy + Default>(buffer: &mut Vec<T>, len: usize) {
    if buffer.len() < len {
        buffer.resize(len, T::default());
    }
}

/// The average of compound predictions `first` and `second` of the
/// `scorer`'s block, written to `average`, and its residual statistics
/// against the source with the psychovisual penalty, and with `energy` the
/// average's AC energy.
fn score_average(
    dsp: &Dsp,
    filter: HalfFilter,
    scorer: &BlockTrial<'_>,
    halves: (&Half, &Half),
    average: &mut [u8],
    (psy, energy): (Option<Psy>, bool),
) -> (Variance, f32, u64) {
    let (w, h) = scorer.extent();
    filter.average(dsp, scorer, halves, average);
    let view = PlaneView::new(average, w, w, h).expect("block fits");
    if psy.is_some() || energy {
        let (stats, prediction) = scorer.stats_and_energy(&view);
        (
            stats,
            psy.map_or(0.0, |psy| psy.penalty(prediction)),
            prediction,
        )
    } else {
        (scorer.residual_stats(&view), 0.0, 0)
    }
}

/// The distortion an average with residual `stats` is ranked by: as the single
/// vectors' ([`ranking_distortion`]), and against intra (`include_dc`), whose cost
/// holds it, the rest of the DC error too.
fn pair_distortion<B: CodecBackend>(
    params: &DecisionParams,
    stats: Variance,
    block: &Block,
    include_dc: bool,
) -> f32 {
    let ranked = ranking_distortion::<B>(stats, block, params.rank_dc_weight);
    if include_dc {
        ranked + uncounted_dc_error::<B>(params, stats, block)
    } else {
        ranked
    }
}

/// The blur term of a two-hypothesis candidate (`decision.bi_pair_psy`):
/// averaging two predictions low-passes them, which the squared error does
/// not see but VMAF and MS-SSIM do (traffic, 505 kbps: equal PSNR, 8 % less
/// reconstructed gradient energy). The AC energy the pair's prediction loses
/// against the single-reference prediction (`single_energy`) is priced at
/// `strength` squared-error units per unit of energy.
#[derive(Debug, Clone, Copy)]
struct Blur {
    strength: f32,
    single_energy: u64,
}

impl Blur {
    fn penalty(self, pair_energy: u64) -> f32 {
        self.strength * self.single_energy.saturating_sub(pair_energy) as f32
    }
}

/// The AC energy of the uni-prediction of the measurer's block at `mv`
/// (its compound-precision prediction averaged with itself: the codec's
/// uni-prediction samples), using `a` and `out` as scratch.
fn uni_energy(
    dsp: &Dsp,
    filter: HalfFilter,
    measurer: &BlockTrial<'_>,
    mv: Mv,
    (a, out): (&mut Half, &mut [u8]),
) -> u64 {
    filter.predict(measurer, mv, a);
    filter.average(dsp, measurer, (a, a), out);
    let (w, h) = measurer.extent();
    let view = PlaneView::new(out, w, w, h).expect("block fits");
    crate::psy::ac_energy(dsp, measurer.size, &view)
}

/// Evaluate the equal-weight compound prediction averaging `primary_reference`
/// at `primary_mv` and `secondary_reference` at `secondary_mv`.
///
/// Called only when both single-reference choices are inter and within
/// `refs.second_compound_margin` of each other, so compound is tried only on
/// blocks where the two references are genuinely competitive.
pub(crate) fn choose_compound_mode<B: CodecBackend>(
    dsp: &Dsp,
    backend: &mut B,
    block: &Block,
    source: &Source<'_>,
    primary_reference: &Picture,
    secondary_reference: &Picture,
    (primary_mv, secondary_mv, include_dc): (Mv, Mv, bool),
    scratch: &mut DecisionScratch,
    (params, source_moments): (&DecisionParams, Option<&PreAnalysis>),
    refresh: Option<&RefreshWindow>,
) -> Option<Choice> {
    if refresh.is_some_and(|w| !w.allows(block, primary_mv) || !w.allows(block, secondary_mv)) {
        return None;
    }
    let DecisionScratch {
        measure,
        compound_a,
        compound_b,
        ..
    } = scratch;
    let lambda = backend.lambda() * params.lambda_scale;
    let primary_measurer = BlockTrial::new::<B>(
        dsp,
        source,
        primary_reference,
        block,
        MeasureSetup::of(params, refresh, source_moments),
    );
    let secondary_measurer = BlockTrial::new::<B>(
        dsp,
        source,
        secondary_reference,
        block,
        rows_only(params, refresh),
    );
    let (w, h) = primary_measurer.extent();
    let area = w * h;
    let mut pred_buf = measure.prediction.borrow_mut();
    reserve(&mut pred_buf, area);
    let filter = HalfFilter::of(backend);
    filter.predict(&primary_measurer, primary_mv, compound_a);
    filter.predict(&secondary_measurer, secondary_mv, compound_b);
    // The compound candidate is one block prediction per reference.
    measure.count_positions(2);
    let (stats, penalty, _) = score_average(
        dsp,
        filter,
        &primary_measurer,
        (compound_a, compound_b),
        &mut pred_buf[..area],
        (Psy::of(params, &primary_measurer), false),
    );
    let distortion = pair_distortion::<B>(params, stats, block, include_dc);
    let bits = backend.compound_mode_bits(block, primary_mv, secondary_mv);
    let cost = distortion + lambda * bits + penalty;
    cost.is_finite().then_some(Choice {
        mode: DecidedMode::inter(primary_mv),
        cost,
        pricing: PricingHint::NONE,
    })
}

/// Low-delay bi-prediction of `block` from `reference` alone: the
/// equal-weight average of the prediction at `first_mv` (the
/// single-reference winner) and at a second vector, with that second
/// vector. `None` when no second vector gives a finite cost.
///
/// The second vector is searched with the first prediction fixed (the
/// iterative bi-prediction search of the JVET reference encoders, one pass,
/// simplified for real time): the codec's predicted vectors, the zero
/// vector and the first vector's whole- and quarter-sample neighbours are
/// ranked by the averaged prediction's cost, then the winner is refined by
/// up to `decision.bi_pair_steps` quarter-sample crosses. Every position is
/// one compound prediction and average, so the trial costs about
/// `13 + 4 · steps` block predictions.
pub(crate) fn choose_primary_pair<B: CodecBackend>(
    dsp: &Dsp,
    backend: &mut B,
    block: &Block,
    source: &Source<'_>,
    reference: &Picture,
    (first_mv, include_dc): (Mv, bool),
    scratch: &mut DecisionScratch,
    (params, source_moments): (&DecisionParams, Option<&PreAnalysis>),
    refresh: Option<&RefreshWindow>,
) -> Option<(Choice, Mv, f32)> {
    if refresh.is_some_and(|w| !w.allows(block, first_mv)) {
        return None;
    }
    let DecisionScratch {
        candidates,
        measure,
        compound_a,
        compound_b,
        ..
    } = scratch;
    second_vector_seeds(backend, block, first_mv, candidates);
    let lambda = backend.lambda() * params.lambda_scale;
    let measurer = BlockTrial::new::<B>(
        dsp,
        source,
        reference,
        block,
        MeasureSetup::of(params, refresh, source_moments),
    );
    let (w, h) = measurer.extent();
    let area = w * h;
    let mut pred_buf = measure.prediction.borrow_mut();
    reserve(&mut pred_buf, area);
    let filter = HalfFilter::of(backend);
    let blur = (params.bi_pair_psy > 0.0).then(|| Blur {
        strength: params.bi_pair_psy,
        single_energy: uni_energy(
            dsp,
            filter,
            &measurer,
            first_mv,
            (compound_a, &mut pred_buf[..area]),
        ),
    });
    filter.predict(&measurer, first_mv, compound_a);
    measure.count_positions(1);
    let psy = Psy::of(params, &measurer);
    let mut cost_of = |second_mv: Mv| -> Option<(f32, Variance, f32)> {
        // The pair at one vector is the single prediction, already ranked.
        if second_mv == first_mv || refresh.is_some_and(|w| !w.allows(block, second_mv)) {
            return None;
        }
        filter.predict(&measurer, second_mv, compound_b);
        measure.count_positions(1);
        let (stats, penalty, energy) = score_average(
            dsp,
            filter,
            &measurer,
            (compound_a, compound_b),
            &mut pred_buf[..area],
            (psy, blur.is_some()),
        );
        let blurred = blur.map_or(0.0, |blur| blur.penalty(energy));
        let bits = backend.primary_pair_mode_bits(block, first_mv, second_mv);
        let cost = ranking_distortion::<B>(stats, block, params.rank_dc_weight)
            + lambda * bits
            + penalty
            + blurred;
        cost.is_finite().then_some((cost, stats, blurred))
    };
    let mut best: Option<(f32, Variance, Mv, f32)> = None;
    for &mv in candidates.iter() {
        if let Some((cost, stats, blurred)) = cost_of(mv)
            && best.is_none_or(|(b, ..)| cost < b)
        {
            best = Some((cost, stats, mv, blurred));
        }
    }
    let (mut cost, mut stats, mut second_mv, mut blurred) = best?;
    // What it skips: further crosses once one finds nothing cheaper, and
    // all of them past `decision.bi_pair_steps`. Why safe: the pair's cost
    // surface around the ranked winner is smooth at quarter-sample steps;
    // the bound caps the trial's work. Effect: not yet measured (the trial
    // is off by default).
    for _ in 0..params.bi_pair_steps.round() as usize {
        let centre = second_mv;
        for (dx, dy) in [(QUARTER, 0), (-QUARTER, 0), (0, QUARTER), (0, -QUARTER)] {
            let mv = step(centre, dx, dy);
            if let Some((c, s, b)) = cost_of(mv)
                && c < cost
            {
                (cost, stats, second_mv, blurred) = (c, s, mv, b);
            }
        }
        if second_mv == centre {
            break;
        }
    }
    if include_dc {
        cost += uncounted_dc_error::<B>(params, stats, block);
    }
    Some((
        Choice {
            mode: DecidedMode::inter(first_mv),
            cost,
            pricing: PricingHint::NONE,
        },
        second_mv,
        blurred,
    ))
}

/// The second vector's ranked seeds into `candidates`: zero, the codec's
/// predicted vectors and `first_mv`'s whole- and quarter-sample neighbours.
fn second_vector_seeds<B: CodecBackend>(
    backend: &mut B,
    block: &Block,
    first_mv: Mv,
    candidates: &mut Vec<Mv>,
) {
    candidates.clear();
    candidates.push(Mv::ZERO);
    backend.mv_candidates(block, candidates);
    for (dx, dy) in [
        (SAMPLE, 0),
        (-SAMPLE, 0),
        (0, SAMPLE),
        (0, -SAMPLE),
        (QUARTER, 0),
        (-QUARTER, 0),
        (0, QUARTER),
        (0, -QUARTER),
    ] {
        let mv = step(first_mv, dx, dy);
        if !holds(candidates, mv) {
            candidates.push(mv);
        }
    }
}

/// `mv` moved by `(dx, dy)` vector units, saturating at the vector range.
fn step(mv: Mv, dx: i16, dy: i16) -> Mv {
    Mv {
        x: mv.x.saturating_add(dx),
        y: mv.y.saturating_add(dy),
    }
}

/// A two-hypothesis merge candidate's cost ([`choose_pair_merge`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct PairMerge {
    /// The first vector as an inter mode, with the pair's cost.
    pub choice: Choice,
    /// The second half.
    pub second: ReferenceChoice,
    /// The blur term in the cost.
    pub blurred: f32,
}

/// The cheapest of the backend's two-hypothesis merge candidates of `block`
/// (`CodecBackend::pair_merge_candidates`): each averages `primary_reference`
/// at its first vector with its second half, from `primary_reference`
/// ([`ReferenceChoice::PrimaryPair`]) or `secondary_reference`
/// ([`ReferenceChoice::Compound`], skipped without one). Merged motion costs
/// a few bits, so these are tried as they are, with no search. `DecisionScratch::pair_luma`
/// then holds the winner's samples.
///
/// `rival` is the mode the pair has to beat. The cost of intra counts the
/// residual's DC error (`decision.intra_test_dc`), so against intra the pairs count theirs
/// in full; against another vector they count what its ranking did (`decision.rank_dc_weight`).
pub(crate) fn choose_pair_merge<B: CodecBackend>(
    dsp: &Dsp,
    backend: &mut B,
    block: &Block,
    source: &Source<'_>,
    (primary_reference, secondary_reference): (&Picture, Option<&Picture>),
    rival: PredictionMode,
    scratch: &mut DecisionScratch,
    (params, source_moments): (&DecisionParams, Option<&PreAnalysis>),
    refresh: Option<&RefreshWindow>,
) -> Option<PairMerge> {
    let DecisionScratch {
        measure,
        compound_a,
        compound_b,
        pair_luma,
        pairs,
        ..
    } = scratch;
    pairs.clear();
    backend.pair_merge_candidates(block, pairs);
    if pairs.is_empty() {
        return None;
    }
    let (single_mv, include_dc) = match rival {
        PredictionMode::Inter(mv) => (mv, false),
        PredictionMode::IntraDc => (Mv::ZERO, true),
    };
    let lambda = backend.lambda() * params.lambda_scale;
    let first = BlockTrial::new::<B>(
        dsp,
        source,
        primary_reference,
        block,
        MeasureSetup::of(params, refresh, source_moments),
    );
    let secondary = secondary_reference.map(|reference| {
        BlockTrial::new::<B>(dsp, source, reference, block, rows_only(params, refresh))
    });
    let (w, h) = first.extent();
    let area = w * h;
    let mut pred_buf = measure.prediction.borrow_mut();
    reserve(&mut pred_buf, area);
    reserve(pair_luma, area);
    let filter = HalfFilter::of(backend);
    let psy = Psy::of(params, &first);
    let blur = (params.bi_pair_psy > 0.0).then(|| Blur {
        strength: params.bi_pair_psy,
        single_energy: uni_energy(
            dsp,
            filter,
            &first,
            single_mv,
            (compound_a, &mut pred_buf[..area]),
        ),
    });
    let mut best: Option<PairMerge> = None;
    // Neighbouring candidates often share a vector: its prediction is kept.
    let (mut in_a, mut in_b) = (None, None);
    for &(first_mv, second) in pairs.iter() {
        let (second_measurer, second_mv) = match second {
            ReferenceChoice::PrimaryPair { second_mv } => (&first, second_mv),
            ReferenceChoice::Compound { secondary_mv } => match &secondary {
                Some(measurer) => (measurer, secondary_mv),
                None => continue,
            },
            ReferenceChoice::Primary | ReferenceChoice::Secondary => continue,
        };
        if refresh.is_some_and(|w| !w.allows(block, first_mv) || !w.allows(block, second_mv)) {
            continue;
        }
        if in_a.replace(first_mv) != Some(first_mv) {
            filter.predict(&first, first_mv, compound_a);
            measure.count_positions(1);
        }
        if in_b.replace(second) != Some(second) {
            filter.predict(second_measurer, second_mv, compound_b);
            measure.count_positions(1);
        }
        let (stats, penalty, energy) = score_average(
            dsp,
            filter,
            &first,
            (compound_a, compound_b),
            &mut pred_buf[..area],
            (psy, blur.is_some()),
        );
        let blurred = blur.map_or(0.0, |blur| blur.penalty(energy));
        let bits = match second {
            ReferenceChoice::Compound { .. } => {
                backend.compound_mode_bits(block, first_mv, second_mv)
            }
            _ => backend.primary_pair_mode_bits(block, first_mv, second_mv),
        };
        let cost = pair_distortion::<B>(params, stats, block, include_dc)
            + lambda * bits
            + penalty
            + blurred;
        if cost.is_finite() && best.is_none_or(|b| cost < b.choice.cost) {
            std::mem::swap(&mut *pred_buf, pair_luma);
            best = Some(PairMerge {
                choice: Choice {
                    mode: DecidedMode::inter(first_mv),
                    cost,
                    pricing: PricingHint::NONE,
                },
                second,
                blurred,
            });
        }
    }
    best
}
