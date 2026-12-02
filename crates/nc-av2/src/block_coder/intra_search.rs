//! Intra mode search: chroma-from-luma, the luma ranking and candidates, the
//! transform-type and final screens, and the costs they compare.

use super::pixels::{
    cfl_prediction_error, copy_chroma_levels, plane_origin, square_view, square_view_mut, sse,
    store, store_block, transfer_chroma_pixels,
};
use super::{
    BlockCoder, CHROMA, CachedLuma, CflSearch, Coded, EMPTY_CONTEXT, FINAL_SCREEN_MODES, LUMA,
    LumaCandidates, MAX_PLANE_AREA, Output, PSY_SMALL_TILE, PSY_TILE, Quantisation, SplitPolicy,
};
use crate::coeff::LevelStats;
use crate::interp_filter::FrameFilter;
use crate::intra_edges::IntraTarget;
use crate::intra_modes::{Cfl, Direction, LumaList, Mode, ModeContext};
use crate::tx_partition::Layout;
use crate::tx_size::TxSize;
use crate::tx_type::TxType;
use crate::{coeff, interp_filter, intra_edges, intra_modes, tx_partition};
use nc_common::decode::Result;
use nc_common::{Picture, PlaneIndex, PlaneView, Source};
use nc_dsp::{BlockSize, Dsp};
use nc_encoder::{PsyRd, with_neighbours};

impl BlockCoder {
    /// The chroma-from-luma flag's context of an intra block, where the
    /// sequence enables the tool and the block may use it.
    pub(super) fn cfl_context(&self, (x, y): (usize, usize), block_log2: u32) -> Option<usize> {
        (self.options.cfl.is_some() && intra_modes::cfl_allowed(block_log2, self.lossless()))
            .then(|| self.state.cfl_context(x, y))
    }

