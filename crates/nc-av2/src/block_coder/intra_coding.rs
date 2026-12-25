//! Coding an intra block: its luma and chroma planes, the ranked-luma reuse,
//! and the intra mode and coefficient syntax.

use super::pixels::{
    block_window_mut, copy_chroma_levels, plane_origin, square_view, sse, store, store_block,
    store_view,
};
use super::{
    BlockCoder, CHROMA, Coded, IS_INTER, KnownResidual, LUMA, Output, Quantisation, RateSource,
    block_edges,
};
use crate::block_state::BlockInfo;
use crate::coeff::LevelStats;
use crate::intra_edges::IntraTarget;
use crate::intra_modes::{Mode, ModeContext};
use crate::tx_partition::Layout;
use crate::tx_type::TxType;
use crate::{coeff, intra_edges, intra_modes, tx_partition};
use nc_common::decode::Result;
use nc_common::{Picture, PlaneIndex, PlaneViewMut, Source};

impl BlockCoder {
    /// Code an intra block of side `size` into `recon`, choosing its luma
    /// and chroma modes and transform layout by rate and distortion.
    /// # Errors
    /// Propagates syntax errors.
    pub fn encode_intra(
        &mut self,
        (x, y): (usize, usize),
        size: usize,
        source: &Source<'_>,
        recon: &mut Picture,
    ) -> Result<()> {
        self.state.check_order(x, y)?;
        self.leaf_choices.begin_block();
        let block_log2 = size.ilog2();
        let (above, left) = self.state.mode_neighbours(x, y, size);
        let modes = ModeContext {
            above,
            left,
            block_log2,
        };
        let candidates = self.intra_candidates((x, y), size, modes, (source, recon));
        let layouts = self.intra_layouts(block_log2);
        let (coded, layout, (luma, chroma), in_recon) =
            if let ([pair], [Some(layout), None], false) = (
                candidates.as_slice(),
                layouts,
                self.options.intra_type_retry,
            ) {
                let coded = self.code_only_intra(layout, (x, y), *pair, (source, recon))?;
                (coded, layout, *pair, true)
            } else {
                let (coded, layout, pair) =
                    self.choose_intra_coding((x, y), modes, candidates, layouts, (source, recon))?;
                (coded, layout, pair, false)
            };
        let coded =
            self.finish_intra_coding(coded, layout, (x, y), (luma, chroma), (source, recon))?;
        // Replays rerun the chroma-from-luma trial, so they keep the mode
        // it was tried against.
        self.leaf_choices.coded_intra((luma, chroma));
        let (coded, coded_chroma, in_recon) = self.choose_cfl(
            coded,
            layout,
            (x, y),
            modes,
            (luma, chroma),
            in_recon,
            (source, recon),
        )?;
        self.write_intra(&coded, layout, (x, y), modes, (luma, coded_chroma))?;
        coded.note_in(layout, &mut self.trial_summaries);
        self.leaf_choices.coded_layout(layout);
        self.leaf_choices.end_block();
        self.last_inter_skipped = false;
        self.kept_leaf = Some((
            (x, y),
            nc_encoder::KeptLeaf {
                inter: None,
                luma_residual: !coded.plane_is_zero(0),
                chroma_residual: !coded.plane_is_zero(1) || !coded.plane_is_zero(2),
            },
        ));
        self.commit_delta_q(size, false);
        if !in_recon {
            store_block(&self.quantizer.dsp, recon, (x, y), size, &coded);
        }
        self.recycle(coded);
        self.state
            .edges
            .record(block_edges((x, y), self.quantizer.qindex, layout, false));
        self.record_block(
            x,
            y,
            size,
            BlockInfo {
                is_inter: false,
                skip: false,
                luma_mode: luma,
                filter: None,
                skip_mode: false,
                reference: 0,
                compound: false,
                chroma_mode: coded_chroma,
                coarse_mv: false,
            },
        );
        self.state.motion.commit_intra(x, y, size)
    }

