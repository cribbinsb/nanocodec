//! VP9's pricing for the engine's final decision stage
//! (`nc_encoder::CodecBackend::final_intra_screen`, `final_coded_cost` and
//! `skip_vector`; the stage itself is the engine's `final_stage.rs`).
//!
//! Luma only, at the block's largest transform, without touching the
//! picture or the coded state (H.264's pricing, `nc-h264`
//! `backend/final_cost.rs`, has the same shape):
//! - the skip vector is `NEARESTMV`, the cheapest vector to signal, which
//!   the winner walk keeps where it wins (`decision.rs`: walking H.264's
//!   `P_Skip` vector cost J +7.2 % on a still camera);
//! - the intra screen is the squared error of the intra modes the coder
//!   would choose ([`Vp9Backend::choose_intra_modes`]), each transform
//!   block predicted from the reconstruction around the block and, inside a
//!   block of several transforms (64x64), from the source where the coder
//!   will have reconstructed the earlier ones (`nc_encoder::ScreenPlane`:
//!   the reconstruction there is not yet this coding's), plus their mode
//!   bits;
//! - the coded cost is the luma residual transformed (DCT for inter, the
//!   mode's type for intra), quantised without the trellis, its squared
//!   error measured on the coefficients and its tokens priced at the
//!   frame's probabilities and the contexts as they stand, plus λ times the
//!   mode and skip-flag bits: a candidate whose levels all quantise to zero
//!   is priced as the skipped block it will be coded as. While the
//!   texture-energy term is on (`psy.rd_strength`, `nc_encoder::PsyRd`),
//!   each transform block's luma error also pays its coefficient-domain
//!   energy gap (`PsyRd::coefficient_penalty`).
//!
//! Chroma, the trellis and the transform-size search are left out (they
//! made H.264's full trials cost +33 to +53 % instructions): the coder
//! still runs them on the candidate that wins.
//!
//! The intra screen is VP9's own, not the engine's shared loop
//! (`nc_encoder::IntraScreen`, the family AV1 and AV2 use): it is not a
//! minimum over a list but the coder's own choice
//! ([`Vp9Backend::choose_intra_modes`]: squared error on the first
//! transform block or whole-block SATD, each plus λ times the mode bits,
//! and a chroma mode with it), predicted per transform block.

use nc_common::{Picture, PlaneIndex, PlaneView, Source};
use nc_encoder::{
    Block, CodecBackend, FinalCandidate, Mv as EngineMv, PredictionMode, ScreenPlane,
};

use super::{MI_LOG2, Vp9Backend};
use crate::coeff::{self, Model};
use crate::contexts;
use crate::inter_pred;
use crate::intra_pred;
use crate::recon;
use crate::transform;
use crate::tree;
use crate::types::{IntraMode, max_tx_size};

/// Raster index of the DC coefficient of a transform block.
const DC_INDEX: usize = 0;

/// The intra modes the last screen chose, with their luma prediction.
#[derive(Debug, Clone)]
pub(super) struct ScreenedIntra {
    block: Block,
    modes: (IntraMode, IntraMode),
    /// Luma prediction of the block, transform block after transform
    /// block (each row-major at the transform's side).
    prediction: Vec<u8>,
}

/// Scratch of the stage's pricing (allocated once).
#[derive(Debug, Default)]
pub(super) struct FinalScratch {
    /// One candidate's luma prediction, transform block after transform
    /// block.
    prediction: Vec<u8>,
    /// The same, row-major over the block.
    block_prediction: Vec<u8>,
    screened: Option<ScreenedIntra>,
    /// The neighbours a block of several transforms is screened from.
    neighbours: ScreenPlane,
}

impl FinalScratch {
    /// Forget the last frame's intra screen (start of a frame): it belongs
    /// to one block of the frame that made it.
    pub(super) fn begin_frame(&mut self) {
        self.screened = None;
    }
}

impl Vp9Backend {
    /// See `nc_encoder::CodecBackend::skip_vector`: `NEARESTMV`.
    pub(super) fn nearest_vector(&mut self, block: &Block) -> EngineMv {
        let refs = self.refs_for(block);
        self.engine_candidate(refs.nearest)
    }

