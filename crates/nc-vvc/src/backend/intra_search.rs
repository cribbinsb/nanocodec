//! Intra prediction and mode search: luma directions and inherited modes, MIP,
//! CCLM, intra sub-partitions (ISP) and the multiple transform selection.

use super::{LEAF_MIN_LOG2, LEAF_SIZES, VvcBackend};
use crate::{headers, recon, transform_tree};
use nc_common::{Picture, PlaneIndex, Source};
use nc_encoder::{Block, BlockDecision, PredictionMode};

/// How intra sub-partitions are searched (`vvc.isp_*`).
#[derive(Debug, Clone, Copy)]
pub(super) struct IspSearch {
    /// `vvc.isp_modes`: whole-CU directions tried as sub-partitions.
    pub(super) modes: usize,
    /// `vvc.isp_inter`: P-picture intra CUs are searched too.
    pub(super) inter: bool,
    /// `vvc.isp_residual_gate`: CUs whose best whole-CU direction codes no
    /// luma residual try no sub-partitions.
    pub(super) residual_gate: bool,
}

impl VvcBackend {
    /// The intra prediction of transform unit `tu` of CU `cu` in `plane`
    /// and `direction` (a CCLM mode or an ordinary direction) into `out`.
    pub(super) fn intra_prediction(
        &mut self,
        reconstruction: &Picture,
        (tu, cu): (&Block, &Block),
        (plane, direction): (PlaneIndex, u8),
        out: &mut Vec<u8>,
    ) {
        if plane != PlaneIndex::Y && crate::cclm::is_cclm(direction) {
            self.cclm_prediction(reconstruction, tu, (plane, direction), out);
        } else {
            let grid = Some(&self.motion);
            let unit = (tu, cu);
            crate::intra::prediction_into(
                &self.dsp,
                reconstruction,
                grid,
                plane,
                unit,
                direction,
                out,
            );
        }
    }

    /// The CCLM prediction (`cclm.rs`) of chroma `plane` of transform unit
    /// `tu` (luma coordinates) in CCLM mode `mode`, from the luma already
    /// reconstructed, into `out`; the scratch's cache serves the second
    /// plane.
    fn cclm_prediction(
        &mut self,
        reconstruction: &Picture,
        tu: &Block,
        (plane, mode): (PlaneIndex, u8),
        out: &mut Vec<u8>,
    ) {
        let chroma = reconstruction.plane(PlaneIndex::U).view();
        let (width, height) = (chroma.width() as isize, chroma.height() as isize);
        let motion = &self.motion;
        let available = |x: isize, y: isize| {
            (0..width).contains(&x) && (0..height).contains(&y) && motion.available(2 * x, 2 * y)
        };
        let template = crate::cclm::Template {
            mode,
            subsampling: (1, 1),
            collocated: headers::CHROMA_VERTICAL_COLLOCATED,
            ctu_log2: self.geometry.ctu_log2,
            available: &available,
        };
        out.resize(tu.area() / 4, 0);
        crate::cclm::predict_cached(
            &mut self.cclm,
            reconstruction,
            &template,
            *tu,
            (plane, nc_common::BitDepth::EIGHT),
            out,
        );
    }

