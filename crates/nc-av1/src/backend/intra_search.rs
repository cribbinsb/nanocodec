//! Intra mode decision: the key-frame and rectangular-block luma searches (SATD
//! screen, model and RD ranking, transform types), chroma-from-luma, and the
//! mode-bit estimates they weigh.

use super::mode_syntax::uv_mode_alphabet;
use super::prediction::Prediction;
use super::quantizer::{quantized_eob, quantizer_matrix};
use super::{
    Av1Backend, CFL_MAX_LOG2, CachedIntraLevels, CoefficientRate, MAX_CODED_AREA, UV_CFL_PRED,
};
use crate::cfl::ChromaFromLuma;
use crate::coeff::{PlaneType, TxbContext, TypeSyntax};
use crate::intra::{LumaIntra, MAX_ANGLE_DELTA, filter_intra_size_context};
use crate::obu::FrameKind;
use crate::predict::{FilterIntraMode, IntraMode, dc_value};
use crate::tables::{CFL_ALLOWED, UV_DC_PRED};
use crate::transform::{
    ForwardPolicy, TxSize, dequantize_qm, forward_with, quantize_coded_from_qm,
};
use crate::tx_type::{CODED_INTRA_TYPE_COUNT, IntraLumaTypes, intra_luma_types};
use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_dsp::{Av1TxType, BlockSize, Dsp};
use nc_encoder::{
    AngleDeltaSearch, Block, CodecBackend, FlatGate, IntraModeSet, directions_by_orientation,
    shortlist_intra,
};

impl Av1Backend {
    /// The luma mode of an intra block: the key-frame search, DC in inter
    /// frames, or a random one in the syntax stress test.
    pub(super) fn choose_intra_mode(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
    ) -> LumaIntra {
        let filter_intra = self.filter_intra_enabled();
        match self.random.as_mut() {
            Some(random) => random.luma_intra(block.log2_size(), filter_intra),
            None if self.kind == FrameKind::Key && block.log2_width != block.log2_height => {
                self.choose_rect_key_intra_mode(block, source, recon)
            }
            None if self.kind == FrameKind::Key => self.choose_key_intra_mode(block, source, recon),
            None => LumaIntra::DC,
        }
    }

    /// The luma mode of a key-frame rectangle (`PARTITION_HORZ` / `VERT`
    /// half): every mode at its nominal angle, predicted on the any-shape
    /// path ranked by prediction SSE plus λ times the mode bits, the best
    /// few of them and then the winner's angle deltas by the
    /// transform-domain estimate. Simpler than the squares' search (no
    /// filter intra, no SATD shortlist), whose estimates are written for
    /// squares.
    fn choose_rect_key_intra_mode(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
    ) -> LumaIntra {
        self.rank_rect_key_luma(block, source, recon)[0].1
    }

    /// [`Self::choose_rect_key_intra_mode`]'s candidates, cheapest first
    /// (the leaf search's luma alternatives of a rectangle): its choice,
    /// then the other transform-costed candidates by their estimate, each
    /// with its estimated cost.
    pub(super) fn rank_rect_key_luma(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
    ) -> Vec<(f32, LumaIntra)> {
        let (width, height) = (block.width(), block.height());
        let edges = LumaIntra::block_edges(
            recon.plane(PlaneIndex::Y),
            (block.x, block.y),
            (width, height),
        );
        let mut ranked: Vec<(f32, LumaIntra)> = IntraMode::ALL
            .map(LumaIntra::plain)
            .into_iter()
            .map(|luma| (self.rect_prediction_cost(block, source, &edges, luma), luma))
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        // The best few by the transform-domain estimate
        // (`av1.keyframe_intra_rd_candidates`), as the squares' search.
        let keep = (self.params.keyframe_intra_rd_candidates.round() as usize).max(1);
        let candidates: Vec<LumaIntra> = ranked.iter().take(keep).map(|&(_, luma)| luma).collect();
        let mut ranking = self.rect_rd_ranking(block, source, recon, &candidates);
        if ranking[0].1.mode.nominal_angle().is_some() {
            // The best direction's angle deltas, searched as the squares'
            // (`av1.keyframe_angle_deltas` names the search, not a reach).
            let nominal = ranking[0];
            let mut best = nominal;
            AngleDeltaSearch::from_param(self.params.keyframe_angle_deltas).run(
                nominal.0,
                MAX_ANGLE_DELTA,
                |angle_delta| {
                    let luma = LumaIntra {
                        angle_delta,
                        ..nominal.1
                    };
                    let tried = self.rect_rd_ranking(block, source, recon, &[luma])[0];
                    if tried.0 < best.0 {
                        best = tried;
                    }
                    tried.0
                },
            );
            ranking[0] = best;
        }
        ranking
    }

