//! Macroblock residual coding: transform and quantization, the trellis and rate
//! trim, the 4x4 / 8x8 transform-size choice, the inter residual prune, and the
//! coded macroblock.

use super::intra::NxnLuma;
use super::stress::RandomSyntax;
use super::{H264Backend, MB_SIZE, MbChoice, cond_term_flag, write_coded, write_coded_cavlc};
use crate::H264Params;
use crate::cabac::{MbPart, SliceKind};
use crate::macroblock::{
    CBP_CHROMA_AC, CBP_CHROMA_NONE, ChromaTrellis, IntraNxnLevels, LumaTrellis, Prediction,
    Residual, ResidualKind, ResidualSkip, TrellisSettings, intra_nxn_residual,
    reconstruct_macroblock, transform_macroblock, trellis_chroma_ac, trellis_luma,
    write_prediction,
};
use crate::mbinfo::{MbPartition, Neighbours};
use crate::mc::whole_sample_macroblock;
use crate::partition::Motion;
use crate::residual_rd::{choose_quadrants, luma_gains, luma_sse, prunable_quadrants};
use crate::syntax::{CodedMb, write_macroblock};
use nc_common::{Picture, PlaneIndex, Source};
use nc_dsp::Dsp;
use nc_encoder::{Block, BlockDecision, Mv, PredictionMode, QuantParams};

/// The registered trellis controls (`nc_encoder::QuantParams`,
/// `h264.trellis_i16x16`, `h264.trellis_i4x4`, `h264.trellis_i8x8`) and the search's buffers. Inter macroblocks' luma,
/// optionally their chroma AC and intra macroblocks' AC; the DC blocks and
/// `Intra_4x4` luma (quantised while predicting) keep the plain quantiser.
#[derive(Debug)]
pub(super) struct H264Trellis {
    /// The engine's trellis controls; the chroma AC scale applies before
    /// the squared chroma/luma step ratio, and key frames hold only intra
    /// macroblocks.
    pub(super) settings: nc_encoder::TrellisSettings,
    /// `quant.trellis`: P slices are trellised too. Without it only the
    /// intra macroblocks of key frames are (`h264.trellis_i*` under
    /// `quant.trellis_key`), so a rung that leaves the trellis off its P
    /// frames can still take the key frames' values.
    inter_frames: bool,
    pub(super) search: crate::residual::trellis::TrellisQuantizer,
}

impl H264Trellis {
    pub(super) fn from_params(quant: &QuantParams) -> Option<Self> {
        let settings = nc_encoder::TrellisSettings::configured(quant);
        let inter_frames = quant.trellis >= 0.5;
        (inter_frames || settings.key_frames).then(|| Self {
            settings,
            inter_frames,
            search: crate::residual::trellis::TrellisQuantizer::default(),
        })
    }

    /// Whether any macroblock of a `slice` may be trellised.
    fn serves(&self, slice: SliceKind) -> bool {
        self.inter_frames || slice == SliceKind::I
    }

    /// The trellis λ (sample squared error per bit) of macroblocks coded as
    /// `kind`, from the mode-decision λ `rd_lambda` and the frame's `tuning`.
    pub(super) fn lambda(
        &self,
        rd_lambda: f32,
        kind: ResidualKind,
        slice: SliceKind,
        tuning: &H264Params,
    ) -> f32 {
        let intra = if kind.is_inter() {
            1.0
        } else {
            tuning.trellis_intra_lambda_ratio
        };
        rd_lambda * self.settings.lambda_scale_for(slice == SliceKind::I) * intra
    }

    /// Whether macroblocks coded as `kind` in a `slice` are trellised.
    pub(super) fn covers(&self, kind: ResidualKind, slice: SliceKind, tuning: &H264Params) -> bool {
        let kind_covered = match kind {
            ResidualKind::Inter | ResidualKind::Inter8x8 => true,
            ResidualKind::Intra16x16 => tuning.trellis_i16x16 >= 0.5,
            ResidualKind::Intra4x4 => tuning.trellis_i4x4 >= 0.5,
            ResidualKind::Intra8x8 => tuning.trellis_i8x8 >= 0.5,
        };
        kind_covered && self.serves(slice) && self.settings.covers(slice == SliceKind::I)
    }
}

