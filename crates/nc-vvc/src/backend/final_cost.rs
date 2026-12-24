//! VVC's pricing for the engine's final decision stage
//! (`nc_encoder::CodecBackend::final_intra_screen` and `final_coded_cost`;
//! the stage itself is the engine's `final_stage.rs`; the skip vector,
//! merge candidate 0, is `CodecBackend::skip_vector` in `backend.rs`).
//!
//! Luma only, at the CU's largest transform units, without touching the
//! picture or the coded state (H.264's pricing, `nc-h264`
//! `backend/final_cost.rs`, has the same shape):
//! - the intra screen is the squared error of the best of the core modes
//!   (planar, DC, horizontal, vertical: the coarse P-picture search's
//!   first candidates), each unit predicted from the reconstruction around
//!   the CU and, inside a CU of several units, from the source where the
//!   coder will have reconstructed the earlier units
//!   (`nc_encoder::ScreenPlane`: the reconstruction there is not yet this
//!   coding's), plus the intra mode bits the ranking charges;
//! - the coded cost is `inter_cost::residual_cost` (the pricing the planner's
//!   `inter_leaf_cost` uses: plain quantiser, coefficient bits at a copy of
//!   the contexts) plus λ times the CU's mode bits; while the frame's
//!   texture-energy term is on (`nc_encoder::PsyRd`, `FrameContext::psy_rd`)
//!   its `view_penalty` of each unit's sample reconstruction (the
//!   prediction where nothing is coded) joins the luma distortion.
//!
//! Chroma, the trellis, MTS, ISP and the intra direction search are left
//! out (H.264: pricing all three planes cost 2-4 % more instructions for
//! 0.2-0.3 points of J): the coder still runs them on the candidate that
//! wins.
//!
//! The intra screen is VVC's own, not the engine's shared loop
//! (`nc_encoder::IntraScreen`, the family AV1 and AV2 use): the four modes
//! are predicted together from one gathering of the references, per
//! transform unit (`intra::predictions_into`); a predictor called per mode
//! would gather them four times. Its choice is the same rule: the least
//! whole-CU squared error, the first of equals.

use nc_common::{Picture, PlaneIndex, PlaneView, Source};
use nc_dsp::BlockSize;
use nc_encoder::{Block, CodecBackend, FinalCandidate, PredictionMode, ScreenPlane};

use super::VvcBackend;
use super::references::CachedMotion;
use crate::intra::{self, DC, HORIZONTAL, PLANAR, VERTICAL};
use crate::{inter_cost, transform_tree};

/// The modes the intra screen tries.
const SCREENED_MODES: [u8; 4] = [PLANAR, DC, HORIZONTAL, VERTICAL];

/// The last intra screen: each screened mode's luma prediction of the CU
/// (row-major) and the best one.
#[derive(Debug, Clone, Default)]
pub(super) struct ScreenedIntra {
    block: Option<Block>,
    modes: [Vec<u8>; SCREENED_MODES.len()],
    best: usize,
    /// One unit's predictions (scratch).
    units: [Vec<u8>; SCREENED_MODES.len()],
    /// The neighbours a CU of several units is screened from.
    neighbours: ScreenPlane,
}

impl ScreenedIntra {
    /// Forget the screened CU: a new picture's CU at the same place has
    /// other neighbours.
    pub(super) fn begin_picture(&mut self) {
        self.block = None;
    }
}

