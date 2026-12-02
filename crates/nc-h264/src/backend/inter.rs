//! Inter macroblock decision: candidate vectors and their RD refinement, skip and
//! static-skip vectors, predicted vectors and reference indices, and their
//! motion bits.

use super::residual::{inter_residual_kind, macroblock_sse};
use super::{
    H264Backend, MB_SIZE, MbChoice, PredictedVectors, PredictionCache, partition_quadrants,
};
use crate::macroblock::{
    Prediction, Residual, ResidualKind, ResidualSkip, copy_prediction_views, inter_residual_skip,
    inter_residual_skip_views, predict_inter, predict_inter_chroma, reconstruct_macroblock,
    residual_skip_views, residual_skip_within, transform_macroblock, write_prediction,
    write_prediction_views,
};
use crate::mbinfo::{MbPartition, Neighbours};
use crate::mc::{MacroblockViews, whole_sample_macroblock};
use crate::mvpred::{predict_16x16, skip_mv_from};
use crate::partition::{Motion, SplitSearch, choose_partition, mvd_bits};
use crate::syntax::{CodedMb, ref_idx_ctx, ref_idx_first_inc};
use nc_common::{BitWriter, Picture, PlaneIndex, PlaneView, Source};
use nc_dsp::BlockSize;
use nc_encoder::{
    Block, CodecBackend, Mv, PredictionMode, RdWalk, StaticSkipTest, rd_refine_vector,
};

#[inline]
pub(super) fn inter_mv_bits(mv: Mv, mvp: Mv, overhead: f32) -> f32 {
    overhead
        + mvd_bits(i32::from(mv.x) - i32::from(mvp.x))
        + mvd_bits(i32::from(mv.y) - i32::from(mvp.y))
}

impl H264Backend {
    /// Luma SATD plus λ times mode bits of predicting `block` from
    /// `reference` at `mv`: the scale of [`Self::choose_intra`]'s costs.
    // Out of line: it runs only for estimate-won intra macroblocks.
    #[inline(never)]
    pub(super) fn inter_satd_cost(
        &self,
        block: &Block,
        source: &Source<'_>,
        reference: &Picture,
        mv: Mv,
    ) -> f32 {
        // Through the macroblock prediction (chroma included, unused): a
        // second caller of the 16x16 luma kernel moved it out of line in
        // the inter path (+0.5% instructions on crowd).
        let mut prediction = Prediction::ZERO;
        predict_inter(
            &self.mc,
            reference,
            block.x,
            block.y,
            &[mv; 4],
            &mut prediction,
        );
        let src = source
            .plane(PlaneIndex::Y)
            .block(block.x, block.y, MB_SIZE, MB_SIZE);
        let pred = PlaneView::new(&prediction.luma, MB_SIZE, MB_SIZE, MB_SIZE)
            .expect("buffer covers the block");
        let size = BlockSize::new(MB_SIZE, MB_SIZE).expect("16x16 is a kernel size");
        self.dsp.satd(size, &src, &pred) as f32
            + self.satd_lambda * self.mode_bits(block, &PredictionMode::Inter(mv))
    }

    /// The motion partitioning and prediction of the inter macroblock at
    /// `(x, y)` whose engine-chosen vector is `mv`, which parts of its
    /// residual the configured SAD thresholds permit skipping, and the
    /// partitioning the split search ranked next (16x16 when a split won,
    /// else the best split; `None` when no split was ranked).
    /// `sub_vectors` are the motion search's 8x8 vectors of the macroblock.
    pub(super) fn choose_inter(
        &mut self,
        source: &Source<'_>,
        reference: &Picture,
        (x, y): (usize, usize),
        mv: Mv,
        sub_vectors: Option<[Mv; 4]>,
        predicted: PredictedVectors,
        pred: &mut Prediction,
    ) -> (MbChoice, ResidualSkip, Option<Motion>) {
        // A cached prediction belongs to one macroblock of this frame (the
        // cache is cleared per frame), so position and vector identify it.
        let exact = self.exact_luma.take().filter(|cached| {
            cached.origin == (x, y) && cached.mv == mv && cached.ref_idx == self.selected_ref
        });
        if let Some(exact) = exact {
            pred.luma = exact.pixels;
            predict_inter_chroma(&self.mc, reference, x, y, mv, pred);
        } else {
            predict_inter(&self.mc, reference, x, y, &[mv; 4], pred);
        }
        let zero16 = inter_residual_skip(&self.dsp, source, pred, x, y, &self.quantizers);
        let zero16 = self.screen_luma((x, y), zero16, self.quantizers.inter_zero_luma_limit());
        self.choose_predicted_inter(
            (source, reference),
            (x, y),
            (mv, sub_vectors),
            predicted,
            (pred, zero16),
        )
    }