impl H264Backend {
    /// Transforms and quantises the residual of the chosen macroblock mode
    /// into `self.residual` (`Intra_4x4` luma against the reconstruction
    /// built block by block in `choose_intra`).
    pub(super) fn transform_residual(
        &mut self,
        choice: &MbChoice,
        zero: ResidualSkip,
        source: &Source<'_>,
        pred: &Prediction,
        (x, y): (usize, usize),
    ) {
        let residual = &mut *self.residual;
        match choice {
            MbChoice::Intra4x4 { i4, .. } => intra_nxn_residual(
                &self.dsp,
                source,
                pred,
                x,
                y,
                &self.quantizers,
                IntraNxnLevels::Blocks4x4(&i4.levels),
                residual,
            ),
            MbChoice::Intra8x8 { i8, .. } => intra_nxn_residual(
                &self.dsp,
                source,
                pred,
                x,
                y,
                &self.quantizers,
                IntraNxnLevels::Blocks8x8(&i8.levels),
                residual,
            ),
            MbChoice::Intra16x16(_) => transform_macroblock(
                &self.dsp,
                source,
                pred,
                x,
                y,
                (ResidualKind::Intra16x16, false),
                &self.quantizers,
                ResidualSkip::NONE,
                residual,
            ),
            MbChoice::Inter { .. } => {
                if zero.all() {
                    residual.reset(ResidualKind::Inter);
                } else {
                    let kind = self
                        .random
                        .as_ref()
                        .map_or_else(|| inter_residual_kind(zero), RandomSyntax::inter_kind);
                    // Preserve the raw transform for scaled blocks that need refinement.
                    let retain_coefficients = kind == ResidualKind::Inter8x8
                        && self.params.scaling_lists
                        && self.lambda_scale <= 1.0
                        && self.random.is_none()
                        && match self.trellis.as_ref().filter(|t| t.serves(self.slice)) {
                            Some(trellis) => trellis.covers(kind, self.slice, &self.tuning),
                            None => self
                                .rd_trim
                                .is_some_and(|trim| trim.covers(self.slice == SliceKind::I)),
                        };
                    transform_macroblock(
                        &self.dsp,
                        source,
                        pred,
                        x,
                        y,
                        (kind, retain_coefficients),
                        &self.quantizers,
                        zero,
                        residual,
                    );
                }
            }
        }
    }

    /// Writes macroblock `(col, row)` as `coded` (see [`write_coded`]).
    /// Code the macroblock `block` at the QP currently loaded (`use_qp`).
    pub(super) fn code_macroblock(
        &mut self,
        block: &Block,
        decision: BlockDecision,
        source: &Source<'_>,
        reference: Option<&Picture>,
        recon: &mut Picture,
        sub_vectors: Option<[Mv; 4]>,
    ) {
        let (x, y) = (block.x, block.y);
        let (col, row) = Self::mb_index(block);
        if self.static_skip.take() == Some((col, row))
            && let PredictionMode::Inter(mv) = decision.mode
        {
            // Accepted by `try_static_skip`, which already wrote the
            // reconstruction: P_Skip (§7.4.4) with nothing else to do.
            self.write_coded(&CodedMb::Skip(mv), (col, row));
            return;
        }
        let mut pred = self
            .mb_pred
            .take()
            .unwrap_or_else(|| Box::new(Prediction::ZERO));
        let pictures = (source, reference, &mut *recon);
        let chosen = self.choose_coded(block, &decision, pictures, sub_vectors, &mut pred);
        let Some((choice, zero, alternative)) = chosen else {
            // Coded and written in full.
            self.mb_pred = Some(pred);
            return;
        };
        let (choice, zero) = self.rd_refine_choice(
            block,
            (choice, zero, alternative),
            (source, reference),
            &mut pred,
            recon,
        );
        self.transform_residual(&choice, zero, source, &pred, (x, y));
        self.trellis_residual(block, source, &pred);
        if let MbChoice::Inter { partition, mvs } = choice {
            self.transform_size_rd(block, (partition, mvs), zero, source, &pred, recon);
        }
        let reconstructed = match choice {
            MbChoice::Inter { partition, mvs }
                if self.residual_rd_multiplier() > 0.0
                    && self.random.is_none()
                    && !self.residual.is_empty() =>
            {
                self.prune_inter_residual(block, (partition, mvs), source, &pred, recon)
            }
            _ => false,
        };
        let residual = &*self.residual;
        let coded = match choice {
            MbChoice::Intra4x4 { modes, ref i4 } => {
                NxnLuma::Blocks4x4(i4).coded(modes.chroma, residual)
            }
            MbChoice::Intra8x8 { modes, ref i8 } => {
                NxnLuma::Blocks8x8(i8).coded(modes.chroma, residual)
            }
            MbChoice::Intra16x16(modes) => CodedMb::Intra16x16 { modes, residual },
            // P_Skip: the skip vector and nothing to code (§7.4.4).
            MbChoice::Inter { partition, mvs }
                if partition == MbPartition::P16x16
                    && Some(mvs[0]) == self.skip_mv_of(block)
                    && residual.is_empty()
                    && !self.random.as_ref().is_some_and(RandomSyntax::keeps_coded) =>
            {
                CodedMb::Skip(mvs[0])
            }
            MbChoice::Inter { partition, mvs } => CodedMb::Inter {
                partition,
                mvs,
                ref_idx: self.coded_ref_idx(),
                mvp: self.known_mvp(block),
                residual,
            },
        };
        // Nothing coded: the prediction is the reconstruction. (I_NxN luma
        // was reconstructed block by block and `pred` holds the Intra_16x16
        // prediction, so this only applies to inter.)
        if reconstructed || (self.reconstruction_unread && residual.kind.is_inter()) {
            // Pruning left the reconstruction of what is coded, or nothing
            // reads it: no dequantisation, inverse transform, prediction
            // add or store (`set_block_reconstruction_unread`).
        } else if residual.kind.is_inter() && residual.is_empty() {
            write_prediction(recon, &pred, x, y);
        } else {
            reconstruct_macroblock(&self.dsp, recon, &pred, x, y, residual, &self.quantizers);
        }

        if let Some(cavlc) = self.cavlc.as_mut() {
            write_coded_cavlc(
                cavlc,
                &coded,
                &mut self.mbs,
                &self.params,
                (&mut self.qp_tracker, self.mb_qp),
                (col, row),
            );
        } else {
            write_coded(
                (
                    self.cabac.as_mut().expect("encode_block outside a frame"),
                    &self.dsp,
                ),
                self.slice,
                &coded,
                &mut self.mbs,
                &self.params,
                (&mut self.qp_tracker, self.mb_qp),
                (col, row),
            );
        }
        self.predicted.set(None);
        self.mb_pred = Some(pred);
    }

