//! H.266 §8.4 planar/DC/angular prediction, shared candidate ranking and MPM syntax.
//! Algorithms checked against `VVenC` (BSD-3-Clause-Clear; `THIRD_PARTY.md`).
use crate::{
    coeff::{Bins, BitCost},
    contexts::Contexts,
    motion::MotionGrid,
    recon, transform_tree,
};
use nc_common::{
    Picture, PlaneIndex, PlaneViewMut,
    decode::{DecodeError, Result},
};
use nc_dsp::Dsp;
use nc_encoder::Block;

pub(crate) const PLANAR: u8 = 0;
pub(crate) const DC: u8 = 1;
pub(crate) const HORIZONTAL: u8 = 18;
pub(crate) const VERTICAL: u8 = 50;
const CORE_MODES: [u8; 4] = [PLANAR, DC, HORIZONTAL, VERTICAL];

pub(crate) fn mpm(left: u8, above: u8) -> [u8; 6] {
    if left <= DC && above <= DC {
        return [PLANAR, DC, VERTICAL, HORIZONTAL, 46, 54];
    }
    let (lo, hi) = (left.min(above), left.max(above));
    let prev = |a: u8| ((u32::from(a) + 61) % 64 + 2) as u8;
    let next = |a: u8| ((u32::from(a) - 1) % 64 + 2) as u8;
    if lo <= DC || left == above {
        return [
            PLANAR,
            hi,
            prev(hi),
            next(hi),
            prev(prev(hi)),
            next(next(hi)),
        ];
    }
    let tail = match hi - lo {
        1 => [prev(lo), next(hi), prev(prev(lo))],
        62.. => [next(lo), prev(hi), next(next(lo))],
        2 => [next(lo), prev(lo), next(hi)],
        _ => [prev(lo), next(lo), prev(hi)],
    };
    [PLANAR, left, above, tail[0], tail[1], tail[2]]
}

pub(crate) fn mode(
    io: &mut impl Bins,
    c: &mut Contexts,
    candidates: [u8; 6],
    selected: u8,
) -> Result<u8> {
    let index = candidates.iter().position(|&m| m == selected);
    if io.bin(&mut c.mpm, index.is_some())? {
        let mut idx = 0;
        if io.bin(&mut c.planar, index.is_some_and(|i| i > 0))? {
            idx = 1;
            while idx < 5 && io.bypass(u32::from(index.is_some_and(|i| i > idx)), 1)? != 0 {
                idx += 1;
            }
        }
        Ok(candidates[idx])
    } else {
        let mut sorted = candidates;
        sorted.sort_unstable();
        let rem = u32::from(selected) - sorted.iter().filter(|&&m| m < selected).count() as u32;
        // 61 remaining modes: truncated binary, with three five-bit codewords.
        let prefix = if rem < 3 { rem } else { u32::midpoint(rem, 3) };
        let prefix = io.bypass(prefix, 5)?;
        let rem = if prefix < 3 {
            prefix
        } else {
            (prefix << 1) + io.bypass((rem + 3) & 1, 1)? - 3
        };
        let mut decoded = rem as u8;
        for m in sorted {
            if decoded >= m {
                decoded += 1;
            }
        }
        Ok(decoded)
    }
}

/// Exact mode signalling estimate; the two context bins occur at most once.
pub(crate) fn mode_bits(c: &Contexts, candidates: [u8; 6], selected: u8) -> f32 {
    if let Some(index) = candidates.iter().position(|&m| m == selected) {
        c.mpm.bits(true)
            + c.planar.bits(index != 0)
            + if index == 0 { 0. } else { index.min(4) as f32 }
    } else {
        let remaining =
            usize::from(selected) - candidates.iter().filter(|&&m| m < selected).count();
        c.mpm.bits(false) + if remaining < 3 { 5. } else { 6. }
    }
}