    /// The chroma direction of intra CU `block` (luma direction `luma`,
    /// its luma reconstructed): `chosen` (`chroma::choose`'s), or the CCLM
    /// mode whose full chroma RD cost beats it (`vvc.cclm`). Only CUs of
    /// one transform unit are searched.
    pub(super) fn choose_cclm(
        &mut self,
        source: &Source<'_>,
        reconstruction: &Picture,
        block: &Block,
        (luma, chosen): (u8, u8),
    ) -> u8 {
        let max_side = 1 << self.tools.max_tb_log2();
        // Under intra refresh a CU whose top reference row runs into the
        // dirty region keeps DC chroma (`block_mode`): `LM_TOP` reads the
        // above-right samples there too (H.266 §8.4.5.2.14).
        if !self.tools.cclm
            || block.width().max(block.height()) > max_side
            || self.reads_dirty_above_right(block)
        {
            return chosen;
        }
        let quantizers = self.quantizers();
        let lambda = quantizers.chroma_lambda(self.lambda) * self.cclm_lambda_scale;
        let region = (
            block.x / 2,
            block.y / 2,
            block.width() / 2,
            block.height() / 2,
        );
        let cost = |backend: &mut Self, mode: u8| {
            let mut predictions = [Vec::new(), Vec::new()];
            let planes = [PlaneIndex::U, PlaneIndex::V];
            for (plane, prediction) in planes.into_iter().zip(&mut predictions) {
                backend.intra_prediction(reconstruction, (block, block), (plane, mode), prediction);
            }
            // The cache holds one mode's template: the next mode, and the
            // coded chroma after the choice, gather their own.
            backend.cclm.invalidate();
            let bits = crate::cclm::mode_bits(&backend.contexts, true, luma, mode);
            let [cb, cr] = &mut predictions;
            crate::chroma::predicted_cost(
                &backend.dsp,
                source,
                [&mut cb[..], &mut cr[..]],
                region,
                (bits, (&backend.contexts, &quantizers, lambda)),
                &mut backend.quant_scratch,
            )
        };
        let mut best = (chosen, cost(self, chosen));
        for mode in [crate::cclm::LM, crate::cclm::LM_LEFT, crate::cclm::LM_TOP] {
            let c = cost(self, mode);
            if c < best.1 {
                best = (mode, c);
            }
        }
        best.0
    }

    /// The prediction of leaf `block` the engine decided as `decision`
    /// (intra may fall back to inter, [`Self::inter_fallback`]) and its
    /// luma direction, chroma direction and intra sub-partitions (DC and
    /// none for inter).
    pub(super) fn block_mode(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Source<'_>,
        reference: Option<&Picture>,
        reconstruction: &Picture,
    ) -> (PredictionMode, (u8, u8, Option<crate::isp::Split>)) {
        let (decided, fallback) = (decision.mode, decision.intra_fallback);
        // Under intra refresh, planar and angular prediction (and reference
        // filtering) read the top reference row up to twice the CU's width
        // (H.266 §8.4.5.2.8), dirty past the intra range's right edge; DC
        // reads only the top row over the CU's width and the left column
        // (§8.4.5.2.12). Such CUs code DC, chroma derived from it, unsplit.
        let dirty_above_right = self.reads_dirty_above_right(block);
        let luma = (decided == PredictionMode::IntraDc && !dirty_above_right)
            .then(|| self.luma_direction(block, source, reconstruction))
            .flatten();
        let mode = match self.inter_fallback(block, fallback, luma, source, reference) {
            Some(mv) => PredictionMode::Inter(mv),
            None => decided,
        };
        let directions = match (mode, luma) {
            (PredictionMode::IntraDc, Some(luma)) => {
                self.intra_directions(block, luma, source, reconstruction)
            }
            // DC, chroma derived from it: no search.
            _ => (crate::intra::DC, crate::intra::DC, None),
        };
        (mode, directions)
    }

    /// Whether intra CU `block` lies on the intra-refresh range's right
    /// edge, where reference rows reaching past its width read the dirty
    /// region (`nc_encoder::RefreshWindow::reads_dirty_above_right`).
    fn reads_dirty_above_right(&self, block: &Block) -> bool {
        self.refresh
            .as_ref()
            .is_some_and(|w| w.reads_dirty_above_right(block))
    }

    /// The best whole-CU luma direction of intra leaf `block`, its cost and
    /// the runner-up (`intra::choose`), or `None` where the search is DC
    /// only (DC, chroma derived from it).
    fn luma_direction(
        &mut self,
        block: &Block,
        source: &Source<'_>,
        reconstruction: &Picture,
    ) -> Option<crate::intra::LumaChoice> {
        let search = if self.inter && !self.cu_trial.full_intra() {
            self.inter_intra_search
                .search(block, (self.geometry.coded_width, self.geometry.ctu_size()))
        } else if let Some(modes) = self.inherited_modes(block) {
            crate::intra::DirectionSearch::Inherited(modes)
        } else {
            self.key_intra_search
        };
        let choice = (search != crate::intra::DirectionSearch::DcOnly).then(|| {
            crate::intra::choose(
                &self.dsp,
                source,
                reconstruction,
                Some(&self.motion),
                block,
                &self.contexts,
                &self.quantizers(),
                self.lambda,
                (search, self.mip_search(block)),
                &mut self.quant_scratch[0],
            )
        });
        if let Some(choice) = &choice
            && self.shape_modes.max(self.split_modes) > 0
            && !self.inter
            && block.is_square()
            && let Some(slot) = block
                .log2_size()
                .checked_sub(LEAF_MIN_LOG2)
                .and_then(|index| self.leaf_modes.get_mut(usize::from(index)))
        {
            *slot = Some((
                *block,
                crate::intra::InheritedModes::of(choice, crate::intra::MAX_INHERITED),
            ));
        }
        choice
    }