    /// The macroblock's choice ([`Self::choose_macroblock`]), or `None`
    /// when [`Self::choose_whole_sample`] coded and wrote it in full.
    fn choose_coded(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        (source, reference, recon): (&Source<'_>, Option<&Picture>, &mut Picture),
        sub_vectors: Option<[Mv; 4]>,
        pred: &mut Prediction,
    ) -> Option<(MbChoice, ResidualSkip, Option<Motion>)> {
        let whole_sample = match (decision.mode, reference) {
            (PredictionMode::Inter(mv), Some(reference)) if self.random.is_none() => {
                whole_sample_macroblock(reference, (block.x, block.y), mv)
                    .map(|views| (mv, reference, views))
            }
            _ => None,
        };
        match whole_sample {
            Some((mv, reference, views))
                if self.tuning.partition_search < 0.5
                    || Some(mv) == self.predicted_vectors(block).skip =>
            {
                self.choose_whole_sample(
                    block,
                    mv,
                    (views, source, reference, recon),
                    sub_vectors,
                    pred,
                )
            }
            _ => Some(self.choose_macroblock(
                block,
                decision,
                (source, reference, recon),
                sub_vectors,
                pred,
            )),
        }
    }

    /// Trellis quantisation (`quant.trellis`) of the coded residual in
    /// `self.residual` of the macroblock `block` predicted by `pred`, priced
    /// with the slice's contexts as they stand. Not past the λ-headroom cap,
    /// where the planned dead zone decides levels. Only the gate is inlined
    /// into the macroblock coder: inlining the search's setup there cost
    /// ~0.1% of host instructions in spills on every macroblock.
    #[inline]
    pub(super) fn trellis_residual(
        &mut self,
        block: &Block,
        source: &Source<'_>,
        pred: &Prediction,
    ) {
        let slice = self.slice;
        let Some(trellis) = self.trellis.as_ref().filter(|t| t.serves(slice)) else {
            self.rate_trim_residual();
            return;
        };
        let residual = &*self.residual;
        let kind = residual.kind;
        let luma = residual.cbp_luma != 0 && !kind.is_intra_nxn();
        let chroma =
            trellis.settings.chroma_scale.is_some() && residual.cbp_chroma == CBP_CHROMA_AC;
        if (luma || chroma)
            && trellis.covers(kind, self.slice, &self.tuning)
            && self.lambda_scale <= 1.0
            && self.random.is_none()
        {
            self.trellis_coded_residual(block, source, pred, luma);
        }
    }

    /// The trellis's cheap substitute (`quant.rd_trim`) where it is off:
    /// inter macroblocks' coded luma, at the mode-decision λ, not past the
    /// λ-headroom cap (as the trellis).
    fn rate_trim_residual(&mut self) {
        let Some(trim) = self.rd_trim else {
            return;
        };
        let residual = &mut *self.residual;
        if residual.cbp_luma == 0
            || !residual.kind.is_inter()
            || !trim.covers(self.slice == SliceKind::I)
            || self.lambda_scale > 1.0
            || self.random.is_some()
        {
            return;
        }
        crate::macroblock::rate_trim_luma(
            &self.dsp,
            residual,
            &self.quantizers,
            &trim,
            f64::from(self.rd_lambda),
        );
    }

    /// [`Self::trellis_residual`] past its gate: the luma if `luma`, and the
    /// chroma AC if `quant.trellis_chroma` asks for it.
    #[inline(never)]
    fn trellis_coded_residual(
        &mut self,
        block: &Block,
        source: &Source<'_>,
        pred: &Prediction,
        luma: bool,
    ) {
        let trellis = self.trellis.as_mut().expect("gated by trellis_residual");
        let kind = self.residual.kind;
        let chroma = trellis
            .settings
            .chroma_scale
            .filter(|_| self.residual.cbp_chroma == CBP_CHROMA_AC);
        let cabac = self.cabac.as_ref().expect("encode_block outside a frame");
        let bins = cabac.bit_counter(&self.bin_costs);
        let (col, row) = Self::mb_index(block);
        let nb = Neighbours::of(&self.mbs, self.params.mb_cols, col, row);
        let intra = !kind.is_inter();
        let lambda = trellis.lambda(self.rd_lambda, kind, self.slice, &self.tuning);
        let settings = |lambda| TrellisSettings {
            bins: &bins,
            lambda,
            max_states: trellis.settings.states_for(self.slice == SliceKind::I),
            csf_tilt: trellis.settings.csf_tilt,
        };
        if luma {
            let luma = LumaTrellis {
                settings: settings(lambda),
                left_coded: std::array::from_fn(|by| {
                    cond_term_flag(nb.left, intra, |m| m.luma_block_coded(3, by))
                }),
                above_coded: std::array::from_fn(|bx| {
                    cond_term_flag(nb.above, intra, |m| m.luma_block_coded(bx, 3))
                }),
            };
            trellis_luma(
                &self.dsp,
                &mut self.residual,
                &self.quantizers,
                &luma,
                &mut trellis.search,
            );
        }
        if let Some(chroma_scale) = chroma {
            let ratio = self.quantizers.chroma_step_ratio(kind);
            let flag = |bits: u8, bx: usize, by: usize| (bits >> (by * 2 + bx)) & 1 != 0;
            let chroma = ChromaTrellis {
                settings: settings(lambda * chroma_scale * ratio * ratio),
                left_coded: std::array::from_fn(|c| {
                    std::array::from_fn(|by| {
                        cond_term_flag(nb.left, intra, |m| flag(m.chroma_ac_coded[c], 1, by))
                    })
                }),
                above_coded: std::array::from_fn(|c| {
                    std::array::from_fn(|bx| {
                        cond_term_flag(nb.above, intra, |m| flag(m.chroma_ac_coded[c], bx, 1))
                    })
                }),
            };
            trellis_chroma_ac(
                &self.dsp,
                source,
                pred,
                (block.x, block.y),
                &self.quantizers,
                &chroma,
                &mut trellis.search,
                &mut self.residual,
            );
        }
    }

    /// [`Self::choose_transform_size`] if `h264.transform_size_rd` asks for
    /// it and the macroblock codes luma with the 8x8 transform.
    #[inline]
    fn transform_size_rd(
        &mut self,
        block: &Block,
        motion: (MbPartition, [Mv; 4]),
        zero: ResidualSkip,
        source: &Source<'_>,
        pred: &Prediction,
        recon: &mut Picture,
    ) {
        if self.tuning.transform_size_rd >= 0.5
            && self.residual.kind == ResidualKind::Inter8x8
            && self.residual.cbp_luma != 0
            && self.lambda_scale <= 1.0
            && self.random.is_none()
        {
            self.choose_transform_size(block, motion, zero, source, pred, recon);
        }
    }

    /// `h264.transform_size_rd`: code the luma of the inter macroblock
    /// `block` (in `self.residual` with 8x8 transforms) with 4x4 transforms
    /// too, and keep whichever has the lower luma squared error plus λ times
    /// the macroblock's CABAC bits. The chroma is the same in both. Leaves
    /// `recon` holding some reconstruction of the macroblock; the caller
    /// reconstructs the winner.
    #[inline(never)]
    fn choose_transform_size(
        &mut self,
        block: &Block,
        (partition, mvs): (MbPartition, [Mv; 4]),
        zero: ResidualSkip,
        source: &Source<'_>,
        pred: &Prediction,
        recon: &mut Picture,
    ) {
        let (x, y) = (block.x, block.y);
        let mut alt = self
            .alt_residual
            .take()
            .unwrap_or_else(|| Box::new(Residual::empty(ResidualKind::Inter)));
        transform_macroblock(
            &self.dsp,
            source,
            pred,
            x,
            y,
            (ResidualKind::Inter, false),
            &self.quantizers,
            ResidualSkip {
                chroma: [true; 2],
                ..zero
            },
            &mut alt,
        );
        alt.copy_chroma_from(&self.residual);
        core::mem::swap(&mut self.residual, &mut alt);
        // `self.residual` holds the 4x4 alternative here, `alt` the 8x8 one.
        if self.residual.cbp_luma != 0 {
            self.trellis_residual_luma(block);
        }
        let ref_idx = self.coded_ref_idx();
        let mvp = self.known_mvp(block);
        let mut cost = |residual: &Residual| {
            reconstruct_macroblock(&self.dsp, recon, pred, x, y, residual, &self.quantizers);
            let coded = CodedMb::Inter {
                partition,
                mvs,
                ref_idx,
                mvp,
                residual,
            };
            luma_sse(&self.dsp, source, recon, (x, y))
                + self.rd_lambda * self.mb_bits(block, &coded)
        };
        if cost(&alt) <= cost(&self.residual) {
            core::mem::swap(&mut self.residual, &mut alt);
        }
        self.alt_residual = Some(alt);
    }

    /// Trellis quantisation of the coded luma in `self.residual` (an inter
    /// macroblock's), as [`Self::trellis_coded_residual`] does it.
    fn trellis_residual_luma(&mut self, block: &Block) {
        let slice = self.slice;
        let Some(trellis) = self.trellis.as_mut().filter(|t| t.serves(slice)) else {
            return;
        };
        let cabac = self.cabac.as_ref().expect("encode_block outside a frame");
        let bins = cabac.bit_counter(&self.bin_costs);
        let (col, row) = Self::mb_index(block);
        let nb = Neighbours::of(&self.mbs, self.params.mb_cols, col, row);
        let luma = LumaTrellis {
            settings: TrellisSettings {
                bins: &bins,
                lambda: trellis.lambda(
                    self.rd_lambda,
                    self.residual.kind,
                    self.slice,
                    &self.tuning,
                ),
                max_states: trellis.settings.states_for(self.slice == SliceKind::I),
                csf_tilt: trellis.settings.csf_tilt,
            },
            left_coded: std::array::from_fn(|by| {
                cond_term_flag(nb.left, false, |m| m.luma_block_coded(3, by))
            }),
            above_coded: std::array::from_fn(|bx| {
                cond_term_flag(nb.above, false, |m| m.luma_block_coded(bx, 3))
            }),
        };
        trellis_luma(
            &self.dsp,
            &mut self.residual,
            &self.quantizers,
            &luma,
            &mut trellis.search,
        );
    }

    /// Rate-distortion pruning of the coded inter residual in
    /// `self.residual` (see `residual_rd`). Returns whether it considered
    /// any part, in which case `recon` holds the reconstruction of what
    /// remains.
    fn prune_inter_residual(
        &mut self,
        block: &Block,
        (partition, mvs): (MbPartition, [Mv; 4]),
        source: &Source<'_>,
        pred: &Prediction,
        recon: &mut Picture,
    ) -> bool {
        let skip_mv = self.skip_mv_of(block);
        let ref_idx = self.coded_ref_idx();
        let mvp = self.known_mvp(block);
        let lambda = self.residual_rd_multiplier() * self.rd_lambda;
        let residual = &mut *self.residual;
        let considered = prunable_quadrants(residual, self.lambda_scale > 1.0);
        if considered == 0 {
            return false;
        }
        let (x, y) = (block.x, block.y);
        let (col, row) = Self::mb_index(block);
        reconstruct_macroblock(&self.dsp, recon, pred, x, y, residual, &self.quantizers);
        let gains = luma_gains(&self.dsp, source, recon, pred, (x, y), considered);
        let cabac = self.cabac.as_ref().expect("encode_block outside a frame");
        let nb = Neighbours::of(&self.mbs, self.params.mb_cols, col, row);
        let price = |coded: &CodedMb<'_>| {
            let mut counter = cabac.bit_counter(&self.bin_costs);
            let mut qp = self.qp_tracker;
            write_macroblock(
                &mut counter,
                &self.dsp,
                self.slice,
                coded,
                &nb,
                &mut qp,
                self.mb_qp,
            );
            counter
        };
        // Only the considered quadrants are priced: dense quadrants and
        // chroma are kept whatever they cost (instructions, crowd QP 32:
        // +6.4% pricing everything, see `residual_rd`).
        let coded_pattern = (residual.cbp_luma, residual.cbp_chroma);
        (residual.cbp_luma, residual.cbp_chroma) = (considered, CBP_CHROMA_NONE);
        let priced = price(&CodedMb::Inter {
            partition,
            mvs,
            ref_idx,
            mvp,
            residual,
        });
        (residual.cbp_luma, residual.cbp_chroma) = coded_pattern;
        // Without any residual a skip-vector macroblock becomes P_Skip and
        // saves its header too.
        let uncoded_saving_bits = match skip_mv {
            Some(skip_mv) if partition == MbPartition::P16x16 && mvs[0] == skip_mv => {
                priced.part_bits(MbPart::Header) - price(&CodedMb::Skip(skip_mv)).bits()
            }
            _ => 0.0,
        };
        let keep = choose_quadrants(
            residual,
            (considered, &gains),
            &priced,
            uncoded_saving_bits,
            lambda,
        );
        if keep != residual.cbp_luma {
            let residual = &mut *self.residual;
            residual.retain_luma_quadrants(keep);
            if residual.is_empty() {
                write_prediction(recon, pred, x, y);
            } else {
                reconstruct_macroblock(&self.dsp, recon, pred, x, y, residual, &self.quantizers);
            }
        }
        true
    }