/// The longest emitted luma reference edge is twice a 32-sample block.
const MAX_EDGE: usize = 64;
/// Samples of the largest (32x32) intra block.
const MAX_BLOCK_SAMPLES: usize = 1024;
#[derive(Clone)]
struct Edges {
    top: [i32; MAX_EDGE],
    left: [i32; MAX_EDGE],
    corner: i32,
}
pub(crate) struct References {
    raw: Edges,
    smooth: Edges,
    side: usize,
    luma: bool,
}
impl References {
    /// The references of transform unit `tu` (luma coordinates) of coding
    /// unit `cu` in `plane`: samples of coded CUs (`grid`; `None`: every
    /// sample in the picture, for source-based estimates) and of the TUs
    /// of `cu` decoded before `tu`.
    pub(crate) fn new(
        picture: &Picture,
        grid: Option<&MotionGrid>,
        plane: PlaneIndex,
        tu: &Block,
        cu: &Block,
    ) -> Self {
        let shift = usize::from(plane != PlaneIndex::Y);
        let (x, y, n) = (tu.x >> shift, tu.y >> shift, tu.size() >> shift);
        let view = picture.plane(plane).view();
        let available = |px: isize, py: isize| {
            let (luma_x, luma_y) = ((px as usize) << shift, (py as usize) << shift);
            px >= 0
                && py >= 0
                && (px as usize) < view.width()
                && (py as usize) < view.height()
                && grid.is_none_or(|g| {
                    g.available(luma_x as isize, luma_y as isize)
                        || transform_tree::decoded_before(cu, tu, luma_x, luma_y)
                })
        };
        // Availability is decided per grid cell: coded blocks, transform
        // units and the coded picture size are multiples of a cell, so it
        // is the same for every sample of one. A run of `unit` samples on
        // either edge lies in one cell (the block is cell aligned).
        let unit = crate::motion::GRID_SIZE >> shift;
        debug_assert!(x.is_multiple_of(unit) && y.is_multiple_of(unit));
        // Substitution proceeds bottom-left through the corner to top-right.
        let mut refs = [None; 2 * MAX_EDGE + 1];
        let refs = &mut refs[..=4 * n];
        let mut cell_available = false;
        for (i, v) in refs.iter_mut().enumerate() {
            let (px, py, cell_start) = if i < 2 * n {
                let py = y + 2 * n - 1 - i;
                (x as isize - 1, py as isize, i.is_multiple_of(unit))
            } else {
                // The corner (i = 2n) and the top row from it.
                let along = i - 2 * n;
                let px = x as isize + along as isize - 1;
                (
                    px,
                    y as isize - 1,
                    along == 0 || (along - 1).is_multiple_of(unit),
                )
            };
            if cell_start {
                cell_available = available(px, py);
            }
            if cell_available {
                *v = Some(i32::from(view.row(py as usize)[px as usize]));
            }
        }
        let mut last = refs.iter().flatten().next().copied().unwrap_or(128);
        let mut chain = [0; 2 * MAX_EDGE + 1];
        for (out, sample) in chain.iter_mut().zip(refs) {
            last = sample.unwrap_or(last);
            *out = last;
        }
        let edges = |samples: &[i32]| Edges {
            top: std::array::from_fn(|i| samples[2 * n + 1 + i.min(2 * n - 1)]),
            left: std::array::from_fn(|i| samples[2 * n - 1 - i.min(2 * n - 1)]),
            corner: samples[2 * n],
        };
        let raw = edges(&chain);
        let luma = plane == PlaneIndex::Y;
        if luma && n >= 8 {
            let unfiltered = chain;
            for i in 1..4 * n {
                chain[i] = (unfiltered[i - 1] + 2 * unfiltered[i] + unfiltered[i + 1] + 2) >> 2;
            }
        }
        Self {
            raw,
            smooth: edges(&chain),
            side: n,
            luma,
        }
    }

    pub(crate) fn predict(&self, dsp: &Dsp, selected: u8, out: &mut [u8]) {
        let (mode, edges) = self.mode(selected);
        dsp.vvc_intra_predict(self.side, mode, &edges.top, &edges.left, edges.corner, out);
    }

    /// [`Self::predict`] in the kernel's natural orientation: true when
    /// `out` holds the block transposed (horizontal directions), for
    /// transpose-invariant costs such as SATD.
    fn predict_oriented(&self, dsp: &Dsp, selected: u8, out: &mut [u8]) -> bool {
        let (mode, edges) = self.mode(selected);
        dsp.vvc_intra_predict_oriented(self.side, mode, &edges.top, &edges.left, edges.corner, out)
    }

    /// The DSP mode of direction `selected` and the references it reads.
    fn mode(&self, selected: u8) -> (nc_dsp::VvcIntraMode, &Edges) {
        // Square-block integer diagonals exceed the normative filter threshold
        // from 8x8 upward. Fractional luma interpolation is handled by DSP.
        let filtered = self.luma && self.side >= 8 && matches!(selected, PLANAR | 2 | 34 | 66);
        let edges = if filtered { &self.smooth } else { &self.raw };
        let mode = match selected {
            PLANAR => nc_dsp::VvcIntraMode::Planar,
            DC => nc_dsp::VvcIntraMode::Dc,
            HORIZONTAL => nc_dsp::VvcIntraMode::Horizontal,
            VERTICAL => nc_dsp::VvcIntraMode::Vertical,
            _ => nc_dsp::VvcIntraMode::Angular {
                direction: selected,
                luma: self.luma,
            },
        };
        (mode, edges)
    }
}