    /// See `nc_encoder::CodecBackend::final_intra_screen`.
    pub(super) fn screen_intra(
        &mut self,
        source: &Source<'_>,
        recon: &Picture,
        block: &Block,
    ) -> (f32, f32) {
        let tx = max_tx_size(block.log2_size());
        let modes = self.choose_intra_modes(block, tx, source, recon);
        let n = block.size();
        let mut screened = self.final_scratch.screened.take().unwrap_or(ScreenedIntra {
            block: *block,
            modes,
            prediction: Vec::new(),
        });
        screened.block = *block;
        screened.modes = modes;
        screened.prediction.resize(n * n, 0);
        let (row, col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        let (top, left) = (row > 0, col > 0);
        let luma = recon.plane(PlaneIndex::Y);
        // One transform block reads only coded neighbours: the
        // reconstruction itself, without a copy. VP9's edges reach no
        // further than the transform's side (`intra_pred::gather`).
        let view = if tx.side() < n {
            let inside = source.plane(PlaneIndex::Y).block(block.x, block.y, n, n);
            self.final_scratch
                .neighbours
                .stage(luma, &inside, (block.x, block.y, n), 0)
                .view()
        } else {
            luma.view()
        };
        let area = tx.area();
        for (tx_block, out) in recon::tx_blocks(PlaneIndex::Y, block.x, block.y, n, tx)
            .zip(screened.prediction.chunks_exact_mut(area))
        {
            intra_pred::predict(
                &self.dsp,
                &view,
                (tx_block.x, tx_block.y),
                tx.side(),
                modes.0,
                tx_block.edges(top, left),
                out,
            );
        }
        let sse = self.tiled_sse(source, block, tx, &screened.prediction);
        let bits = self.inter_frame_intra_bits(block, modes);
        self.final_scratch.screened = Some(screened);
        (sse as f32, bits)
    }

    /// See `nc_encoder::CodecBackend::final_coded_cost`. `None` for intra
    /// without a screen of this block.
    pub(super) fn price_final(
        &mut self,
        source: &Source<'_>,
        reference: &Picture,
        block: &Block,
        candidate: FinalCandidate,
    ) -> Option<f32> {
        let tx = max_tx_size(block.log2_size());
        match candidate {
            FinalCandidate::Inter(mv) => {
                let mut prediction = std::mem::take(&mut self.final_scratch.prediction);
                self.predict_inter_luma(reference, block, mv, tx, &mut prediction);
                let mode_bits = self.mode_bits(block, &PredictionMode::Inter(mv));
                let cost = self.price_luma(source, block, (tx, None), &prediction, mode_bits);
                self.final_scratch.prediction = prediction;
                Some(cost)
            }
            FinalCandidate::Intra => {
                let screened = self
                    .final_scratch
                    .screened
                    .take()
                    .filter(|s| s.block == *block)?;
                let bits = self.inter_frame_intra_bits(block, screened.modes);
                let mode = Some(screened.modes.0);
                let cost = self.price_luma(source, block, (tx, mode), &screened.prediction, bits);
                self.final_scratch.screened = Some(screened);
                Some(cost)
            }
        }
    }

    /// Bits of an intra block in an inter frame: the intra/inter flag and
    /// the luma and chroma modes.
    fn inter_frame_intra_bits(&self, block: &Block, modes: (IntraMode, IntraMode)) -> f32 {
        let (row, col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        let intra_inter =
            self.context.intra_inter[contexts::intra_inter(&self.grids.grid, row, col)];
        tree::bit_cost(false, intra_inter) + self.intra_mode_bits(block, modes)
    }

    /// Coded luma cost of `block` predicted by `prediction` (transform block
    /// after transform block at `tx`), inter or (`intra`) intra with that
    /// luma mode: squared error after quantisation plus λ times the token,
    /// `mode_bits` and skip-flag bits (skip set where no level survives).
    fn price_luma(
        &mut self,
        source: &Source<'_>,
        block: &Block,
        (tx, intra): (transform::TxSize, Option<IntraMode>),
        prediction: &[u8],
        mode_bits: f32,
    ) -> f32 {
        let (side, area) = (tx.side(), tx.area());
        let steps = self.block_steps(PlaneIndex::Y);
        // The coder's rounding and dead zone (`quantization_controls`).
        let (plane_quantization, _) = self.quantization_controls(intra.is_some());
        let quantization = plane_quantization[0];
        let ty = recon::tx_type(PlaneIndex::Y, intra, tx, self.lossless);
        let model = Model::of(PlaneIndex::Y, tx, ty, intra.is_none());
        let probs =
            &self.context.coef[tx as usize][model.plane as usize][usize::from(intra.is_none())];
        let size = nc_dsp::BlockSize::new(side, side).expect("square VP9 transform block");
        let (mut sse, mut token_bits, mut coded) = (0u64, 0.0, false);
        let mut psy_penalty = 0.0;
        for (tx_block, pred) in recon::tx_blocks(PlaneIndex::Y, block.x, block.y, block.size(), tx)
            .zip(prediction.chunks_exact(area))
        {
            let scratch = &mut self.scratch;
            let residual = &mut scratch.residual[..area];
            let src = source
                .plane(PlaneIndex::Y)
                .block(tx_block.x, tx_block.y, side, side);
            let pred = PlaneView::new(pred, side, side, side).expect("prediction covers it");
            self.dsp.residual(size, &src, &pred, residual, side);
            let coefficients = &mut scratch.coefficients[..area];
            transform::forward(&self.dsp, tx, ty, self.lossless, residual, coefficients);
            let levels = &mut scratch.levels[..area];
            // Past qindex 255 the coder zeroes levels below the planned
            // step's minimum (`apply_planned_dead_zone`): priced the same.
            let nonzero = transform::quantize_planned(
                &self.dsp,
                tx,
                self.lossless,
                coefficients,
                steps,
                quantization,
                levels,
            );
            let levels = if nonzero {
                &*levels
            } else {
                &transform::ZERO_LEVELS[..area]
            };
            sse += transform::coefficient_sse(tx, coefficients, nonzero.then_some(levels), steps);
            if let Some(psy) = self.psy_rd {
                psy_penalty += luma_psy_penalty(psy, tx, coefficients, levels, steps);
            }
            if nonzero {
                coded = true;
                let eob = coeff::end_of_block(&self.dsp, levels, tx, ty);
                let ctx = self.grids.contexts.coefficient(
                    PlaneIndex::Y,
                    tx_block.x >> 2,
                    tx_block.y >> 2,
                    tx,
                );
                token_bits += coeff::cost((levels, eob), model, probs, ctx);
            }
        }
        let (row, col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        let skip_prob = self.context.skip[contexts::skip(&self.grids.grid, row, col)];
        let lambda = self.lambda();
        let distortion = sse as f32 + psy_penalty;
        if coded {
            distortion + lambda * (mode_bits + token_bits + tree::bit_cost(false, skip_prob))
        } else {
            distortion + lambda * (mode_bits + tree::bit_cost(true, skip_prob))
        }
    }

    /// Squared luma error of `prediction` (laid out transform block after
    /// transform block at `tx`) against `block` of `source`.
    fn tiled_sse(
        &self,
        source: &Source<'_>,
        block: &Block,
        tx: transform::TxSize,
        prediction: &[u8],
    ) -> u64 {
        let (side, area) = (tx.side(), tx.area());
        let size = nc_dsp::BlockSize::new(side, side).expect("square VP9 transform block");
        recon::tx_blocks(PlaneIndex::Y, block.x, block.y, block.size(), tx)
            .zip(prediction.chunks_exact(area))
            .map(|(tx_block, pred)| {
                let src = source
                    .plane(PlaneIndex::Y)
                    .block(tx_block.x, tx_block.y, side, side);
                let pred = PlaneView::new(pred, side, side, side).expect("prediction covers it");
                u64::from(self.dsp.variance(size, &src, &pred).sse)
            })
            .sum()
    }

    /// `block`'s luma prediction from the active reference at the engine's
    /// `mv` (as the coder converts it, with the frame's filter) into `out`,
    /// laid out transform block after transform block at `tx`.
    fn predict_inter_luma(
        &mut self,
        engine_ref: &Picture,
        block: &Block,
        mv: EngineMv,
        tx: transform::TxSize,
        out: &mut Vec<u8>,
    ) {
        let n = block.size();
        let refs = self.refs_for(block);
        let vp9_mv = self.coded_vector(&refs, mv);
        let (held, ref_size) = self.active_reference();
        let reference = held.as_deref().unwrap_or(engine_ref);
        let filter = self
            .header
            .interp_filter
            .unwrap_or(nc_dsp::Vp9Filter::Regular);
        let position = self.position(block);
        out.resize(n * n, 0);
        let mut predict = |into: &mut [u8]| {
            inter_pred::predict_with_ref_size(
                &self.dsp,
                reference,
                ref_size,
                PlaneIndex::Y,
                &position,
                vp9_mv,
                filter,
                &mut self.inter,
                into,
            );
        };
        // One transform block: its layout is the block's.
        if tx.side() == n {
            predict(out);
            return;
        }
        let mut whole = std::mem::take(&mut self.final_scratch.block_prediction);
        whole.resize(n * n, 0);
        predict(&mut whole);
        let (side, area) = (tx.side(), tx.area());
        for (tile, offset) in out.chunks_exact_mut(area).zip(
            recon::tx_blocks(PlaneIndex::Y, block.x, block.y, n, tx)
                .map(|t| (t.y - block.y) * n + t.x - block.x),
        ) {
            for (row, line) in tile.chunks_exact_mut(side).enumerate() {
                line.copy_from_slice(&whole[offset + row * n..][..side]);
            }
        }
        self.final_scratch.block_prediction = whole;
    }
}

/// The texture-energy term (`nc_encoder::PsyRd`) of one luma transform
/// block priced in the transform domain: the AC magnitudes of the source
/// residual's `coefficients` against those of the dequantised `levels`
/// (zeros where nothing is coded), both at VP9's coefficient scale, whose
/// unit has the sample amplitude [`transform::coefficient_amplitude`]
/// (`coefficient_sse` divides squared coefficient error by its square).
fn luma_psy_penalty(
    psy: nc_encoder::PsyRd,
    tx: transform::TxSize,
    coefficients: &[i16],
    levels: &[i32],
    steps: transform::Steps,
) -> f32 {
    let source_ac = nc_encoder::ac_magnitude(coefficients, DC_INDEX);
    let recon_ac: u64 = levels
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != DC_INDEX)
        .map(|(i, &level)| {
            u64::from(transform::dequantize_level(tx, i, level, steps).unsigned_abs())
        })
        .sum();
    psy.coefficient_penalty(source_ac, recon_ac, transform::coefficient_amplitude(tx))
}
