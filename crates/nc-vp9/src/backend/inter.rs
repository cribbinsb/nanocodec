//! Inter prediction of a block: the engine candidate and coded vector, high-
//! precision refinement, the interpolation filter choice, cached luma
//! statistics and the predicted block.

use super::intra::RankedLuma;
use super::mode_info::ModeCosts;
use super::residual::{copy_block_in, copy_plane_in, plane_area};
use super::residual_skip::TrialPlanes;
use super::{
    ArmedSkip, MIN_INTER_INTRA_DC_AREA, MV_PER_ENGINE_MV, MV_UNITS_PER_SAMPLE, Vp9Backend,
};
use crate::inter_pred::BlockPosition;
use crate::mvref::MvRefs;
use crate::transform::Rounding;
use crate::types::{InterMode, MI_SIZE, Mv};
use crate::{contexts, inter_pred, motion, recon};
use nc_common::{Picture, PlaneIndex, PlaneView, Source};
use nc_encoder::Mv as EngineMv;
use nc_encoder::{Block, CodecBackend, ReferenceChoice, SkipPlanes};

impl Vp9Backend {
    /// With 1/8 precision allowed near the block's reference vector, the
    /// engine's vector (quarter-sample) or one of its 1/8 neighbours,
    /// whichever predicts luma best (SSE plus lambda-weighted mode and
    /// vector bits; regular filter). Only under random decisions: a
    /// `vp9.high_precision_qindex` gate (removed 2026-12-03) with it below
    /// qindex 200 gave crowd q120 +0.1 dB at -0.75% bytes, but
    /// `bodycam_airport` q160 -0.14 dB at +4.9%, for +1-4% instructions.
    fn refine_high_precision(
        &mut self,
        source: &Source<'_>,
        (reference, ref_size): (&Picture, (usize, usize)),
        position: &BlockPosition,
        refs: &MvRefs,
        mv: Mv,
    ) -> Mv {
        if !self.header.allow_hp || !motion::uses_high_precision(refs.nearest) {
            return mv;
        }
        if let Some(random) = &mut self.random {
            return random.high_precision_vector(mv);
        }
        let lambda = self.lambda();
        let side = position.size * MI_SIZE;
        let (x, y) = (position.col * MI_SIZE, position.row * MI_SIZE);
        let src = source.plane(PlaneIndex::Y).block(x, y, side, side);
        let size = nc_dsp::BlockSize::new(side, side).expect("square VP9 block");
        // Speed heuristic: a vector a cheaper mode already signals stays
        // (an eighth step would turn it into NEWMV), and the search walks the
        // rows, then the columns of the best row: five predictions, not nine.
        if [Mv::ZERO, refs.nearest, refs.near].contains(&mv) {
            return mv;
        }
        let cost_of = |backend: &mut Self, candidate: Mv| {
            let bits = cheapest_inter_mode(&backend.mode_costs, refs, candidate, true).1;
            if !bits.is_finite() {
                return f32::INFINITY;
            }
            let prediction = &mut backend.scratch.filter_trial[..side * side];
            inter_pred::predict_with_ref_size(
                &backend.dsp,
                reference,
                ref_size,
                PlaneIndex::Y,
                position,
                candidate,
                nc_dsp::Vp9Filter::Regular,
                &mut backend.inter,
                prediction,
            );
            let pred = PlaneView::new(prediction, side, side, side).expect("prediction block");
            backend.dsp.variance(size, &src, &pred).sse as f32 + lambda * bits
        };
        let mut best = (cost_of(self, mv), mv);
        for (dr, dc) in [(-1, 0), (1, 0)] {
            let candidate = Mv {
                row: mv.row + dr,
                col: mv.col + dc,
            };
            let cost = cost_of(self, candidate);
            if cost < best.0 {
                best = (cost, candidate);
            }
        }
        let row_best = best.1;
        for dc in [-1, 1] {
            let candidate = Mv {
                row: row_best.row,
                col: row_best.col + dc,
            };
            let cost = cost_of(self, candidate);
            if cost < best.0 {
                best = (cost, candidate);
            }
        }
        best.1
    }

