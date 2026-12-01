//! Intra mode decision: the candidate modes, their probe and RD ranking, and
//! their bits.

use super::mode_info::INTRA_MODES;
use super::residual_skip::{ResidualDrop, TrialPlanes};
use super::{
    BASE_INTRA_MODES, CODED_INTRA_MODES, IntraSearch, REAL_TIME_LUMA_MODES, Vp9Backend,
    directions_beside,
};
use crate::inter_pred::BlockPosition;
use crate::transform::TxSize;
use crate::types::{IntraMode, MI_LOG2, MI_SIZE, Mv, size_group, uv_tx_size};
use crate::{contexts, recon};
use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_encoder::{Block, CodecBackend, ReferenceChoice};
use std::cell::Cell;

/// The matching, unscaled luma prediction already filtered during ranking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RankedLuma {
    origin: (usize, usize),
    side: usize,
    reference: ReferenceChoice,
    mv: Mv,
    filter: nc_dsp::Vp9Filter,
}

impl RankedLuma {
    pub(super) fn for_block(
        position: &BlockPosition,
        reference: ReferenceChoice,
        mv: Mv,
        filter: nc_dsp::Vp9Filter,
    ) -> Self {
        Self {
            origin: (position.col * MI_SIZE, position.row * MI_SIZE),
            side: position.size * MI_SIZE,
            reference,
            mv,
            filter,
        }
    }
}

impl Vp9Backend {
    /// Luma and chroma modes of an intra block: of the ten modes, the one
    /// whose prediction costs least plus weighted mode bits (chroma
    /// conditioned on luma), measured as `vp9.intra_mode_estimate` says:
    /// on the plane's first transform block (SSE) or on the whole block
    /// (SATD).
    pub(super) fn choose_intra_modes(
        &self,
        block: &Block,
        tx: TxSize,
        source: &Picture,
        recon: &Picture,
    ) -> (IntraMode, IntraMode) {
        self.intra_mode_candidates(block, tx, (source, recon), 1)[0].0
    }

