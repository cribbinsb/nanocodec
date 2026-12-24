//! Local warped motion (`WARPED_CAUSAL`, AV1 §7.11.3.8): the encoder's
//! search and its `motion_mode` syntax (§5.11.27).
//!
//! A locally warped block sends no model: the decoder fits an affine model
//! to the vectors of the block's neighbours that use the same reference
//! (`crate::warp_samples`, shared with our decoder), anchored at the
//! block's own vector, and warps the reference by it (nc-dsp's AV1 warp
//! filter, SIMD on every tier). The only cost is the `motion_mode` symbol,
//! which every eligible single-reference block of a frame with
//! `is_motion_mode_switchable` codes.
//!
//! The search runs after mode decision, on the vector the engine chose
//! (libaom also tries the warp on the `NEWMV` winner only, without
//! refining the vector). Gates, cheapest first:
//!
//! - the block is at least `av1.local_warp_min_log2` and has at least one
//!   sample (the syntax's own condition), and the fit is valid;
//! - `av1.local_warp_min_shift`: the model moves the block's corners at
//!   least this many eighths of a sample from a translation (a smaller warp
//!   predicts almost what translation does and only costs the symbol);
//! - `av1.local_warp_gate`: the translational prediction leaves enough
//!   error, in λ per 8x8 (bits' worth of distortion), for a better
//!   prediction to pay: it skips the warp prediction of blocks whose
//!   residual is already near the quantiser's noise;
//! - `av1.local_warp_saving`: the warped prediction saves more luma SSE
//!   than λ times the symbol's extra bits. Most fits barely change the
//!   prediction (a few tenths of a per cent of the SSE), and this test stops
//!   them before any transform;
//! - `av1.local_warp_rd` 1: both predictions' one-transform RD estimates
//!   ([`Av1Backend::residual_cost`], the estimate the inter-frame intra
//!   search uses) plus the symbol's bits decide.

use nc_common::{Picture, PlaneIndex, PlaneView, Source};
use nc_dsp::BlockSize;
use nc_dsp::mc::av1::filter::Av1Filter;
use nc_dsp::mc::av1::warp::av1_warp;
use nc_encoder::{Block, CodecBackend, FrameType};

use super::prediction::Prediction;
use super::prediction::WarpedPrediction;
use super::{Av1Backend, CoefficientRate, FrameKind};
use crate::block_size::BlockSize as MiSize;
use crate::modeinfo::{Av1Mv, InterRefs, MI_LOG2, ModeInfo};
use crate::mvref::has_top_right;
use crate::tables::DC_PRED;
use crate::transform::TxSize;
use crate::warp_samples::{
    WarpBlock, WarpModel, WarpSamples, find_warp_samples, has_overlappable_neighbour, warp_model,
};

/// `motion_mode` symbols (§6.10.26): `SIMPLE`, `OBMC`, `LOCALWARP`.
const SIMPLE: usize = 0;
const LOCALWARP: usize = 2;
const MOTION_MODES: usize = 3;
/// log2 of the smallest side that codes `motion_mode`
/// (`is_motion_variation_allowed_bsize`: 8 samples).
const MOTION_VARIATION_MIN_LOG2: u8 = 3;
/// `WARPEDMODEL_PREC_BITS`: the model's fixed point.
const MODEL_BITS: u32 = 16;
/// Samples in one 8x8 unit, the area `av1.local_warp_gate` is per.
const GATE_AREA: f32 = 64.0;
/// Smallest side of a plane block the warp filter predicts (8 samples;
/// smaller chroma blocks of a warped block are translated, libaom
/// `av1_make_inter_predictor`).
const WARP_MIN_SIDE: usize = 8;

/// The `motion_mode` syntax of a single-reference block (§5.11.27).
pub(super) enum MotionModeSyntax {
    /// Not coded: `SIMPLE`.
    Absent,
    /// `use_obmc` only (no warp samples, or a scaled reference).
    ObmcFlag,
    /// `motion_mode`, the block's warp samples with it.
    MotionMode(WarpSamples),
}

/// Where local warped motion is signalled.
#[derive(Debug, Clone, Copy)]
pub(super) struct WarpSignalling {
    /// The sequence header sets `enable_warped_motion` (`av1.local_warp`
    /// on some frame of the stream, `nc_encoder::on_in_any_frame`).
    pub sequence: bool,
    /// The frame being coded sets `is_motion_mode_switchable` and
    /// `allow_warped_motion`: its single-reference blocks code
    /// `motion_mode`.
    pub frame: bool,
}

impl Av1Backend {
    /// The frame's settings ask for local warp search (`av1.local_warp`).
    pub(super) fn local_warp_enabled(&self) -> bool {
        self.params.local_warp >= 0.5
    }

