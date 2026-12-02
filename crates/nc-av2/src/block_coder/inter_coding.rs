//! Coding an inter block's residual: luma and chroma planes, transform-type
//! refinement, trellis contexts, distortion estimates, and the inter and
//! skip-mode syntax.

use super::pixels::{
    block_window, block_window_mut, copy_from_block, copy_into_block, plane_origin, square_view,
    square_view_mut, sse,
};
use super::{
    BlockCoder, CHROMA, Coded, ForwardSlot, IS_INTER, InterBlock, LOSSLESS_TX_SIZE,
    LOSSLESS_TX4_SYMBOL, LUMA, MotionSyntax, Output, Quantisation, RateSource, SINGLE_REF, SKIP,
    SKIP_MODE_SKIP_CONTEXTS, Signal, TrialDistortion, lossless_size_group,
};
use crate::block_state::SavedContexts;
use crate::mv_refs::{InterMode, SKIP_MODE};
use crate::tx_partition::Layout;
use crate::tx_size::TxSize;
use crate::tx_type::TxType;
use crate::{coeff, motion, mv_refs, tx_partition};
use nc_common::decode::Result;
use nc_common::{PlaneIndex, Source};

impl BlockCoder {
    /// Quantize and reconstruct the luma residual of one inter layout.
    pub(super) fn code_inter_luma(
        &mut self,
        coded: &mut Coded,
        layout: Layout,
        (x, y): (usize, usize),
        (source, luma_sse): (&Source<'_>, u64),
    ) -> Result<u64> {
        self.code_inter_plane(
            coded,
            layout,
            LUMA,
            (x, y),
            (source, Quantisation::Plain, Some(luma_sse)),
        )?;
        Ok(self.inter_plane_sse(coded, layout, LUMA, (x, y), (source, luma_sse)))
    }

    /// The chroma planes of the current inter prediction (with errors
    /// `plane_sse`, per plane) coded with `layout`'s chroma transforms, and
    /// their distortion.
    pub(super) fn code_inter_chroma(
        &mut self,
        layout: Layout,
        (x, y): (usize, usize),
        (source, plane_sse): (&Source<'_>, [u64; 3]),
    ) -> Result<Coded> {
        let mut chroma = self.take_coded(layout);
        let mut distortion = 0;
        for plane in CHROMA {
            self.code_inter_plane(
                &mut chroma,
                layout,
                plane,
                (x, y),
                (source, Quantisation::Plain, Some(plane_sse[plane])),
            )?;
            distortion +=
                self.inter_plane_sse(&chroma, layout, plane, (x, y), (source, plane_sse[plane]));
        }
        chroma.distortion = self.weighted_chroma(distortion);
        Ok(chroma)
    }

    /// The type of the next luma transform of an inter block: `DCT_DCT`, or
    /// for random-decision blocks any type the frame's set allows at `tx`
    /// (the search, [`Self::refine_inter_types`], runs afterwards).
    fn random_inter_luma_type(&mut self, tx: TxSize) -> TxType {
        let allowed = self.options.tx_set.luma_types(tx, true);
        let lossless = self.lossless();
        match self.random.as_mut() {
            Some(random) if !allowed.is_empty() && !lossless => {
                allowed[random.below(allowed.len() as u64) as usize]
            }
            _ => TxType::DctDct,
        }
    }

    /// Retry each luma transform of an inter coding with the search's
    /// candidate types ([`InterTxSearch`]), keeping per transform the
    /// cheapest by its coefficient bits and squared error. Transforms are
    /// visited in coding order with the entropy contexts of the earlier
    /// choices, then the contexts are restored. Returns whether any type
    /// changed. Only the winning layout is searched, as for intra
    /// ([`Self::refine_intra_type`]).
    #[allow(
        clippy::too_many_lines,
        reason = "explicit shared copy context lengthens the unchanged transform traversal"
    )]
    pub(super) fn refine_inter_types(
        &mut self,
        coded: &mut Coded,
        layout: Layout,
        (x, y): (usize, usize),
        source: &Source<'_>,
    ) -> Result<bool> {
        let tx = layout.tx(LUMA);
        let allowed = self.options.tx_set.luma_types(tx, true);
        let search = self.options.inter_tx;
        if self.random.is_some()
            || self.lossless()
            || !search.candidates.iter().any(|t| allowed.contains(t))
        {
            return Ok(false);
        }
        // The search compares each type with the DCT coding's samples.
        self.reconstruct_estimated(coded, layout, LUMA, (x, y))?;
        let size = 1 << layout.block_log2;
        let side = 1 << layout.plane_log2(LUMA);
        let (len, width) = (tx.coded_len(), tx.width());
        let area = width * width;
        let saved = self.state.save_coeff_contexts(x, y, size);
        let mut changed = false;
        // Taken so the trials can borrow the coder; errors end the encode.
        let mut level_buffer = std::mem::take(&mut self.type_trial_levels);
        let trial_levels = &mut level_buffer[..len];
        let mut pixel_buffer = std::mem::take(&mut self.type_best_pixels);
        let best_pixels = &mut pixel_buffer[..area];
        for (i, position) in layout.positions(LUMA, (x, y)).enumerate() {
            let offset = (position.0 - x, position.1 - y);
            let context = self.state.coeff_context(
                LUMA,
                position,
                tx,
                layout.plane_log2(LUMA),
                true,
                false,
            )?;
            let levels = &coded.levels[LUMA][i * len..(i + 1) * len];
            let nonzero = levels.iter().filter(|&&l| l != 0).count();
            if nonzero < search.min_nonzero.max(1) {
                self.state.update_coeff_context(LUMA, position, tx, levels);
                continue;
            }
            copy_from_block(
                &self.quantizer.dsp,
                &coded.pixels[LUMA],
                side,
                offset,
                width,
                best_pixels,
            );
            let dct_distortion = sse(
                &self.quantizer.dsp,
                source,
                PlaneIndex::Y,
                position,
                width,
                best_pixels,
            );
            let mut best = (
                self.tx_rd_cost(levels, tx, context, TxType::DctDct, dct_distortion)?,
                TxType::DctDct,
                dct_distortion,
            );
            for &candidate in search.candidates.iter().filter(|t| allowed.contains(t)) {
                let predicted = &mut self.tx_prediction[..area];
                copy_from_block(
                    &self.quantizer.dsp,
                    &self.prediction[LUMA],
                    side,
                    offset,
                    width,
                    predicted,
                );
                let reconstructed = &mut self.tx_reconstruction[..area];
                let trial_stats = self.quantizer.code(
                    (source, PlaneIndex::Y, position),
                    (tx, candidate),
                    (&square_view(predicted), None),
                    (
                        trial_levels,
                        Output::Reconstruct(&mut square_view_mut(reconstructed)),
                    ),
                    None,
                    None,
                )?;
                if trial_stats.eob() == 0 {
                    continue;
                }
                let distortion = sse(
                    &self.quantizer.dsp,
                    source,
                    PlaneIndex::Y,
                    position,
                    width,
                    &self.tx_reconstruction[..area],
                );
                let cost = self.tx_rd_cost(trial_levels, tx, context, candidate, distortion)?;
                if cost < best.0 {
                    best = (cost, candidate, distortion);
                    coded.levels[LUMA][i * len..(i + 1) * len].copy_from_slice(trial_levels);
                    coded.stats[LUMA][i] = trial_stats;
                    best_pixels.copy_from_slice(&self.tx_reconstruction[..area]);
                }
            }
            if best.1 != coded.luma_types[i] {
                changed = true;
                coded.luma_types[i] = best.1;
                coded.distortion = coded.distortion - dct_distortion + best.2;
                copy_into_block(
                    &self.quantizer.dsp,
                    &mut coded.pixels[LUMA],
                    side,
                    offset,
                    width,
                    best_pixels,
                );
            }
            let levels = &coded.levels[LUMA][i * len..(i + 1) * len];
            self.state.update_coeff_context(LUMA, position, tx, levels);
        }
        self.state.restore_coeff_contexts(&saved);
        self.type_trial_levels = level_buffer;
        self.type_best_pixels = pixel_buffer;
        Ok(changed)
    }