    /// The `keep` cheapest luma modes of an intra block by the measure of
    /// [`Self::choose_intra_modes`] (of those, the staged cut's survivors
    /// where it is on), cheapest first, each with its cheapest chroma mode
    /// (conditioned on that luma mode) and its luma cost.
    fn intra_mode_candidates(
        &self,
        block: &Block,
        tx: TxSize,
        (source, recon): (&Picture, &Picture),
        keep: usize,
    ) -> Vec<((IntraMode, IntraMode), f32)> {
        // Speed lever (`vp9.inter_intra_dc_only`): intra blocks of inter
        // frames take DC without a search (`1.0` = all non-key frames in VP9
        // Default; `2.0` = interior blocks of >=360p non-reset inter frames).
        if !self.header.key
            && self.params.inter_intra_dc_only >= 0.5
            && (self.params.inter_intra_dc_only < 1.5 || self.interior_spatial_inter_block(block))
        {
            return vec![((IntraMode::Dc, IntraMode::Dc), 0.0)];
        }
        let (row, col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        let whole_block = self.params.intra_mode_estimate >= 0.5;
        let (metric, bit_weight) = if whole_block {
            (recon::IntraMetric::Satd, self.lambda().sqrt())
        } else {
            (recon::IntraMetric::Sse, self.lambda())
        };
        let search = IntraSearch::of(self.params.intra_mode_search);
        // Speed heuristic (`vp9.intra_mode_search` 2, libvpx real-time
        // speeds' intra masks): chroma takes DC unsearched and luma chooses
        // among DC, V and H. Measured in docs/handoff/vp9-faster.md.
        let chroma_searched = search != IntraSearch::RealTime;
        // The prediction error of `mode` on a probe; `cache` keeps each
        // mode's error once measured (chroma's does not depend on the luma
        // mode it is ranked for, only its bits do).
        let distortion = |(neighbours, src, side): &(_, PlaneView<'_>, usize),
                          cache: &[Cell<Option<f32>>; INTRA_MODES],
                          mode: IntraMode| {
            let slot = &cache[mode as usize];
            slot.get().unwrap_or_else(|| {
                let distortion = recon::intra_prediction_cost_with_edges(
                    &self.dsp,
                    neighbours,
                    src,
                    *side,
                    (mode, metric),
                ) as f32;
                slot.set(Some(distortion));
                distortion
            })
        };
        let rank = |cost: &dyn Fn(IntraMode) -> f32, keep: usize| {
            // The engine's shared ranking keeps the cheapest.
            let ranked = |modes: &[IntraMode], keep: usize| {
                nc_encoder::rank_intra(modes.iter().copied(), keep, cost)
            };
            match search {
                IntraSearch::All => return ranked(&CODED_INTRA_MODES, keep),
                IntraSearch::RealTime => return ranked(&REAL_TIME_LUMA_MODES, keep),
                IntraSearch::Pruned => {}
            }
            // Speed heuristic (`vp9.intra_mode_search`): the four
            // non-directional modes, then the two directions beside the
            // winner's. Measured in the commit message.
            let mut base = ranked(&BASE_INTRA_MODES, keep);
            let refined = ranked(&directions_beside(base[0].0), keep);
            base.extend(refined);
            base.sort_by(|a, b| a.1.total_cmp(&b.1));
            base.truncate(keep);
            base
        };
        let costs = &self.mode_costs;
        let (y_costs, uv_costs) = if self.header.key {
            let (above, left) = contexts::key_frame_modes(&self.grids.grid, row, col);
            (&costs.kf_y[above as usize][left as usize], &costs.kf_uv)
        } else {
            (&costs.y[size_group(block.log2_size())], &costs.uv)
        };
        let uv_tx = if self.lossless {
            tx
        } else {
            uv_tx_size(block.log2_size(), tx)
        };
        let luma_probe =
            Self::intra_probe(block, (PlaneIndex::Y, tx), whole_block, (source, recon));
        let luma_cache = std::array::from_fn(|_| Cell::new(None));
        let lumas = rank(
            &|mode| {
                distortion(&luma_probe, &luma_cache, mode) + bit_weight * y_costs[mode as usize]
            },
            keep,
        );
        // The staged cut's survivors only get a chroma mode.
        let cut = self.intra_stage.cut(self.header.key);
        let lumas = if cut.is_active() {
            cut.survivors(lumas)
        } else {
            lumas
        };
        let chroma_probe = chroma_searched.then(|| {
            Self::intra_probe(block, (PlaneIndex::U, uv_tx), whole_block, (source, recon))
        });
        let chroma_cache = std::array::from_fn(|_| Cell::new(None));
        lumas
            .into_iter()
            .map(|(y, cost)| {
                let uv = chroma_probe.as_ref().map_or(IntraMode::Dc, |chroma| {
                    let uv_costs = &uv_costs[y as usize];
                    rank(
                        &|mode| {
                            distortion(chroma, &chroma_cache, mode)
                                + bit_weight * uv_costs[mode as usize]
                        },
                        1,
                    )[0]
                    .0
                });
                ((y, uv), cost)
            })
            .collect()
    }

    /// The first transform block of `plane` in `block` at the intra mode
    /// estimate's size (the whole block's side with `whole_block`, else
    /// `plane_tx`): its edges in `recon`, its source and its side, measured
    /// for every mode tried.
    fn intra_probe<'s>(
        block: &Block,
        (plane, plane_tx): (PlaneIndex, TxSize),
        whole_block: bool,
        (source, recon): (&'s Picture, &Picture),
    ) -> (nc_dsp::Vp9IntraEdges, PlaneView<'s>, usize) {
        let (row, col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        let estimate_tx = if whole_block {
            let side_log2 = block.log2_size() - u8::from(plane != PlaneIndex::Y);
            TxSize::from_log2(side_log2.clamp(TxSize::Tx4.log2(), TxSize::Tx32.log2()))
        } else {
            plane_tx
        };
        let first = recon::tx_blocks(plane, block.x, block.y, block.size(), estimate_tx)
            .next()
            .expect("a block has transform blocks");
        let side = first.tx.side();
        let neighbours = crate::intra_pred::gather(
            &recon.plane(first.plane).view(),
            first.x,
            first.y,
            side,
            first.edges(row > 0, col > 0),
        );
        let src = source
            .plane(first.plane)
            .region(first.x as isize, first.y as isize, side, side)
            .expect("transform block inside the source");
        (neighbours, src, side)
    }

    /// The modes of an intra block: random syntax, the RD choice among
    /// `vp9.intra_rd_candidates`, or the prediction measure alone.
    pub(super) fn intra_modes(
        &mut self,
        block: &Block,
        tx: TxSize,
        source: &Picture,
        recon: &mut Picture,
    ) -> (IntraMode, IntraMode) {
        if let Some(random) = &mut self.random {
            return random.intra_modes(&CODED_INTRA_MODES);
        }
        // The staged cut ranks every luma mode and codes its survivors.
        let keep = if self.intra_stage.cut(self.header.key).is_active() {
            INTRA_MODES
        } else {
            self.params.intra_rd_candidates.round().max(1.0) as usize
        };
        if keep > 1 && !self.lossless {
            self.rd_intra_modes(block, tx, source, recon, keep)
        } else {
            self.choose_intra_modes(block, tx, source, recon)
        }
    }

    /// Mode bits of an intra block's luma and chroma modes at its contexts.
    pub(super) fn intra_mode_bits(&self, block: &Block, (y, uv): (IntraMode, IntraMode)) -> f32 {
        let costs = &self.mode_costs;
        if self.header.key {
            let (row, col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
            let (above, left) = contexts::key_frame_modes(&self.grids.grid, row, col);
            costs.kf_y[above as usize][left as usize][y as usize]
                + costs.kf_uv[y as usize][uv as usize]
        } else {
            costs.y[size_group(block.log2_size())][y as usize] + costs.uv[y as usize][uv as usize]
        }
    }

    /// The intra modes of a block decided by coded cost
    /// (`vp9.intra_rd_candidates`): the cheapest few by the prediction
    /// measure are each coded at the largest transform, all planes, and the
    /// one with the lowest squared error plus λ · (token and mode bits) is
    /// kept. Why: SATD of the prediction scores residual energy the
    /// quantiser removes; on AV1 keys SATD top 1 left 70 % of DC-only's RD
    /// loss against a transform-costed search, top 2 + RD 29 %
    /// (docs/handoff/vp9-av2.md "AV2 on the Pareto frontier"). Leaves
    /// `recon` holding some trial; the caller codes the winner.
    fn rd_intra_modes(
        &mut self,
        block: &Block,
        tx: TxSize,
        source: &Picture,
        recon: &mut Picture,
        keep: usize,
    ) -> (IntraMode, IntraMode) {
        let candidates = self.intra_mode_candidates(block, tx, (source, recon), keep);
        if candidates.len() == 1 {
            return candidates[0].0;
        }
        let lambda = self.lambda();
        // Speed heuristic (`vp9.intra_rd_trellis` 0): the trials compare
        // modes, so plain quantisation ranks them nearly as the trellis
        // would at a fraction of the work. Measured in
        // docs/analysis/rd-mode-audit-2026-11-19.md.
        self.scratch.plain_trial = self.params.intra_rd_trellis < 0.5;
        let mut best = (f32::INFINITY, candidates[0].0);
        for (modes, _) in candidates {
            self.code_residuals(
                block,
                (tx, TrialPlanes::All),
                Some(modes),
                ResidualDrop::None,
                source,
                recon,
            );
            let cost = self.reconstruction_sse(block, source, recon) as f32
                + lambda * (self.token_bits(false) + self.intra_mode_bits(block, modes));
            if cost < best.0 {
                best = (cost, modes);
            }
        }
        self.scratch.plain_trial = false;
        best.1
    }
}