/// The prediction of transform unit `tu` of `cu` (§8.4.5.1: intra
/// prediction runs per transform block).
pub(crate) fn prediction(
    dsp: &Dsp,
    picture: &Picture,
    grid: Option<&MotionGrid>,
    plane: PlaneIndex,
    (tu, cu): (&Block, &Block),
    mode: u8,
) -> Vec<u8> {
    let references = References::new(picture, grid, plane, tu, cu);
    let mut out = vec![0; references.side * references.side];
    references.predict(dsp, mode, &mut out);
    out
}

pub(crate) fn supported(mode: u8) -> Result<u8> {
    if mode < 67 {
        Ok(mode)
    } else {
        Err(DecodeError::Unsupported("VVC intra direction"))
    }
}

/// Which luma directions get full RD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirectionSearch {
    /// The four core modes and the cheapest `angular_candidates` others by
    /// the SATD proxy ([`shortlist_directions`]), whose first pass visits
    /// every `coarse_step`-th angular direction (a power of two); with a
    /// non-zero `rd_candidates`, only that many of them, cheapest first.
    Ranked {
        angular_candidates: usize,
        coarse_step: u8,
        rd_candidates: usize,
    },
    /// The four core modes and the six MPMs, without a proxy sweep: HEVC's
    /// `hevc.coarse_inter_intra` for intra CUs in P frames.
    CoreAndMpm,
}

/// First angular direction (2) and the number of intra modes (67).
const FIRST_ANGULAR: u8 = 2;
const MODES: u8 = 67;

/// The directions given full RD: the four core modes plus the
/// `angular_candidates` cheapest others by `proxy` (SATD plus signalling),
/// and of those only the `rd_candidates` cheapest by `proxy` when it is
/// non-zero (core modes included: a smooth block's angular proxies, or an
/// edge's core ones, rarely win the full RD).
fn shortlist_directions(
    angular_candidates: usize,
    coarse_step: u8,
    rd_candidates: usize,
    mut proxy: impl FnMut(u8) -> f32,
) -> Vec<u8> {
    let mut costs = [None; MODES as usize];
    let mut cost = |m: u8| *costs[usize::from(m)].get_or_insert_with(|| proxy(m));
    let exhaustive = usize::from(MODES) - CORE_MODES.len();
    let kept = if angular_candidates >= exhaustive {
        nc_encoder::shortlist_intra(CORE_MODES, 0..MODES, angular_candidates, &mut cost)
    } else {
        coarse_to_fine(angular_candidates, coarse_step, &mut cost)
    };
    if rd_candidates == 0 || kept.len() <= rd_candidates {
        return kept;
    }
    let mut ranked: Vec<(u8, f32)> = kept.into_iter().map(|m| (m, cost(m))).collect();
    ranked.sort_by(|a, b| a.1.total_cmp(&b.1));
    ranked
        .into_iter()
        .take(rd_candidates)
        .map(|(m, _)| m)
        .collect()
}

/// The core modes and the `angular_candidates` cheapest angular directions,
/// coarse to fine as VTM's fast intra search: the proxy visits every
/// `coarse_step`-th angular direction, then, halving the step down to one,
/// the two directions that far from each direction kept so far, and keeps
/// the cheapest `angular_candidates` of those seen. Neighbouring directions
/// predict nearly alike, so a direction whose neighbours both ranked poorly
/// rarely wins: a step of 2 skips about a quarter of the proxy predictions,
/// 4 about half.
fn coarse_to_fine(
    angular_candidates: usize,
    coarse_step: u8,
    cost: &mut impl FnMut(u8) -> f32,
) -> Vec<u8> {
    let mut kept = nc_encoder::shortlist_intra(
        CORE_MODES,
        (FIRST_ANGULAR..MODES).step_by(usize::from(coarse_step.max(1))),
        angular_candidates,
        &mut *cost,
    );
    let mut distance = coarse_step / 2;
    while distance > 0 {
        let neighbours: Vec<u8> = kept[CORE_MODES.len()..]
            .iter()
            .flat_map(|&m| [m.checked_sub(distance), m.checked_add(distance)])
            .flatten()
            .filter(|m| (FIRST_ANGULAR..MODES).contains(m))
            .collect();
        kept = nc_encoder::shortlist_intra(
            CORE_MODES,
            kept[CORE_MODES.len()..].iter().copied().chain(neighbours),
            angular_candidates,
            &mut *cost,
        );
        distance /= 2;
    }
    kept
}