    /// Rate-distortion cost of one luma transform's coefficients coded as
    /// `tx_type` in `context`, with squared error `distortion`.
    fn tx_rd_cost(
        &mut self,
        levels: &[i32],
        tx: TxSize,
        context: coeff::Context,
        tx_type: TxType,
        distortion: u64,
    ) -> Result<f64> {
        let kind = self.coding_kind(tx_type);
        self.writer.start_estimate();
        let written = coeff::write_typed(
            &self.quantizer.dsp,
            &mut self.writer,
            levels,
            tx,
            context,
            self.qindex,
            kind,
        );
        let bits = self.writer.finish_estimate();
        written.map(|_| bits * self.lambda() + distortion as f64)
    }

    /// A snapshot of the coefficient contexts of the block at `(x, y)` with
    /// `layout` when the trellis codes `plane` in several transforms: the
    /// plane's coding then updates them transform by transform, so that
    /// each transform is priced with the contexts its coding will see, and
    /// [`Self::end_trellis_contexts`] restores them (the block is only
    /// written once mode decision has chosen it). A single transform reads
    /// only its neighbours' contexts, which need no update.
    pub(super) fn begin_trellis_contexts(
        &self,
        (x, y): (usize, usize),
        layout: Layout,
        plane: usize,
        quantisation: Quantisation,
    ) -> Option<SavedContexts> {
        let several = layout.plane_log2(plane) > layout.tx(plane).log2();
        let priced = self.prices_levels(plane, quantisation);
        (several && priced).then(|| self.state.save_coeff_contexts(x, y, 1 << layout.block_log2))
    }