    /// The block's interpolation filter: the frame's, or with switchable
    /// filters the one whose luma prediction costs least (SSE plus
    /// lambda-weighted filter bits). A whole-sample vector predicts the same
    /// with every filter, so it takes the cheapest symbol. With a search, the
    /// winner's luma prediction is left in `scratch.filter_best` and its
    /// statistics are returned.
    fn choose_filter(
        &mut self,
        source: &Source<'_>,
        (reference, ref_size): (&Picture, (usize, usize)),
        position: &BlockPosition,
        mv: Mv,
    ) -> (nc_dsp::Vp9Filter, Option<nc_dsp::Variance>) {
        if let Some(filter) = self.header.interp_filter {
            return (filter, None);
        }
        if let Some(random) = &mut self.random {
            return (random.block_filter(), None);
        }
        let ctx = contexts::switchable_interp(&self.grids.grid, position.row, position.col);
        let bits = self.mode_costs.switchable[ctx];
        let lambda = self.lambda();
        let unscaled = ref_size == (position.width, position.height);
        let whole_sample =
            unscaled && mv.row % MV_UNITS_PER_SAMPLE == 0 && mv.col % MV_UNITS_PER_SAMPLE == 0;
        if whole_sample {
            let cheapest = nc_encoder::cheapest_filter_symbol(&bits);
            return (contexts::symbol_filter(cheapest), None);
        }
        let side = position.size * MI_SIZE;
        let (x, y) = (position.col * MI_SIZE, position.row * MI_SIZE);
        let src = source.plane(PlaneIndex::Y).block(x, y, side, side);
        let size = nc_dsp::BlockSize::new(side, side).expect("square VP9 block");
        // Speed heuristic (`vp9.filter_search_rt`, libvpx `vp9_pickmode.c`
        // real-time filter search, which tries only EIGHTTAP and
        // EIGHTTAP_SMOOTH): the sharp filter is not tried. Measured in
        // docs/handoff/vp9-faster.md.
        let skip_sharp = self.params.filter_search_rt >= 0.5;
        let max_gain = f64::from(self.gates.interp_search_max_gain);
        let regular_symbol = contexts::filter_symbol(nc_dsp::Vp9Filter::Regular);
        // The best trial's luma prediction stays in `filter_best`, so the
        // block's prediction does not filter it again. Regular (symbol 0)
        // is predicted first and starts the shared search.
        let mut search: Option<(nc_encoder::InterpFilterSearch<nc_dsp::Vp9Filter>, f32)> = None;
        let mut best_stats = nc_dsp::Variance::default();
        for (symbol, &symbol_bits) in bits.iter().enumerate() {
            let filter = contexts::symbol_filter(symbol);
            if skip_sharp && filter == nc_dsp::Vp9Filter::Sharp {
                continue;
            }
            if let Some((search, regular_rate)) = &search {
                let extra_rate = f64::from(lambda * symbol_bits) - f64::from(*regular_rate);
                if !search.worth_trying(extra_rate) {
                    continue;
                }
            }
            let key = RankedLuma::for_block(position, self.active_ref, mv, filter);
            let cached = unscaled && self.ranked_luma == Some(key);
            let prediction = if cached {
                &self.ranked_luma_samples[..side * side]
            } else {
                let trial = &mut self.scratch.filter_trial[..side * side];
                inter_pred::predict_with_ref_size(
                    &self.dsp,
                    reference,
                    ref_size,
                    PlaneIndex::Y,
                    position,
                    mv,
                    filter,
                    &mut self.inter,
                    trial,
                );
                trial
            };
            // The engine measured its cached prediction already.
            let stats = if cached {
                self.ranked_luma_stats
            } else {
                let pred = PlaneView::new(prediction, side, side, side).expect("prediction block");
                self.dsp.variance(size, &src, &pred)
            };
            let sse = stats.sse as f32;
            let cost = sse + lambda * symbol_bits;
            let better = if let Some((search, _)) = &mut search {
                search.offer(filter, f64::from(cost))
            } else {
                debug_assert_eq!(symbol, regular_symbol, "regular is the first symbol");
                search = Some((
                    nc_encoder::InterpFilterSearch::new(
                        filter,
                        f64::from(cost),
                        f64::from(sse),
                        max_gain,
                    ),
                    lambda * symbol_bits,
                ));
                true
            };
            if better {
                best_stats = stats;
                if cached {
                    self.scratch.filter_best[..side * side].copy_from_slice(prediction);
                } else {
                    std::mem::swap(
                        &mut self.scratch.filter_trial,
                        &mut self.scratch.filter_best,
                    );
                }
            }
        }
        let (search, _) = search.expect("regular is always tried");
        (search.best(), Some(best_stats))
    }

