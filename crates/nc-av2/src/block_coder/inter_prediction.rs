//! Inter prediction of a block: known and planned predictions, the cached
//! luma, and the interpolation filter search.

use super::pixels::{PredictionError, plane_origin, prediction_distortion, sse};
use super::{
    BlockCoder, CHROMA_PLANES, CHROMA_WHOLE_SAMPLE, CachedLuma, LUMA, LUMA_WHOLE_SAMPLE,
    PRIMARY_RANK,
};
use crate::interp_filter::FrameFilter;
use crate::prediction::InterpFilter;
use crate::{interp_filter, prediction};
use nc_common::decode::Result;
use nc_common::{Picture, PlaneIndex, PlaneView, Source};
use nc_dsp::BlockSize;

impl BlockCoder {
    /// Predict every plane of an inter block into `self.prediction` with
    /// the filter it will code, returning that filter and each plane's
    /// prediction error: the frame's filter, or in a switchable frame the
    /// searched one ([`Self::choose_filter`]; random-decision blocks code a
    /// random one) when the block codes its filter in `filter_context`.
    pub(super) fn predict_inter(
        &mut self,
        reference: &Picture,
        source: &Source<'_>,
        (x, y): (usize, usize),
        size: usize,
        mv: (i32, i32),
        filter_context: Option<usize>,
    ) -> Result<(InterpFilter, PredictionError)> {
        let filter = match (self.options.filter, filter_context, self.random.as_mut()) {
            (FrameFilter::Fixed(filter), ..) => filter,
            (FrameFilter::Switchable, None, _) => interp_filter::UNCODED,
            (FrameFilter::Switchable, Some(_), Some(random)) => {
                let filters = &InterpFilter::SWITCHABLE;
                filters[random.below(filters.len() as u64) as usize]
            }
            (FrameFilter::Switchable, Some(_), None)
                if self.leaf_choices.replayed_filter().is_some() =>
            {
                self.leaf_choices
                    .replayed_filter()
                    .expect("checked by the guard")
            }
            (FrameFilter::Switchable, Some(context), None) => {
                let chosen = self.choose_filter(reference, source, (x, y), size, mv, context)?;
                self.leaf_choices.coded_filter(chosen.0);
                return Ok(chosen);
            }
        };
        let plane_sse = self.predict_known(reference, source, filter, (x, y), size, mv)?;
        Ok((filter, plane_sse))
    }

    /// Predict every plane of the inter block into `self.prediction` with
    /// `filter`, returning each plane's prediction error. Luma the engine
    /// already predicted and measured is not measured again: its cached
    /// exact prediction ([`Self::cache_luma`], taken without a copy), or a
    /// whole-sample primary prediction inside the reference, which is the
    /// plain copy of the reference block the planner measured
    /// ([`Self::cache_planned_luma`]; `prediction::predict_into`).
    fn predict_known(
        &mut self,
        reference: &Picture,
        source: &Source<'_>,
        filter: InterpFilter,
        (x, y): (usize, usize),
        size: usize,
        mv: (i32, i32),
    ) -> Result<PredictionError> {
        let key = CachedLuma {
            position: (x, y),
            size,
            mv,
            filter,
            reference: self.reference,
        };
        let cached_sse = self
            .cached_luma
            .take()
            .filter(|(cached, _)| *cached == key)
            .map(|(_, sse)| u64::from(sse));
        let known_luma_sse = if cached_sse.is_some() {
            // The cache becomes the luma prediction (no copy); the old
            // prediction buffer takes the next block's cache.
            std::mem::swap(&mut self.prediction[LUMA], &mut self.cached_luma_samples);
            self.prediction[LUMA].truncate(size * size);
            self.predict(
                reference,
                filter,
                (x, y),
                size,
                mv,
                &[PlaneIndex::U, PlaneIndex::V],
            )?;
            cached_sse
        } else {
            self.predict(reference, filter, (x, y), size, mv, &PlaneIndex::ALL)?;
            self.planned_luma_sse(reference, (x, y), size, mv)
        };
        let plane_sse = prediction_distortion(
            &self.quantizer.dsp,
            source,
            (x, y),
            size,
            &self.prediction,
            known_luma_sse,
        );
        debug_assert_eq!(
            plane_sse,
            prediction_distortion(
                &self.quantizer.dsp,
                source,
                (x, y),
                size,
                &self.prediction,
                None
            )
        );
        Ok(plane_sse)
    }