    /// `candidates` for rectangle `block`, cheapest first by
    /// [`Self::luma_residual_rd`] (`DCT_DCT`) plus λ times the mode bits.
    fn rect_rd_ranking(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        candidates: &[LumaIntra],
    ) -> Vec<(f32, LumaIntra)> {
        let lambda = f64::from(self.lambda());
        let mut costed: Vec<(f64, LumaIntra)> = candidates
            .iter()
            .map(|&luma| {
                self.predict_plane(block, PlaneIndex::Y, &Prediction::Intra(luma), recon);
                let sse = self.luma_residual_of(block, source, recon);
                let (cost, _) = self.luma_residual_rd(block, luma, Av1TxType::DctDct, sse);
                (
                    cost + lambda * f64::from(self.key_mode_bits(block, luma)),
                    luma,
                )
            })
            .collect();
        // Stable: ties keep the prediction-cost order.
        costed.sort_by(|a, b| a.0.total_cmp(&b.0));
        costed
            .into_iter()
            .map(|(cost, luma)| (cost as f32, luma))
            .collect()
    }

    /// Prediction SSE plus λ times the mode bits of rectangle `block`
    /// predicted with `luma` from `edges`.
    fn rect_prediction_cost(
        &mut self,
        block: &Block,
        source: &Picture,
        edges: &nc_dsp::intra_prediction::av1_block::BlockEdges,
        luma: LumaIntra,
    ) -> f32 {
        let (width, height) = (block.width(), block.height());
        let size = BlockSize::new(width, height).expect("an AV1 block size");
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, width, height)
            .expect("blocks lie inside the picture");
        let prediction = &mut self.scratch.luma_prediction[..width * height];
        let mut dst = nc_common::PlaneViewMut::new(prediction, width, width, height)
            .expect("the scratch holds a block");
        luma.predict_block(&self.dsp, edges, &mut dst);
        let sse = self.dsp.variance(size, &src, &dst.as_view()).sse as f32;
        sse + self.lambda() * self.key_mode_bits(block, luma)
    }

    /// `CfL` for a block whose luma is reconstructed: key-frame intra blocks
    /// where it pays, or random slopes in the syntax stress test.
    pub(super) fn choose_cfl(
        &mut self,
        block: &Block,
        mode: IntraMode,
        intra: bool,
        source: &Picture,
        recon: &Picture,
    ) -> Option<ChromaFromLuma> {
        if self.random.is_some() {
            self.random_cfl(block, intra, source, recon)
        } else {
            self.choose_key_cfl(block, mode, source, recon)
        }
    }

    /// Prediction-SSE search with syntax pricing before either chroma transform.
    /// Restrict this optional tool to key frames until its amortised CPU and
    /// both quality metrics have been measured.
    #[inline]
    fn choose_key_cfl(
        &self,
        block: &Block,
        mode: IntraMode,
        source: &Picture,
        recon: &Picture,
    ) -> Option<ChromaFromLuma> {
        if self.kind != FrameKind::Key
            || self.params.keyframe_cfl < 0.5
            || block.log2_width.max(block.log2_height) > CFL_MAX_LOG2
        {
            return None;
        }
        let cfl = ChromaFromLuma::search(&self.dsp, block, source, recon);
        if cfl.alpha == [0, 0] {
            return None;
        }
        let uv = &self.cdfs.uv_mode[CFL_ALLOWED][mode.symbol()];
        let bits = self.cfl_bits(mode, &cfl) - uv.bits(UV_DC_PRED);
        (cfl.improvement as f32 > self.lambda() * self.params.intra_rate_scale * bits)
            .then_some(cfl)
    }

    /// The bits of `uv_mode` `UV_CFL_PRED` under luma mode `mode` and of
    /// `cfl`'s sign and slopes (§5.11.45).
    pub(super) fn cfl_bits(&self, mode: IntraMode, cfl: &ChromaFromLuma) -> f32 {
        let mut bits = self.cdfs.uv_mode[CFL_ALLOWED][mode.symbol()].bits(UV_CFL_PRED)
            + self.cdfs.cfl_sign.bits(cfl.joint_sign());
        for (p, &alpha) in cfl.alpha.iter().enumerate() {
            if alpha != 0 {
                bits += self.cdfs.cfl_alpha[cfl.alpha_context(p)]
                    .bits(usize::from(alpha.unsigned_abs() - 1));
            }
        }
        bits
    }

    /// Key-frame luma mode search: each candidate's prediction is costed by
    /// [`Self::residual_rd_cost`] plus λ · its mode bits; transform and
    /// reconstruction then run once for the winner. Ranking by prediction
    /// SATD instead picked SMOOTH/PAETH where their residual cost more to code
    /// and lost more to the quantiser than DC's (`bodycam_airport` key, planned
    /// partition: +7% bytes at −1.6 dB luma with the non-directional set), so
    /// SATD only shortlists the fuller set's extra candidates
    /// ([`Self::key_intra_shortlist`]).
    fn choose_key_intra_mode(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
    ) -> LumaIntra {
        let set = IntraModeSet::from_param(self.params.keyframe_intra_modes);
        if set == IntraModeSet::DcOnly && self.params.keyframe_satd_modes >= 0.5 {
            return self.choose_key_intra_by_satd(block, source, recon);
        }
        let mut edges = crate::intra::CachedIntraEdges::default();
        let candidates = self.key_luma_candidates(block, source, recon, set, &mut edges);
        match candidates.as_slice() {
            // A single candidate needs no pricing (the staged cut may leave
            // one, as SVT-AV1 M8 codes its one SATD winner).
            [only] if set == IntraModeSet::DcOnly || self.intra_stage.cut(true).is_active() => {
                *only
            }
            _ => {
                self.rd_best_luma(
                    block,
                    source,
                    recon,
                    &candidates,
                    &mut edges,
                    Self::key_mode_bits,
                )
                .1
            }
        }
    }

    /// The key-frame luma candidates the transform-costed search prices:
    /// `set`'s modes and the shortlist ([`Self::key_intra_shortlist`]), cut
    /// by the staged decision's first stage where it is on
    /// ([`IntraStage`]: all of them ranked by prediction SATD + √λ · mode
    /// bits, the survivors kept in that order).
    fn key_luma_candidates(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        set: IntraModeSet,
        edges: &mut crate::intra::CachedIntraEdges,
    ) -> Vec<LumaIntra> {
        let shortlist = self.key_intra_shortlist(block, source, recon, set.modes(), edges);
        let candidates: Vec<LumaIntra> = set
            .modes()
            .iter()
            .map(|&mode| LumaIntra::plain(mode))
            .chain(shortlist)
            .collect();
        let cut = self.intra_stage.cut(true);
        if !cut.is_active() || candidates.len() <= 1 {
            return candidates;
        }
        let ranked = candidates
            .into_iter()
            .map(|luma| {
                (
                    luma,
                    self.key_intra_satd_cost_cached(block, source, recon, luma, edges),
                )
            })
            .collect();
        cut.survivors(ranked)
            .into_iter()
            .map(|(luma, _)| luma)
            .collect()
    }

    /// The key-frame luma candidates of `block` by the mode search's own
    /// estimate, cheapest first ([`CodecBackend::intra_alternatives`]): the
    /// set's modes and the shortlist, as [`Self::choose_key_intra_mode`]
    /// costs them, so the first is its choice.
    pub(super) fn rank_key_luma(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
    ) -> Vec<(f32, LumaIntra)> {
        let set = IntraModeSet::from_param(self.params.keyframe_intra_modes);
        if set == IntraModeSet::DcOnly && self.params.keyframe_satd_modes >= 0.5 {
            // One candidate: its estimate is never compared.
            return vec![(0.0, self.choose_key_intra_by_satd(block, source, recon))];
        }
        let mut edges = crate::intra::CachedIntraEdges::default();
        let mut ranked: Vec<(f32, LumaIntra)> = self
            .key_luma_candidates(block, source, recon, set, &mut edges)
            .into_iter()
            .map(|luma| {
                let cost = self
                    .rd_best_luma(
                        block,
                        source,
                        recon,
                        &[luma],
                        &mut edges,
                        Self::key_mode_bits,
                    )
                    .0;
                (cost, luma)
            })
            .collect();
        // Stable: ties keep the search's order, so its choice stays first.
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        ranked
    }

    /// Candidate `rank` of the ranking [`CodecBackend::intra_alternatives`]
    /// left for `block`, or `None` without one (the mode search then
    /// chooses). The search's cached levels are another candidate's.
    pub(super) fn ranked_key_luma(&mut self, block: &Block, rank: u8) -> Option<LumaIntra> {
        // A ranking is a key frame's: a later frame's block at the same
        // place must not read it.
        let (ranked_block, ranking) = self
            .scratch
            .key_luma_ranking
            .as_ref()
            .filter(|_| self.kind == FrameKind::Key)?;
        let luma = ranking
            .get(usize::from(rank))
            .filter(|_| ranked_block == block)?
            .1;
        self.scratch.cached_intra = None;
        Some(luma)
    }

    /// The luma transform type of key-frame intra block `block` predicted
    /// with `luma`: alternative `choice` of [`intra_luma_types`] (0 its own
    /// choice, `av1.keyframe_mode_tx_type`). `DCT_DCT` outside key frames.
    /// With `av1.keyframe_tx_type_search` the alternatives are ranked by
    /// estimated cost ([`Self::rank_key_tx_types`]), so choice 0 is the
    /// estimate's best.
    pub(super) fn key_luma_tx_type(
        &mut self,
        block: &Block,
        luma: LumaIntra,
        choice: u8,
        source: &Picture,
        recon: &mut Picture,
    ) -> Av1TxType {
        if self.kind != FrameKind::Key {
            return Av1TxType::DctDct;
        }
        let tx =
            TxSize::new(block.log2_width, block.log2_height).expect("supported transform size");
        let mode_default = self.params.keyframe_mode_tx_type >= 0.5;
        let mut types = intra_luma_types(tx, luma.mode.symbol(), mode_default);
        // The estimate is written for square transforms.
        if types.len() > 1 && tx.is_square() && self.params.keyframe_tx_type_search >= 0.5 {
            let ranked = match self.params.keyframe_tx_type_ranked.round() as usize {
                0 => types.len(),
                limit => limit.min(types.len()),
            };
            types = match self.scratch.key_tx_ranking {
                Some((b, l, ranking)) if b == *block && l == luma => ranking,
                _ => {
                    let mut ranking =
                        self.rank_key_tx_types(block, luma, &types[..ranked], source, recon);
                    for &kind in &types[ranked..] {
                        ranking.push(kind);
                    }
                    ranking
                }
            };
            self.scratch.key_tx_ranking = Some((*block, luma, types));
        }
        types[usize::from(choice).min(types.len() - 1)]
    }

    /// `types` for the luma of key-frame block `block` predicted with
    /// `luma`, cheapest first by an estimate in the transform domain (as
    /// libaom's and SVT-AV1's intra transform-type searches price them,
    /// without reconstructing): each type's forward transform, quantised
    /// as coded, its coefficient bits with the block's real contexts, and
    /// the prediction error the dequantised coefficients leave
    /// ([`crate::transform::coefficient_gain`]). One prediction and a
    /// forward per type, against a whole leaf coding per type in the leaf
    /// search; none past the first where it quantises to nothing.
    fn rank_key_tx_types(
        &mut self,
        block: &Block,
        luma: LumaIntra,
        types: &[Av1TxType],
        source: &Picture,
        recon: &mut Picture,
    ) -> IntraLumaTypes {
        self.predict_plane(block, PlaneIndex::Y, &Prediction::Intra(luma), recon);
        let sse = self.luma_residual_of(block, source, recon);
        let mut costed = [(0.0, Av1TxType::DctDct); CODED_INTRA_TYPE_COUNT];
        for (i, &kind) in types.iter().enumerate() {
            let (cost, eob) = self.luma_residual_rd(block, luma, kind, sse);
            // The early exit: where the encoder's own choice quantises to
            // nothing, the residual is below the step and the other types
            // are not tried (they would code at best a few levels the
            // first type's λ judged not worth it).
            if eob == 0 && i == 0 {
                return types.iter().copied().collect();
            }
            costed[i] = (cost, kind);
        }
        let costed = &mut costed[..types.len()];
        // Stable: ties keep the encoder's order, its own choice first.
        costed.sort_by(|a, b| a.0.total_cmp(&b.0));
        costed.iter().map(|&(_, kind)| kind).collect()
    }

    /// Put the luma residual of key-frame block `block` (its prediction
    /// already in `recon`) into the scratch residual, row-major at the
    /// block's width; returns its energy.
    fn luma_residual_of(&mut self, block: &Block, source: &Picture, recon: &Picture) -> f64 {
        self.plane_residual_of(block, PlaneIndex::Y, source, recon)
    }

    /// [`Self::luma_residual_of`] for any plane of `block`, row-major at
    /// the plane block's width.
    pub(super) fn plane_residual_of(
        &mut self,
        block: &Block,
        plane: PlaneIndex,
        source: &Picture,
        recon: &Picture,
    ) -> f64 {
        let shift = usize::from(plane != PlaneIndex::Y);
        let (x, y) = ((block.x >> shift) as isize, (block.y >> shift) as isize);
        let (width, height) = (block.width() >> shift, block.height() >> shift);
        let size = BlockSize::new(width, height).expect("an AV1 block size");
        let src = source
            .plane(plane)
            .region(x, y, width, height)
            .expect("blocks lie inside the picture");
        let pred = recon
            .plane(plane)
            .region(x, y, width, height)
            .expect("blocks lie inside the picture");
        self.dsp
            .residual(size, &src, &pred, &mut self.scratch.residual, width);
        f64::from(self.dsp.variance(size, &src, &pred).sse)
    }

    /// The transform-domain RD estimate of coding the scratch residual of
    /// key-frame intra block `block` (energy `sse`, predicted with `luma`)
    /// as one `kind` transform: forward, quantised as coded, its
    /// coefficient bits with the block's real contexts, and the error the
    /// dequantised coefficients leave ([`crate::transform::coefficient_gain`]),
    /// as libaom's and SVT-AV1's intra searches price them. Returns the cost
    /// and the end of block.
    fn luma_residual_rd(
        &mut self,
        block: &Block,
        luma: LumaIntra,
        kind: Av1TxType,
        sse: f64,
    ) -> (f64, usize) {
        self.plane_residual_rd(block, PlaneIndex::Y, luma.intra_dir(), kind, sse)
    }

    /// [`Self::luma_residual_rd`] for any plane of `block`: the scratch
    /// residual ([`Self::plane_residual_of`]) coded as one `kind`
    /// transform of the plane block, under the intra direction `dir`.
    pub(super) fn plane_residual_rd(
        &mut self,
        block: &Block,
        plane: PlaneIndex,
        dir: usize,
        kind: Av1TxType,
        sse: f64,
    ) -> (f64, usize) {
        let shift = u8::from(plane != PlaneIndex::Y);
        let tx = TxSize::new(block.log2_width - shift, block.log2_height - shift)
            .expect("supported transform size");
        let width = block.width() >> shift;
        let coded_area = tx.coded_area();
        let plane_type = if plane == PlaneIndex::Y {
            PlaneType::Luma
        } else {
            PlaneType::Chroma
        };
        let p = plane as usize;
        let (above, left) = self.context_slices(p, Self::plane_units(block, p));
        let ctx = TxbContext::derive(plane_type, true, above, left);
        let quantizer = self.plane_quantizer(plane, tx);
        let lambda = f64::from(self.lambda());
        let scratch = &mut self.scratch;
        if scratch.original_coefficients.is_empty() {
            scratch.original_coefficients.resize(MAX_CODED_AREA, 0);
        }
        let policy = ForwardPolicy::default();
        let original = &mut scratch.original_coefficients[..coded_area];
        // The plane's own levels: an estimate made after luma is coded
        // (chroma's) must not overwrite the luma levels still to be written.
        let levels = &mut scratch.levels[p][..coded_area];
        forward_with(
            &self.dsp,
            policy,
            tx,
            kind,
            &scratch.residual,
            width,
            original,
        );
        let matrix = quantizer_matrix(self.frame_qm, plane, tx, kind, self.block_q_idx == 0);
        let nonzero =
            quantize_coded_from_qm(&self.dsp, policy, tx, original, &quantizer, matrix, levels);
        let eob = quantized_eob(&self.dsp, tx, levels, nonzero, policy);
        let syntax = TypeSyntax::Intra { dir, kind };
        let bits = self
            .cdfs
            .coeff
            .cost(tx, plane_type, syntax, ctx, levels, eob);
        let gain = if eob == 0 {
            0.0
        } else {
            let dequant = &mut scratch.dequant[..coded_area];
            dequantize_qm(&self.dsp, levels, &quantizer, matrix, dequant);
            crate::transform::coefficient_gain(&self.dsp, tx, original, dequant)
        };
        ((sse - gain).max(0.0) + lambda * f64::from(bits), eob)
    }

    /// The speed rungs' key-frame luma mode (`av1.keyframe_satd_modes`).
    /// Blocks above `av1.keyframe_rank_max_log2`, and those DC already
    /// predicts within `av1.keyframe_flat_gate` per sample, stay DC
    /// ([`nc_encoder::prediction_settles`]); otherwise `keyframe_satd_modes`' set and the
    /// allowed directions (with `av1.keyframe_directions` below eight, the
    /// likeliest by the source block's gradient orientation, as libaom prunes
    /// directional modes by a histogram of oriented gradients)
    /// (`av1.keyframe_directional`, `av1.keyframe_directions`) ranked by
    /// prediction SATD plus √λ · mode bits in the engine's
    /// [`shortlist_intra`], the best `av1.keyframe_model_candidates` of them
    /// again by modelled RD cost ([`Self::key_intra_model_cost`]); the best
    /// `av1.keyframe_intra_rd_candidates` are transform-costed, a single one
    /// is taken as it is. No coefficient walk unless more than one candidate
    /// is kept, against one per mode in [`Self::choose_key_intra_mode`]'s
    /// full search.
    fn choose_key_intra_by_satd(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
    ) -> LumaIntra {
        if f32::from(block.log2_size()) > self.params.keyframe_rank_max_log2.round() {
            return LumaIntra::DC;
        }
        let gate = FlatGate {
            sse_per_pixel: self.params.keyframe_flat_gate,
            size_scale: self.params.keyframe_flat_gate_size_scale,
        };
        if gate.is_on() {
            let dc_sse = self.intra_prediction_sse(block, source, recon, LumaIntra::DC);
            if gate.settles(dc_sse, block.size() * block.size(), block.log2_size()) {
                return LumaIntra::DC;
            }
        }
        // 1 is DC alone, 2 and 3 the engine's growing sets, 4 its core set.
        let set = if self.params.keyframe_satd_modes >= 3.5 {
            IntraModeSet::Core
        } else {
            IntraModeSet::from_param(self.params.keyframe_satd_modes - 1.0)
        };
        let directional = self.params.keyframe_directional >= 0.5;
        let pool: Vec<LumaIntra> = set
            .modes()
            .iter()
            .copied()
            .chain(self.key_directions(block, source, directional))
            .map(LumaIntra::plain)
            .collect();
        let keep = self.params.keyframe_intra_rd_candidates.round().max(1.0) as usize;
        let modelled = self.params.keyframe_model_candidates.round() as usize;
        let mut edges = crate::intra::CachedIntraEdges::default();
        let this = &*self;
        let by_satd = shortlist_intra(std::iter::empty(), pool, modelled.max(keep), |luma| {
            this.key_intra_satd_cost_cached(block, source, recon, luma, &mut edges)
        });
        let winners = if modelled > keep {
            shortlist_intra(std::iter::empty(), by_satd, keep, |luma| {
                self.key_intra_model_cost(block, source, recon, luma, &mut edges)
            })
        } else {
            by_satd
        };
        match winners.as_slice() {
            [only] => *only,
            _ => {
                self.rd_best_luma(
                    block,
                    source,
                    recon,
                    &winners,
                    &mut edges,
                    Self::key_mode_bits,
                )
                .1
            }
        }
    }

    /// The cheapest of `candidates` for the luma of intra `block` and its
    /// cost: each prediction costed by [`Self::residual_rd_cost`] plus λ ·
    /// its `mode_bits`. The winner's levels are cached for `code_plane`.
    pub(super) fn rd_best_luma(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        candidates: &[LumaIntra],
        edges: &mut crate::intra::CachedIntraEdges,
        mode_bits: impl Fn(&Self, &Block, LumaIntra) -> f32,
    ) -> (f32, LumaIntra) {
        let lambda = self.lambda() * self.params.intra_rate_scale;
        let tx = TxSize::from_log2(block.log2_size()).expect("supported transform size");
        let mut best = (f32::INFINITY, LumaIntra::DC);
        for &luma in candidates {
            self.predict_square_luma_intra_cached(block, luma, recon, edges);
            let n = block.size();
            let size = BlockSize::new(n, n).expect("intra blocks are kernel sizes");
            let src = source
                .plane(PlaneIndex::Y)
                .region(block.x as isize, block.y as isize, n, n)
                .expect("block inside source");
            let pred = recon
                .plane(PlaneIndex::Y)
                .region(block.x as isize, block.y as isize, n, n)
                .expect("block inside reconstruction");
            self.dsp
                .residual(size, &src, &pred, &mut self.scratch.residual, n);
            let sse = u64::from(self.dsp.variance(size, &src, &pred).sse);
            let (coefficient_cost, nonzero) =
                self.residual_rd_cost(tx, PlaneIndex::Y, false, luma.intra_dir(), sse);
            let cost = coefficient_cost + lambda * mode_bits(self, block, luma);
            if cost < best.0 {
                best = (cost, luma);
                // `code_plane` reuses the winner's levels instead of
                // transforming and quantising the same residual again.
                let coded = tx.coded_size();
                let originals = self.trial_coefficients_reusable();
                let scratch = &mut self.scratch;
                scratch.intra_levels[..coded * coded]
                    .copy_from_slice(&scratch.levels[0][..coded * coded]);
                if originals {
                    scratch.intra_originals[..coded * coded]
                        .copy_from_slice(&scratch.original_coefficients[..coded * coded]);
                }
                scratch.cached_intra = Some(CachedIntraLevels {
                    block: *block,
                    mode: Some(luma),
                    nonzero,
                    originals,
                });
            }
        }
        best
    }

    /// The fuller key-frame set's extra candidates worth transform costing
    /// (SVT M8-M10 key frames): oblique directions
    /// (`av1.keyframe_directional`), angle deltas around the best direction
    /// (`av1.keyframe_angle_deltas`) and filter intra
    /// (`av1.keyframe_filter_intra`), ranked by prediction SATD plus
    /// √λ · mode bits (as AV2 ranks its full set), best
    /// `av1.keyframe_intra_rd_candidates` first. Candidates already in
    /// `base` are left out. Empty when every tool is off.
    fn key_intra_shortlist(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        base: &[IntraMode],
        edges: &mut crate::intra::CachedIntraEdges,
    ) -> Vec<LumaIntra> {
        let directional = self.params.keyframe_directional >= 0.5;
        let delta_search = AngleDeltaSearch::from_param(self.params.keyframe_angle_deltas);
        let filter = self.codes_filter_intra(block, IntraMode::Dc);
        if !directional && delta_search == AngleDeltaSearch::Off && !filter {
            return Vec::new();
        }
        let mut ranked: Vec<(f32, LumaIntra)> = Vec::new();
        let mut score = |this: &mut Self, luma: LumaIntra| {
            let cost = this.key_intra_satd_cost_cached(block, source, recon, luma, edges);
            ranked.push((cost, luma));
            cost
        };
        // The directions the search allows (the likeliest
        // `av1.keyframe_directions` by gradient orientation), nominal angles
        // first: the best of them anchors the delta search.
        let mut best_direction = (f32::INFINITY, IntraMode::Vertical);
        for mode in self.key_directions(block, source, directional) {
            let cost = score(self, LumaIntra::plain(mode));
            if cost < best_direction.0 {
                best_direction = (cost, mode);
            }
        }
        let (nominal_cost, direction) = best_direction;
        let mut try_delta = |this: &mut Self, angle_delta: i8| {
            score(
                this,
                LumaIntra {
                    angle_delta,
                    ..LumaIntra::plain(direction)
                },
            )
        };
        delta_search.run(nominal_cost, MAX_ANGLE_DELTA, |delta| {
            try_delta(self, delta)
        });
        if filter {
            for mode in FilterIntraMode::ALL {
                score(
                    self,
                    LumaIntra {
                        filter: Some(mode),
                        ..LumaIntra::DC
                    },
                );
            }
        }
        let in_base =
            |luma: &LumaIntra| *luma == LumaIntra::plain(luma.mode) && base.contains(&luma.mode);
        ranked.retain(|(_, luma)| !in_base(luma));
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        let keep = self.params.keyframe_intra_rd_candidates.round().max(1.0) as usize;
        ranked
            .into_iter()
            .take(keep)
            .map(|(_, luma)| luma)
            .collect()
    }

    /// The directional modes the key search predicts: vertical and
    /// horizontal, plus the oblique ones with `directional`; with
    /// `av1.keyframe_directions` below 8 only the likeliest that many of the
    /// eight by the source block's gradient orientation (the shared
    /// engine's [`directions_by_orientation`]).
    fn key_directions(&self, block: &Block, source: &Picture, directional: bool) -> Vec<IntraMode> {
        let allowed = |mode: &IntraMode| {
            directional || matches!(mode, IntraMode::Vertical | IntraMode::Horizontal)
        };
        let limit = self.params.keyframe_directions.round() as usize;
        let all_directions = IntraMode::OBLIQUE.len() + 2;
        if limit >= all_directions {
            return [IntraMode::Vertical, IntraMode::Horizontal]
                .into_iter()
                .chain(IntraMode::OBLIQUE)
                .filter(allowed)
                .collect();
        }
        let n = block.size();
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside source");
        directions_by_orientation(&src)
            .into_iter()
            .filter(allowed)
            .take(limit)
            .collect()
    }

    /// Prediction SATD of `luma` on the block plus √λ · its mode bits (the
    /// prediction is written into `recon`, which coding overwrites).
    fn key_intra_satd_cost_cached(
        &self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        luma: LumaIntra,
        edges: &mut crate::intra::CachedIntraEdges,
    ) -> f32 {
        let bit_cost = (self.lambda() * self.params.intra_rate_scale).sqrt();
        self.intra_prediction_satd_cached(block, source, recon, luma, edges)
            + bit_cost * self.key_mode_bits(block, luma)
    }

    /// Modelled RD cost of `luma` on the block: its residual transformed and
    /// quantised as coding would, the coefficient bits estimated from the
    /// levels ([`KEY_LEVEL_RATE`]) instead of walked, plus λ · its mode bits
    /// (the prediction is written into `recon`, which coding overwrites).
    fn key_intra_model_cost(
        &mut self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        luma: LumaIntra,
        edges: &mut crate::intra::CachedIntraEdges,
    ) -> f32 {
        self.predict_square_luma_intra_cached(block, luma, recon, edges);
        let n = block.size();
        let size = BlockSize::new(n, n).expect("intra blocks are kernel sizes");
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside source");
        let pred = recon
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside reconstruction");
        self.dsp
            .residual(size, &src, &pred, &mut self.scratch.residual, n);
        let sse = u64::from(self.dsp.variance(size, &src, &pred).sse);
        let tx = TxSize::from_log2(block.log2_size()).expect("supported transform size");
        let (residual, _) = self.residual_cost(
            tx,
            PlaneIndex::Y,
            false,
            luma.intra_dir(),
            sse,
            CoefficientRate::Modelled,
            None,
        );
        residual + self.lambda() * self.params.intra_rate_scale * self.key_mode_bits(block, luma)
    }

    /// Luma SSE of `luma`'s prediction of the block (the prediction is
    /// written into `recon`, which coding overwrites).
    fn intra_prediction_sse(
        &self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        luma: LumaIntra,
    ) -> u64 {
        self.measure_intra_prediction(block, source, recon, luma, |dsp, size, src, pred| {
            u64::from(dsp.variance(size, src, pred).sse)
        })
    }

    /// Prediction SATD of `luma` on the block using cached intra edges (the
    /// prediction is written into `recon`, which coding overwrites).
    pub(super) fn intra_prediction_satd_cached(
        &self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        luma: LumaIntra,
        edges: &mut crate::intra::CachedIntraEdges,
    ) -> f32 {
        self.predict_square_luma_intra_cached(block, luma, recon, edges);
        let n = block.size();
        let size = BlockSize::new(n, n).expect("intra blocks are kernel sizes");
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside source");
        let pred = recon
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside reconstruction");
        self.dsp.satd(size, &src, &pred) as f32
    }

    /// Predict square luma intra `luma` for `block` into `recon`, reusing
    /// `edges` across all candidate modes evaluated on the same block.
    fn predict_square_luma_intra_cached(
        &self,
        block: &Block,
        luma: LumaIntra,
        recon: &mut Picture,
        edges: &mut crate::intra::CachedIntraEdges,
    ) {
        let (x, y, n) = (block.x, block.y, block.size());
        if luma == LumaIntra::DC {
            let value = dc_value(recon.plane(PlaneIndex::Y), x, y, n, y > 0, x > 0);
            recon
                .plane_mut(PlaneIndex::Y)
                .region_mut(x as isize, y as isize, n, n)
                .expect("blocks lie inside the picture")
                .fill(value);
            return;
        }
        let cached = edges.get(luma, recon.plane(PlaneIndex::Y), x, y, n);
        let mut dst = recon
            .plane_mut(PlaneIndex::Y)
            .region_mut(x as isize, y as isize, n, n)
            .expect("blocks lie inside the picture");
        luma.predict(&self.dsp, cached, &mut dst);
    }

    /// `measure` of the block's source luma against `luma`'s prediction,
    /// written into `recon` (which coding overwrites).
    fn measure_intra_prediction<R>(
        &self,
        block: &Block,
        source: &Picture,
        recon: &mut Picture,
        luma: LumaIntra,
        measure: impl FnOnce(&Dsp, BlockSize, &PlaneView<'_>, &PlaneView<'_>) -> R,
    ) -> R {
        self.predict_plane(block, PlaneIndex::Y, &Prediction::Intra(luma), recon);
        let n = block.size();
        let size = BlockSize::new(n, n).expect("intra blocks are kernel sizes");
        let src = source
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside source");
        let pred = recon
            .plane(PlaneIndex::Y)
            .region(block.x as isize, block.y as isize, n, n)
            .expect("block inside reconstruction");
        measure(&self.dsp, size, &src, &pred)
    }

    /// Key-frame luma mode bits: `y_mode`, its angle delta, `uv_mode` DC
    /// under it and the filter intra syntax.
    fn key_mode_bits(&self, block: &Block, luma: LumaIntra) -> f32 {
        let (above, left) = self.key_mode_context(block);
        self.cdfs.kf_y_mode[above][left].bits(luma.mode.symbol())
            + self.luma_mode_tail_bits(block, luma)
    }

    /// The bits that follow an intra block's `y_mode` in key and inter
    /// frames alike: `uv_mode` DC under it, the angle delta and the filter
    /// intra syntax.
    pub(super) fn luma_mode_tail_bits(&self, block: &Block, luma: LumaIntra) -> f32 {
        let (cfl, _) = uv_mode_alphabet(block);
        let mut bits = self.cdfs.uv_mode[cfl][luma.mode.symbol()].bits(UV_DC_PRED);
        if let Some(ctx) = luma.mode.angle_context() {
            bits += self.cdfs.angle_delta[ctx].bits(luma.angle_delta_symbol());
        }
        if self.codes_filter_intra(block, luma.mode) {
            let ctx = filter_intra_size_context(block.log2_width, block.log2_height);
            bits += self.cdfs.filter_intra[ctx].bits(usize::from(luma.filter.is_some()));
            if let Some(filter) = luma.filter {
                bits += self.cdfs.filter_intra_mode.bits(filter.symbol());
            }
        }
        bits
    }
}