    /// Chroma rounding for a block quantized with `block`
    /// (`vp9.chroma_rounding`). A smaller chroma deadzone keeps the colour
    /// detail VMAF's chroma feature measures: VP9 cannot quantize chroma
    /// much finer than luma (`delta_q` stops at -15), unlike HEVC's chroma
    /// QP table. `crowd_pp22_051` q219: nearest rounding +0.5% bytes, VMAF
    /// 52.6 -> 56.0, chroma PSNR +0.5 dB.
    pub(super) fn chroma_rounding(&self, block: Rounding) -> Rounding {
        match self.params.chroma_rounding.round() as u8 {
            0 => block,
            1 => Rounding::Intra,
            _ => Rounding::Nearest,
        }
    }

    /// Mode 2 of `vp9.inter_intra_dc_only` (`vp9-svc` / `vp9-svc3`): skips
    /// directional intra search only on interior blocks of `>= 360p` non-reset,
    /// unrefined inter pictures, preserving directional intra on key/repair
    /// enhancement pictures (`coding_from_base_only` or `intra_only`, coded as
    /// `INTER_FRAME` syntax), block-QP refinements, sub-`360p` layers
    /// (`320x180`), and blocks touching any frame edge.
    pub(super) fn interior_spatial_inter_block(&self, block: &Block) -> bool {
        if self.coding_from_base_only()
            || self.refining_block()
            || self
                .spatial
                .as_ref()
                .is_some_and(|sp| sp.current_layer.intra_only)
            || self.grids.width * self.grids.height < MIN_INTER_INTRA_DC_AREA
        {
            return false;
        }
        let size = block.size();
        block.x > 0
            && block.y > 0
            && block.x + size < self.grids.width
            && block.y + size < self.grids.height
    }

    /// The engine's (quarter-sample) candidate for VP9 reference vector
    /// `mv`: an odd (1/8) component moves towards zero, and a spatial
    /// layer's reference offset comes off.
    pub(super) fn engine_candidate(&self, mv: Mv) -> EngineMv {
        let mut engine = to_engine_mv(mv);
        if let Some(sp) = &self.spatial {
            let offset = sp.scaled_mv_offset(self.active_ref);
            engine.x = engine.x.saturating_sub(offset.x);
            engine.y = engine.y.saturating_sub(offset.y);
        }
        engine
    }

    /// The VP9 vector the engine's `mv` codes for a block with reference
    /// vectors `refs`. With 1/8 precision allowed the block's NEARESTMV or
    /// NEARMV vector can be odd, which the engine sees only as its
    /// quarter-sample candidate ([`Self::engine_candidate`]); that
    /// candidate stands for the reference vector itself, so it is priced
    /// and coded as NEARESTMV / NEARMV. (Converting it as a plain vector
    /// made it a NEWMV one eighth away: with 1/8 vectors on every
    /// frame the cheap modes of blocks next to 1/8 vectors were lost,
    /// `bodycam_airport` fixed QP BD-rate PSNR-YUV +7.2%.)
    /// The zero vector stays ZEROMV.
    pub(super) fn coded_vector(&self, refs: &MvRefs, mv: EngineMv) -> Mv {
        let plain = match &self.spatial {
            None => to_vp9_mv(mv),
            Some(sp) => sp.to_vp9_mv(self.active_ref, mv),
        };
        if plain == Mv::ZERO {
            return plain;
        }
        [refs.nearest, refs.near]
            .into_iter()
            .find(|&r| (r.row & 1 != 0 || r.col & 1 != 0) && self.engine_candidate(r) == mv)
            .unwrap_or(plain)
    }

    /// Whether the luma filter reads no sample outside the picture for `block`
    /// at `mv`: there the engine and the bitstream predictor may extend it
    /// differently.
    pub(super) fn filter_window_inside(&self, block: &Block, mv: EngineMv) -> bool {
        let (dx, dy) = mv.full_pel();
        let before = nc_dsp::VP9_TAPS_BEFORE as isize;
        let width = (block.size() + nc_dsp::VP9_TAPS - 1) as isize;
        let x = block.x as isize + dx as isize - before;
        let y = block.y as isize + dy as isize - before;
        x >= 0
            && y >= 0
            && x + width <= self.grids.width as isize
            && y + width <= self.grids.height as isize
    }

