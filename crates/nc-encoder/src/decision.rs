//! Per-block mode decision for inter frames.
//!
//! Follows SVT-AV1's real-time "light PD1" pass
//! (`docs/reference/svt-av1-m12-rtc.md` §3): the motion search vector is
//! refined to quarter-sample precision with SVT's fixed-stage search, then a
//! handful of candidates are ranked by the *variance* of their luma residual
//! (mean removed) plus λ·(signalling bits), and exactly one survivor goes on
//! to the transform. Candidates: the refined motion search result, the
//! vectors the codec can signal cheaply, the zero vector, and DC intra when
//! inter prediction is poor.
//!
//! Prediction here is luma only and approximate — whole samples copied,
//! sub-sample positions bilinear (as SVT's `svf` search kernels) — and
//! identical for all three codecs: every one of them extends the reference
//! picture by replicating its edge samples. Codec-exact prediction (chroma,
//! the codec's interpolation filters) happens in the backend once the mode
//! is chosen.

use nc_common::{Picture, PlaneIndex};

use crate::backend::{CodecBackend, PredictionMode};
use crate::mv::{MV_UNITS_PER_SAMPLE, Mv};
use crate::partition::Block;

/// Residual variance per luma sample above which DC intra is also tried.
/// SVT skips intra in P frames unless motion search did badly
/// (`skip_intra`, about 1.2 SAD per sample); a standard deviation of 8 is
/// the equivalent per-block gate here. Provisional: to be tuned on the
/// training clips.
const INTRA_GATE_VARIANCE_PER_SAMPLE: f32 = 64.0;
/// Sub-sample refinement is skipped when the whole-sample residual variance
/// is already below this per sample (SVT `md_subpel_search` level 8 early
/// exit, `var < 10 · area`).
const SUBPEL_SKIP_VARIANCE_PER_SAMPLE: f32 = 10.0;
/// A sub-sample step is taken only if it costs less than the current best
/// divided by this (SVT's `bias_fp = 110`: moving off a position must win
/// by 10%).
const SUBPEL_MOVE_BIAS: f32 = 1.1;
/// The fixed-stage search: half-sample then quarter-sample crosses, in
/// quarter-sample units.
const SUBPEL_STEPS: [i16; 2] = [2, 1];
const CROSS: [(i16, i16); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

/// The engine's choice for one block on an inter frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Choice {
    pub mode: PredictionMode,
}

/// Choose the mode of `block`: the cheapest of the candidate vectors, or DC
/// intra if every vector predicts badly and intra is cheaper.
pub(crate) fn choose_inter_mode<B: CodecBackend>(
    backend: &mut B,
    block: &Block,
    source: &Picture,
    reference: &Picture,
    search_mv: Mv,
) -> Choice {
    let mut candidates = vec![Mv::ZERO];
    backend.mv_candidates(block, &mut candidates);
    let lambda = backend.lambda();
    let cost_of = |backend: &B, mv: Mv| -> (f32, f32) {
        let distortion = residual_variance(source, reference, block, mv) as f32;
        let cost = distortion + lambda * backend.mode_bits(block, &PredictionMode::Inter(mv));
        (cost, distortion)
    };
    let area = (block.size() * block.size()) as f32;
    candidates.push(refine_subpel(search_mv, area, |mv| cost_of(backend, mv)));

    let mut best: Option<(f32, f32, Mv)> = None; // (cost, distortion, mv)
    let mut seen: Vec<Mv> = Vec::with_capacity(candidates.len());
    for mv in candidates {
        if seen.contains(&mv) {
            continue;
        }
        seen.push(mv);
        let (cost, distortion) = cost_of(backend, mv);
        if best.is_none_or(|(c, _, _)| cost < c) {
            best = Some((cost, distortion, mv));
        }
    }
    let (inter_cost, inter_distortion, inter_mv) =
        best.expect("the zero vector is always a candidate");

    if inter_distortion > INTRA_GATE_VARIANCE_PER_SAMPLE * area {
        let intra_distortion = source_variance(source, block) as f32;
        let intra_cost =
            intra_distortion + lambda * backend.mode_bits(block, &PredictionMode::IntraDc);
        if intra_cost < inter_cost {
            return Choice {
                mode: PredictionMode::IntraDc,
            };
        }
    }
    Choice {
        mode: PredictionMode::Inter(inter_mv),
    }
}

/// SVT-AV1's fixed-stage sub-sample search (`md_subpel_search_fixed_stage`):
/// from the whole-sample vector, try the four half-sample neighbours, then
/// the four quarter-sample neighbours of the best, each move having to win
/// by [`SUBPEL_MOVE_BIAS`]. `cost` gives (cost, distortion) of a vector.
fn refine_subpel(start: Mv, area: f32, cost: impl Fn(Mv) -> (f32, f32)) -> Mv {
    let (mut best_cost, distortion) = cost(start);
    if distortion < SUBPEL_SKIP_VARIANCE_PER_SAMPLE * area {
        return start;
    }
    let mut best = start;
    for step in SUBPEL_STEPS {
        let centre = best;
        for (dx, dy) in CROSS {
            let mv = Mv {
                x: centre.x + dx * step,
                y: centre.y + dy * step,
            };
            let (c, _) = cost(mv);
            if c * SUBPEL_MOVE_BIAS < best_cost {
                best_cost = c;
                best = mv;
            }
        }
    }
    best
}