    /// [`Self::choose_inter`] once the 16x16 prediction at `mv` is in
    /// `pred` and its residual skips (screened, [`Self::screen_luma`]) are
    /// `zero16`.
    fn choose_predicted_inter(
        &mut self,
        (source, reference): (&Source<'_>, &Picture),
        (x, y): (usize, usize),
        (mv, sub_vectors): (Mv, Option<[Mv; 4]>),
        predicted: PredictedVectors,
        (pred, zero16): (&mut Prediction, ResidualSkip),
    ) -> (MbChoice, ResidualSkip, Option<Motion>) {
        let unsplit = MbChoice::Inter {
            partition: MbPartition::P16x16,
            mvs: [mv; 4],
        };
        // P_Skip as early as possible (the reference encoder's order): the
        // skip vector passing all residual thresholds needs no partition search.
        // With threshold scales above 1 this is a deliberate speed/quality tradeoff.
        if zero16.all() && Some(mv) == predicted.skip {
            return (unsplit, zero16, None);
        }
        if self.tuning.partition_search < 0.5 {
            return (unsplit, zero16, None);
        }
        let sub_vectors = sub_vectors.unwrap_or([mv; 4]);
        let ((partition, mvs), best_split) = choose_partition(
            &self.dsp,
            &self.mc,
            source,
            reference,
            (x, y),
            (mv, &pred.luma),
            &sub_vectors,
            predicted.mvp,
            self.satd_lambda,
            SplitSearch {
                uniform_qpel: match self.tuning.split_uniform_qpel.round() as i16 {
                    0 => None,
                    limit => Some(limit),
                },
                gate_satd: if self.tuning.split_gate_lambda > 0.0 {
                    self.tuning.split_gate_lambda * self.satd_lambda
                } else {
                    self.tuning.split_gate_satd
                },
                refine_steps: self.tuning.split_refine_steps.round() as usize,
                refine_mv16: self.tuning.split_refine_mv16 >= 0.5,
                range: self.params.mv_range(),
                forced: self.split_forced,
            },
        );
        let best_split = best_split.filter(|(_, mvs)| self.refresh_allows_quadrants(x, mvs));
        if partition == MbPartition::P16x16 || !self.refresh_allows_quadrants(x, &mvs) {
            return (unsplit, zero16, best_split);
        }
        predict_inter(&self.mc, reference, x, y, &mvs, pred);
        let zero = inter_residual_skip(&self.dsp, source, pred, x, y, &self.quantizers);
        let unsplit_motion = (MbPartition::P16x16, [mv; 4]);
        (
            MbChoice::Inter { partition, mvs },
            zero,
            Some(unsplit_motion),
        )
    }

    /// `h264.rd_refine` (rounded) where it applies: not under random
    /// syntax, nor past the λ-headroom cap, where the planned dead zone
    /// decides levels.
    fn rd_refine_level(&self) -> u8 {
        if self.random.is_some() || self.lambda_scale > 1.0 {
            0
        } else {
            self.tuning.rd_refine.round() as u8
        }
    }

    /// [`Self::rd_refine_inter`] of an inter `choice` where `h264.rd_refine`
    /// applies; other choices are returned as they are.
    pub(super) fn rd_refine_choice(
        &mut self,
        block: &Block,
        (choice, zero, alternative): (MbChoice, ResidualSkip, Option<Motion>),
        (source, reference): (&Source<'_>, Option<&Picture>),
        pred: &mut Prediction,
        recon: &mut Picture,
    ) -> (MbChoice, ResidualSkip) {
        let level = self.rd_refine_level();
        match (&choice, reference) {
            (&MbChoice::Inter { partition, mvs }, Some(reference)) if level > 0 => {
                let ((partition, mvs), zero) = self.rd_refine_inter(
                    block,
                    ((partition, mvs), zero),
                    alternative,
                    (source, reference),
                    pred,
                    recon,
                    level,
                );
                (MbChoice::Inter { partition, mvs }, zero)
            }
            _ => (choice, zero),
        }
    }

    /// `h264.rd_refine`: the inter macroblock `block` chosen as `motion`
    /// (prediction in `pred`, residual skips `zero`) decided again by coded
    /// cost ([`Self::coded_motion_cost`]): at level 2 against `alternative`
    /// (the partitioning the SATD search ranked next), then each partition's
    /// vector walked to its best quarter-sample neighbour. A `P_Skip`
    /// macroblock stays: it is the cheapest coding there is. Leaves `pred`
    /// and the returned skips for the winner, and `recon` holding some
    /// trial reconstruction (the caller reconstructs the winner).
    #[inline(never)]
    fn rd_refine_inter(
        &mut self,
        block: &Block,
        (motion, zero): (Motion, ResidualSkip),
        alternative: Option<Motion>,
        (source, reference): (&Source<'_>, &Picture),
        pred: &mut Prediction,
        recon: &mut Picture,
        level: u8,
    ) -> (Motion, ResidualSkip) {
        let (partition, mvs) = motion;
        if partition == MbPartition::P16x16 && zero.all() && Some(mvs[0]) == self.skip_mv_of(block)
        {
            return (motion, zero);
        }
        let walk = RdWalk {
            square: self.tuning.rd_refine_square >= 0.5,
            steps: self.tuning.rd_refine_steps.round() as usize,
        };
        let margin = self.tuning.rd_refine_satd_margin;
        let satd_limit = |satd: f32| {
            if margin > 0.0 {
                satd * margin
            } else {
                f32::INFINITY
            }
        };
        // A 16x16 macroblock none of whose neighbours passes the SATD gate
        // keeps its vector without being coded: the walk could not move.
        // (Cross, 1 step, gate 17/16: P-frame instructions +88% -> +85%.)
        if partition == MbPartition::P16x16 && level < 2 && margin > 0.0 {
            let limit = satd_limit(self.luma_satd(block, source, &pred.luma));
            let mut luma = [0u8; MB_SIZE * MB_SIZE];
            let plane = reference.plane(PlaneIndex::Y);
            let passes = |mv: Mv| {
                self.mc.luma_16x16(plane, block.x, block.y, mv, &mut luma);
                self.luma_satd(block, source, &luma) <= limit
            };
            if !walk.neighbours(mvs[0]).any(passes) {
                return (motion, zero);
            }
        }
        let mut trial = self
            .rd_pred
            .take()
            .unwrap_or_else(|| Box::new(Prediction::ZERO));
        let pictures = (source, reference);
        let mut coded = |this: &mut Self, motion, satd_limit| {
            this.coded_motion_cost(block, motion, pictures, (&mut trial, recon), satd_limit)
        };
        let (start_satd, start_cost) = coded(self, motion, f32::INFINITY);
        let mut best = (motion, start_cost.expect("no SATD limit"), start_satd);
        if let Some(other) = alternative.filter(|_| level >= 2) {
            let (satd, cost) = coded(self, other, f32::INFINITY);
            let cost = cost.expect("no SATD limit");
            if cost < best.1 {
                best = (other, cost, satd);
            }
        }
        let ((partition, mut mvs), mut cost, mut best_satd) = best;
        for part in 0..partition.count() {
            let quadrants = partition_quadrants(partition, part);
            let start = mvs[quadrants.clone().next().expect("a partition has quadrants")];
            let with = |mut mvs: [Mv; 4], mv: Mv| {
                for q in quadrants.clone() {
                    mvs[q] = mv;
                }
                mvs
            };
            // The walk keeps the lowest cost it is given, so the lowest seen
            // here is its best vector, whose SATD sets the gate.
            let mut lowest = cost;
            let (mv, refined) = rd_refine_vector(start, cost, walk, |mv| {
                // A step past the level's range (Table A-1) cannot be coded.
                if !self.mv_range.contains(i32::from(mv.x), i32::from(mv.y)) {
                    return None;
                }
                let candidate = with(mvs, mv);
                if !self.refresh_allows_quadrants(block.x, &candidate) {
                    return None;
                }
                let (satd, cost) = coded(self, (partition, candidate), satd_limit(best_satd));
                let cost = cost?;
                if cost < lowest {
                    (lowest, best_satd) = (cost, satd);
                }
                Some(cost)
            });
            mvs = with(mvs, mv);
            cost = refined;
        }
        drop(coded);
        self.rd_pred = Some(trial);
        let chosen = (partition, mvs);
        if chosen == motion {
            return (motion, zero);
        }
        predict_inter(&self.mc, reference, block.x, block.y, &mvs, pred);
        let zero = inter_residual_skip(&self.dsp, source, pred, block.x, block.y, &self.quantizers);
        (chosen, zero)
    }

    /// The luma SATD of macroblock `block` predicted by `luma`.
    fn luma_satd(&self, block: &Block, source: &Source<'_>, luma: &[u8; MB_SIZE * MB_SIZE]) -> f32 {
        let src = source
            .plane(PlaneIndex::Y)
            .block(block.x, block.y, MB_SIZE, MB_SIZE);
        let luma =
            PlaneView::new(luma, MB_SIZE, MB_SIZE, MB_SIZE).expect("buffer covers the block");
        let size = BlockSize::new(MB_SIZE, MB_SIZE).expect("16x16 is a kernel size");
        self.dsp.satd(size, &src, &luma) as f32
    }

    /// The luma SATD of inter macroblock `block` as `(partition, mvs)`,
    /// and its coded cost unless that SATD exceeds `satd_limit`: squared
    /// error of all three planes after transform and quantisation (no
    /// trellis) plus λ times its CABAC bits at the slice's contexts as they
    /// stand, `P_Skip` where it qualifies. Predicts into `trial` and
    /// reconstructs into `recon`; uses `self.alt_residual`.
    fn coded_motion_cost(
        &mut self,
        block: &Block,
        (partition, mvs): Motion,
        (source, reference): (&Source<'_>, &Picture),
        (trial, recon): (&mut Prediction, &mut Picture),
        satd_limit: f32,
    ) -> (f32, Option<f32>) {
        let (x, y) = (block.x, block.y);
        // A 16x16 prediction's chroma waits for the gate.
        let unsplit = partition == MbPartition::P16x16;
        if unsplit {
            self.mc.luma_16x16(
                reference.plane(PlaneIndex::Y),
                x,
                y,
                mvs[0],
                &mut trial.luma,
            );
        } else {
            predict_inter(&self.mc, reference, x, y, &mvs, trial);
        }
        let satd = self.luma_satd(block, source, &trial.luma);
        if satd > satd_limit {
            return (satd, None);
        }
        if unsplit {
            predict_inter_chroma(&self.mc, reference, x, y, mvs[0], trial);
        }
        let zero = inter_residual_skip(&self.dsp, source, trial, x, y, &self.quantizers);
        let mut residual = self
            .alt_residual
            .take()
            .unwrap_or_else(|| Box::new(Residual::empty(ResidualKind::Inter)));
        if zero.all() {
            residual.reset(ResidualKind::Inter);
        } else {
            transform_macroblock(
                &self.dsp,
                source,
                trial,
                x,
                y,
                (inter_residual_kind(zero), false),
                &self.quantizers,
                zero,
                &mut residual,
            );
        }
        if residual.is_empty() {
            write_prediction(recon, trial, x, y);
        } else {
            reconstruct_macroblock(&self.dsp, recon, trial, x, y, &residual, &self.quantizers);
        }
        let distortion = macroblock_sse(&self.dsp, source, recon, (x, y));
        let coded = if partition == MbPartition::P16x16
            && Some(mvs[0]) == self.skip_mv_of(block)
            && residual.is_empty()
        {
            CodedMb::Skip(mvs[0])
        } else {
            CodedMb::Inter {
                partition,
                mvs,
                ref_idx: self.coded_ref_idx(),
                mvp: self.known_mvp(block),
                residual: &residual,
            }
        };
        let cost = distortion + self.rd_lambda * self.mb_bits(block, &coded);
        self.alt_residual = Some(residual);
        (satd, Some(cost))
    }

    /// Whether intra refresh allows each 8x8 quadrant's vector of the
    /// macroblock at column `x` (partition refinement may move a vector the
    /// engine checked; the unsplit vector always passed).
    pub(super) fn refresh_allows_quadrants(&self, x: usize, mvs: &[Mv; 4]) -> bool {
        const QUADRANT: usize = MB_SIZE / 2;
        self.refresh.as_ref().is_none_or(|w| {
            mvs.iter()
                .enumerate()
                .all(|(i, &mv)| w.allows_area(x + (i % 2) * QUADRANT, QUADRANT, mv))
        })
    }

    /// An inter macroblock at whole-sample vector `mv` (`views`: its luma
    /// and chroma blocks in `reference`, which are its prediction), without
    /// partition search or at the skip vector. The zero-residual test reads
    /// the reference directly; with nothing to code (and no RD refinement
    /// that could move a non-skip vector, `rd_refine_inter`), the reference
    /// blocks are copied straight into `recon` and the macroblock is
    /// written: no prediction buffer, transform or reconstruction (Gemini
    /// agent, 2026-11-23). Returns `None` then; otherwise the choice for the
    /// rest of [`Self::code_macroblock`], with `pred` holding the
    /// prediction.
    pub(super) fn choose_whole_sample(
        &mut self,
        block: &Block,
        mv: Mv,
        (views, source, reference, recon): (
            MacroblockViews<'_>,
            &Source<'_>,
            &Picture,
            &mut Picture,
        ),
        sub_vectors: Option<[Mv; 4]>,
        pred: &mut Prediction,
    ) -> Option<(MbChoice, ResidualSkip, Option<Motion>)> {
        let pos = (block.x, block.y);
        let (luma, chroma) = views;
        let predicted = self.predicted_vectors(block);
        let zero =
            inter_residual_skip_views(&self.dsp, source, pos, (&luma, &chroma), &self.quantizers);
        let zero = self.screen_luma(pos, zero, self.quantizers.inter_zero_luma_limit());
        // The exact-ranking cache holds this whole-sample prediction at
        // best: the reference blocks themselves.
        self.exact_luma.set(None);
        let skip = Some(mv) == predicted.skip;
        if zero.all() && (skip || self.rd_refine_level() == 0) {
            write_prediction_views(recon, pos, &luma, &chroma);
            let coded = if skip {
                CodedMb::Skip(mv)
            } else {
                CodedMb::Inter {
                    partition: MbPartition::P16x16,
                    mvs: [mv; 4],
                    ref_idx: self.coded_ref_idx(),
                    mvp: Some(predicted.mvp),
                    residual: &Residual::EMPTY_INTER,
                }
            };
            self.write_coded(&coded, Self::mb_index(block));
            return None;
        }
        copy_prediction_views(pred, (&luma, &chroma));
        if self.tuning.partition_search < 0.5 {
            let unsplit = MbChoice::Inter {
                partition: MbPartition::P16x16,
                mvs: [mv; 4],
            };
            return Some((unsplit, zero, None));
        }
        // The skip vector with a residual: the split search decides, from
        // the prediction and skips already in hand.
        Some(self.choose_predicted_inter(
            (source, reference),
            pos,
            (mv, sub_vectors),
            predicted,
            (pred, zero),
        ))
    }

    /// The skip and 16x16 predicted vectors of `block`. The engine asks for
    /// them once per candidate vector (about five times per macroblock), so
    /// they are computed once per macroblock and cached; the cache hit is
    /// inlined (out of line it cost ~40 instructions per call).
    #[inline]
    pub(super) fn predicted_vectors(&self, block: &Block) -> PredictedVectors {
        let index = Self::mb_index(block);
        if let Some(PredictionCache {
            index: cached,
            ref_idx,
            skip,
            mvp: Some(mvp),
            ref_idx_bits: Some(ref_idx_bits),
        }) = self.predicted.get()
            && cached == index
            && ref_idx == self.selected_ref
        {
            return PredictedVectors {
                skip: self.usable_skip(skip),
                mvp,
                ref_idx_bits,
            };
        }
        self.compute_predicted_vectors(block)
    }

    /// `skip` where the selected reference allows `P_Skip` (index 0).
    fn usable_skip(&self, skip: Mv) -> Option<Mv> {
        (self.selected_ref == 0).then_some(skip)
    }

    /// The `P_Skip` vector of `block` if the selected reference allows
    /// `P_Skip`, from the cache when present (with or without the 16x16
    /// prediction), otherwise with both vectors.
    #[inline]
    pub(super) fn skip_mv_of(&self, block: &Block) -> Option<Mv> {
        match self.predicted.get() {
            Some(cache) if cache.index == Self::mb_index(block) => self.usable_skip(cache.skip),
            _ => self.predicted_vectors(block).skip,
        }
    }

    /// The 16x16 predicted vector of `block` for its coded reference index,
    /// if mode decision already derived it (cached, see `predicted_vectors`).
    pub(super) fn known_mvp(&self, block: &Block) -> Option<Mv> {
        let cache = self.predicted.get()?;
        let coded_ref = self.coded_ref_idx().unwrap_or(0);
        (cache.index == Self::mb_index(block) && cache.ref_idx == coded_ref)
            .then_some(cache.mvp)
            .flatten()
    }

    /// The coded `ref_idx_l0` of the macroblock being coded: `None` when
    /// the slice has one active reference.
    pub(super) fn coded_ref_idx(&self) -> Option<u8> {
        (self.active_references > 1).then_some(self.selected_ref)
    }

    /// Estimated bits of `ref_idx_l0` of a 16x16 inter macroblock using the
    /// selected reference, from the slice's contexts as they stand; 0 with
    /// one active reference.
    fn ref_idx_bits_from_nb(&self, nb: &Neighbours<'_>) -> f32 {
        if self.active_references <= 1 {
            return 0.0;
        }
        if self.cavlc.is_some() {
            // te(v) (§9.1): one bit for two references, else ue(v).
            return match self.active_references {
                2 => 1.0,
                _ => BitWriter::ue_len(u32::from(self.selected_ref)) as f32,
            };
        }
        let cabac = self.cabac.as_ref().expect("mode decision outside a frame");
        let counter = cabac.bit_counter(&self.bin_costs);
        let inc = ref_idx_first_inc(MbPartition::P16x16, self.selected_ref, nb);
        (0..=usize::from(self.selected_ref))
            .map(|bin| {
                counter.bin_bits(
                    ref_idx_ctx(bin, inc[0]),
                    bin < usize::from(self.selected_ref),
                )
            })
            .sum()
    }

    /// The `P_Skip` vector of a static candidate, leaving the 16x16
    /// prediction uncomputed unless the skip vector is that prediction:
    /// accepted static skips never need it (-0.6M instructions per static
    /// 1080x720 P frame). Only the static path uses this; elsewhere the
    /// prediction is needed anyway and computing both at once is cheaper.
    pub(super) fn static_skip_mv(&self, block: &Block) -> Mv {
        let index = Self::mb_index(block);
        if let Some(cache) = self.predicted.get()
            && cache.index == index
        {
            return cache.skip;
        }
        let nb = self.neighbours(block);
        let mut mvp = None;
        let skip = skip_mv_from(&nb, || *mvp.insert(predict_16x16(&nb, 0)));
        self.predicted.set(Some(PredictionCache {
            index,
            ref_idx: 0,
            skip,
            mvp,
            ref_idx_bits: None,
        }));
        skip
    }

    /// The static skip's test of the macroblock at `pos` with skip vector
    /// `skip` (`CodecBackend::try_static_skip`): its prediction where the
    /// skip codes no residual, else `None`. A block within the camera's
    /// noise, of a repeat frame, or that the engine's shared static test
    /// accepted (`test.zero_residual`) passes at a whole-sample zero vector;
    /// at another skip vector the block passes the same SAD bounds here, on
    /// that vector's prediction (`P_Skip`'s vector is predicted, §8.4.1.1). A
    /// whole-sample vector is tested and later copied straight from the
    /// reference: no prediction buffer, one copy instead of two.
    pub(super) fn static_skip_holds<'r>(
        &mut self,
        pos: (usize, usize),
        skip: Mv,
        (source, reference): (&Source<'_>, &'r Picture),
        test: StaticSkipTest,
    ) -> Option<SkipPrediction<'r>> {
        // The engine's shared test of the zero vector found a residual.
        if test.zero_residual == Some(false) && skip == Mv::ZERO && !test.within_noise {
            return None;
        }
        let views = whole_sample_macroblock(reference, pos, skip);
        let accepted = test.within_noise || test.repeat || test.zero_residual == Some(true);
        if accepted && skip == Mv::ZERO {
            // The engine's noise skip and static test tested the zero vector
            // (a repeat frame copies it); P_Skip codes it only where the
            // skip vector predicted from the neighbours (§8.4.1.1) is zero,
            // as it is throughout a repeat frame's all-skip picture.
            if let Some((luma, chroma)) = views {
                return Some(SkipPrediction::Reference(luma, chroma));
            }
        }
        if self.tuning.static_skip < 0.5 {
            return None;
        }
        let limits = self.quantizers.static_skip_limits();
        if let Some((luma, chroma)) = views {
            let zero = residual_skip_views(&self.dsp, source, pos, &luma, &chroma, limits);
            let zero = self.screen_luma(pos, zero, limits[0]);
            zero.all()
                .then_some(SkipPrediction::Reference(luma, chroma))
        } else {
            predict_inter(
                &self.mc,
                reference,
                pos.0,
                pos.1,
                &[skip; 4],
                &mut self.static_pred,
            );
            let zero =
                residual_skip_within(&self.dsp, source, &self.static_pred, pos.0, pos.1, limits);
            let zero = self.screen_luma(pos, zero, limits[0]);
            zero.all().then_some(SkipPrediction::Interpolated)
        }
    }

    #[inline(never)]
    fn compute_predicted_vectors(&self, block: &Block) -> PredictedVectors {
        let index = Self::mb_index(block);
        let nb = self.neighbours(block);
        let ref_idx = self.selected_ref;
        let mvp = predict_16x16(&nb, ref_idx);
        let skip = match self.predicted.get() {
            Some(cache) if cache.index == index => cache.skip,
            _ if ref_idx == 0 => skip_mv_from(&nb, || mvp),
            _ => skip_mv_from(&nb, || predict_16x16(&nb, 0)),
        };
        let ref_idx_bits = self.ref_idx_bits_from_nb(&nb);
        self.predicted.set(Some(PredictionCache {
            index,
            ref_idx,
            skip,
            mvp: Some(mvp),
            ref_idx_bits: Some(ref_idx_bits),
        }));
        PredictedVectors {
            skip: self.usable_skip(skip),
            mvp,
            ref_idx_bits,
        }
    }

    fn neighbours(&self, block: &Block) -> Neighbours<'_> {
        let (col, row) = Self::mb_index(block);
        Neighbours::of(&self.mbs, self.params.mb_cols, col, row)
    }
}

/// Where an accepted static skip's prediction is
/// ([`H264Backend::static_skip_holds`]).
pub(super) enum SkipPrediction<'r> {
    /// The reference's own blocks (a whole-sample vector).
    Reference(PlaneView<'r>, [PlaneView<'r>; 2]),
    /// Interpolated into the backend's `static_pred`.
    Interpolated,
}