    /// The planner's luma SSE of the block at `(x, y)` of side `size` with
    /// vector `mv`, when its prediction is the copy of the primary
    /// reference's block the planner measured: a whole-sample vector to a
    /// block inside the reference (outside it, prediction extends the edge).
    fn planned_luma_sse(
        &mut self,
        reference: &Picture,
        (x, y): (usize, usize),
        size: usize,
        mv: (i32, i32),
    ) -> Option<u64> {
        let (planned, sse) = self.planned_luma.take()?;
        if planned.position != (x, y)
            || planned.size != size
            || planned.mv != mv
            || self.reference != planned.reference
            || mv.0 % LUMA_WHOLE_SAMPLE != 0
            || mv.1 % LUMA_WHOLE_SAMPLE != 0
        {
            return None;
        }
        let luma = reference.plane(PlaneIndex::Y);
        let left = x as i64 + i64::from(mv.1 / LUMA_WHOLE_SAMPLE);
        let top = y as i64 + i64::from(mv.0 / LUMA_WHOLE_SAMPLE);
        let inside = left >= 0
            && top >= 0
            && left + size as i64 <= luma.width() as i64
            && top + size as i64 <= luma.height() as i64;
        inside.then_some(u64::from(sse))
    }

    /// Keep the partition planner's luma SSE of the block at `(x, y)` of
    /// side `size`, predicted from the primary reference with the
    /// whole-sample vector `mv`, for the block's coding
    /// ([`Self::planned_luma_sse`] says when it applies).
    pub fn cache_planned_luma(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        mv: (i32, i32),
        sse: u32,
    ) {
        // Every filter predicts a whole-sample vector alike, so the key's
        // filter is a placeholder that `planned_luma_sse` does not read.
        let key = CachedLuma {
            position: (x, y),
            size,
            mv,
            filter: InterpFilter::Regular,
            reference: PRIMARY_RANK,
        };
        self.planned_luma = Some((key, sse));
    }

    /// Keep the engine's exact luma prediction of the block at `(x, y)` with
    /// vector `mv` and `filter` (tightly packed at block width) for the
    /// block's coding. Exact: the engine predicts with the same kernel
    /// ([`InterpFilter::kernel`]) from the same reference, and a key
    /// mismatch predicts afresh. The coder is rebuilt every frame, so the
    /// cache never outlives its reference.
    pub fn cache_luma(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        mv: (i32, i32),
        filter: InterpFilter,
        samples: &[u8],
        sse: u32,
    ) {
        self.cached_luma_samples.clear();
        self.cached_luma_samples.extend_from_slice(samples);
        self.cached_pair = None;
        self.cached_luma = Some((
            CachedLuma {
                position: (x, y),
                size,
                mv,
                filter,
                reference: self.reference,
            },
            sse,
        ));
    }