/// The key-frame planner's leaf cost (`CodecBackend::intra_leaf_cost`):
/// luma only, DC predicted from the source neighbours (the reconstruction
/// does not exist yet), transformed, quantised and priced as coded, as
/// HEVC's `key_leaf_cost`. The direction search refines the chosen leaves.
/// A CU of several transform units sums them.
pub(crate) fn leaf_cost(
    dsp: &Dsp,
    source: &Picture,
    block: &Block,
    contexts: &Contexts,
    quant: recon::Quant,
    lambda: f32,
    scratch: &mut recon::QuantScratch,
) -> f32 {
    let mut snapshot = contexts.clone();
    let mut bits = BitCost::default();
    mode(&mut bits, &mut snapshot, mpm(PLANAR, PLANAR), DC).expect("valid intra mode");
    let distortion: u64 = transform_tree::units(block)
        .map(|tu| {
            let references = References::new(source, None, PlaneIndex::Y, &tu, block);
            luma_cost(
                dsp,
                source,
                &references,
                &tu,
                DC,
                quant,
                &mut bits,
                &mut snapshot,
                scratch,
            )
        })
        .sum();
    distortion as f32 + lambda * bits.0
}

/// Luma reconstruction SSE of `block` predicted in direction `selected`;
/// adds its coefficient bits to `bits` (adapting `contexts`).
#[allow(clippy::too_many_arguments)]
fn luma_cost(
    dsp: &Dsp,
    source: &Picture,
    references: &References,
    block: &Block,
    selected: u8,
    quant: recon::Quant,
    bits: &mut BitCost,
    contexts: &mut Contexts,
    scratch: &mut recon::QuantScratch,
) -> u64 {
    let (x, y, n) = (block.x, block.y, block.size());
    let mut buffer = [0u8; MAX_BLOCK_SAMPLES];
    let pred = &mut buffer[..n * n];
    references.predict(dsp, selected, pred);
    let levels = recon::quantize(dsp, source, PlaneIndex::Y, x, y, pred, quant, None, scratch);
    let mut predicted = PlaneViewMut::new(pred, n, n, n).unwrap();
    recon::add(dsp, &mut predicted, levels, quant.qp);
    let source = source
        .plane(PlaneIndex::Y)
        .region(x as isize, y as isize, n, n)
        .unwrap();
    if levels.iter().any(|&v| v != 0) {
        crate::coeff::code(bits, &mut contexts.coeff, levels, n, 0).expect("valid coefficients");
    }
    u64::from(
        dsp.variance(
            nc_dsp::BlockSize::new(n, n).unwrap(),
            &source,
            &predicted.as_view(),
        )
        .sse,
    )
}

