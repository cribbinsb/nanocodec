//! The encoder's choice of an inter CU's motion beyond the engine's vector.
//!
//! The engine decides inter CUs with quarter-sample vectors. Each inter CU
//! also considers, ranked by luma SATD plus √λ-weighted bits:
//! - with `vvc.amvr_search`, the vector rounded to whole (and four)
//!   samples, which code a shorter AMVP difference (AMVR);
//! - regular merge candidates off the quarter-sample grid (merged from an
//!   affine neighbour, or pairwise averages at an eighth sample in lists of
//!   three or more, within `vvc.pairwise_merge_reach` of the vector without
//!   affine motion; the engine cannot price them);
//!
//! and with affine motion enabled (`vvc.affine`):
//! - its sub-block merge candidates (`vvc.affine_merge`);
//! - an affine AMVP model fitted by `affine_search::refine` from the vector
//!   and from the best merged model (`vvc.affine_amvp`).
//!
//! The best is confirmed against the vector by full luma rate-distortion
//! cost: SATD alone mispredicts a quarter of these decisions.
//!
//! Speed heuristics (measured on `bodycam_bc1`, antare, airport and
//! `crowd_mot17_09` at 300 kbps and QP 36; docs/handoff/vvc.md
//! "vvc-quality4"): both searches run only where the vector's luma SATD
//! per sample over √λ exceeds a gate (`vvc.affine_merge_gate` 0.1 keeps
//! ~90% of the merged models' gain; `vvc.affine_amvp_gate` 0.4 keeps ~70%
//! of the fitted models' at ~11% of the area), the fit only where the
//! neighbours' motion differs from the vector (`motion_varies`: half the
//! static CUs skipped at ~1% of the gain), and the search predicts in 8x8
//! blocks (`Frame::predict_coarse`).
use super::VvcBackend;
use super::references::merge_position;
use crate::affine::Model;
use crate::affine_candidates::{self, AFFINE_AMVP, MAX_SUBBLOCK_MERGE};
use crate::affine_search::{self, Frame};
use crate::motion::{Amvr, Motion, Mv16, PAIRWISE_LIST_SIZE, Predictors};
use crate::{
    inter,
    syntax::{self, AmvpRates},
};
use nc_common::{Picture, PlaneIndex, Source};
use nc_encoder::Block;
use std::borrow::Cow;
use std::cell::OnceCell;

/// Cross-search moves on each coarse AMVR grid around the rounded vector
/// (`coarse_vector`): two reach a point two grid steps away, beyond which a
/// coarser vector rarely still predicts as well as the engine's.
const AMVR_REFINE_STEPS: usize = 2;
/// Points one CU's coarse search can hold: the engine's vector, and per
/// precision the rounded vector and four neighbours per move.
const AMVR_MAX_POINTS: usize = 1 + 2 * (1 + 4 * AMVR_REFINE_STEPS);

/// The length (|x| + |y|, whole samples) of the AMVP difference `mv` codes
/// against the nearer of its quarter-sample predictors: the bits a coarser
/// precision can save grow with it.
fn amvp_difference_samples(p: &Predictors, mv: Mv16) -> f32 {
    p.amvp[Amvr::Quarter as usize]
        .iter()
        .map(|pred| (mv.x - pred.x).abs() + (mv.y - pred.y).abs())
        .min()
        .unwrap_or(0) as f32
        / SIXTEENTHS_PER_SAMPLE
}

/// Mv16 units per sample.
const SIXTEENTHS_PER_SAMPLE: f32 = 16.0;

/// What the searches of one CU share.
struct Search<'a> {
    frame: Frame<'a>,
    p: Predictors,
    /// The engine's vector, its luma prediction (borrowed from the
    /// engine's cache when it kept one; `None` for a whole-sample vector it
    /// did not keep, which is measured in the reference and copied only if
    /// a confirmation needs it) and SATD, and its SATD-domain cost.
    mv: Mv16,
    rates: VectorRates,
    vector_prediction: Option<Cow<'a, [u8]>>,
    vector_satd: u32,
    vector_cost: f32,
    /// √λ: the SATD-domain price of a bit.
    satd_lambda: f32,
    /// The vector's luma SATD per sample over √λ (the gates' measure).
    leftover: f32,
}

