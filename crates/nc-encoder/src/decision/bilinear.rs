//! Cheap ranking of an extra hypothesis's candidate vectors: bilinear
//! predictions (the engine's whole/sub-sample `Measurer::measure`) priced
//! with a codec-independent bit estimate, then one batched quarter-sample
//! cross. Only the winner is priced exactly, with the codec's own
//! prediction filter and mode bits ([`exact_inter_cost`]), so the codec
//! derives its predictor lists (HEVC AMVP, AV1's MV stack) for that block
//! alone. Used by the second reference's search (`refs.second_bilinear`);
//! the two-hypothesis pair search is meant to share it.

use nc_common::Picture;
use nc_dsp::Dsp;

use super::{Measurer, n_variance, quarter_cross};
use crate::backend::{CodecBackend, PredictionMode};
use crate::mv::Mv;
use crate::partition::Block;
use crate::refresh::RefreshWindow;

/// Estimated bits of one vector component difference `d` (quarter
/// samples): a significance flag, then an order-0 Exp-Golomb magnitude and
/// a sign, the shape of every codec's vector difference coding.
fn component_bits(d: i32) -> f32 {
    if d == 0 {
        1.0
    } else {
        let magnitude = d.unsigned_abs();
        (2 * (magnitude + 1).ilog2() + 2) as f32
    }
}

/// Codec-independent estimate of the bits of vector `mv` coded against
/// `predictor`, plus `reference_bits` for selecting its reference.
#[must_use]
pub(crate) fn vector_bits(mv: Mv, predictor: Mv, reference_bits: f32) -> f32 {
    reference_bits
        + component_bits(i32::from(mv.x) - i32::from(predictor.x))
        + component_bits(i32::from(mv.y) - i32::from(predictor.y))
}

/// The cheapest of `candidates` for `block` predicted from `reference`, by
/// bilinear distortion plus `lambda` times [`vector_bits`] against
/// `predictor`, refined by one quarter-sample cross when it costs less than
/// `refine_below`: its cost and vector. `None` without a finite candidate.
pub(crate) fn rank_bilinear<B: CodecBackend>(
    dsp: &Dsp,
    (source, reference): (&Picture, &Picture),
    block: &Block,
    candidates: &[Mv],
    (predictor, reference_bits, lambda): (Mv, f32, f32),
    refine_below: f32,
    refresh: Option<&RefreshWindow>,
) -> Option<(f32, Mv)> {
    let measurer = Measurer::new::<B>(dsp, source, reference, block).with_refresh(refresh);
    let distortion = |mv: Mv| n_variance::<B>(measurer.measure(mv), block) as f32;
    let cost =
        |mv: Mv, distortion: f32| distortion + lambda * vector_bits(mv, predictor, reference_bits);
    let (mut best_cost, mut best_distortion, mut best) = candidates
        .iter()
        .map(|&mv| {
            let d = distortion(mv);
            (cost(mv, d), d, mv)
        })
        .filter(|(c, ..)| c.is_finite())
        .min_by(|a, b| a.0.total_cmp(&b.0))?;
    if best_cost >= refine_below {
        return Some((best_cost, best));
    }
    let four = |mvs: [Mv; 4]| {
        measurer.measure_four(mvs).map(|stats| {
            let d = n_variance::<B>(stats, block) as f32;
            (d, d)
        })
    };
    let refined = quarter_cross(best, best_distortion, &four);
    if refined != best {
        best_distortion = distortion(refined);
        let refined_cost = cost(refined, best_distortion);
        if refined_cost < best_cost {
            (best_cost, best) = (refined_cost, refined);
        }
    }
    Some((best_cost, best))
}

/// The exact ranking cost of inter `block` at `mv` from `reference`: the
/// codec's luma filter (bilinear without one) and its mode bits for the
/// reference the backend has selected, priced as the primary decision's
/// candidates are.
pub(crate) fn exact_inter_cost<B: CodecBackend>(
    dsp: &Dsp,
    backend: &mut B,
    (source, reference): (&Picture, &Picture),
    block: &Block,
    (mv, lambda): (Mv, f32),
    refresh: Option<&RefreshWindow>,
) -> f32 {
    let measurer = Measurer::new::<B>(dsp, source, reference, block).with_refresh(refresh);
    let stats = match backend.luma_filter() {
        Some(filter) => measurer.measure_exact(mv, filter),
        None => measurer.measure(mv),
    };
    n_variance::<B>(stats, block) as f32
        + lambda * backend.mode_bits(block, &PredictionMode::Inter(mv))
}