/// Exact luma reconstruction SSE plus context-adaptive coefficient and mode
/// bit estimates. Chroma follows separately (`chroma::choose`).
///
/// A CU of several transform units (64x64) is priced on its first, whose
/// references all lie outside the CU: pricing the others would need each
/// candidate's earlier units reconstructed first. (Not measured separately;
/// screened with the 64x64 CTUs, docs/handoff/vvc.md.)
/// The shared engine decides intra versus inter; this selects the codec's intra
/// direction, like the codec-local intra choices in the other backends.
pub(crate) fn choose(
    dsp: &Dsp,
    source: &Picture,
    recon: &Picture,
    grid: Option<&MotionGrid>,
    block: &Block,
    contexts: &Contexts,
    quantizers: &recon::Quantizers,
    lambda: f32,
    search: DirectionSearch,
    scratch: &mut recon::QuantScratch,
) -> (u8, f32) {
    let candidates = grid.map_or(mpm(PLANAR, PLANAR), |g| g.intra_mpm(block));
    let cu = block;
    let block = &transform_tree::units(cu)
        .next()
        .expect("a CU has a transform unit");
    let references = References::new(recon, grid, PlaneIndex::Y, block, cu);
    let n = block.size();
    let source_luma = source
        .plane(PlaneIndex::Y)
        .region(block.x as isize, block.y as isize, n, n)
        .unwrap();
    let mut proxy = [0u8; MAX_BLOCK_SAMPLES];
    let selected = match search {
        DirectionSearch::CoreAndMpm => {
            let mut modes = CORE_MODES.to_vec();
            modes.extend(candidates.iter().filter(|m| !CORE_MODES.contains(m)));
            modes
        }
        DirectionSearch::Ranked {
            angular_candidates,
            coarse_step,
            rd_candidates,
        } => {
            // SATD is transpose invariant, so horizontal directions are
            // ranked in the kernel's transposed layout against the
            // transposed source, without transposing each prediction.
            let mut transposed_samples = [0u8; MAX_BLOCK_SAMPLES];
            for (row, out) in transposed_samples[..n * n].chunks_exact_mut(n).enumerate() {
                for (column, sample) in out.iter_mut().enumerate() {
                    *sample = source_luma.row(column)[row];
                }
            }
            let source_transposed =
                nc_common::PlaneView::new(&transposed_samples, n, n, n).unwrap();
            shortlist_directions(angular_candidates, coarse_step, rd_candidates, |m| {
                let transposed = references.predict_oriented(dsp, m, &mut proxy[..n * n]);
                let predicted = nc_common::PlaneView::new(&proxy, n, n, n).unwrap();
                let source = if transposed {
                    &source_transposed
                } else {
                    &source_luma
                };
                dsp.satd(nc_dsp::BlockSize::new(n, n).unwrap(), source, &predicted) as f32
                    + lambda.sqrt() * mode_bits(contexts, candidates, m)
            })
        }
    };
    selected
        .into_iter()
        .map(|selected| {
            let mut snapshot = contexts.clone();
            let mut bits = BitCost::default();
            mode(&mut bits, &mut snapshot, candidates, selected).expect("valid intra mode");
            let distortion = luma_cost(
                dsp,
                source,
                &references,
                block,
                selected,
                quantizers.plane(PlaneIndex::Y, true),
                &mut bits,
                &mut snapshot,
                scratch,
            );
            (selected, distortion as f32 + lambda * bits.0)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagonal_content_selects_angular_and_preserves_core_rd_candidates() {
        let mut picture = Picture::new(64, 64, 0).unwrap();
        for plane in PlaneIndex::ALL {
            let mut view = picture.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                for (x, value) in view.row_mut(y).iter_mut().enumerate() {
                    *value = if plane == PlaneIndex::Y {
                        40 + (((x + y) / 4) % 2) as u8 * 160
                    } else {
                        128
                    };
                }
            }
        }
        let dsp = Dsp::new();
        let block = Block {
            x: 16,
            y: 16,
            log2_size: 4,
        };
        let contexts = Contexts::new(22, false);
        let evaluate = |budget| {
            choose(
                &dsp,
                &picture,
                &picture,
                None,
                &block,
                &contexts,
                &recon::Quantizers::defaults(22),
                5.7,
                DirectionSearch::Ranked {
                    angular_candidates: budget,
                    coarse_step: 2,
                    rd_candidates: 0,
                },
                &mut recon::QuantScratch::default(),
            )
        };
        let core = evaluate(0);
        let ranked = evaluate(8);
        let exhaustive = evaluate(63);
        assert!(!CORE_MODES.contains(&ranked.0), "selected {}", ranked.0);
        assert!(ranked.1 < core.1, "ranked {} core {}", ranked.1, core.1);
        assert!(exhaustive.1 <= ranked.1);
    }

    #[test]
    fn mpm_lists_are_valid_and_estimates_match_binarization() {
        for left in 0..67 {
            for above in 0..67 {
                let candidates = mpm(left, above);
                let mut sorted = candidates;
                sorted.sort_unstable();
                assert!(sorted.iter().all(|&m| m < 67));
                assert!(sorted.windows(2).all(|v| v[0] != v[1]));
            }
        }
        for left in [0, 1, 2, 18, 34, 50, 66] {
            for above in [0, 1, 2, 18, 34, 50, 66] {
                let candidates = mpm(left, above);
                let contexts = Contexts::new(37, false);
                for selected in 0..67 {
                    let mut snapshot = contexts.clone();
                    let mut bits = BitCost::default();
                    assert_eq!(
                        mode(&mut bits, &mut snapshot, candidates, selected).unwrap(),
                        selected
                    );
                    assert!((mode_bits(&contexts, candidates, selected) - bits.0).abs() < 1e-5);
                }
            }
        }
    }
}