    /// The planner's luma statistics of `block` predicted with the
    /// whole-sample `mv`, when the block's prediction is the plain copy of
    /// the engine's primary reference that the planner measured: no held or
    /// resampled reference, and the referenced block inside the picture
    /// (outside it, the engine's border and VP9's edge extension may differ).
    fn planned_luma_stats(
        &self,
        block: &Block,
        position: &BlockPosition,
        mv: Mv,
        (held, ref_size): (bool, (usize, usize)),
    ) -> Option<nc_dsp::Variance> {
        let (key, vector, stats) = self.planned_luma?;
        let side = block.size();
        if key != (block.x, block.y, side)
            || vector != mv
            || held
            || self.spatial.is_some()
            || self.random.is_some()
            || self.active_ref != ReferenceChoice::Primary
            || ref_size != (position.width, position.height)
            || mv.row % MV_UNITS_PER_SAMPLE != 0
            || mv.col % MV_UNITS_PER_SAMPLE != 0
        {
            return None;
        }
        let x = block.x as isize + (mv.col / MV_UNITS_PER_SAMPLE) as isize;
        let y = block.y as isize + (mv.row / MV_UNITS_PER_SAMPLE) as isize;
        let inside = x >= 0
            && y >= 0
            && x + side as isize <= self.grids.width as isize
            && y + side as isize <= self.grids.height as isize;
        inside.then_some(stats)
    }

    /// What an armed skip of `block` at the engine's `mv` codes where its
    /// reconstruction is the skip candidate's prediction
    /// ([`Self::predict_skip_planes`]): the inter mode, the vector, the
    /// block's reference vectors and the filter, as
    /// [`Self::predict_inter_block`] returns them. `None` where no mode
    /// codes the vector ([`new_mv_codable`]).
    ///
    /// The vector is the one `mv` codes ([`Self::coded_vector`]) in its
    /// cheapest mode, without the 1/8 refinement; the filter is the
    /// frame's, or on a switchable frame the regular one (the block's
    /// `inter_mode` and `interp_filter`, VP9 §6.4.16, as
    /// `write_mode_info` writes them). Both searches weigh luma errors
    /// against the source ([`Self::refine_high_precision`],
    /// [`Self::choose_filter`]), which the skip test does not hand over
    /// with its candidate, and the block must code exactly what was
    /// predicted; AV1 codes its armed skips with the regular filter for
    /// the same reason.
    pub(super) fn skip_coding(
        &mut self,
        block: &Block,
        mv: EngineMv,
    ) -> Option<(InterMode, Mv, MvRefs, nc_dsp::Vp9Filter)> {
        let refs = self.refs_for(block);
        let mv = self.coded_vector(&refs, mv);
        let allow_hp = self.header.allow_hp;
        let mode = cheapest_inter_mode(&self.mode_costs, &refs, mv, allow_hp).0;
        if mode == InterMode::New && !new_mv_codable(&refs, mv, allow_hp) {
            return None;
        }
        let filter = self
            .header
            .interp_filter
            .unwrap_or(nc_dsp::Vp9Filter::Regular);
        Some((mode, mv, refs, filter))
    }

    /// The prediction of `planes` of `block` at the skip candidate `mv`
    /// from `reference`, written into `recon`: what the block armed at
    /// `mv` then codes with no residual ([`Self::skip_coding`];
    /// `CodecBackend::predict_at`). `false`, with nothing written, where
    /// that does not hold:
    /// - under the syntax stress test, which draws its own modes, vectors
    ///   and filters;
    /// - under spatial layers, whose reference may be another layer's
    ///   picture at another size ([`Self::active_reference`]), not the
    ///   picture the engine hands over;
    /// - while the engine has selected another reference than the primary
    ///   one its skip test reads;
    /// - where no mode codes the vector.
    pub(super) fn predict_skip_planes(
        &mut self,
        block: &Block,
        mv: EngineMv,
        reference: &Picture,
        planes: SkipPlanes,
        recon: &mut Picture,
    ) -> bool {
        let previous = self.skip_prediction.take();
        if self.random.is_some()
            || self.spatial.is_some()
            || self.active_ref != ReferenceChoice::Primary
        {
            return false;
        }
        let Some((_, coded, _, filter)) = self.skip_coding(block, mv) else {
            return false;
        };
        let position = self.position(block);
        let ref_size = (position.width, position.height);
        // The packed prediction no longer holds the block last measured.
        self.scratch.prediction_luma = None;
        // Packed as the block's saved prediction: luma, then chroma.
        let mut offset = match planes {
            SkipPlanes::Luma => 0,
            SkipPlanes::Chroma => plane_area(block, PlaneIndex::Y),
        };
        for &plane in planes.planes() {
            let area = plane_area(block, plane);
            let samples = &mut self.scratch.prediction[offset..offset + area];
            inter_pred::predict_with_ref_size(
                &self.dsp,
                reference,
                ref_size,
                plane,
                &position,
                coded,
                filter,
                &mut self.inter,
                samples,
            );
            copy_plane_in(&self.dsp, block, plane, samples, recon);
            offset += area;
        }
        // Chroma completes the luma just predicted for the same candidate.
        let origin = (block.x, block.y);
        let complete =
            planes == SkipPlanes::Luma || previous == Some((origin, mv, SkipPlanes::Luma));
        self.skip_prediction = complete.then_some((origin, mv, planes));
        true
    }