/// The prices all one-vector motion of one CU shares
/// (`VvcBackend::vector_rates`): each context is read once per CU, not once
/// per vector, predictor and precision.
pub(super) struct VectorRates {
    cu: Block,
    /// Bits of a skip CU before its `merge_idx`.
    merge: f32,
    /// The AMVP prices, made for the first vector that is not a merge
    /// candidate: two vectors in three are on a static clip, and many CUs
    /// price nothing else.
    amvp: OnceCell<CuAmvpRates>,
}

/// [`VectorRates`] of an AMVP CU.
struct CuAmvpRates {
    /// Bits before the MVD, `ref_idx_l0` included.
    prefix: f32,
    motion: AmvpRates,
}

/// A grid point the coarse search measured, and its cost once priced.
#[derive(Clone, Copy, Default)]
struct CoarsePoint {
    mv: Mv16,
    satd: f32,
    cost: Option<f32>,
}

/// The points of one CU's coarse search, each measured once and priced at
/// most once.
struct CoarsePoints<'a> {
    backend: &'a VvcBackend,
    search: &'a Search<'a>,
    points: [CoarsePoint; AMVR_MAX_POINTS],
    count: usize,
    /// Points measured before the present precision. The grids nest (every
    /// four-sample point is a whole-sample point), so it may meet them
    /// again; its own points do not recur within [`AMVR_REFINE_STEPS`] moves
    /// (the centre just left aside), and are not looked up.
    known: usize,
}

impl<'a> CoarsePoints<'a> {
    /// The engine's vector is the first known point.
    fn new(backend: &'a VvcBackend, search: &'a Search<'a>) -> Self {
        let mut points = [CoarsePoint::default(); AMVR_MAX_POINTS];
        points[0] = CoarsePoint {
            mv: search.mv,
            satd: search.vector_satd as f32,
            cost: Some(search.vector_cost),
        };
        Self {
            backend,
            search,
            points,
            count: 1,
            known: 1,
        }
    }

    fn begin_precision(&mut self) {
        self.known = self.count;
    }

    /// The cost of whole-sample `mv` if it is below `bound`. Bits cost at
    /// least nothing, so a SATD that reaches the bound settles it unpriced.
    #[inline]
    fn cost_below(&mut self, mv: Mv16, bound: f32) -> Option<f32> {
        let s = self.search;
        let known = self.points[..self.known].iter().position(|p| p.mv == mv);
        let index = known.unwrap_or_else(|| {
            self.points[self.count] = CoarsePoint {
                mv,
                satd: s.frame.whole_sample_satd(mv) as f32,
                cost: None,
            };
            self.count += 1;
            self.count - 1
        });
        let point = &mut self.points[index];
        if point.satd >= bound {
            return None;
        }
        let cost = *point.cost.get_or_insert_with(|| {
            point.satd + s.satd_lambda * self.backend.vector_bits(&s.rates, &s.p, mv)
        });
        (cost < bound).then_some(cost)
    }
}