    /// Start a frame of `frame_type`: its kind, and whether it signals
    /// local warps (an inter frame whose settings search them, where the
    /// sequence allows).
    pub(super) fn begin_frame_kind(&mut self, frame_type: FrameType) {
        self.kind = match frame_type {
            FrameType::Key => FrameKind::Key,
            FrameType::Inter => FrameKind::Inter,
        };
        // Not under intra refresh: a warped prediction samples beyond the
        // translational footprint the engine checks against the refresh
        // window (`nc_encoder::RefreshWindow::allows_area`), so it could
        // read the dirty region.
        self.local_warp.frame = self.local_warp.sequence
            && self.kind == FrameKind::Inter
            && self.refresh.window.is_none()
            && self.local_warp_enabled();
    }

    /// The `motion_mode` syntax of the single-reference block being coded
    /// with the active reference.
    pub(super) fn motion_mode_syntax(&self, block: &Block) -> MotionModeSyntax {
        if !self.local_warp.frame
            || block.log2_width.min(block.log2_height) < MOTION_VARIATION_MIN_LOG2
        {
            return MotionModeSyntax::Absent;
        }
        let grid = &self.grids.mode_info;
        let cell = |row: usize, col: usize| grid.at(row, col);
        let scan = self.warp_block(block);
        if !has_overlappable_neighbour(&scan, cell) {
            return MotionModeSyntax::Absent;
        }
        let refs = Some(InterRefs::single(self.is_secondary()));
        let samples = find_warp_samples(&scan, cell, |c: &ModeInfo| c.refs() == refs);
        if samples.is_empty() || self.scaled_reference() {
            return MotionModeSyntax::ObmcFlag;
        }
        MotionModeSyntax::MotionMode(samples)
    }

    /// `is_scaled` of the active reference: it is held at another size than
    /// the frame's (superres, a size switch), where warps are not allowed.
    fn scaled_reference(&self) -> bool {
        self.held_reference()
            .is_some_and(|held| held.size() != (self.grids.width, self.grids.height))
    }