    /// The λ multiple of inter residual pruning (`residual_rd`):
    /// `h264.residual_rd_lambda`, or 1 on frames planned past QP 51
    /// (`FramePlan::lambda_scale`), where every residual decision follows
    /// the scaled λ. As a default at every QP it failed `J_real` (staged
    /// proxy-4: quality -0.3%, +3.9% instructions, worst-1% NEG +3.4%).
    fn residual_rd_multiplier(&self) -> f32 {
        if self.tuning.residual_rd_lambda > 0.0 {
            self.tuning.residual_rd_lambda
        } else if self.lambda_scale > 1.0 {
            1.0
        } else {
            0.0
        }
    }
}

/// The squared error of `recon` against `source` over the macroblock at
/// `(x, y)`, luma and both 4:2:0 chroma blocks.
pub(super) fn macroblock_sse(
    dsp: &Dsp,
    source: &Source<'_>,
    recon: &Picture,
    (x, y): (usize, usize),
) -> f32 {
    let chroma = |plane| {
        nc_encoder::block_sse(
            dsp,
            (nc_encoder::source_picture(source), recon),
            plane,
            (x / 2, y / 2, MB_SIZE / 2),
        ) as f32
    };
    luma_sse(dsp, source, recon, (x, y)) + chroma(PlaneIndex::U) + chroma(PlaneIndex::V)
}

/// The residual kind of a coded inter macroblock. Coded inter luma always
/// uses the 8x8 transform: on the quick clips choosing per macroblock by 4x4-
/// vs 8x8-Hadamard SATD gave -8.0% BD-rate against openh264-baseline and
/// always-8x8 -8.1% (always-4x4 +1.6%), so the two SATDs (about 5M
/// instructions per 720p frame) buy nothing. Proven-zero luma is coded empty
/// (the 4x4 kind, no levels).
pub(super) fn inter_residual_kind(zero: ResidualSkip) -> ResidualKind {
    if zero.luma {
        ResidualKind::Inter
    } else {
        ResidualKind::Inter8x8
    }
}
