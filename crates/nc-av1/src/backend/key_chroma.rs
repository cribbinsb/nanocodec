//! Key-frame chroma mode choice (`av1.keyframe_chroma_modes`): each intra
//! block's `UVMode` among DC, chroma from luma and the luma block's own mode,
//! by estimated coded cost.
//!
//! SVT-AV1's key frames (M8 and faster: `intra_luma_to_chroma`, its chroma
//! taking the luma mode; M4: an independent chroma search) code chroma
//! directionally on most of the picture, ours only DC or `CfL`, and our chroma
//! took 7.7 % of the key's coefficient bits against SVT's 3 %
//! (docs/analysis/av1-key-intra-2026-11-28.md section 2). Chroma takes the
//! luma mode with no angle delta and, where luma has one, with luma's delta
//! too; with `av1.keyframe_chroma_modes` 1 only the modes that read no
//! samples past the block's edges (V and H with no delta, the smooth modes,
//! Paeth).
//!
//! Each candidate is priced as the transform-type estimate prices luma
//! ([`super::Av1Backend::plane_residual_rd`]): both chroma planes predicted,
//! transformed with the type the mode implies, quantised, their coefficient
//! bits with the real contexts and the error the levels leave, plus λ times
//! the mode's bits. `CfL` competes on that coded cost too, instead of its
//! prediction gain alone.

use nc_common::{Picture, PlaneIndex};
use nc_encoder::{Block, CodecBackend};

use super::{Av1Backend, FrameKind, Prediction, uv_mode_alphabet};
use crate::cfl::ChromaFromLuma;
use crate::intra::LumaIntra;
use crate::predict::IntraMode;
use crate::tables::UV_INTRA_MODES_CFL_ALLOWED;
use crate::transform::TxSize;
use crate::tx_type::chroma_tx_type;

/// `av1.keyframe_chroma_modes` value that offers every luma mode (below it,
/// only [`EDGE_ONLY_MODES`]).
const ALL_LUMA_MODES: f32 = 2.0;

/// The luma modes whose prediction reads only the row above and the column
/// left of the block (with no angle delta).
const EDGE_ONLY_MODES: [IntraMode; 6] = [
    IntraMode::Vertical,
    IntraMode::Horizontal,
    IntraMode::Smooth,
    IntraMode::SmoothVertical,
    IntraMode::SmoothHorizontal,
    IntraMode::Paeth,
];

/// How an intra block's chroma is predicted.
pub(super) enum ChromaChoice {
    /// A plain `UVMode` with its angle delta (no filter intra).
    Mode(LumaIntra),
    /// Chroma from luma with its slopes.
    Cfl(Box<ChromaFromLuma>),
}

impl Av1Backend {
    /// Whether this block's chroma is chosen by [`Self::choose_key_chroma`].
    pub(super) fn chooses_key_chroma(&self) -> bool {
        self.kind == FrameKind::Key
            && self.random.is_none()
            && self.params.keyframe_chroma_modes >= 0.5
    }

    /// The cheapest chroma of key-frame intra block `block`, whose luma
    /// (predicted with `luma`) is already reconstructed in `recon`.
    pub(super) fn choose_key_chroma(
        &mut self,
        block: &Block,
        luma: LumaIntra,
        source: &Picture,
        recon: &mut Picture,
    ) -> ChromaChoice {
        let mut best = (
            self.chroma_mode_cost(block, luma, LumaIntra::DC, source, recon),
            ChromaChoice::Mode(LumaIntra::DC),
        );
        for uv in self.chroma_candidates(luma) {
            let cost = self.chroma_mode_cost(block, luma, uv, source, recon);
            if cost < best.0 {
                best = (cost, ChromaChoice::Mode(uv));
            }
        }
        if let Some(cfl) = self.key_cfl_candidate(block, source, recon) {
            let bits = f64::from(self.cfl_bits(luma.mode, &cfl));
            let prediction = Prediction::ChromaFromLuma(&cfl);
            let cost = self.chroma_cost(block, &prediction, IntraMode::Dc, source, recon)
                + f64::from(self.lambda()) * bits;
            if cost < best.0 {
                best = (cost, ChromaChoice::Cfl(Box::new(cfl)));
            }
        }
        self.scratch.uv_mode = LumaIntra::DC;
        best.1
    }

    /// The chroma modes besides DC that `block`'s luma mode `luma` offers.
    fn chroma_candidates(&self, luma: LumaIntra) -> Vec<LumaIntra> {
        let all = self.params.keyframe_chroma_modes >= ALL_LUMA_MODES;
        if luma.mode == IntraMode::Dc || !(all || EDGE_ONLY_MODES.contains(&luma.mode)) {
            return Vec::new();
        }
        let plain = LumaIntra::plain(luma.mode);
        let mut candidates = vec![plain];
        if all && luma.angle_delta != 0 {
            candidates.push(LumaIntra {
                angle_delta: luma.angle_delta,
                ..plain
            });
        }
        candidates
    }

    /// `CfL`'s slopes for `block` where the key frame allows the tool and the
    /// search finds a nonzero slope.
    fn key_cfl_candidate(
        &self,
        block: &Block,
        source: &Picture,
        recon: &Picture,
    ) -> Option<ChromaFromLuma> {
        let (_, symbols) = uv_mode_alphabet(block);
        if self.params.keyframe_cfl < 0.5 || symbols != UV_INTRA_MODES_CFL_ALLOWED {
            return None;
        }
        let cfl = ChromaFromLuma::search(&self.dsp, block, source, recon);
        (cfl.alpha != [0, 0]).then_some(cfl)
    }

    /// The estimated cost of coding `block`'s chroma with `uv` under luma
    /// `luma`: both planes and the mode's bits.
    fn chroma_mode_cost(
        &mut self,
        block: &Block,
        luma: LumaIntra,
        uv: LumaIntra,
        source: &Picture,
        recon: &mut Picture,
    ) -> f64 {
        let (allowed, _) = uv_mode_alphabet(block);
        let mut bits = self.cdfs.uv_mode[allowed][luma.mode.symbol()].bits(uv.mode.symbol());
        if let Some(ctx) = uv.mode.angle_context() {
            bits += self.cdfs.angle_delta[ctx].bits(uv.angle_delta_symbol());
        }
        self.scratch.uv_mode = uv;
        let prediction = Prediction::Intra(luma);
        self.chroma_cost(block, &prediction, uv.mode, source, recon)
            + f64::from(self.lambda() * bits)
    }

    /// Both chroma planes of `block` predicted with `prediction` (an intra
    /// prediction takes `scratch.uv_mode`), each priced as one transform of
    /// the type `UVMode` `mode` implies.
    fn chroma_cost(
        &mut self,
        block: &Block,
        prediction: &Prediction<'_>,
        mode: IntraMode,
        source: &Picture,
        recon: &mut Picture,
    ) -> f64 {
        let tx = TxSize::new(block.log2_width - 1, block.log2_height - 1)
            .expect("supported transform size");
        let kind = chroma_tx_type(tx, mode.symbol());
        [PlaneIndex::U, PlaneIndex::V]
            .into_iter()
            .map(|plane| {
                self.predict_plane(block, plane, prediction, recon);
                let sse = self.plane_residual_of(block, plane, source, recon);
                self.plane_residual_rd(block, plane, mode.symbol(), kind, sse)
                    .0
            })
            .sum()
    }
}