    /// Code the only eligible layout and mode pair directly. Its samples
    /// are already in the reconstruction and it needs no distortion cost.
    fn code_only_intra(
        &mut self,
        layout: Layout,
        (x, y): (usize, usize),
        (luma, chroma): (Mode, Mode),
        (source, recon): (&Source<'_>, &mut Picture),
    ) -> Result<Coded> {
        let mut coded = self.take_coded(layout);
        for (plane, mode) in [(CHROMA[0], chroma), (CHROMA[1], chroma), (LUMA, luma)] {
            if plane == LUMA
                && self
                    .use_ranked_luma(&mut coded, layout, (x, y), mode, recon)
                    .is_some()
            {
                continue;
            }
            self.code_intra_plane::<false, true>(
                &mut coded,
                layout,
                plane,
                (mode, TxType::DctDct),
                (x, y),
                (source, recon),
                Quantisation::Plain,
            )?;
        }
        Ok(coded)
    }

    /// Predict, quantize and reconstruct every luma transform of an intra
    /// block in coding order with [`Self::intra_luma_type`] of `luma_type`,
    /// writing each into `recon` before the next is predicted. The trial
    /// copies the levels from `chroma`. Only the winner takes its pixels.
    /// Chroma uses the same layout for every luma layout and depends on
    /// its own neighbours, so it is coded once per mode.
    pub(super) fn code_intra(
        &mut self,
        coded: &mut Coded,
        layout: Layout,
        (x, y): (usize, usize),
        (luma, luma_type): (Mode, TxType),
        (source, recon): (&Source<'_>, &mut Picture),
        chroma: &Coded,
    ) -> Result<()> {
        let ranked = (luma_type == TxType::DctDct)
            .then(|| self.use_ranked_luma(coded, layout, (x, y), luma, recon))
            .flatten();
        let luma = match ranked {
            Some(distortion) => distortion,
            None => self.code_intra_plane::<true, false>(
                coded,
                layout,
                LUMA,
                (luma, luma_type),
                (x, y),
                (source, recon),
                Quantisation::Plain,
            )?,
        };
        copy_chroma_levels(coded, chroma);
        coded.distortion = luma + chroma.distortion;
        Ok(())
    }

    /// Consume the ranked winner in the trial with identical prediction,
    /// quantizer and transform. The split and ADST trials still code their
    /// own luma, and the final trellis still runs when enabled.
    fn use_ranked_luma(
        &mut self,
        coded: &mut Coded,
        layout: Layout,
        position: (usize, usize),
        mode: Mode,
        recon: &mut Picture,
    ) -> Option<u64> {
        let (winner, stats, distortion) = self.ranked_luma.winner?;
        let side = 1 << layout.plane_log2(LUMA);
        if winner != mode || layout.tx(LUMA).width() != side {
            return None;
        }
        self.ranked_luma.winner = None;
        std::mem::swap(&mut coded.levels[LUMA], &mut self.ranked_luma.levels);
        coded.stats[LUMA][0] = stats;
        coded.pixels[LUMA].copy_from_slice(&self.ranked_luma.pixels[..side * side]);
        store(
            &self.quantizer.dsp,
            recon,
            PlaneIndex::Y,
            position,
            side,
            &coded.pixels[LUMA],
        );
        Some(distortion)
    }

    /// The chroma planes of an intra block coded with `mode` and `layout`'s
    /// chroma transforms, and their distortion.
    pub(super) fn code_intra_chroma(
        &mut self,
        layout: Layout,
        (x, y): (usize, usize),
        mode: Mode,
        (source, recon): (&Source<'_>, &mut Picture),
    ) -> Result<Coded> {
        let mut chroma = self.take_coded(layout);
        for plane in CHROMA {
            chroma.distortion += self.code_intra_plane::<true, false>(
                &mut chroma,
                layout,
                plane,
                (mode, TxType::DctDct),
                (x, y),
                (source, recon),
                Quantisation::Plain,
            )?;
        }
        Ok(chroma)
    }

    /// Predict, quantize and reconstruct every transform of one plane of an
    /// intra block into `coded` and `recon`, measuring squared error only
    /// for a trial that will be compared. Luma transforms take [`Self::intra_luma_type`] of `luma_type`,
    /// except that a DC-only result is recoded as `DCT_DCT`, which such
    /// blocks infer; chroma is DCT-only.
    #[allow(
        clippy::too_many_lines,
        reason = "explicit shared copy context lengthens the unchanged transform traversal"
    )]
    pub(super) fn code_intra_plane<const MEASURE: bool, const DIRECT: bool>(
        &mut self,
        coded: &mut Coded,
        layout: Layout,
        plane: usize,
        (mode, luma_type): (Mode, TxType),
        (x, y): (usize, usize),
        (source, recon): (&Source<'_>, &mut Picture),
        quantisation: Quantisation,
    ) -> Result<u64> {
        debug_assert!(!DIRECT || (!MEASURE && quantisation == Quantisation::Plain));
        let index = PlaneIndex::ALL[plane];
        let tx = layout.tx(plane);
        let side = 1 << layout.plane_log2(plane);
        let origin = plane_origin(plane, (x, y));
        let len = tx.coded_len();
        let area = tx.width() * tx.width();
        let set = self.options.tx_set;
        let saved = self.begin_trellis_contexts((x, y), layout, plane, quantisation);
        for (i, position) in layout.positions(plane, (x, y)).enumerate() {
            let mut tx_type = match (plane, quantisation) {
                (LUMA, Quantisation::Plain) => self.intra_luma_type(tx, luma_type),
                // The final coding keeps the type each transform won with.
                (LUMA, Quantisation::Final) => coded.luma_types[i],
                _ => TxType::DctDct,
            };
            let context =
                self.trellis_context(coded, layout, plane, position, (false, quantisation))?;
            let predicted = &mut self.tx_prediction[..area];
            let target = IntraTarget {
                plane,
                block: (x, y),
                block_size: 1 << layout.block_log2,
                tx: position,
                side: tx.width(),
            };
            if let Mode::ChromaFromLuma(_) = mode {
                // One chroma transform covers the block (`Layout`); the
                // trial predicted it ([`Self::choose_cfl`]).
                predicted.copy_from_slice(&self.cfl_prediction[plane - 1][..area]);
            } else {
                intra_edges::predict(
                    recon.plane(index),
                    &self.state,
                    target,
                    mode,
                    &self.quantizer.dsp,
                    &mut self.edges,
                    predicted,
                );
            }
            let levels = &mut coded.levels[plane][i * len..(i + 1) * len];
            let mut code_transform = |reconstructed: &mut PlaneViewMut<'_>| -> Result<LevelStats> {
                let mut stats = self.quantizer.code(
                    (source, index, position),
                    (tx, tx_type),
                    (&square_view(predicted), KnownResidual::NONE),
                    (levels, Output::Reconstruct(reconstructed)),
                    context.map(|context| RateSource {
                        writer: &mut self.writer,
                        context,
                        set,
                    }),
                    None,
                )?;
                // Only the DC (scan index 0) left: the type cannot be signalled.
                if tx_type != TxType::DctDct && stats.eob() <= 1 {
                    tx_type = TxType::DctDct;
                    stats = self.quantizer.code(
                        (source, index, position),
                        (tx, tx_type),
                        (&square_view(predicted), KnownResidual::NONE),
                        (levels, Output::Reconstruct(reconstructed)),
                        context.map(|context| RateSource {
                            writer: &mut self.writer,
                            context,
                            set,
                        }),
                        None,
                    )?;
                }
                Ok(stats)
            };
            let stats = if DIRECT {
                // The sole plain intra choice is already destined for the
                // frame. Later transforms read these same reconstructed edges.
                let mut plane = recon.plane_mut(index).view_mut();
                let mut destination = plane
                    .sub_view_mut(position.0, position.1, tx.width(), tx.width())
                    .expect("stored transforms lie inside the plane");
                code_transform(&mut destination)?
            } else {
                let offset = (position.0 - origin.0, position.1 - origin.1);
                let mut reconstructed =
                    block_window_mut(&mut coded.pixels[plane], side, offset, tx.width());
                let stats = code_transform(&mut reconstructed)?;
                store_view(
                    &self.quantizer.dsp,
                    recon,
                    index,
                    position,
                    reconstructed.as_view(),
                );
                stats
            };
            if saved.is_some() {
                self.state
                    .update_coeff_context(plane, position, tx, (levels, stats));
            }
            if plane == LUMA {
                coded.luma_types[i] = tx_type;
            }
            coded.stats[plane][i] = stats;
        }
        self.end_trellis_contexts(saved);
        Ok(if MEASURE {
            sse(
                &self.quantizer.dsp,
                source,
                index,
                origin,
                side,
                &coded.pixels[plane],
            )
        } else {
            0
        })
    }

    /// Write an intra block's syntax and coefficients and update the contexts.
    pub(super) fn write_intra(
        &mut self,
        coded: &Coded,
        layout: Layout,
        (x, y): (usize, usize),
        modes: ModeContext,
        (luma, chroma): (Mode, Mode),
    ) -> Result<()> {
        let size = 1 << layout.block_log2;
        if !self.key {
            self.write_skip_mode((x, y), size, false)?;
            let context = self.state.intra_inter_context(x, y, size);
            self.writer
                .model(0, &IS_INTER[context], |m| &mut m.is_inter[context])?;
        }
        self.cdef_index((x, y), false);
        self.ccso_flags((x, y));
        self.write_delta_q(size, false)?;
        let lossless = self.lossless();
        let cfl_context = self.cfl_context((x, y), layout.block_log2);
        intra_modes::write_block(
            &mut self.writer,
            lossless,
            modes,
            luma,
            (chroma, cfl_context),
        )?;
        if !lossless {
            tx_partition::write(&mut self.writer, layout.block_log2, false, layout.split())?;
        }
        self.write_coefficients(coded, layout, (x, y), false)
    }

    /// Code every transform's coefficients in coding order and update the
    /// entropy contexts.
    pub(super) fn write_coefficients(
        &mut self,
        coded: &Coded,
        layout: Layout,
        (x, y): (usize, usize),
        is_inter: bool,
    ) -> Result<()> {
        let mut u_coded = false;
        // An inter block's trials share one chroma coding (see
        // `code_inter_chroma`) and price under the same frozen
        // probabilities, so its chroma rate is priced once per block. Chroma
        // is written last: skipping it leaves out only coefficient contexts
        // the trial restores anyway.
        let reuse_chroma = is_inter && self.writer.estimates_frozen_now();
        let mut chroma_start = None;
        for plane in 0..3 {
            if plane == 1 && reuse_chroma {
                if let Some(q9) = self.inter_chroma_q9 {
                    self.writer.add_estimate_q9(q9);
                    return Ok(());
                }
                chroma_start = Some(self.writer.estimate_q9());
            }
            let tx = layout.tx(plane);
            for (i, position) in layout.positions(plane, (x, y)).enumerate() {
                let levels = coded.tx_levels(layout, plane, i);
                let context = self.state.coeff_context(
                    plane,
                    position,
                    tx,
                    layout.plane_log2(plane),
                    is_inter,
                    u_coded,
                )?;
                let kind = coeff::Kind {
                    set: self.options.tx_set,
                    levels: self.options.levels,
                    tx_type: if plane == LUMA {
                        coded.luma_types[i]
                    } else {
                        TxType::DctDct
                    },
                };
                let entropy = coeff::write_typed_with_stats(
                    &mut self.writer,
                    levels,
                    coded.stats[plane][i],
                    tx,
                    context,
                    self.qindex,
                    kind,
                )?;
                self.state.set_coeff_context(plane, position, tx, entropy);
                if plane == 1 {
                    // Only an all-zero block has the zero context byte.
                    u_coded = entropy != 0;
                }
            }
        }
        if let Some(start) = chroma_start {
            self.inter_chroma_q9 = Some(self.writer.estimate_q9() - start);
        }
        Ok(())
    }
}