    /// `block` and which of its neighbours are coded (one tile per frame).
    fn warp_block(&self, block: &Block) -> WarpBlock {
        let grid = &self.grids.mode_info;
        let (mi_row, mi_col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        let w4 = block.width() >> MI_LOG2;
        let h4 = block.height() >> MI_LOG2;
        let right = mi_col + w4;
        WarpBlock {
            mi_row,
            mi_col,
            w4,
            h4,
            above: mi_row > 0,
            left: mi_col > 0,
            top_right: right < grid.mi_cols
                && has_top_right(mi_row as i32, mi_col as i32, w4.max(h4) as i32),
            mi_cols: grid.mi_cols,
            mi_rows: grid.mi_rows,
        }
    }

    /// Write `motion_mode` (or `use_obmc`) of the single-reference block
    /// being coded, `warped` or `SIMPLE`.
    pub(super) fn write_motion_mode(&mut self, block: &Block, warped: bool) {
        let size = MiSize::new(block.log2_width, block.log2_height)
            .expect("coded blocks have AV1 sizes")
            .index();
        match self.motion_mode_syntax(block) {
            MotionModeSyntax::Absent => debug_assert!(!warped, "warp chosen without syntax"),
            MotionModeSyntax::ObmcFlag => {
                debug_assert!(!warped, "warp chosen without samples");
                self.writer.write_bool(false, &mut self.cdfs.obmc[size]);
            }
            MotionModeSyntax::MotionMode(_) => {
                let symbol = if warped { LOCALWARP } else { SIMPLE };
                self.writer
                    .write_symbol(symbol, &mut self.cdfs.motion_mode[size], MOTION_MODES);
            }
        }
    }

    /// The local warp model to code `block` with at `mv` from `reference`
    /// (the active reference), or `None` to predict by translation with
    /// interpolation filter `filter`: the
    /// search the module doc describes. Leaves the reconstruction's block
    /// area overwritten (coding predicts it again).
    pub(super) fn choose_local_warp(
        &mut self,
        block: &Block,
        source: &Source<'_>,
        (reference, mv, filter): (&Picture, Av1Mv, Av1Filter),
        recon: &mut Picture,
    ) -> Option<WarpModel> {
        let min_log2 = self.params.local_warp_min_log2.round() as u8;
        if self.kind != FrameKind::Inter
            || !self.local_warp_enabled()
            || block.log2_size() < min_log2.max(MOTION_VARIATION_MIN_LOG2)
            || self.still_skipped == Some((block.x, block.y))
        {
            return None;
        }
        let MotionModeSyntax::MotionMode(samples) = self.motion_mode_syntax(block) else {
            return None;
        };
        let n = block.size();
        let mi = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        let model = warp_model(samples.as_slice(), mi, (n, n), mv)?;
        if edge_shift_eighths(&model, n) <= self.params.local_warp_min_shift {
            return None;
        }
        let size = BlockSize::new(n, n).expect("square AV1 block size");
        let src = source.plane(PlaneIndex::Y).block(block.x, block.y, n, n);
        let translated = Prediction::Inter {
            reference,
            mv,
            filter,
        };
        let lambda = self.lambda();
        // The engine's statistics of the translational prediction, when it
        // kept them, save predicting it before the gate.
        let known_sse = self.known_luma_stats(block, &translated).map(|s| s.sse);
        let translated_sse = known_sse.unwrap_or_else(|| {
            self.predict_plane(block, PlaneIndex::Y, &translated, recon);
            let pred = luma_block(recon, block);
            self.dsp.variance(size, &src, &pred).sse
        });
        let gate = self.params.local_warp_gate * lambda * (n * n) as f32 / GATE_AREA;
        if (translated_sse as f32) < gate {
            return None;
        }
        let warped = WarpedPrediction {
            reference,
            mv,
            model,
        };
        self.predict_plane(block, PlaneIndex::Y, &Prediction::Warped(&warped), recon);
        let pred = luma_block(recon, block);
        let warped_sse = self.dsp.variance(size, &src, &pred).sse;
        let mi_size = MiSize::new(block.log2_width, block.log2_height)
            .expect("coded blocks have AV1 sizes")
            .index();
        let symbol_bits = |symbol| self.cdfs.motion_mode[mi_size].bits(symbol);
        let extra_bits = symbol_bits(LOCALWARP) - symbol_bits(SIMPLE);
        // The prediction must save more distortion than the symbol costs
        // (scaled by `av1.local_warp_saving`) before any transform is spent
        // on it: the residual codes part of the difference away, so a
        // smaller saving seldom wins the transform comparison.
        let saving = translated_sse as f32 - warped_sse as f32;
        if saving <= self.params.local_warp_saving * lambda * extra_bits.max(0.0) {
            return None;
        }
        if self.params.local_warp_rd < 0.5 {
            return Some(model);
        }
        self.dsp
            .residual(size, &src, &pred, &mut self.scratch.residual, n);
        let tx = TxSize::from_log2(block.log2_size()).expect("supported transform size");
        let (warped_cost, _) =
            self.residual_rd_cost(tx, PlaneIndex::Y, true, DC_PRED, u64::from(warped_sse));
        self.predict_plane(block, PlaneIndex::Y, &translated, recon);
        let pred = luma_block(recon, block);
        self.dsp
            .residual(size, &src, &pred, &mut self.scratch.tree_residual, n);
        let (translated_cost, _) = self.residual_cost(
            tx,
            PlaneIndex::Y,
            true,
            DC_PRED,
            u64::from(translated_sse),
            CoefficientRate::Coded,
            Some((n, 0)),
        );
        (warped_cost + lambda * extra_bits < translated_cost).then_some(model)
    }

    /// Predict `plane` of `block` locally warped (§7.11.3.5) into `recon`;
    /// a plane block smaller than 8x8 (the chroma of an 8x8 block) is
    /// translated (libaom `av1_make_inter_predictor`).
    pub(super) fn predict_warped_plane(
        &self,
        block: &Block,
        plane: PlaneIndex,
        warped: &WarpedPrediction<'_>,
        recon: &mut Picture,
    ) {
        let shift = usize::from(plane != PlaneIndex::Y);
        let (x, y) = (block.x >> shift, block.y >> shift);
        let n = block.width() >> shift;
        if n < WARP_MIN_SIDE {
            // Warped blocks code no filter: regular (`av1_is_interp_needed`).
            let translated = Prediction::Inter {
                reference: warped.reference,
                mv: warped.mv,
                filter: Av1Filter::Regular,
            };
            self.predict_plane(block, plane, &translated, recon);
            return;
        }
        let sub = shift == 1;
        // A held reference here has the frame's size (a scaled one never
        // warps): the normative picture, clamped at its frame size.
        let held = self.held_reference().map(|held| held.plane(plane));
        let reference: PlaneView<'_> = match held {
            Some((reference, (width, height))) => reference
                .region(0, 0, width, height)
                .expect("held picture covers its frame"),
            None => warped.reference.plane(plane).view(),
        };
        let mut dst = recon
            .plane_mut(plane)
            .region_mut(x as isize, y as isize, n, n)
            .expect("blocks lie inside the picture");
        av1_warp(
            &self.dsp,
            &reference,
            &warped.model.params,
            warped.model.shear,
            (x, y),
            (n, n),
            (sub, sub),
            &mut dst,
        );
    }
}

/// The luma of `block` in `picture`.
fn luma_block<'p>(picture: &'p Picture, block: &Block) -> PlaneView<'p> {
    let n = block.size();
    picture
        .plane(PlaneIndex::Y)
        .region(block.x as isize, block.y as isize, n, n)
        .expect("block inside the picture")
}

/// How far, in 1/8 samples, the linear part of `model` moves the corners
/// of an `n`x`n` block away from the translation of its centre (an upper
/// bound: the sum of the matrix's departures from the identity times the
/// half side). Below about one eighth the warp predicts what translation
/// does.
fn edge_shift_eighths(model: &WarpModel, n: usize) -> f32 {
    let one = 1 << MODEL_BITS;
    let [_, _, xx, xy, yx, yy] = model.params;
    let departure = (xx - one).abs() + xy.abs() + yx.abs() + (yy - one).abs();
    departure as f32 * (n / 2) as f32 * 8.0 / one as f32
}