    /// Whether a `quantisation` coding of `plane` runs the trellis.
    pub(super) fn trellises(&self, plane: usize, quantisation: Quantisation) -> bool {
        quantisation == Quantisation::Final
            && self
                .quantizer
                .trellis
                .is_some_and(|t| t.of(PlaneIndex::ALL[plane]).is_some())
    }

    /// Whether a `quantisation` coding of `plane` prices its levels with
    /// the tile's models: the trellis's final coding, and every coding of
    /// TCQ luma (whose trials then weigh the levels that will be coded).
    pub(super) fn prices_levels(&self, plane: usize, quantisation: Quantisation) -> bool {
        self.trellises(plane, quantisation) || self.searches_tcq(plane)
    }

    /// Whether `plane`'s levels are chosen by the TCQ search.
    pub(super) fn searches_tcq(&self, plane: usize) -> bool {
        self.quantizer
            .tcq_search_of(PlaneIndex::ALL[plane])
            .is_some()
    }

    /// Restore the contexts [`Self::begin_trellis_contexts`] saved.
    pub(super) fn end_trellis_contexts(&mut self, saved: Option<SavedContexts>) {
        if let Some(saved) = saved {
            self.state.restore_coeff_contexts(&saved);
        }
    }

    /// The coefficient contexts the trellis prices `plane`'s transform at
    /// `position` with, or `None` when that plane is not trellised. A V
    /// transform's contexts depend on whether the block's last U transform
    /// in `coded` has levels, as in [`Self::write_coefficients`].
    pub(super) fn trellis_context(
        &self,
        coded: &Coded,
        layout: Layout,
        plane: usize,
        position: (usize, usize),
        (is_inter, quantisation): (bool, Quantisation),
    ) -> Result<Option<coeff::Context>> {
        if !self.prices_levels(plane, quantisation) {
            return Ok(None);
        }
        let u_coded = coded.stats[1].last().is_some_and(|stats| stats.eob() != 0);
        self.state
            .coeff_context(
                plane,
                position,
                layout.tx(plane),
                layout.plane_log2(plane),
                is_inter,
                u_coded,
            )
            .map(Some)
    }