    /// Take the arming of `block`, if it is the block armed as a skip
    /// (`CodecBackend::arm_skip`). Its coding, like any block's, ends the
    /// skip candidate's prediction in the reconstruction.
    pub(super) fn take_armed_skip(&mut self, block: &Block) -> Option<ArmedSkip> {
        self.skip_prediction = None;
        self.armed_skip
            .take()
            .filter(|armed| armed.origin == (block.x, block.y))
    }

    /// Predict inter `block` at the engine's `mv` (or as `replayed`) into
    /// `recon` and the saved prediction, choosing its coded vector, mode
    /// and filter, which are returned with its reference vectors.
    ///
    /// An `armed` skip whose candidate the skip test predicted keeps that
    /// prediction, already in `recon`, and only reports what it codes
    /// ([`Self::skip_coding`]): it codes no residual, so nothing reads the
    /// saved prediction.
    pub(super) fn predict_inter_block(
        &mut self,
        block: &Block,
        position: &BlockPosition,
        (mv, replayed, armed): (EngineMv, Option<(Mv, nc_dsp::Vp9Filter)>, Option<ArmedSkip>),
        source: &Source<'_>,
        engine_ref: &Picture,
        recon: &mut Picture,
    ) -> (InterMode, Mv, MvRefs, nc_dsp::Vp9Filter) {
        let kept = armed
            .filter(|armed| armed.predicted && self.active_ref == ReferenceChoice::Primary)
            .and_then(|_| self.skip_coding(block, mv));
        if let Some(kept) = kept {
            return kept;
        }
        let refs = self.refs_for(block);
        let (held_pic, ref_size) = self.active_reference();
        let ref_pic = held_pic.as_deref().unwrap_or(engine_ref);
        let mv = if let Some((mv, _)) = replayed {
            mv
        } else {
            let base_mv = self.coded_vector(&refs, mv);
            self.refine_high_precision(source, (ref_pic, ref_size), position, &refs, base_mv)
        };
        let allow_hp = self.header.allow_hp;
        let new_codable = new_mv_codable(&refs, mv, allow_hp);
        let mode = match &mut self.random {
            Some(random) => random.inter_mode(&refs, mv, new_codable),
            None => cheapest_inter_mode(&self.mode_costs, &refs, mv, allow_hp).0,
        };
        // A vector no mode can code (NEWMV out of range or of precision, and
        // no reference vector equal to it) is replaced by NEARESTMV before it
        // predicts anything, so the stream stays decodable: the engine never
        // hands over such a vector on the shipped presets (its NEWMV price is
        // infinite), this keeps an encoder abort impossible if one ever did.
        let (mode, mv) = if mode == InterMode::New && !new_codable {
            (InterMode::Nearest, refs.nearest)
        } else {
            (mode, mv)
        };
        let (filter, searched) = if let Some((_, filter)) = replayed {
            (filter, None)
        } else {
            self.choose_filter(source, (ref_pic, ref_size), position, mv)
        };
        let side = block.size();
        let planned = self.planned_luma_stats(block, position, mv, (held_pic.is_some(), ref_size));
        let scratch = &mut self.scratch;
        let key = RankedLuma::for_block(position, self.active_ref, mv, filter);
        let (luma, luma_stats) = if let Some(stats) = searched {
            (Some(&scratch.filter_best[..side * side]), Some(stats))
        } else if ref_size == (position.width, position.height) && self.ranked_luma == Some(key) {
            (
                Some(&self.ranked_luma_samples[..side * side]),
                Some(self.ranked_luma_stats),
            )
        } else {
            (None, planned)
        };
        scratch.prediction_luma = luma_stats.map(|stats| ((block.x, block.y, side), stats));
        recon::predict_inter(
            &self.dsp,
            &mut self.inter,
            &mut scratch.prediction,
            (ref_pic, ref_size, position),
            (mv, filter),
            luma,
        );
        copy_block_in(
            &self.dsp,
            block,
            &scratch.prediction,
            recon,
            TrialPlanes::All,
        );
        (mode, mv, refs, filter)
    }
}