impl VvcBackend {
    /// The motion of inter CU `block`, which the engine chose to code at
    /// vector `mv`: the cheapest alternative of the module's searches
    /// where full luma RD confirms it, else the vector.
    pub(super) fn choose_motion(
        &self,
        block: &Block,
        mv: Mv16,
        source: &Source<'_>,
        reference: &Picture,
    ) -> Motion {
        let vector = Motion::Vector(mv);
        // Under intra refresh the engine's vector stands: it is the one
        // checked against the refresh window (`RefreshWindow::allows_area`);
        // the alternatives here (off-grid merge averages, affine models,
        // coarser AMVR vectors) are not, and could read the dirty region.
        if self.refresh.is_some() {
            return vector;
        }
        let affine = self.tools.affine.enabled();
        // Without affine motion, only pairwise averages leave the grid, and
        // only those near the vector are tried: a far average rarely beats
        // it, and each costs an exact prediction and two RD checks.
        let reach = 4 * self.pairwise_merge_reach;
        let near = |c: Mv16| affine || ((c.x - mv.x).abs() <= reach && (c.y - mv.y).abs() <= reach);
        let pairwise = affine || (reach > 0 && self.tools.merge_candidates >= PAIRWISE_LIST_SIZE);
        if !pairwise && self.amvr_precisions.is_empty() {
            return vector;
        }
        let p = self.predictors(block);
        let merge_near = affine
            || pairwise
                && p.merge
                    .vectors_into(self.active_ref)
                    .any(|m| m.quarter().is_none() && near(m));
        let coarse = !self.amvr_precisions.is_empty()
            && amvp_difference_samples(&p, mv) >= self.amvr_search_min_mvd;
        if !merge_near && !coarse {
            return vector;
        }
        let search = self.search(block, mv, p, source, reference);
        let mut best = if merge_near {
            self.off_grid_merge(&search, near)
        } else {
            None
        };
        // The off-grid candidate's prediction is kept in `rd_best_prediction`
        // for its confirmation unless an affine model replaces it.
        let off_grid = best.map(|(candidate, _)| candidate);
        let mut best_affine = None;
        if affine && self.affine_search.merge && search.leftover > self.affine_search.merge_gate {
            best_affine = self.affine_merge(&search);
        }
        if affine
            && self.affine_search.amvp
            && search.leftover > self.affine_search.amvp_gate
            && syntax::affine_signalled(self.tools, block)
            && affine_candidates::motion_varies(&self.motion, block, mv)
            && let Some(fitted) = self.affine_amvp(&search, best_affine)
        {
            keep_cheapest(&mut best_affine, fitted.0, fitted.1);
        }
        if let Some((model, cost)) = best_affine {
            keep_cheapest(&mut best, Motion::Affine(model), cost);
        }
        if coarse && let Some((coarse_mv, cost)) = self.coarse_vector(&search) {
            keep_cheapest(&mut best, Motion::Vector(coarse_mv), cost);
        }
        let Some((candidate, cost)) = best.filter(|&(_, cost)| cost < search.vector_cost) else {
            return vector;
        };
        if Some(candidate) == off_grid && !self.confirms_off_grid(&search, cost) {
            return candidate;
        }
        // Both predictions are known already: the vector's from the search,
        // the off-grid candidate's from its ranking.
        let kept = self.rd_best_prediction.borrow();
        let known = (Some(candidate) == off_grid).then_some(&kept[..]);
        let wins = self.luma_rd(&search, &candidate, known)
            < self.luma_rd(&search, &vector, search.vector_prediction.as_deref());
        if wins { candidate } else { vector }
    }

    /// Whether the off-grid merge candidate of SATD-domain cost `cost` is
    /// confirmed against the vector by luma rate-distortion cost
    /// (`vvc.pairwise_merge_check`). Speed heuristic
    /// (`vvc.pairwise_merge_sure_ratio`): a candidate whose SATD cost is at
    /// most that fraction of the vector's is taken unchecked, skipping two
    /// luma RD codings; a clear SATD lead rarely reverses under RD (the
    /// SATD winner wins 82-84% of all checks, chart clips at CBR 600).
    /// SATD leads are small (0.8 changes nothing): Jetson cycles (chart
    /// clips, 150 f) / L1 J (2026-11-14 draw): 0.9 -0.2% / -0.24%, 0.97
    /// -0.4% / -0.15%.
    fn confirms_off_grid(&self, search: &Search<'_>, cost: f32) -> bool {
        self.pairwise_merge_check && cost > self.pairwise_merge_sure_ratio * search.vector_cost
    }