/// Sum of squared residuals minus the squared residual sum over the area:
/// `n · variance` of the luma residual of `block` predicted from `reference`
/// at `mv`, with reference samples clamped to the picture (edge replication).
/// Sub-sample positions are interpolated bilinearly.
pub(crate) fn residual_variance(
    source: &Picture,
    reference: &Picture,
    block: &Block,
    mv: Mv,
) -> u64 {
    let n = block.size();
    let src = source.plane(PlaneIndex::Y).view();
    let reference = reference.plane(PlaneIndex::Y).view();
    let (dx, dy) = mv.full_pel();
    let fx = i64::from(mv.x).rem_euclid(i64::from(MV_UNITS_PER_SAMPLE));
    let fy = i64::from(mv.y).rem_euclid(i64::from(MV_UNITS_PER_SAMPLE));
    let (ref_w, ref_h) = (reference.width() as i32, reference.height() as i32);
    let x0 = block.x as i32 + dx;
    let y0 = block.y as i32 + dy;

    // The (n + 1)² reference window the bilinear filter reads, clamped.
    let span = n + 1;
    let mut window = vec![0i64; span * span];
    for (r, window_row) in window.chunks_exact_mut(span).enumerate() {
        let row = reference.row((y0 + r as i32).clamp(0, ref_h - 1) as usize);
        for (c, v) in window_row.iter_mut().enumerate() {
            *v = i64::from(row[(x0 + c as i32).clamp(0, ref_w - 1) as usize]);
        }
    }
    let units = i64::from(MV_UNITS_PER_SAMPLE);
    let weights = [
        (units - fx) * (units - fy),
        fx * (units - fy),
        (units - fx) * fy,
        fx * fy,
    ];
    let norm = units * units;

    let (mut sum, mut sse) = (0i64, 0u64);
    for r in 0..n {
        let s = &src.row(block.y + r)[block.x..block.x + n];
        let top = &window[r * span..(r + 1) * span];
        let bottom = &window[(r + 1) * span..(r + 2) * span];
        for (c, &a) in s.iter().enumerate() {
            let p = (weights[0] * top[c]
                + weights[1] * top[c + 1]
                + weights[2] * bottom[c]
                + weights[3] * bottom[c + 1]
                + norm / 2)
                / norm;
            let d = i64::from(a) - p;
            sum += d;
            sse += (d * d) as u64;
        }
    }
    let area = (n * n) as u64;
    sse - (sum * sum) as u64 / area
}

/// `n · variance` of the source luma of `block`: the residual variance of a
/// flat (DC) prediction, used as intra's distortion when ranking.
fn source_variance(source: &Picture, block: &Block) -> u64 {
    let n = block.size();
    let src = source.plane(PlaneIndex::Y).view();
    let (mut sum, mut sse) = (0u64, 0u64);
    for r in 0..n {
        for &v in &src.row(block.y + r)[block.x..block.x + n] {
            sum += u64::from(v);
            sse += u64::from(v) * u64::from(v);
        }
    }
    sse - sum * sum / (n * n) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture_with(f: impl Fn(usize, usize) -> u8) -> Picture {
        let mut p = Picture::new(32, 32, 0).unwrap();
        let mut y = p.plane_mut(PlaneIndex::Y).view_mut();
        for r in 0..32 {
            for (c, v) in y.row_mut(r).iter_mut().enumerate() {
                *v = f(r, c);
            }
        }
        p
    }

    #[test]
    fn exact_shift_has_zero_residual_variance() {
        let reference = picture_with(|r, c| ((r * 7 + c * 13) % 251) as u8);
        // The source is the reference moved left by 3, up by 2.
        let source = picture_with(|r, c| (((r + 2) * 7 + (c + 3) * 13) % 251) as u8);
        let block = Block {
            x: 8,
            y: 8,
            log2_size: 3,
        };
        assert_eq!(
            residual_variance(&source, &reference, &block, Mv::from_full_pel(3, 2)),
            0
        );
        assert!(residual_variance(&source, &reference, &block, Mv::ZERO) > 0);
    }

    #[test]
    fn out_of_picture_references_are_clamped() {
        let flat = picture_with(|_, _| 77);
        let block = Block {
            x: 0,
            y: 0,
            log2_size: 3,
        };
        assert_eq!(
            residual_variance(&flat, &flat, &block, Mv::from_full_pel(-40, -40)),
            0
        );
    }
}