/// Whether NEWMV can code `mv` for a block with reference vectors `refs`
/// (VP9 §6.4.19): without 1/8 precision (`allow_hp` and a small nearest
/// vector) an odd difference cannot be coded, nor one past `MV_CLASS_10`
/// (±2048 samples), which a vector and a nearest vector of opposite sign
/// reach on wide pictures (1080p and up). The vector itself must also lie
/// strictly inside `MV_LOW` / `MV_UPP` (`motion::MV_LIMIT`): a far nearest
/// vector plus an in-range difference can leave it, and libvpx then rejects
/// the frame as corrupt (a 2562-wide frame with the final decision stage on).
/// Mode choices offer NEWMV only where this holds ([`cheapest_inter_mode`],
/// the stress chooser), so the writer never meets a vector it cannot code.
pub(super) fn new_mv_codable(refs: &MvRefs, mv: Mv, allow_hp: bool) -> bool {
    let usehp = allow_hp && motion::uses_high_precision(refs.nearest);
    let (dr, dc) = (mv.row - refs.nearest.row, mv.col - refs.nearest.col);
    let in_range = |v: i32| (-motion::MAX_DIFFERENCE..=motion::MAX_DIFFERENCE).contains(&v);
    let valid = |v: i32| v > -motion::MV_LIMIT && v < motion::MV_LIMIT;
    (usehp || (dr & 1 == 0 && dc & 1 == 0))
        && in_range(dr)
        && in_range(dc)
        && valid(mv.row)
        && valid(mv.col)
}

/// The cheapest inter mode signalling `mv`, with its bits (mode, plus the
/// vector difference for NEWMV).
pub(super) fn cheapest_inter_mode(
    costs: &ModeCosts,
    refs: &MvRefs,
    mv: Mv,
    allow_hp: bool,
) -> (InterMode, f32) {
    cheapest_mode(costs, [(refs, mv)], allow_hp)
}

/// The cheapest inter mode signalling every vector of a block at once, each with
/// the reference vectors of its reference: one, or the two of an averaged block.
/// The mode's context is the block's, the same in each.
#[inline]
pub(super) fn cheapest_mode<const N: usize>(
    costs: &ModeCosts,
    vectors: [(&MvRefs, Mv); N],
    allow_hp: bool,
) -> (InterMode, f32) {
    let mode_cost = |mode: InterMode| costs.inter[vectors[0].0.mode_context][mode as usize];
    let mut new_cost = mode_cost(InterMode::New);
    for (refs, mv) in vectors {
        new_cost += if new_mv_codable(refs, mv, allow_hp) {
            let usehp = allow_hp && motion::uses_high_precision(refs.nearest);
            let (dr, dc) = (mv.row - refs.nearest.row, mv.col - refs.nearest.col);
            costs.mv.cost(dr, dc, usehp)
        } else {
            f32::INFINITY
        };
    }
    let mut best = (InterMode::New, new_cost);
    for mode in LISTED_MODES {
        let cost = mode_cost(mode);
        if cost < best.1 && names(mode, vectors) {
            best = (mode, cost);
        }
    }
    best
}

/// The modes that name a block's vectors, tried in this order.
pub(super) const LISTED_MODES: [InterMode; 3] =
    [InterMode::Zero, InterMode::Nearest, InterMode::Near];

/// Whether `mode`, one of [`LISTED_MODES`], names every one of `vectors`.
#[inline]
pub(super) fn names<const N: usize>(mode: InterMode, vectors: [(&MvRefs, Mv); N]) -> bool {
    vectors.iter().all(|&(refs, mv)| {
        mv == match mode {
            InterMode::Zero => Mv::ZERO,
            InterMode::Nearest => refs.nearest,
            InterMode::Near => refs.near,
            InterMode::New => unreachable!("NEWMV names no vector"),
        }
    })
}

pub(super) fn to_vp9_mv(mv: EngineMv) -> Mv {
    Mv {
        row: i32::from(mv.y) * MV_PER_ENGINE_MV,
        col: i32::from(mv.x) * MV_PER_ENGINE_MV,
    }
}

/// The engine vector of a VP9 vector: exact for even eighths, an odd
/// (1/8) component moves towards zero.
pub(super) fn to_engine_mv(mv: Mv) -> EngineMv {
    EngineMv {
        x: (mv.col / MV_PER_ENGINE_MV) as i16,
        y: (mv.row / MV_PER_ENGINE_MV) as i16,
    }
}
