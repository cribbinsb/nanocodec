//! Inter macroblock decision: candidate vectors, skip and static-skip
//! vectors, predicted vectors and reference indices, and their motion bits.

use super::{H264Backend, MB_SIZE, MbChoice, PredictedVectors, PredictionCache};
use crate::macroblock::{
    Prediction, Residual, ResidualSkip, copy_prediction_views, inter_residual_skip,
    inter_residual_skip_views, predict_inter, predict_inter_chroma, residual_skip_views,
    residual_skip_within, write_prediction_views,
};
use crate::mbinfo::{MbPartition, Neighbours};
use crate::mc::{MacroblockViews, whole_sample_macroblock};
use crate::mvpred::{predict_16x16, skip_mv_from};
use crate::partition::{SplitSearch, choose_partition, mvd_bits};
use crate::syntax::{CodedMb, ref_idx_ctx, ref_idx_first_inc};
use nc_common::{BitWriter, Picture, PlaneIndex, PlaneView, Source};
use nc_dsp::BlockSize;
use nc_encoder::{Block, CodecBackend, Mv, PredictionMode, StaticSkipTest};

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
    /// residual the configured SAD thresholds permit skipping.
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
    ) -> (MbChoice, ResidualSkip) {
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
    ) -> (MbChoice, ResidualSkip) {
        let unsplit = MbChoice::Inter {
            partition: MbPartition::P16x16,
            mvs: [mv; 4],
        };
        // P_Skip as early as possible (the reference encoder's order): the
        // skip vector passing all residual thresholds needs no partition search.
        // With threshold scales above 1 this is a deliberate speed/quality tradeoff.
        if zero16.all() && Some(mv) == predicted.skip {
            return (unsplit, zero16);
        }
        if self.tuning.partition_search < 0.5 {
            return (unsplit, zero16);
        }
        let sub_vectors = sub_vectors.unwrap_or([mv; 4]);
        let (partition, mvs) = choose_partition(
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
            },
        );
        if partition == MbPartition::P16x16 || !self.refresh_allows_quadrants(x, &mvs) {
            return (unsplit, zero16);
        }
        predict_inter(&self.mc, reference, x, y, &mvs, pred);
        let zero = inter_residual_skip(&self.dsp, source, pred, x, y, &self.quantizers);
        (MbChoice::Inter { partition, mvs }, zero)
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
    /// the reference directly; with nothing to code, the reference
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
    ) -> Option<(MbChoice, ResidualSkip)> {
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
        if zero.all() {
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
            return Some((unsplit, zero));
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
        let limits = test.limits?;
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