    /// The switchable filter of an inter block coding its filter in
    /// `context` ([`FilterSearch`]), with every plane predicted by it into
    /// `self.prediction` and their errors. A whole-sample vector is not
    /// searched ([`whole_sample_filter`]).
    #[allow(
        clippy::too_many_lines,
        reason = "the candidate search uses the same source window and prediction scratch"
    )]
    fn choose_filter(
        &mut self,
        reference: &Picture,
        source: &Source<'_>,
        (x, y): (usize, usize),
        size: usize,
        mv: (i32, i32),
        context: usize,
    ) -> Result<(InterpFilter, PredictionError)> {
        let mut plane_sse =
            self.predict_known(reference, source, InterpFilter::Regular, (x, y), size, mv)?;
        let bits = self.filter_symbols.bits(&self.writer, context);
        let symbol_cost = |filter: InterpFilter| {
            let symbol = InterpFilter::SWITCHABLE
                .iter()
                .position(|&f| f == filter)
                .expect("switchable candidates");
            f64::from(bits[symbol])
        };
        if let Some(filter) = whole_sample_filter(mv, &bits) {
            return Ok((filter, plane_sse));
        }
        let lambda = self.lambda();
        let search = self.options.filter_search;
        let dsp = &self.quantizer.dsp;
        let block = BlockSize::new(size, size).expect("square block sizes are kernel sizes");
        // The psychovisual term needs the source's energy once per block.
        let source_energy = (search.psy_strength > 0.0).then(|| {
            let view = source.plane(PlaneIndex::Y).block(x, y, size, size);
            nc_encoder::ac_energy(dsp, block, &view)
        });
        let distortion = |sse: u64, prediction: &[u8]| {
            let psy = source_energy.map_or(0.0, |energy| {
                let view = PlaneView::new(prediction, size, size, size).expect("square raster");
                let predicted = nc_encoder::ac_energy(dsp, block, &view);
                f64::from(nc_encoder::psy_penalty(
                    search.psy_strength,
                    energy,
                    predicted,
                ))
            });
            sse as f64 + psy
        };
        let regular_distortion = distortion(plane_sse[LUMA], &self.prediction[LUMA]);
        let regular_rate = lambda * symbol_cost(InterpFilter::Regular);
        let mut best = nc_encoder::InterpFilterSearch::new(
            InterpFilter::Regular,
            regular_distortion + regular_rate,
            regular_distortion,
            search.max_gain,
        );
        let mut luma_sse = plane_sse[LUMA];
        for &candidate in search.candidates {
            if !best.worth_trying(lambda * symbol_cost(candidate) - regular_rate) {
                continue;
            }
            let trial = &mut self.filter_trial[..size * size];
            prediction::predict(
                &self.quantizer.dsp,
                candidate,
                reference.plane(PlaneIndex::Y),
                x,
                y,
                mv,
                0,
                trial,
            )?;
            let sse = sse(
                &self.quantizer.dsp,
                source,
                PlaneIndex::Y,
                (x, y),
                size,
                trial,
            );
            let cost = distortion(sse, trial) + lambda * symbol_cost(candidate);
            if best.offer(candidate, cost) {
                luma_sse = sse;
                self.prediction[LUMA].copy_from_slice(trial);
            }
        }
        let filter = best.best();
        if filter != InterpFilter::Regular {
            self.predict(reference, filter, (x, y), size, mv, &CHROMA_PLANES)?;
            plane_sse = prediction_distortion(
                &self.quantizer.dsp,
                source,
                (x, y),
                size,
                &self.prediction,
                Some(luma_sse),
            );
        }
        Ok((filter, plane_sse))
    }

    /// Prediction of the block's `planes` into `self.prediction` with
    /// `filter`.
    pub(super) fn predict(
        &mut self,
        reference: &Picture,
        filter: InterpFilter,
        (x, y): (usize, usize),
        size: usize,
        mv: (i32, i32),
        planes: &[PlaneIndex],
    ) -> Result<()> {
        for &index in planes {
            let plane = index as usize;
            let subsample = u8::from(plane != 0);
            let side = size >> subsample;
            let (px, py) = plane_origin(plane, (x, y));
            let samples = &mut self.prediction[plane];
            samples.resize(side * side, 0);
            prediction::predict(
                &self.quantizer.dsp,
                filter,
                reference.plane(index),
                px,
                py,
                mv,
                subsample,
                samples,
            )?;
        }
        Ok(())
    }
}

/// The switchable filter of a block at a whole-sample vector `mv`, which
/// no search chooses (`bits`: each symbol's, in [`InterpFilter::SWITCHABLE`]
/// order). A vector that is whole-sample in every plane predicts alike
/// with every filter, so it takes the cheapest symbol; one that is
/// whole-sample in luma only keeps regular (only its chroma could differ:
/// not worth a search). `None` for any other vector.
pub(super) fn whole_sample_filter(mv: (i32, i32), bits: &[f32]) -> Option<InterpFilter> {
    let whole = |unit: i32| mv.0 % unit == 0 && mv.1 % unit == 0;
    if whole(CHROMA_WHOLE_SAMPLE) {
        let cheapest = InterpFilter::SWITCHABLE
            .into_iter()
            .zip(bits)
            .min_by(|a, b| a.1.total_cmp(b.1))
            .expect("switchable filters");
        return Some(cheapest.0);
    }
    whole(LUMA_WHOLE_SAMPLE).then_some(InterpFilter::Regular)
}
