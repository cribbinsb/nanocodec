//! Per-block mode decision for inter frames.
//!
//! Follows SVT-AV1's real-time "light PD1" pass
//! (`docs/reference/svt-av1-m12-rtc.md` §3): a handful of candidates are
//! ranked by the *variance* of their luma residual (mean removed) plus
//! λ·(signalling bits), and exactly one survivor goes on to the transform.
//! Candidates: the motion search result, the vectors the codec can signal
//! cheaply, the zero vector, and DC intra when inter prediction is poor.
//!
//! Prediction here is luma only and whole-sample, which is identical in all
//! three codecs: every one of them extends the reference picture by
//! replicating its edge samples. Codec-exact prediction (chroma, sub-sample
//! filters) happens in the backend once the mode is chosen.

use nc_common::{Picture, PlaneIndex};

use crate::backend::{CodecBackend, PredictionMode};
use crate::mv::Mv;
use crate::partition::Block;

/// Residual variance per luma sample above which DC intra is also tried.
/// SVT skips intra in P frames unless motion search did badly
/// (`skip_intra`, about 1.2 SAD per sample); a standard deviation of 8 is
/// the equivalent per-block gate here. Provisional: to be tuned on the
/// training clips.
const INTRA_GATE_VARIANCE_PER_SAMPLE: f32 = 64.0;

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
    let mut candidates = vec![search_mv, Mv::ZERO];
    backend.mv_candidates(block, &mut candidates);
    let lambda = backend.lambda();

    let mut best: Option<(f32, f32, Mv)> = None; // (cost, distortion, mv)
    let mut seen: Vec<Mv> = Vec::with_capacity(candidates.len());
    for mv in candidates {
        // Sub-sample vectors (possible from a codec's predictor list once
        // sub-sample motion exists) wait for sub-sample prediction support.
        if !mv.is_full_pel() || seen.contains(&mv) {
            continue;
        }
        seen.push(mv);
        let distortion = residual_variance(source, reference, block, mv) as f32;
        let cost = distortion + lambda * backend.mode_bits(block, &PredictionMode::Inter(mv));
        if best.is_none_or(|(c, _, _)| cost < c) {
            best = Some((cost, distortion, mv));
        }
    }
    let (inter_cost, inter_distortion, inter_mv) =
        best.expect("the zero vector is always a candidate");

    let area = (block.size() * block.size()) as f32;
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

/// Sum of squared residuals minus the squared residual sum over the area:
/// `n · variance` of the luma residual of `block` predicted from `reference`
/// at the whole-sample vector `mv`, with reference samples clamped to the
/// picture (edge replication).
fn residual_variance(source: &Picture, reference: &Picture, block: &Block, mv: Mv) -> u64 {
    let n = block.size();
    let src = source.plane(PlaneIndex::Y).view();
    let reference = reference.plane(PlaneIndex::Y).view();
    let (dx, dy) = mv.full_pel();
    let (ref_w, ref_h) = (reference.width() as i32, reference.height() as i32);
    let x0 = block.x as i32 + dx;
    let y0 = block.y as i32 + dy;
    let inside = x0 >= 0 && y0 >= 0 && x0 + n as i32 <= ref_w && y0 + n as i32 <= ref_h;

    let (mut sum, mut sse) = (0i64, 0u64);
    for r in 0..n {
        let s = &src.row(block.y + r)[block.x..block.x + n];
        let ry = (y0 + r as i32).clamp(0, ref_h - 1) as usize;
        let ref_row = reference.row(ry);
        if inside {
            let p = &ref_row[x0 as usize..x0 as usize + n];
            for (&a, &b) in s.iter().zip(p) {
                let d = i64::from(a) - i64::from(b);
                sum += d;
                sse += (d * d) as u64;
            }
        } else {
            for (c, &a) in s.iter().enumerate() {
                let rx = (x0 + c as i32).clamp(0, ref_w - 1) as usize;
                let d = i64::from(a) - i64::from(ref_row[rx]);
                sum += d;
                sse += (d * d) as u64;
            }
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