    /// Quantize and reconstruct one plane of the current inter prediction
    /// into `coded`.
    pub(super) fn code_inter_plane(
        &mut self,
        coded: &mut Coded,
        layout: Layout,
        plane: usize,
        (x, y): (usize, usize),
        (source, quantisation, plane_sse): (&Source<'_>, Quantisation, Option<u64>),
    ) -> Result<()> {
        let index = PlaneIndex::ALL[plane];
        let tx = layout.tx(plane);
        let side = 1 << layout.plane_log2(plane);
        // The prediction search already measured this residual. Its result
        // is the transform's SSE when one transform covers the whole plane.
        let prediction_sse = if tx.width() == side {
            plane_sse.map(|sse| u32::try_from(sse).expect("SSE of a block at most 64x64"))
        } else {
            None
        };
        let origin = plane_origin(plane, (x, y));
        let len = tx.coded_len();
        let set = self.options.tx_set;
        let estimate = self.estimates_distortion(quantisation, layout.tx(plane));
        let cache_forward = self.trellises(plane, Quantisation::Final) && !self.searches_tcq(plane);
        if cache_forward && quantisation == Quantisation::Plain {
            coded.prepare_forward(plane, len);
        }
        let mut estimated_change = 0.0;
        let saved = self.begin_trellis_contexts((x, y), layout, plane, quantisation);
        for (i, position) in layout.positions(plane, (x, y)).enumerate() {
            let tx_type = match (plane, quantisation) {
                (LUMA, Quantisation::Plain) => self.random_inter_luma_type(tx),
                // The final coding keeps the type each transform won with.
                (LUMA, Quantisation::Final) => coded.luma_types[i],
                _ => TxType::DctDct,
            };
            let context =
                self.trellis_context(coded, layout, plane, position, (true, quantisation))?;
            // The transform reads its prediction from, and reconstructs into,
            // the block-sized rasters in place (no per-transform copies).
            let offset = (position.0 - origin.0, position.1 - origin.1);
            let prediction = block_window(&self.prediction[plane], side, offset, tx.width());
            let mut reconstructed =
                block_window_mut(&mut coded.pixels[plane], side, offset, tx.width());
            let levels = &mut coded.levels[plane][i * len..(i + 1) * len];
            let forward = cache_forward.then(|| ForwardSlot {
                state: &mut coded.forward[plane][i],
                coefficients: &mut coded.coefficients[plane][i * len..(i + 1) * len],
            });
            let output = if estimate {
                Output::Estimate(&mut estimated_change)
            } else {
                Output::Reconstruct(&mut reconstructed)
            };
            let stats = self.quantizer.code(
                (source, index, position),
                (tx, tx_type),
                (&prediction, prediction_sse),
                (levels, output),
                context.map(|context| RateSource {
                    writer: &mut self.writer,
                    context,
                    set,
                }),
                forward,
            )?;
            if saved.is_some() {
                self.state.update_coeff_context(plane, position, tx, levels);
            }
            coded.stats[plane][i] = stats;
            if plane == LUMA {
                // All-zero transforms code no type and infer `DCT_DCT`.
                let zero = stats.eob() == 0;
                coded.luma_types[i] = if zero { TxType::DctDct } else { tx_type };
            }
        }
        self.end_trellis_contexts(saved);
        coded.estimated[plane] = estimate.then_some(estimated_change);
        Ok(())
    }

    /// Whether a `quantisation` coding of inter planes with transforms `tx`
    /// estimates its distortion instead of reconstructing
    /// (`av2.trial_distortion`): the plain trials only, with `DCT_DCT`
    /// transforms (random decisions pick other types) and not lossless.
    fn estimates_distortion(&self, quantisation: Quantisation, tx: TxSize) -> bool {
        let sizes = match self.options.trial_distortion {
            TrialDistortion::Reconstructed => false,
            // A 64-point transform codes only its low 32x32 frequencies and
            // is not an orthogonal projection: on noise the estimate is up to
            // ~10% low, which favours coding noise over skipping.
            TrialDistortion::EstimatedBelow64 => tx != TxSize::Tx64,
            TrialDistortion::Estimated => true,
        };
        sizes && quantisation == Quantisation::Plain && self.random.is_none() && !self.lossless()
    }

    /// Reconstruct `plane` of the inter coding `coded` (with `layout`, of
    /// the block at `(x, y)`) from its levels if its trial only estimated
    /// the distortion ([`BlockCoding::estimated`]).
    pub(super) fn reconstruct_estimated(
        &mut self,
        coded: &mut Coded,
        layout: Layout,
        plane: usize,
        (x, y): (usize, usize),
    ) -> Result<()> {
        if coded.estimated[plane].take().is_none() {
            return Ok(());
        }
        let tx = layout.tx(plane);
        let side = 1 << layout.plane_log2(plane);
        let origin = plane_origin(plane, (x, y));
        let len = tx.coded_len();
        for (i, position) in layout.positions(plane, (x, y)).enumerate() {
            let offset = (position.0 - origin.0, position.1 - origin.1);
            let prediction = block_window(&self.prediction[plane], side, offset, tx.width());
            let mut reconstructed =
                block_window_mut(&mut coded.pixels[plane], side, offset, tx.width());
            let tx_type = if plane == LUMA {
                coded.luma_types[i]
            } else {
                TxType::DctDct
            };
            let index = PlaneIndex::ALL[plane];
            self.quantizer.reconstruct(
                (index, self.quantizer.dequantizer(index)),
                (tx, tx_type),
                (
                    &coded.levels[plane][i * len..(i + 1) * len],
                    coded.stats[plane][i],
                ),
                &prediction,
                &mut reconstructed,
            )?;
        }
        Ok(())
    }

    /// The squared error of `plane` of the inter coding `coded` (with
    /// `layout`) of the block at (`x`, `y`). Only the trials need it: the
    /// final coding comes after the mode decision. A plane without levels
    /// reconstructs as the prediction, whose error `prediction_sse` the
    /// coder already has (most trial planes code nothing).
    fn inter_plane_sse(
        &self,
        coded: &Coded,
        layout: Layout,
        plane: usize,
        (x, y): (usize, usize),
        (source, prediction_sse): (&Source<'_>, u64),
    ) -> u64 {
        let measure = || {
            sse(
                &self.quantizer.dsp,
                source,
                PlaneIndex::ALL[plane],
                plane_origin(plane, (x, y)),
                1 << layout.plane_log2(plane),
                &coded.pixels[plane],
            )
        };
        if let Some(change) = coded.estimated[plane] {
            (prediction_sse as f64 + change).max(0.0).round() as u64
        } else if coded.stats[plane].iter().all(|stats| stats.eob() == 0) {
            debug_assert_eq!(prediction_sse, measure());
            prediction_sse
        } else {
            measure()
        }
    }

    /// Estimated bits of what `write` would code for the block at (`x`,
    /// `y`) of side `size`, priced from the current probabilities without
    /// coding anything ([`Writer::start_estimate`]). The coefficient
    /// contexts and CDEF index that `write` updates are restored.
    pub(super) fn trial_bits(
        &mut self,
        x: usize,
        y: usize,
        size: usize,
        write: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<f64> {
        let saved = self.state.save_coeff_contexts(x, y, size);
        let cdef_index = self.cdef_indices.get(x, y);
        self.writer.start_estimate();
        let written = write(self);
        let bits = self.writer.finish_estimate();
        self.state.restore_coeff_contexts(&saved);
        self.cdef_indices.set(x, y, cdef_index);
        written.map(|()| bits)
    }

    /// The `skip_mode` flag of an inter-picture block, where the frame
    /// allows skip mode (AVM `read_skip_mode`, before `is_inter`).
    pub(super) fn write_skip_mode(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        skip_mode: bool,
    ) -> Result<()> {
        if self.options.skip_mode.is_none() {
            return Ok(());
        }
        let context = self.state.skip_mode_context(x, y, size);
        self.writer
            .model(usize::from(skip_mode), &SKIP_MODE[context], |m| {
                &mut m.skip_mode[context]
            })
    }

    /// Write an inter block's syntax, with its residual or skipped; its
    /// motion signalling (inter mode, DRL index, vector, filter) only with
    /// [`MotionSyntax::Written`].
    pub(super) fn write_inter(
        &mut self,
        block: &InterBlock,
        residual: Option<(&Coded, Layout)>,
        motion: MotionSyntax,
    ) -> Result<()> {
        let InterBlock {
            x,
            y,
            size,
            filter,
            reference,
            signal,
        } = *block;
        let skip_mode = matches!(signal, Signal::Skip { .. });
        self.write_skip_mode((x, y), size, skip_mode)?;
        if !skip_mode {
            let context = self.state.intra_inter_context(x, y, size);
            self.writer
                .model(1, &IS_INTER[context], |m| &mut m.is_inter[context])?;
        }
        let skip_context = self.state.skip_context(x, y, size)
            + if skip_mode {
                SKIP_MODE_SKIP_CONTEXTS
            } else {
                0
            };
        self.writer
            .model(usize::from(residual.is_none()), &SKIP[skip_context], |m| {
                &mut m.block_skip[skip_context]
            })?;
        self.cdef_index((x, y), residual.is_none());
        self.ccso_flags((x, y));
        self.write_delta_q(size, residual.is_none())?;
        match signal {
            _ if motion == MotionSyntax::Omitted => {}
            Signal::Single {
                mv,
                mode,
                index,
                candidates,
                filter_context,
            } => {
                // AVM `read_ref_frames` (`read_single_ref`): with two
                // references, one symbol names rank 0 (1) or rank 1 (0).
                if self.state.motion.reference_count() > 1 {
                    let context = self.state.single_reference_context(x, y, size);
                    self.writer.model(
                        usize::from(reference == 0),
                        &SINGLE_REF[context][0],
                        |m| &mut m.single_ref[context][0],
                    )?;
                }
                mv_refs::write_inter_mode(&mut self.writer, candidates.mode_context, mode)?;
                if mode.has_drl() {
                    mv_refs::write_drl(&mut self.writer, candidates, index)?;
                }
                if mode == InterMode::New {
                    let base = candidates.vectors[index];
                    motion::write_mv(&mut self.writer, mv.0 - base.0, mv.1 - base.1)?;
                }
                if let Some(context) = filter_context {
                    self.filter_symbols
                        .write(&mut self.writer, context, filter)?;
                }
            }
            Signal::Skip {
                index,
                max_drl_bits,
                ..
            } => mv_refs::write_skip_drl(&mut self.writer, max_drl_bits, index)?,
        }
        let Some((coded, layout)) = residual else {
            // A skipped block leaves all-zero entropy contexts (AVM
            // `av2_reset_entropy_context`).
            self.state.clear_coeff_contexts(x, y, size);
            return Ok(());
        };
        if self.lossless() {
            let group = lossless_size_group(layout.block_log2);
            self.writer
                .model(LOSSLESS_TX4_SYMBOL, &LOSSLESS_TX_SIZE, |m| {
                    &mut m.lossless_size[group][1]
                })?;
        } else {
            tx_partition::write(&mut self.writer, layout.block_log2, true, layout.split())?;
        }
        self.write_coefficients(coded, layout, (x, y), true)
    }
}