    /// Speed heuristic (`vvc.shape_inherited_modes`,
    /// `vvc.split_inherited_modes`): the directions a key CU `block` inherits
    /// from the square leaf of this picture it lies in (a shape's part, or a
    /// quadrant under the key RD search, which codes the leaf first), or
    /// `None` for the full search. What it skips: the angular sweep (the
    /// SATD proxy over the coarse-to-fine directions). Why it is safe: the
    /// CU is part of the leaf whose best directions the full search just
    /// found on the same content; it still tries its own MPMs, planar and
    /// DC. Measured in docs/handoff/vvc.md "Intra multi-type tree".
    fn inherited_modes(&self, block: &Block) -> Option<crate::intra::InheritedModes> {
        let count = if block.is_square() {
            self.split_modes
        } else {
            self.shape_modes
        };
        if self.inter || count == 0 {
            return None;
        }
        // The nearest leaf around the block: a shape's part spans its node
        // along the longer side, a quadrant is half its leaf.
        let longer = block.log2_width.max(block.log2_height);
        let from = longer + u8::from(block.is_square());
        (from..LEAF_MIN_LOG2 + LEAF_SIZES as u8).find_map(|log2| {
            let (leaf, modes) = (*self
                .leaf_modes
                .get(usize::from(log2.checked_sub(LEAF_MIN_LOG2)?))?)?;
            let inside = block.x >= leaf.x
                && block.y >= leaf.y
                && block.x + block.width() <= leaf.x + leaf.width()
                && block.y + block.height() <= leaf.y + leaf.height();
            inside.then(|| modes.first(count))
        })
    }

    /// How MIP is searched on intra CU `block`, when the SPS enables it.
    fn mip_search(&self, block: &Block) -> Option<crate::mip::Search> {
        self.tools.mip.then(|| crate::mip::Search {
            ctx: self.motion.mip_flag_context(block),
            rd_candidates: self.mip_rd_candidates,
        })
    }

    /// Refine the directions of intra leaf `block` from its best whole-CU
    /// luma direction `luma` ([`Self::luma_direction`]): intra
    /// sub-partitions and the chroma direction.
    fn intra_directions(
        &mut self,
        block: &Block,
        luma: crate::intra::LumaChoice,
        source: &Source<'_>,
        reconstruction: &Picture,
    ) -> (u8, u8, Option<crate::isp::Split>) {
        let (intra_mode, isp) = self.choose_isp(block, luma, source, reconstruction);
        let chroma_mode = if self.chroma_search[usize::from(self.inter)] {
            crate::chroma::choose(
                &self.dsp,
                source,
                reconstruction,
                Some(&self.motion),
                block,
                &self.contexts,
                &self.quantizers(),
                self.quantizers().chroma_lambda(self.lambda),
                crate::mip::as_direction(intra_mode),
                self.chroma_rd_candidates,
                &mut self.quant_scratch,
            )
            .0
        } else {
            // The derived direction: planar under a MIP CU (§8.4.3).
            crate::mip::as_direction(intra_mode)
        };
        (intra_mode, chroma_mode, isp)
    }