impl VvcBackend {
    /// See `nc_encoder::CodecBackend::final_intra_screen`. The prediction is
    /// kept for the pricing.
    pub(super) fn screen_intra(
        &mut self,
        source: &Source<'_>,
        recon: &Picture,
        block: &Block,
    ) -> (f32, f32) {
        let mut screened = std::mem::take(&mut self.final_screen);
        let side = block.size();
        let max_tb = self.tools.max_tb_log2();
        let luma = recon.plane(PlaneIndex::Y);
        if transform_tree::splits(block, max_tb) {
            for prediction in &mut screened.modes {
                prediction.resize(side * side, 0);
            }
            // A unit's references reach at most one CU side past it.
            let inside = source
                .plane(PlaneIndex::Y)
                .block(block.x, block.y, side, side);
            let staged = screened
                .neighbours
                .stage(luma, &inside, (block.x, block.y, side), side)
                .view();
            for tu in transform_tree::units(block, max_tb) {
                intra::predictions_into(
                    &self.dsp,
                    &staged,
                    Some(&self.motion),
                    (&tu, block),
                    &SCREENED_MODES,
                    &mut screened.units,
                );
                let (w, dx, dy) = (tu.width(), tu.x - block.x, tu.y - block.y);
                for (unit, prediction) in screened.units.iter().zip(&mut screened.modes) {
                    for (row, samples) in unit.chunks_exact(w).enumerate() {
                        prediction[(dy + row) * side + dx..][..w].copy_from_slice(samples);
                    }
                }
            }
        } else {
            intra::predictions_into(
                &self.dsp,
                &luma.view(),
                Some(&self.motion),
                (block, block),
                &SCREENED_MODES,
                &mut screened.modes,
            );
        }
        let (best, sse) = screened
            .modes
            .iter()
            .map(|prediction| self.luma_sse(source, block, prediction))
            .enumerate()
            .min_by_key(|&(_, sse)| sse)
            .expect("several modes");
        screened.best = best;
        screened.block = Some(*block);
        self.final_screen = screened;
        (sse as f32, self.mode_bits(block, &PredictionMode::IntraDc))
    }

    /// See `nc_encoder::CodecBackend::final_coded_cost`. `None` for intra
    /// without a screen of this CU.
    pub(super) fn price_final(
        &self,
        source: &Source<'_>,
        reference: &Picture,
        block: &Block,
        candidate: FinalCandidate,
    ) -> Option<f32> {
        let quant = self.quantizers().plane(PlaneIndex::Y, false);
        let mut scratch = self.planning_scratch.borrow_mut();
        let max_tb = self.tools.max_tb_log2();
        let (distortion, coefficient_bits, mode_bits) = match candidate {
            FinalCandidate::Inter(mv) => {
                // As with HEVC final pricing, leave a matching exact
                // prediction in the cache for the eventual CU coding.
                let motion = CachedMotion::Single(mv, self.active_ref);
                let cached = (self.cached_luma == Some((*block, motion)))
                    .then_some(self.cached_luma_samples.as_slice());
                let (distortion, bits) = inter_cost::luma_cost(
                    &self.dsp,
                    (source, self.psy_rd),
                    reference,
                    (block, mv, cached),
                    &self.contexts.coeff,
                    (quant, max_tb),
                    &mut scratch,
                );
                (
                    distortion,
                    bits,
                    self.mode_bits(block, &PredictionMode::Inter(mv)),
                )
            }
            FinalCandidate::Intra => {
                if self.final_screen.block != Some(*block) {
                    return None;
                }
                let quant = self.quantizers().plane(PlaneIndex::Y, true);
                let (distortion, bits) = inter_cost::residual_cost(
                    &self.dsp,
                    (source, self.psy_rd),
                    block,
                    &self.final_screen.modes[self.final_screen.best],
                    &self.contexts.coeff,
                    (quant, max_tb),
                    &mut scratch,
                );
                (
                    distortion,
                    bits,
                    self.mode_bits(block, &PredictionMode::IntraDc),
                )
            }
        };
        Some(distortion + self.lambda * (coefficient_bits + mode_bits))
    }

    /// Squared luma error of `prediction` (row-major) against `block` of
    /// `source`.
    fn luma_sse(&self, source: &Source<'_>, block: &Block, prediction: &[u8]) -> u64 {
        let n = block.size();
        let size = BlockSize::new(n, n).expect("square CUs are kernel sizes");
        let src = source.plane(PlaneIndex::Y).block(block.x, block.y, n, n);
        let pred = PlaneView::new(prediction, n, n, n).expect("prediction covers the block");
        u64::from(self.dsp.variance(size, &src, &pred).sse)
    }
}