    /// The chroma-from-luma candidate of the chroma block at `origin`
    /// whose luma is final in `recon`: the best by prediction error plus λ
    /// x its approximate bits, if it passes the trial gate. Leaves the
    /// block in [`Self::cfl_block`] and an implicit candidate's prediction
    /// in [`Self::cfl_prediction`].
    fn cfl_candidate(
        &mut self,
        search: CflSearch,
        context: usize,
        (origin, side): ((usize, usize), usize),
        (source, recon): (&Source<'_>, &Picture),
    ) -> Option<Cfl> {
        self.cfl_block.fill(recon, origin, side);
        let block = &self.cfl_block;
        let dsp = &self.quantizer.dsp;
        let lambda = self.lambda();
        let priced = |cfl: Cfl, error: u64| {
            (
                error as f64 + lambda * f64::from(intra_modes::cfl_bits(context, cfl)),
                cfl,
            )
        };
        let found = block.search(dsp, source, origin);
        let mut best = found
            .alphas
            .map(|alphas| priced(Cfl::Explicit(alphas), found.error));
        if search == CflSearch::WithImplicit {
            let error =
                cfl_prediction_error(dsp, block, source, (origin, side), &mut self.cfl_prediction);
            let implicit = priced(Cfl::Implicit, error);
            if best.is_none_or(|b| implicit.0 < b.0) {
                best = Some(implicit);
            }
        }
        let (cost, cfl) = best?;
        // AV1's rule (`choose_key_cfl`): a trial is coded only where the
        // prediction improves on the flat edge DC by more than
        // `av2.cfl_trial_gate` x λ x its bits.
        let bits_cost = lambda * f64::from(intra_modes::cfl_bits(context, cfl));
        let gain = found.flat_error as f64 - (cost - bits_cost);
        (gain > self.options.cfl_trial_gate * bits_cost).then_some(cfl)
    }

    /// Chroma from luma against the chosen chroma `chroma` of a block whose
    /// luma is final (`av2.cfl`, `crate::cfl`): the best candidate by
    /// prediction error plus λ × its approximate bits is coded once, at the
    /// chroma's own quantisation, and kept if the block's estimated bits
    /// and chroma distortion cost less than the chosen chroma's. Returns
    /// the coding, its chroma mode and whether its samples are in `recon`
    /// (always, once a trial ran).
    #[allow(clippy::too_many_arguments, reason = "the intra coding's state")]
    pub(super) fn choose_cfl(
        &mut self,
        mut coded: Coded,
        layout: Layout,
        (x, y): (usize, usize),
        modes: ModeContext,
        (luma, chroma): (Mode, Mode),
        in_recon: bool,
        (source, recon): (&Source<'_>, &mut Picture),
    ) -> Result<(Coded, Mode, bool)> {
        let Some(search) = self.options.cfl else {
            return Ok((coded, chroma, in_recon));
        };
        let Some(context) = self.cfl_context((x, y), layout.block_log2) else {
            return Ok((coded, chroma, in_recon));
        };
        if self.lossless() || self.random.is_some() {
            return Ok((coded, chroma, in_recon));
        }
        let size = 1 << layout.block_log2;
        if !in_recon {
            store_block(&self.quantizer.dsp, recon, (x, y), size, &coded);
        }
        let side = 1 << layout.plane_log2(CHROMA[0]);
        let origin = plane_origin(CHROMA[0], (x, y));
        let Some(cfl) = self.cfl_candidate(search, context, (origin, side), (source, recon)) else {
            return Ok((coded, chroma, true));
        };
        let block = &self.cfl_block;
        let dsp = &self.quantizer.dsp;
        let lambda = self.lambda();
        if cfl != Cfl::Implicit {
            let [u, v] = &mut *self.cfl_prediction;
            block.predict(cfl, [&mut u[..], &mut v[..]]);
        }
        // The chosen chroma's samples, to restore if chroma from luma loses.
        let mut kept_error = 0;
        for (samples, plane) in self.cfl_kept.iter_mut().zip(CHROMA) {
            let index = PlaneIndex::ALL[plane];
            let view = recon.plane(index).view();
            for (row, out) in samples.chunks_exact_mut(side).take(side).enumerate() {
                out.copy_from_slice(&view.row(origin.1 + row)[origin.0..origin.0 + side]);
            }
            kept_error += sse(dsp, source, index, origin, side, &samples[..side * side]);
        }
        let kept_bits = self.trial_bits(x, y, size, |coder| {
            coder.write_intra(&coded, layout, (x, y), modes, (luma, chroma))
        })?;
        let quantisation = if self.trellises(CHROMA[0], Quantisation::Final) {
            Quantisation::Final
        } else {
            Quantisation::Plain
        };
        let mut trial = self.take_coded(layout);
        let mut trial_error = 0;
        for plane in CHROMA {
            trial_error += self.code_intra_plane::<true, false>(
                &mut trial,
                layout,
                plane,
                (Mode::ChromaFromLuma(cfl), TxType::DctDct),
                (x, y),
                (source, recon),
                quantisation,
            )?;
        }
        let mut chosen = self.take_coded(layout);
        copy_chroma_levels(&mut chosen, &coded);
        copy_chroma_levels(&mut coded, &trial);
        let cfl_mode = Mode::ChromaFromLuma(cfl);
        let trial_bits = self.trial_bits(x, y, size, |coder| {
            coder.write_intra(&coded, layout, (x, y), modes, (luma, cfl_mode))
        })?;
        // Unweighted chroma error, as the intra chroma mode decision weighs it.
        let wins =
            trial_error as f64 + lambda * trial_bits < kept_error as f64 + lambda * kept_bits;
        let mode = if wins {
            cfl_mode
        } else {
            copy_chroma_levels(&mut coded, &chosen);
            for (samples, plane) in self.cfl_kept.iter().zip(CHROMA) {
                store(
                    &self.quantizer.dsp,
                    recon,
                    PlaneIndex::ALL[plane],
                    origin,
                    side,
                    &samples[..side * side],
                );
            }
            chroma
        };
        self.recycle(trial);
        self.recycle(chosen);
        Ok((coded, mode, true))
    }

    /// Compare the eligible layout and mode trials and return the winner.
    pub(super) fn choose_intra_coding(
        &mut self,
        (x, y): (usize, usize),
        modes: ModeContext,
        candidates: Vec<(Mode, Mode)>,
        mut layouts: [Option<Layout>; 2],
        (source, recon): (&Source<'_>, &mut Picture),
    ) -> Result<(Coded, Layout, (Mode, Mode))> {
        let mut best: Option<(f64, Coded, Layout, (Mode, Mode))> = None;
        let chroma_layout = layouts[0].expect("at least one layout");
        // Chroma codings by chroma mode, shared by every luma candidate and layout.
        let mut chroma_codings: Vec<(Mode, Coded)> = Vec::new();
        'trials: for pair in candidates {
            let chroma_index =
                if let Some(i) = chroma_codings.iter().position(|(m, _)| *m == pair.1) {
                    i
                } else {
                    let coding =
                        self.code_intra_chroma(chroma_layout, (x, y), pair.1, (source, recon))?;
                    chroma_codings.push((pair.1, coding));
                    chroma_codings.len() - 1
                };
            if best.is_some() && !self.options.intra.layouts_per_candidate {
                // Later candidates reuse the first one's winning layout.
                layouts = [best.as_ref().map(|(_, _, layout, _)| *layout), None];
            }
            for layout in layouts.into_iter().flatten() {
                let mut coded = self.take_coded(layout);
                self.code_intra(
                    &mut coded,
                    layout,
                    (x, y),
                    (pair.0, TxType::DctDct),
                    (source, recon),
                    &chroma_codings[chroma_index].1,
                )?;
                let cost = self.intra_coding_cost((x, y), &coded, layout, modes, pair)?;
                // The best-ranked prediction needs no residual: a split
                // layout or a worse-ranked mode would only add syntax.
                let settled = self.options.intra.zero_residual_exit && coded.is_zero();
                match &best {
                    Some((best_cost, ..)) if *best_cost <= cost => self.recycle(coded),
                    _ => {
                        if let Some((_, previous, ..)) = best.replace((cost, coded, layout, pair)) {
                            self.recycle(previous);
                        }
                    }
                }
                if settled {
                    break 'trials;
                }
            }
        }
        let (cost, coded, layout, (luma, chroma)) =
            best.expect("at least one candidate and layout");
        let chroma_index = chroma_codings
            .iter()
            .position(|(mode, _)| *mode == chroma)
            .expect("the winner's chroma was coded");
        let mut coded = self.refine_intra_type(
            (x, y),
            modes,
            (luma, chroma),
            (cost, coded, layout),
            (source, recon),
            &chroma_codings[chroma_index].1,
        )?;
        transfer_chroma_pixels(&mut coded, &mut chroma_codings[chroma_index].1);
        for (_, coding) in chroma_codings {
            self.recycle(coding);
        }
        Ok((coded, layout, (luma, chroma)))
    }

    /// Estimated rate-distortion cost of coding the key-frame block at
    /// `(x, y)` of side `size` as one DC leaf with one transform per plane,
    /// measured on `source` alone before its superblock is coded (the
    /// engine's transform-aware key-frame planning, `planner.intra_plan`):
    /// DC predicted from the source neighbours, transformed, quantized and
    /// reconstructed exactly, with the estimated mode, transform-partition
    /// and coefficient bits (neighbour contexts taken as empty) weighted by λ. Leaves the coded state unchanged.
    /// # Errors
    /// Propagates transform and syntax errors.
    pub fn intra_leaf_cost(
        &mut self,
        source: &Source<'_>,
        (x, y): (usize, usize),
        size: usize,
    ) -> Result<f64> {
        let block_log2 = size.ilog2();
        let layout = if self.lossless() {
            Layout::lossless(block_log2)
        } else {
            Layout::lossy(block_log2, false)
        };
        let lossless = self.lossless();
        self.writer.start_estimate();
        let no_neighbours = ModeContext {
            above: None,
            left: None,
            block_log2,
        };
        // Neighbour contexts are taken as empty: no chroma from luma either.
        let cfl_context = (self.options.cfl.is_some()
            && intra_modes::cfl_allowed(block_log2, lossless))
        .then_some(0);
        let mut result = intra_modes::write_block(
            &mut self.writer,
            lossless,
            no_neighbours,
            Mode::Dc,
            (Mode::Dc, cfl_context),
        );
        if result.is_ok() && !lossless {
            result = tx_partition::write(&mut self.writer, block_log2, false, false);
        }
        let mut distortion = 0;
        let planes = if self.options.plan_chroma { 3 } else { 1 };
        for (plane, index) in PlaneIndex::ALL.into_iter().enumerate().take(planes) {
            if result.is_err() {
                break;
            }
            let tx = layout.tx(plane);
            let side = tx.width();
            let area = side * side;
            for position in layout.positions(plane, (x, y)) {
                let source_plane = source.plane(index);
                let (px, py) = position;
                let dc = nc_dsp::intra_prediction::dc_value_of_edges(
                    (py > 0).then(|| source_plane.block(px, py - 1, side, 1)),
                    (px > 0).then(|| source_plane.block(px - 1, py, 1, side)),
                    side,
                );
                let kind = self.coding_kind(TxType::DctDct);
                let predicted = &mut self.tx_prediction[..area];
                predicted.fill(dc);
                // The planner only prices this transform's levels. Reuse
                // the intra trial scratch without taking a whole block coding.
                if self.rank_levels.len() < tx.coded_len() {
                    self.rank_levels.resize(tx.coded_len(), 0);
                }
                let levels = &mut self.rank_levels[..tx.coded_len()];
                let reconstructed = &mut self.tx_reconstruction[..area];
                let mut view = square_view_mut(reconstructed);
                result = self
                    .quantizer
                    .code(
                        (source, index, position),
                        (tx, TxType::DctDct),
                        (&square_view(predicted), None),
                        (levels, Output::Measure(&mut view, &mut distortion)),
                        None,
                        None,
                    )
                    .and_then(|stats| {
                        let context = coeff::Context::derive(
                            plane as u8,
                            layout.plane_log2(plane),
                            tx,
                            false,
                            &EMPTY_CONTEXT,
                            &EMPTY_CONTEXT,
                            false,
                        )?;
                        coeff::write_typed_with_stats(
                            &mut self.writer,
                            levels,
                            stats,
                            tx,
                            context,
                            self.qindex,
                            kind,
                        )
                        .map(|_| ())
                    });
                if result.is_err() {
                    break;
                }
            }
        }
        let bits = self.writer.finish_estimate();
        result?;
        Ok(distortion as f64 + self.lambda() * bits)
    }

    /// The block's luma candidates ranked by prediction SATD plus
    /// λ-weighted mode bits, best first: the engine's shared set plus the
    /// neighbours' modes, or every nominal direction followed by the best
    /// one's angle deltas.
    #[allow(
        clippy::too_many_lines,
        reason = "one ordered luma ranking with shared references for both scoring paths"
    )]
    fn rank_luma(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        context: ModeContext,
        pictures: (&Source<'_>, &Picture),
    ) -> Vec<(f64, Mode)> {
        // Speed heuristic (the engine's flat gate, as on AV1 key frames):
        // a block DC already predicts well gains little from another mode,
        // so only the active ones pay for the ranking's predictions.
        let flat = self.options.intra.flat;
        if flat.is_on() {
            let sse = self.prediction_measure(
                pictures,
                0,
                (x, y),
                size,
                Mode::Dc,
                |dsp, block, source, predicted| {
                    u64::from(dsp.variance(block, source, predicted).sse)
                },
            );
            if flat.settles(sse, size * size, size.ilog2() as u8) {
                return vec![(0.0, Mode::Dc)];
            }
        }
        let set = match self.options.intra.modes {
            LumaCandidates::Shared(set) => Some(set),
            LumaCandidates::AllDirections => None,
        };
        let modes: Vec<Mode> = match set {
            Some(set) => with_neighbours(
                set.modes().iter().map(|&mode| Mode::from(mode)),
                [context.above, context.left].into_iter().flatten(),
            ),
            None => Mode::NON_DIRECTIONAL
                .into_iter()
                .chain(Direction::ALL.map(Mode::nominal))
                .collect(),
        };
        if modes.len() == 1 {
            // A lone mode needs no comparison or reference samples.
            return vec![(0.0, modes[0])];
        }
        let (source, recon) = pictures;
        let position = (x, y);
        let mut references = intra_edges::TrialReferences::luma(
            recon.plane(PlaneIndex::Y),
            &self.state,
            position,
            size,
        );
        let original = source
            .plane(PlaneIndex::Y)
            .view()
            .sub_view(x, y, size, size)
            .expect("intra block inside the picture");
        let block = BlockSize::new(size, size).expect("intra blocks are 4..64 square");
        let list = LumaList::new(context);
        let bit_cost = self.lambda().sqrt();
        let luma_cost = |coder: &mut Self,
                         references: &mut intra_edges::TrialReferences,
                         mode: Mode| {
            let dsp = &coder.quantizer.dsp;
            let predicted = &mut coder.mode_trial[..size * size];
            references.predict(mode, dsp, predicted);
            let predicted = PlaneView::new(predicted, size, size, size).expect("square prediction");
            let satd = dsp.satd(block, &original, &predicted);
            (
                f64::from(satd)
                    + bit_cost * f64::from(intra_modes::luma_bits(&list, context, mode)),
                mode,
            )
        };
        let mut ranked: Vec<(f64, Mode)> = if set.is_some() && !self.lossless() {
            // The shared set is ranked as AV1's key search ranks it: by the
            // rate and distortion of each prediction's coded residual.
            let keep = self.options.intra_split != SplitPolicy::Always
                && !self.prices_levels(LUMA, Quantisation::Plain);
            let mut best = f64::INFINITY;
            let mut ranked = Vec::with_capacity(modes.len());
            for mode in modes {
                let mode_bits = f64::from(intra_modes::luma_bits(&list, context, mode));
                references.predict(
                    mode,
                    &self.quantizer.dsp,
                    &mut self.tx_prediction[..size * size],
                );
                let (distortion, bits, stats) =
                    self.tx_prediction_cost(source, position, size, false);
                let (cost, coding) = (
                    distortion as f64 + self.lambda() * bits,
                    stats.map(|s| (s, distortion)),
                );
                let cost = cost + self.lambda() * mode_bits;
                if keep && cost.total_cmp(&best).is_lt() {
                    best = cost;
                    if let Some((stats, distortion)) = coding {
                        self.ranked_luma.winner = Some((mode, stats, distortion));
                        std::mem::swap(&mut self.ranked_luma.levels, &mut self.rank_levels);
                        self.ranked_luma.pixels.resize(MAX_PLANE_AREA, 0);
                        std::mem::swap(&mut self.ranked_luma.pixels, &mut self.tx_reconstruction);
                    }
                }
                ranked.push((cost, mode));
            }
            ranked
        } else {
            modes
                .into_iter()
                .map(|mode| luma_cost(self, &mut references, mode))
                .collect()
        };
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        if let (None, Some(direction)) = (set, ranked[0].1.direction()) {
            let nominal = ranked[0].0;
            let mut try_delta = |coder: &mut Self, delta: i8| {
                let cost = luma_cost(
                    coder,
                    &mut references,
                    Mode::Directional { direction, delta },
                );
                ranked.push(cost);
                cost.0
            };
            let search = self.options.intra.delta_search;
            search.run(nominal, intra_modes::MAX_ANGLE_DELTA, |delta| {
                try_delta(self, delta)
            });
            ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        ranked
    }

    /// The luma and chroma mode pairs worth transform RD, best first: the
    /// non-directional modes and nominal directions ranked by luma
    /// prediction SATD plus λ-weighted mode bits, the best direction's angle
    /// deltas added, and for each of the best few lumas the chroma mode with
    /// the least SATD-plus-bits. Random-decision blocks take one random pair.
    pub(super) fn intra_candidates(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        context: ModeContext,
        pictures: (&Source<'_>, &Picture),
    ) -> Vec<(Mode, Mode)> {
        self.ranked_luma.winner = None;
        if let Some(modes) = self.leaf_choices.replayed_intra() {
            return vec![modes];
        }
        if let Some(random) = self.random.as_mut() {
            let luma = Mode::from_joint(random.below(intra_modes::LUMA_MODES as u64) as usize);
            let chroma_list = intra_modes::chroma_modes(luma);
            let chroma = chroma_list[random.below(chroma_list.len() as u64) as usize];
            return vec![(luma, chroma)];
        }
        let ranked = self.rank_luma((x, y), size, context, pictures);
        let stage = self.options.intra.stage;
        let count = if stage.is_active() {
            let by_cost = ranked
                .iter()
                .map(|&(cost, mode)| (mode, cost as f32))
                .collect();
            stage.survivors(by_cost).len()
        } else {
            self.options.intra.rd_candidates.max(1)
        };
        let lumas = ranked.iter().take(count).map(|&(_, mode)| mode);
        if intra_edges::only_synthetic_edges((x, y)) {
            // Only DC predicts mid-grey there. On flat chroma the other
            // modes' ±1 prediction leaves a residual the quantizer drops at
            // high qindex, and every later block (and each inter frame
            // copying it) inherits the offset: the demo's grey zone plate
            // coded its whole chroma plane as 127 at `--qp` 230-240 and at
            // CBR 800 kbps 720p (U/V 60 -> 48 dB, so PSNR-YUV fell as the
            // rate rose). Local RD, even on the true squared error, accepts
            // the bias (a few bits against 1 per sample), since it cannot see
            // the spread; the first block's chroma is DC, for a few bits a
            // frame.
            return lumas.map(|mode| (mode, Mode::Dc)).collect();
        }
        let chroma_candidates = self.options.intra.chroma_candidates;
        if chroma_candidates == 1 {
            return lumas
                .map(|mode| (mode, intra_modes::chroma_modes(mode)[0]))
                .collect();
        }
        let bit_cost = self.lambda().sqrt();
        let mut chroma_satd: Vec<(Mode, u32)> = Vec::new();
        lumas
            .map(|luma| {
                let chroma = intra_modes::chroma_modes(luma)
                    .into_iter()
                    .take(chroma_candidates)
                    .map(|mode| {
                        let satd = if let Some(&(_, satd)) =
                            chroma_satd.iter().find(|(m, _)| *m == mode)
                        {
                            satd
                        } else {
                            let satd = (1..3)
                                .map(|plane| {
                                    self.prediction_satd(pictures, plane, (x, y), size, mode)
                                })
                                .sum();
                            chroma_satd.push((mode, satd));
                            satd
                        };
                        (
                            f64::from(satd)
                                + bit_cost * f64::from(intra_modes::chroma_bits(luma, mode)),
                            mode,
                        )
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .map_or(Mode::Dc, |(_, mode)| mode);
                (luma, chroma)
            })
            .collect()
    }

    /// `mode`'s luma prediction of the block from `recon` as one transform
    /// (the unsplit layout) into `tx_prediction`.
    fn predict_intra_luma(
        &mut self,
        recon: &Picture,
        (x, y): (usize, usize),
        size: usize,
        mode: Mode,
    ) {
        let tx = Layout::lossy(size.ilog2(), false).tx(LUMA);
        let side = tx.width();
        let target = IntraTarget {
            plane: LUMA,
            block: (x, y),
            block_size: size,
            tx: (x, y),
            side,
        };
        intra_edges::predict(
            recon.plane(PlaneIndex::Y),
            &self.state,
            target,
            mode,
            &self.quantizer.dsp,
            &mut self.edges,
            &mut self.tx_prediction[..side * side],
        );
    }

    /// The reconstruction's squared error and the estimated coefficient
    /// bits of coding the luma prediction in `tx_prediction` of the block
    /// (inter or intra: `is_inter`) as one DCT of the unsplit layout, under
    /// the block's real coefficient contexts, with its level statistics
    /// (`None`: not codable). Codes nothing.
    fn tx_prediction_cost(
        &mut self,
        source: &Source<'_>,
        (x, y): (usize, usize),
        size: usize,
        is_inter: bool,
    ) -> (u64, f64, Option<LevelStats>) {
        let block_log2 = size.ilog2();
        let tx = Layout::lossy(block_log2, false).tx(LUMA);
        let side = tx.width();
        let area = side * side;
        let predicted = &self.tx_prediction[..area];
        self.rank_levels.resize(tx.coded_len(), 0);
        let reconstructed = &mut self.tx_reconstruction[..area];
        let coded = self.quantizer.code(
            (source, PlaneIndex::Y, (x, y)),
            (tx, TxType::DctDct),
            (&square_view(predicted), None),
            (
                &mut self.rank_levels,
                Output::Reconstruct(&mut square_view_mut(reconstructed)),
            ),
            None,
            None,
        );
        let context = self
            .state
            .coeff_context(LUMA, (x, y), tx, block_log2, is_inter, false);
        let (Ok(stats), Ok(context)) = (coded, context) else {
            return (u64::MAX, f64::INFINITY, None);
        };
        let distortion = sse(
            &self.quantizer.dsp,
            source,
            PlaneIndex::Y,
            (x, y),
            side,
            reconstructed,
        );
        let kind = self.coding_kind(TxType::DctDct);
        self.writer.start_estimate();
        let written = coeff::write_typed_with_stats(
            &mut self.writer,
            &self.rank_levels,
            stats,
            tx,
            context,
            self.qindex,
            kind,
        );
        let bits = self.writer.finish_estimate();
        if written.is_err() {
            return (u64::MAX, f64::INFINITY, None);
        }
        (distortion, bits, Some(stats))
    }

    /// The final decision stage's intra screen of the block
    /// (`CodecBackend::final_intra_screen`): the luma squared error of the
    /// best of [`FINAL_SCREEN_MODES`], each predicted from `recon` as one
    /// transform. The winner's prediction is kept for
    /// [`Self::final_luma_cost`].
    pub fn final_intra_screen(
        &mut self,
        (source, recon): (&Source<'_>, &Picture),
        (x, y): (usize, usize),
        size: usize,
    ) -> u64 {
        let side = Layout::lossy(size.ilog2(), false).tx(LUMA).width();
        let area = side * side;
        let mut best = u64::MAX;
        for mode in FINAL_SCREEN_MODES {
            self.predict_intra_luma(recon, (x, y), size, mode);
            let error = sse(
                &self.quantizer.dsp,
                source,
                PlaneIndex::Y,
                (x, y),
                side,
                &self.tx_prediction[..area],
            );
            if error < best {
                best = error;
                self.final_intra.clear();
                self.final_intra
                    .extend_from_slice(&self.tx_prediction[..area]);
            }
        }
        self.final_intra_block = Some(((x, y), size));
        best
    }

    /// The final decision stage's coded luma cost of the block
    /// (`CodecBackend::final_coded_cost`) without its mode bits: the
    /// squared error and the coefficient bits of its luma coded as one
    /// transform, predicted from `reference` at `mv` or (`None`) by the
    /// last [`Self::final_intra_screen`] of this block (`None` without one).
    /// The frame's texture-energy term `psy`, while on, adds its penalty of
    /// the luma reconstruction to the squared error. Codes nothing; the
    /// inter prediction is the coder's own (the frame's fixed filter, else
    /// the filter of uncoded modes).
    pub fn final_luma_cost(
        &mut self,
        source: &Source<'_>,
        (x, y): (usize, usize),
        size: usize,
        inter: Option<(&Picture, (i32, i32))>,
        psy: Option<PsyRd>,
    ) -> Option<(f32, f64)> {
        let side = Layout::lossy(size.ilog2(), false).tx(LUMA).width();
        let area = side * side;
        if let Some((reference, mv)) = inter {
            let filter = match self.options.filter {
                FrameFilter::Fixed(filter) => filter,
                FrameFilter::Switchable => interp_filter::UNCODED,
            };
            let key = CachedLuma {
                position: (x, y),
                size,
                mv,
                filter,
                reference: self.reference,
            };
            if self.cached_luma.is_some_and(|(cached, _)| cached == key) {
                self.tx_prediction[..area].copy_from_slice(&self.cached_luma_samples[..area]);
            } else {
                self.predict(reference, filter, (x, y), size, mv, &[PlaneIndex::Y])
                    .ok()?;
                self.tx_prediction[..area].copy_from_slice(&self.prediction[LUMA][..area]);
            }
        } else {
            if self.final_intra_block != Some(((x, y), size)) {
                return None;
            }
            self.tx_prediction[..area].copy_from_slice(&self.final_intra[..area]);
        }
        let (distortion, bits, stats) =
            self.tx_prediction_cost(source, (x, y), size, inter.is_some());
        stats?;
        let penalty = psy.map_or(0.0, |psy| {
            let tile = if side >= PSY_TILE {
                PSY_TILE
            } else {
                PSY_SMALL_TILE
            };
            let source = source
                .plane(PlaneIndex::Y)
                .view()
                .sub_view(x, y, side, side)
                .expect("blocks lie inside the picture");
            let recon = PlaneView::new(&self.tx_reconstruction[..area], side, side, side)
                .expect("square raster");
            psy.view_penalty(&self.quantizer.dsp, tile, &source, &recon)
        });
        Some((distortion as f32 + penalty, bits))
    }

    /// SATD of `mode`'s whole-block prediction of `plane` (one transform of
    /// the plane block's size) against the source.
    fn prediction_satd(
        &mut self,
        pictures: (&Source<'_>, &Picture),
        plane: usize,
        (x, y): (usize, usize),
        size: usize,
        mode: Mode,
    ) -> u32 {
        let satd = self.prediction_measure(
            pictures,
            plane,
            (x, y),
            size,
            mode,
            |dsp, block, source, predicted| u64::from(dsp.satd(block, source, predicted)),
        );
        u32::try_from(satd).expect("SATD of a block fits 32 bits")
    }

    /// `measure` of `plane`'s source block against `mode`'s prediction
    /// ([`Self::prediction_satd`]).
    fn prediction_measure(
        &mut self,
        (source, recon): (&Source<'_>, &Picture),
        plane: usize,
        (x, y): (usize, usize),
        size: usize,
        mode: Mode,
        measure: impl Fn(&Dsp, BlockSize, &PlaneView<'_>, &PlaneView<'_>) -> u64,
    ) -> u64 {
        let index = PlaneIndex::ALL[plane];
        let side = size >> usize::from(plane != 0);
        let origin = plane_origin(plane, (x, y));
        let predicted = &mut self.mode_trial[..side * side];
        let target = IntraTarget {
            plane,
            block: (x, y),
            block_size: size,
            tx: origin,
            side,
        };
        intra_edges::predict(
            recon.plane(index),
            &self.state,
            target,
            mode,
            &self.quantizer.dsp,
            &mut self.edges,
            predicted,
        );
        let predicted = PlaneView::new(predicted, side, side, side).expect("square prediction");
        let source = source
            .plane(index)
            .view()
            .sub_view(origin.0, origin.1, side, side)
            .expect("block inside the picture");
        let block = BlockSize::new(side, side).expect("intra blocks are 4..64 square");
        measure(&self.quantizer.dsp, block, &source, &predicted)
    }

    /// Recode the winning intra coding with `ADST_ADST` luma transforms when
    /// the frame's set allows them at its luma transform size, keeping the
    /// cheaper by rate and distortion. Only the winner is retried: the mode
    /// and layout searches stay DCT-only, so this costs one luma coding per
    /// block (all-intra 640x360 q80..200: PSNR BD -0.45% at +9% CPU;
    /// searching ADST in every trial: -1.11% at +80%).
    fn refine_intra_type(
        &mut self,
        (x, y): (usize, usize),
        modes: ModeContext,
        pair: (Mode, Mode),
        (cost, coded, layout): (f64, Coded, Layout),
        pictures: (&Source<'_>, &mut Picture),
        chroma: &Coded,
    ) -> Result<Coded> {
        let allowed = self.options.tx_set.luma_types(layout.tx(LUMA), false);
        if self.random.is_some()
            || !self.options.intra_type_retry
            || !allowed.contains(&TxType::AdstAdst)
        {
            return Ok(coded);
        }
        let mut trial = self.take_coded(layout);
        self.code_intra(
            &mut trial,
            layout,
            (x, y),
            (pair.0, TxType::AdstAdst),
            pictures,
            chroma,
        )?;
        if trial.luma_types.iter().all(|&t| t == TxType::DctDct) {
            self.recycle(trial);
            return Ok(coded);
        }
        let trial_cost = self.intra_coding_cost((x, y), &trial, layout, modes, pair)?;
        Ok(if trial_cost < cost {
            self.recycle(coded);
            trial
        } else {
            self.recycle(trial);
            coded
        })
    }

    /// The distortion and estimated syntax cost of a competing intra coding.
    fn intra_coding_cost(
        &mut self,
        (x, y): (usize, usize),
        coded: &Coded,
        layout: Layout,
        modes: ModeContext,
        pair: (Mode, Mode),
    ) -> Result<f64> {
        let bits = self.trial_bits(x, y, 1 << layout.block_log2, |coder| {
            coder.write_intra(coded, layout, (x, y), modes, pair)
        })?;
        Ok(bits * self.lambda() + coded.distortion as f64)
    }

    /// The type of the next luma transform of an intra block coded with
    /// `preferred`: `preferred` where the frame's set allows it at `tx`
    /// (else `DCT_DCT`); random-decision blocks draw any allowed type.
    pub(super) fn intra_luma_type(&mut self, tx: TxSize, preferred: TxType) -> TxType {
        let allowed = self.options.tx_set.luma_types(tx, false);
        match self.random.as_mut() {
            Some(random) if !allowed.is_empty() => {
                allowed[random.below(allowed.len() as u64) as usize]
            }
            _ if allowed.contains(&preferred) => preferred,
            _ => TxType::DctDct,
        }
    }
}