    /// The luma direction and intra sub-partitions of `block`, whose best
    /// whole-CU direction `best` costs `cost` (`intra::choose`, without the
    /// ISP flag): sub-partitions in that direction, and in the runner-up
    /// `second` with `vvc.isp_modes` 2, are kept where they cost less.
    fn choose_isp(
        &mut self,
        block: &Block,
        luma: crate::intra::LumaChoice,
        source: &Source<'_>,
        reconstruction: &Picture,
    ) -> (u8, Option<crate::isp::Split>) {
        let crate::intra::LumaChoice {
            mode: best,
            cost,
            runner_up: second,
            residual,
            ..
        } = luma;
        // Speed heuristic (`vvc.isp_residual_gate`, `VVenC`'s fast ISP): a CU
        // whose best whole-CU direction quantises its luma residual away
        // tries no sub-partitions. ISP must code a residual in some part,
        // and the parts' smaller transforms rarely keep levels the whole
        // CU's transform drops; it skips both ISP splits' prediction,
        // quantisation and pricing for such CUs.
        // A MIP CU codes no sub-partitions (§7.3.11.5).
        if !self.tools.isp
            || crate::mip::Mip::of(best).is_some()
            || !crate::isp::supported(block, self.tools.mts.is_some())
            || (self.inter && !self.isp_search.inter)
            || (self.isp_search.residual_gate && !residual)
        {
            return (best, None);
        }
        let whole = cost + self.lambda * self.contexts.isp_mode.bits(false);
        let references = crate::intra::References::new(
            reconstruction,
            Some(&self.motion),
            PlaneIndex::Y,
            block,
            block,
        );
        let quant = self.isp_quant(&self.quantizers());
        let mpm = self.motion.intra_mpm(block);
        let runner_up =
            second.filter(|&m| self.isp_search.modes > 1 && crate::mip::Mip::of(m).is_none());
        let modes = std::iter::once(best).chain(runner_up);
        let mut choice = (best, None, whole);
        for mode in modes {
            for split in crate::isp::Split::ALL {
                let cost = crate::isp::cost(
                    &self.dsp,
                    source,
                    &references,
                    block,
                    (split, mode, mpm),
                    &self.contexts,
                    (quant, self.lambda, choice.2),
                    &mut self.quant_scratch[0],
                );
                if cost < choice.2 {
                    choice = (mode, Some(split), cost);
                }
            }
        }
        (choice.0, choice.1)
    }

    /// The luma quantiser of intra sub-partitions: implicit MTS whenever
    /// the SPS enables MTS (§8.7.4.1).
    fn isp_quant(&self, quantizers: &recon::Quantizers) -> recon::Quant {
        recon::Quant {
            transform: crate::mts::luma(self.tools.mts, true, true, 0),
            ..quantizers.plane(PlaneIndex::Y, true)
        }
    }

    /// The `mts_idx` of CU `block` (`intra` or inter, one transform unit)
    /// whose luma predicts as `prediction` at quantiser `quant` (0 when
    /// it signals none).
    pub(super) fn choose_mts(
        &mut self,
        source: &Source<'_>,
        block: &Block,
        intra: bool,
        prediction: &[u8],
        quant: recon::Quant,
    ) -> u8 {
        let candidate = crate::mts::Candidate {
            source,
            cu: block,
            intra,
            prediction,
            quant,
            lambda: self.lambda * self.mts_search.lambda_scale,
        };
        crate::mts::choose(
            &self.dsp,
            &candidate,
            self.tools.mts,
            &self.contexts,
            self.mts_search,
            &mut self.quant_scratch[0],
        )
    }

    /// Reconstruct the luma of `block` as intra sub-partitions `split` in
    /// direction `mode`, one after the other; returns its levels, or `None`
    /// when they are all zero (the trellis may zero what the search's
    /// quantiser kept): the last sub-partition's coded flag would then be
    /// inferred 1 with nothing to code, so the CU cannot use ISP.
    pub(super) fn reconstruct_isp(
        &mut self,
        block: &Block,
        split: crate::isp::Split,
        mode: u8,
        source: &Source<'_>,
        reconstruction: &mut Picture,
    ) -> Option<Vec<i32>> {
        let references = crate::intra::References::new(
            reconstruction,
            Some(&self.motion),
            PlaneIndex::Y,
            block,
            block,
        );
        let quantizers = self.quantizers();
        let quant = self.isp_quant(&quantizers);
        let lambdas = [self.lambda, quantizers.chroma_lambda(self.lambda)];
        let mut levels = Vec::new();
        let mut predictor = crate::isp::Predictor::new(&references, block, split, mode);
        for (index, part) in crate::isp::parts(block, split).into_iter().enumerate() {
            let prediction = predictor.predict(&self.dsp, index, |region| {
                crate::isp::previous_in(reconstruction, block, split, region)
            });
            let level = self.reconstruct_unit(
                source,
                reconstruction,
                PlaneIndex::Y,
                (part.x, part.y, part.width()),
                &prediction,
                (quant, lambdas),
            );
            transform_tree::place(&mut levels, crate::isp::PARTS, index, level);
        }
        levels.iter().any(|&v| v != 0).then_some(levels)
    }
}