    /// The shared state of `block`'s searches (its predictors `p`), with
    /// the vector's cost (from the engine's cached prediction when it kept
    /// one).
    fn search<'a>(
        &'a self,
        block: &Block,
        mv: Mv16,
        p: Predictors,
        source: &'a Source<'a>,
        reference: &'a Picture,
    ) -> Search<'a> {
        let frame = Frame {
            dsp: &self.dsp,
            source,
            reference,
            cu: *block,
        };
        let satd_lambda = self.lambda.sqrt();
        let cached = mv
            .quarter()
            .is_some_and(|q| self.cached_luma == Some((*block, q, self.active_ref)));
        let vector_prediction = if cached {
            Some(Cow::Borrowed(&self.cached_luma_samples[..]))
        } else if Amvr::Integer.holds(mv) {
            None
        } else {
            let mut prediction = Vec::new();
            vector_prediction(&frame, mv, &mut prediction);
            Some(Cow::Owned(prediction))
        };
        let vector_satd = match &vector_prediction {
            Some(prediction) => frame.satd(prediction),
            None => frame.whole_sample_satd(mv),
        };
        let distortion = vector_satd as f32;
        let rates = self.vector_rates(block, &p);
        Search {
            vector_cost: distortion + satd_lambda * self.vector_bits(&rates, &p, mv),
            leftover: distortion / (satd_lambda * block.area() as f32),
            frame,
            p,
            mv,
            rates,
            vector_prediction,
            vector_satd,
            satd_lambda,
        }
    }

    /// The cheapest regular merge candidate into the CU's reference off the
    /// quarter-sample grid among those `near` accepts.
    fn off_grid_merge(&self, s: &Search<'_>, near: impl Fn(Mv16) -> bool) -> Option<(Motion, f32)> {
        let mut best = None;
        let ref_idx = self.active_ref;
        // The RD buffers are free until the confirmation (`luma_rd`), which
        // reuses the cheapest candidate's prediction from `kept`.
        let mut prediction = self.rd_prediction.borrow_mut();
        let mut kept = self.rd_best_prediction.borrow_mut();
        for (index, candidate) in s.p.merge.of_reference(ref_idx) {
            if candidate.quarter().is_none()
                && near(candidate)
                && s.p.merge.position(candidate, ref_idx) == Some(index)
            {
                let bits = self.vector_bits(&s.rates, &s.p, candidate);
                vector_prediction(&s.frame, candidate, &mut prediction);
                let satd = s.frame.satd(&prediction);
                let cost = satd as f32 + s.satd_lambda * bits;
                if keep_cheapest(&mut best, Motion::Vector(candidate), cost) {
                    std::mem::swap(&mut *prediction, &mut *kept);
                }
            }
        }
        best
    }

    /// The cheapest coarse-precision vector (`vvc.amvr_search`) by SATD plus
    /// √λ-weighted bits: for each searched precision, the vector rounded to
    /// its grid, then a cross search on that grid (one grid step each way,
    /// moving to the best, up to [`AMVR_REFINE_STEPS`] times). A coarser
    /// vector codes a shorter MVD (§7.4.11.5 `AmvrShift`); the cross search
    /// finds the grid point that predicts best, not just the nearest one, as
    /// `VVenC`'s per-precision search does (it values AMVR at +3.0 to +4.8 %
    /// bits in flat-P coding, docs/analysis/tool-coverage-2026-12-01.md #3).
    /// A whole-sample prediction is the reference block itself, so each point
    /// is one SATD; its bits are priced only where the SATD alone could win.
    fn coarse_vector(&self, s: &Search<'_>) -> Option<(Mv16, f32)> {
        let mut best = None;
        let mut points = CoarsePoints::new(self, s);
        for &precision in self.amvr_precisions {
            points.begin_precision();
            let step = 1 << precision.shift();
            let mut centre = precision.round(s.mv);
            // Every cost is finite: the start always has one.
            let Some(mut centre_cost) = points.cost_below(centre, f32::INFINITY) else {
                continue;
            };
            // The centre the search came from: it cost more than the
            // present one, so it cannot win.
            let mut left = None;
            for _ in 0..AMVR_REFINE_STEPS {
                let mut moved = None;
                for (dx, dy) in [(step, 0), (-step, 0), (0, step), (0, -step)] {
                    let candidate = Mv16 {
                        x: centre.x + dx,
                        y: centre.y + dy,
                    };
                    if left == Some(candidate) {
                        continue;
                    }
                    let bound = moved.map_or(centre_cost, |(_, cost)| cost);
                    if let Some(cost) = points.cost_below(candidate, bound) {
                        moved = Some((candidate, cost));
                    }
                }
                let Some((candidate, cost)) = moved else {
                    break;
                };
                left = Some(centre);
                (centre, centre_cost) = (candidate, cost);
            }
            if centre != s.mv {
                keep_cheapest(&mut best, centre, centre_cost);
            }
        }
        best
    }

    /// The cheapest distinct, non-translational sub-block merge candidate.
    fn affine_merge(&self, s: &Search<'_>) -> Option<(Model, f32)> {
        let cu = &s.frame.cu;
        if !syntax::subblock_merge_signalled(self.tools, cu) {
            return None;
        }
        let list = self.subblock_merge_list(cu);
        let mut prediction = vec![0u8; cu.area()];
        let mut best = None;
        for (index, model) in list.iter().enumerate() {
            if !affine_search::is_affine(model) || list[..index].contains(model) {
                continue;
            }
            let bits = self.subblock_merge_bits(&s.p, index);
            let cost = s.frame.model_satd(model, &mut prediction) as f32 + s.satd_lambda * bits;
            keep_cheapest(&mut best, *model, cost);
        }
        best
    }

    /// The best 4-parameter AMVP model fitted from the vector and, where it
    /// beat the vector, from the best merged model `merged`.
    fn affine_amvp(&self, s: &Search<'_>, merged: Option<(Model, f32)>) -> Option<(Model, f32)> {
        let preds = affine_candidates::amvp_list(&self.motion, &s.frame.cu, false);
        let translation = Model {
            cp: [s.mv, s.mv, Mv16::ZERO],
            six: false,
        };
        let merged = merged
            .filter(|&(model, cost)| !model.six && cost < s.vector_cost)
            .map(|(model, _)| model);
        let mut best = None;
        // The translation's search prediction is the vector's (one vector
        // for every block).
        let known = s.vector_prediction.as_deref().map(|p| (p, s.vector_satd));
        let starts = std::iter::once((translation, known)).chain(merged.map(|model| (model, None)));
        for (start, known) in starts {
            let (model, cost) = affine_search::refine(
                &s.frame,
                start,
                known,
                self.affine_search.iterations,
                |m, satd| satd as f32 + s.satd_lambda * self.affine_amvp_bits(s, &preds, m),
            );
            if affine_search::is_affine(&model) {
                keep_cheapest(&mut best, model, cost);
            }
        }
        best
    }

    /// Full luma rate-distortion cost of coding the CU at `motion`:
    /// quantised residual error plus λ times its coefficient and motion
    /// bits. `known` is its luma prediction when the search already made it.
    fn luma_rd(&self, s: &Search<'_>, motion: &Motion, known: Option<&[u8]>) -> f32 {
        let cu = &s.frame.cu;
        let mut predicted = self.rd_prediction.borrow_mut();
        let prediction = if let Some(prediction) = known {
            prediction
        } else {
            inter::predict_cu_into(
                &self.dsp,
                s.frame.reference,
                PlaneIndex::Y,
                cu,
                motion,
                &mut predicted,
            );
            &predicted[..]
        };
        let quant = self.quantizers().plane(PlaneIndex::Y, false);
        let (sse, coefficient_bits) = crate::inter_cost::residual_cost(
            &self.dsp,
            (s.frame.source, None),
            cu,
            prediction,
            &self.contexts.coeff,
            (quant, self.tools.max_tb_log2()),
            &mut self.planning_scratch.borrow_mut(),
        );
        let motion_bits = match motion {
            Motion::Vector(mv) => self.vector_bits(&s.rates, &s.p, *mv),
            Motion::Affine(model) => {
                if let Some(index) = self.subblock_merge_position(cu, model) {
                    self.subblock_merge_bits(&s.p, index)
                } else {
                    let preds = affine_candidates::amvp_list(&self.motion, cu, model.six);
                    self.affine_amvp_bits(s, &preds, model)
                }
            }
        };
        sse + self.lambda * (coefficient_bits + motion_bits)
    }

    /// The sub-block merge list of `cu`.
    fn subblock_merge_list(&self, cu: &Block) -> Vec<Model> {
        affine_candidates::merge_list(
            &self.motion,
            cu,
            MAX_SUBBLOCK_MERGE,
            self.tools.affine.six(),
        )
    }

    /// The `merge_subblock_idx` of the first sub-block merge candidate of
    /// `cu` equal to `model`.
    pub(super) fn subblock_merge_position(&self, cu: &Block, model: &Model) -> Option<usize> {
        if !syntax::subblock_merge_signalled(self.tools, cu) {
            return None;
        }
        self.subblock_merge_list(cu)
            .iter()
            .position(|candidate| candidate == model)
    }

    /// The shared prices of `cu`'s one-vector motion, from its predictors `p`
    /// and the contexts as they stand (neither may change while they are
    /// used); with affine motion enabled, they include the flags saying the
    /// motion is not affine.
    #[inline]
    pub(super) fn vector_rates(&self, cu: &Block, p: &Predictors) -> VectorRates {
        let c = &self.contexts;
        let not_subblock = if syntax::subblock_merge_signalled(self.tools, cu) {
            c.subblock_merge[p.affine_ctx].bits(false)
        } else {
            0.
        };
        VectorRates {
            cu: *cu,
            merge: c.skip[p.skip_ctx].bits(true) + not_subblock,
            amvp: OnceCell::new(),
        }
    }

    /// Estimated bits of coding one-vector motion `mv` for the CU of `rates`
    /// into the reference of its predictors `p` (`amvp_ref`): skip or merge,
    /// else AMVP with its reference index.
    #[inline]
    pub(super) fn vector_bits(&self, rates: &VectorRates, p: &Predictors, mv: Mv16) -> f32 {
        if let Some(index) = merge_position(p, mv) {
            let size = self.tools.merge_candidates;
            return rates.merge + syntax::merge_index_bits(&self.contexts, size, index);
        }
        let amvp = self.cu_amvp_rates(rates, p);
        amvp.prefix + amvp.motion.vector_coding(&p.amvp, mv).2
    }

    /// The AMVP prices of the CU of `rates`, made on first use.
    #[inline]
    fn cu_amvp_rates<'r>(&self, rates: &'r VectorRates, p: &Predictors) -> &'r CuAmvpRates {
        rates.amvp.get_or_init(|| {
            let c = &self.contexts;
            let not_affine = if syntax::affine_signalled(self.tools, &rates.cu) {
                c.affine[p.affine_ctx].bits(false)
            } else {
                0.
            };
            let references = self.references.syntax.active;
            CuAmvpRates {
                prefix: c.skip[p.skip_ctx].bits(false)
                    + c.intra[p.intra_ctx].bits(false)
                    + c.merge.bits(false)
                    + not_affine
                    + syntax::ref_index_bits(c, references, p.amvp_ref),
                motion: AmvpRates::new(c),
            }
        })
    }

    /// Estimated bits of merging sub-block candidate `index` (as a skip CU).
    fn subblock_merge_bits(&self, p: &Predictors, index: usize) -> f32 {
        self.contexts.skip[p.skip_ctx].bits(true)
            + syntax::subblock_merge_bits(&self.contexts, p.affine_ctx, index)
    }

    /// Estimated bits of affine AMVP model `model` for the CU of `s` against
    /// its predictors `preds` (the affine flags and the MVDs).
    fn affine_amvp_bits(&self, s: &Search<'_>, preds: &[Model; AFFINE_AMVP], model: &Model) -> f32 {
        let (c, p) = (&self.contexts, &s.p);
        let model_type = if self.tools.affine.six() {
            c.affine_type.bits(model.six)
        } else {
            0.
        };
        c.skip[p.skip_ctx].bits(false)
            + c.intra[p.intra_ctx].bits(false)
            + c.merge.bits(false)
            + c.affine[p.affine_ctx].bits(true)
            + model_type
            + self
                .cu_amvp_rates(&s.rates, p)
                .motion
                .affine_coding(preds, model)
                .2
    }
}

/// The CU's luma prediction at vector `mv` into `prediction`.
fn vector_prediction(frame: &Frame<'_>, mv: Mv16, prediction: &mut Vec<u8>) {
    let cu = &frame.cu;
    prediction.resize(cu.area(), 0);
    let luma = frame.reference.plane(PlaneIndex::Y);
    let size = (cu.width(), cu.height());
    let mut out = inter::packed(prediction, size);
    inter::predict_luma(
        frame.dsp.at(nc_common::BitDepth::EIGHT),
        luma,
        (cu.x, cu.y),
        size,
        mv,
        &mut out,
    );
}

/// Keep `item` in `best` if it costs less than what `best` holds; whether
/// it was kept.
fn keep_cheapest<T>(best: &mut Option<(T, f32)>, item: T, cost: f32) -> bool {
    let cheaper = best.as_ref().is_none_or(|(_, held)| cost < *held);
    if cheaper {
        *best = Some((item, cost));
    }
    cheaper
}
