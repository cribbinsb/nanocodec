//! Coding units: leaves and splits of the coding tree, inter syntax, the
//! residual's transform search and dependent quantisation, prediction
//! placement and luma reconstruction.

use super::VvcBackend;
use super::references::{CachedMotion, PRIMARY_REF_IDX, merge_position};
use crate::coding_tree::{Allowed, TreeSplit};
use crate::motion::{Motion, Mv16};
use crate::{VvcParams, recon, syntax, transform_tree};
use nc_common::{Picture, PlaneIndex, Source};
use nc_encoder::{Block, Mv, PredictionMode};

/// The encoder's forward rounding offsets, in 1/512 of a step.
#[derive(Debug, Clone, Copy)]
pub(super) struct Rounding {
    intra: i32,
    /// Luma, chroma.
    inter: [i32; 2],
}

impl Rounding {
    /// The rounding offsets `params` set.
    pub(super) fn of(params: &VvcParams) -> Self {
        Self {
            intra: params.intra_rounding.round() as i32,
            inter: [
                params.inter_rounding.round() as i32,
                params.chroma_inter_rounding.round() as i32,
            ],
        }
    }
}

/// An intra CU's modes, and its luma where sub-partitions have already coded
/// it.
#[derive(Debug)]
pub(super) struct IntraCoding {
    pub(super) mode: u8,
    pub(super) chroma_mode: u8,
    pub(super) isp: Option<(crate::isp::Split, Vec<i32>)>,
}

impl IntraCoding {
    /// An inter CU's.
    pub(super) const NONE: Self = Self {
        mode: crate::intra::DC,
        chroma_mode: crate::intra::DC,
        isp: None,
    };
}

impl VvcBackend {
    /// Code CU `block` with its `motion` (inter), predicted from
    /// `references` (the preceding and, for a pair, the following picture),
    /// or its `intra` modes: every plane's prediction, residual and
    /// reconstruction, then its record for the slice data.
    pub(super) fn code_cu(
        &mut self,
        block: &Block,
        (motion, intra): (Option<Motion>, IntraCoding),
        (source, references): (&Source<'_>, [Option<&Picture>; 2]),
        reconstruction: &mut Picture,
    ) {
        let IntraCoding {
            mode: intra_mode,
            mut chroma_mode,
            mut isp,
        } = intra;
        let split = isp.as_ref().map(|&(split, _)| split);
        let mut levels: [Vec<i32>; 3] = Default::default();
        let max_tb_log2 = self.tools.max_tb_log2();
        let count = transform_tree::count(block, max_tb_log2);
        let quantizers = self.quantizers();
        let mut unit_prediction = std::mem::take(&mut self.unit_prediction);
        let lambdas = [self.lambda, quantizers.chroma_lambda(self.lambda)];
        let (mut mts, mut lfnst) = (0, 0);
        let intra_direction = motion.is_none().then_some(intra_mode);
        let search = self.transform_search(block, intra_direction);
        for plane in PlaneIndex::ALL {
            if plane == PlaneIndex::Y
                && let Some((_, luma)) = isp.take()
            {
                levels[0] = luma;
                continue;
            }
            if plane == PlaneIndex::U && motion.is_none() {
                let modes = (crate::mip::as_direction(intra_mode), chroma_mode);
                chroma_mode = self.choose_cclm(source, reconstruction, block, modes);
            }
            let shift = usize::from(plane != PlaneIndex::Y);
            let mut buffer = std::mem::take(&mut self.inter_predictions[plane as usize]);
            let inter_prediction = motion.map(|motion| {
                self.inter_prediction(block, &motion, plane, references, &mut buffer);
                &buffer
            });
            let mut quant = quantizers.plane(plane, motion.is_none());
            quant.lfnst_zero_out = plane != PlaneIndex::Y && lfnst != 0;
            // Implicit MTS leaves a MIP CU the DCT-II (§8.7.4.1).
            if crate::mip::Mip::of(intra_mode).is_some() && motion.is_none() {
                quant.transform = crate::mts::Selection::Dct2;
            }
            let searched = plane == PlaneIndex::Y && (search.mts || search.lfnst);
            let direction = [intra_mode, chroma_mode][shift];
            for (index, tu) in transform_tree::units(block, max_tb_log2).enumerate() {
                let prediction = match &inter_prediction {
                    Some(prediction) if tu == *block => prediction,
                    Some(prediction) => {
                        transform_tree::extract(
                            prediction,
                            block,
                            &tu,
                            shift,
                            &mut unit_prediction,
                        );
                        &unit_prediction
                    }
                    None => {
                        let unit = (&tu, block);
                        let mode = (plane, direction);
                        self.intra_prediction(reconstruction, unit, mode, &mut unit_prediction);
                        &unit_prediction
                    }
                };
                let unit = (tu.x >> shift, tu.y >> shift, tu.width() >> shift);
                let (level, unit_mts, unit_lfnst) = self.code_unit(
                    (source, reconstruction),
                    (block, plane, intra_direction, searched.then_some(search)),
                    (unit, prediction),
                    (quant, lambdas),
                );
                mts = mts.max(unit_mts);
                lfnst = lfnst.max(unit_lfnst);
                transform_tree::place(&mut levels[plane as usize], count, index, level);
            }
            self.inter_predictions[plane as usize] = buffer;
        }
        self.unit_prediction = unit_prediction;
        let residual =
            transform_tree::coded_units(block, split, &levels, self.tools.max_tb_log2()).any();
        let qp_delta = self.end_block_qp(block, residual);
        self.push_leaf(
            block,
            motion,
            levels,
            (intra_mode, chroma_mode, split),
            qp_delta,
            (mts, lfnst),
        );
        self.forget_predictors();
        self.repeat_block = None;
        // The next CU's decision starts from the previous picture.
        self.active_ref = PRIMARY_REF_IDX;
    }

    /// Record coded CU `block` (its `levels` and directions) for the slice
    /// data and in the neighbour grid.
    pub(super) fn push_leaf(
        &mut self,
        block: &Block,
        motion: Option<Motion>,
        levels: [Vec<i32>; 3],
        (intra_mode, chroma_mode, isp): (u8, u8, Option<crate::isp::Split>),
        qp_delta: Option<i32>,
        (mts, lfnst): (u8, u8),
    ) {
        let p = self.predictors(block);
        let ref_idx = self.active_ref;
        let inter = motion.map(|motion| syntax::Inter {
            motion,
            ref_idx,
            syntax: match motion {
                Motion::Pair(mvs) => self.pair_syntax(block, mvs).0,
                Motion::Vector(_) | Motion::Affine(_) => {
                    self.inter_syntax(block, &p, motion, ref_idx)
                }
            },
        });
        let coded = transform_tree::coded_units(block, isp, &levels, self.tools.max_tb_log2());
        let merged = inter.is_some_and(|i| {
            matches!(
                i.syntax,
                syntax::InterSyntax::Merge(_) | syntax::InterSyntax::SubblockMerge(_)
            )
        });
        let skip = merged && !coded.any();
        // The kept coding's facts, from the CU's motion (one vector into
        // reference 0, the primary; an affine model is not a translation,
        // a pair not one vector)
        // and its transform units' coded planes.
        let units = coded.as_slice();
        let kept = nc_encoder::KeptLeaf {
            inter: motion.as_ref().map(|motion| match motion {
                Motion::Vector(mv) => nc_encoder::KeptInter {
                    primary: ref_idx == 0,
                    mv: kept_engine_mv(*mv),
                },
                Motion::Affine(model) => nc_encoder::KeptInter {
                    primary: false,
                    mv: kept_engine_mv(model.cp[0]),
                },
                Motion::Pair([mv, _]) => nc_encoder::KeptInter {
                    primary: false,
                    mv: kept_engine_mv(*mv),
                },
            }),
            luma_residual: units.iter().any(|(_, planes)| planes[0]),
            chroma_residual: units.iter().any(|(_, planes)| planes[1] || planes[2]),
        };
        self.kept_leaf = Some(((block.x, block.y), kept));
        self.items.push(syntax::Item::Leaf {
            contexts: p.contexts(),
            coding: syntax::Coding {
                inter,
                cu: *block,
                levels,
                skip,
                intra_mode,
                chroma_mode,
                isp,
                qp_delta,
                mts,
                lfnst,
            },
        });
        self.motion
            .record(block, motion.as_ref(), ref_idx, skip, intra_mode, &coded);
    }

    /// The cheapest signalling of inter CU motion `motion` into reference
    /// `ref_idx` given the CU's predictors `p`: a merge candidate equal to
    /// it, else AMVP.
    fn inter_syntax(
        &self,
        block: &Block,
        p: &crate::motion::Predictors,
        motion: Motion,
        ref_idx: u8,
    ) -> syntax::InterSyntax {
        match motion {
            Motion::Vector(mv) => {
                debug_assert_eq!(p.amvp_ref, ref_idx);
                if let Some(index) = merge_position(p, mv) {
                    return syntax::InterSyntax::Merge(index);
                }
                let amvp = &p.amvp;
                let (amvr, mvp, _) = self.amvp_rates.vector_coding(amvp, mv);
                syntax::InterSyntax::Amvp {
                    mvp,
                    amvr,
                    mvd: syntax::mvd_of(mv, amvp[amvr as usize][mvp], amvr),
                }
            }
            Motion::Pair(_) => unreachable!("a pair's syntax is `pair_syntax`"),
            Motion::Affine(model) => {
                if let Some(index) = self.subblock_merge_position(block, &model) {
                    return syntax::InterSyntax::SubblockMerge(index);
                }
                let preds = crate::affine_candidates::amvp_list(&self.motion, block, model.six);
                let (mvp, mvd, _) = self.amvp_rates.affine_coding(&preds, &model);
                syntax::InterSyntax::AffineAmvp { mvp, mvd }
            }
        }
    }

    /// Quantise one transform unit of `plane` at `(x, y)` against its
    /// `prediction` (trellis at the plane's λ when on) and store its
    /// reconstruction; returns its levels (empty, allocating nothing, when
    /// all are zero).
    #[allow(
        clippy::inline_always,
        reason = "the coded-block path: outlined (three callers) it cost 0.3% of a VVC Fast encode (x86 callgrind)"
    )]
    #[inline(always)]
    pub(super) fn reconstruct_unit(
        &mut self,
        source: &Source<'_>,
        reconstruction: &mut Picture,
        plane: PlaneIndex,
        unit: (usize, usize, usize),
        prediction: &[u8],
        (quant, lambdas): (recon::Quant, [f32; 2]),
    ) -> Vec<i32> {
        let search = if self.tools.dep_quant {
            let ch = usize::from(plane != PlaneIndex::Y);
            Some(recon::LevelSearch::Dependent(crate::dep_quant::DepQuant {
                contexts: &self.contexts.coeff,
                ch,
                lambda: self.dep_quant_lambdas(lambdas)[ch],
                fixed_contexts: false,
            }))
        } else if let Some(trellis) = self.trellis.as_mut() {
            trellis
                .for_block(&self.contexts.coeff, plane, self.inter, lambdas)
                .map(recon::LevelSearch::Trellis)
        } else {
            self.rd_trim
                .as_ref()
                .filter(|t| plane == PlaneIndex::Y && t.rules.covers(!self.inter))
                .map(|trim| recon::LevelSearch::RateTrim(trim, f64::from(lambdas[0])))
        };
        let scratch = &mut self.quant_scratch[0];
        let level = recon::quantize_rect(
            &self.dsp, source, plane, unit, prediction, quant, search, scratch,
        );
        let scaling = recon::Scaling {
            qp: quant.qp,
            dependent: self.tools.dep_quant,
            transform: quant.transform,
            secondary: quant.secondary,
        };
        recon::store(
            &self.dsp,
            reconstruction,
            plane,
            unit,
            prediction,
            level,
            scaling,
        );
        let level = level.to_vec();
        if self.drops_residual(
            source,
            reconstruction,
            (plane, unit, prediction),
            &level,
            lambdas,
        ) {
            recon::store(
                &self.dsp,
                reconstruction,
                plane,
                unit,
                prediction,
                &[],
                scaling,
            );
            return Vec::new();
        }
        level
    }

    /// Dependent quantisation's λ by channel (luma, chroma) from the
    /// planes' `lambdas`.
    fn dep_quant_lambdas(&self, lambdas: [f32; 2]) -> [f32; 2] {
        self.dep_quant_search.lambdas(lambdas, !self.inter)
    }

    /// The per-unit keep/drop check (`vvc.unit_zero_rd`): whether P-picture
    /// unit `unit` of `plane`, coded with `levels` into `reconstruction`,
    /// costs more than its `prediction` alone, its coefficient bits priced at
    /// `vvc.unit_zero_rd` times the plane's λ (one bit more for the coded
    /// block flag). The trellis decides levels one at a time and keeps a unit
    /// whose few levels buy less than their bits as a whole (with the
    /// position and flag syntax); a check of the whole unit drops it.
    /// Not with dependent quantisation, whose levels depend on the states of
    /// the levels before them.
    fn drops_residual(
        &self,
        source: &Source<'_>,
        reconstruction: &Picture,
        (plane, (x, y, width), prediction): (PlaneIndex, (usize, usize, usize), &[u8]),
        levels: &[i32],
        lambdas: [f32; 2],
    ) -> bool {
        if self.unit_zero_rd <= 0.0 || !self.inter || self.tools.dep_quant {
            return false;
        }
        // Units with many levels carry real detail and are never worth
        // dropping; counting first spares them the coefficient pricing.
        let nonzero = levels.iter().filter(|&&l| l != 0).count();
        if nonzero == 0 || nonzero as f32 > self.unit_zero_rd_max_levels {
            return false;
        }
        let height = prediction.len() / width;
        let ch = usize::from(plane != PlaneIndex::Y);
        let mut contexts = self.contexts.coeff.clone();
        let mut bits = crate::coeff::BitCost::default();
        crate::coeff::emit_rect(
            &mut bits,
            &mut contexts,
            &self.dsp,
            levels,
            (width, height),
            ch,
        );
        // Intra sub-partition strips one or two samples thin (`vvc.isp_inter`,
        // H.266 §8.4.5.1) have no distortion kernel; they keep their levels.
        let Some(size) = nc_dsp::BlockSize::new(width, height) else {
            return false;
        };
        let original = source.plane(plane).block(x, y, width, height);
        let coded_view = reconstruction
            .plane(plane)
            .region(x as isize, y as isize, width, height)
            .expect("the unit lies inside the picture");
        let coded = self.dsp.variance(size, &original, &coded_view).sse;
        let predicted = nc_common::PlaneView::new(prediction, width, width, height)
            .expect("the prediction covers the unit");
        let uncoded = self.dsp.variance(size, &original, &predicted).sse;
        uncoded as f32 <= coded as f32 + self.unit_zero_rd * lambdas[ch] * (bits.0 + 1.0)
    }

    /// The motion of CU `block` coded in `mode` (none for intra), refined
    /// by the backend's motion choice; notes P-picture intra CUs for the
    /// intra-dense gate.
    pub(super) fn block_motion(
        &mut self,
        block: &Block,
        mode: PredictionMode,
        source: &Source<'_>,
        reference: Option<&Picture>,
    ) -> Option<Motion> {
        match mode {
            PredictionMode::IntraDc => {
                if self.inter {
                    self.inter_intra_search.add(block);
                }
                None
            }
            // A repeat CU copies its reference: no merge or affine search.
            PredictionMode::Inter(mv) if self.repeat_block == Some((block.x, block.y)) => {
                Some(Motion::Vector(Mv16::from_quarter(mv)))
            }
            PredictionMode::Inter(mv) => Some(self.choose_motion(
                block,
                Mv16::from_quarter(mv),
                source,
                reference.expect("inter frame reference"),
            )),
        }
    }

    /// Code transform unit `unit` of `plane` of CU `block` (intra in
    /// direction `intra`, or inter): with the transform searches `search`
    /// when given, else the default transform; a repeat CU's
    /// (`try_static_skip`) is its prediction alone. Returns its levels and
    /// the `mts_idx` and `lfnst_idx` chosen (0 unless searched).
    pub(super) fn code_unit(
        &mut self,
        (source, reconstruction): (&Source<'_>, &mut Picture),
        (block, plane, intra, search): (&Block, PlaneIndex, Option<u8>, Option<TransformSearch>),
        (unit, prediction): ((usize, usize, usize), &[u8]),
        inputs: (recon::Quant, [f32; 2]),
    ) -> (Vec<i32>, u8, u8) {
        if self.repeat_block == Some((block.x, block.y)) {
            let level = self.place_prediction_only(reconstruction, plane, unit, prediction);
            return (level, 0, 0);
        }
        if let Some(search) = search {
            let pictures = (source, reconstruction);
            self.reconstruct_luma(pictures, (block, intra, search), unit, prediction, inputs)
        } else {
            let level =
                self.reconstruct_unit(source, reconstruction, plane, unit, prediction, inputs);
            (level, 0, 0)
        }
    }

    /// The transform choices the luma of CU `block` (intra in luma mode
    /// `intra`, or inter) searches.
    pub(super) fn transform_search(&self, block: &Block, intra: Option<u8>) -> TransformSearch {
        let mip = intra.is_some_and(|mode| crate::mip::Mip::of(mode).is_some());
        TransformSearch {
            mts: self
                .mts_search
                .tries(self.tools.mts, intra.is_some(), block),
            lfnst: self.tools.lfnst && intra.is_some() && crate::lfnst::tries(block, mip),
        }
    }

    /// A repeat CU's transform unit `unit` of `plane`: its prediction as
    /// the reconstruction, no levels (empty: an all-zero unit, as
    /// `transform_tree::place` takes it).
    fn place_prediction_only(
        &self,
        reconstruction: &mut Picture,
        plane: PlaneIndex,
        (x, y, width): (usize, usize, usize),
        prediction: &[u8],
    ) -> Vec<i32> {
        let height = prediction.len() / width;
        let mut view = reconstruction
            .plane_mut(plane)
            .region_mut(x as isize, y as isize, width, height)
            .expect("a transform unit lies inside the coded picture");
        let stride = view.stride();
        self.dsp.block_copies().copy_rect(
            prediction,
            width,
            view.data_mut(),
            stride,
            (width, height),
            false,
        );
        Vec::new()
    }

    /// [`Self::reconstruct_unit`] of luma transform unit `unit` of CU
    /// `block` (intra in direction `intra`, or inter) with the `mts_idx`
    /// [`Self::choose_mts`] picks, else the `lfnst_idx` `lfnst::choose`
    /// picks, as `search` tries them; returns the levels and both indices.
    /// The coded block's level search (trellis) may leave levels that
    /// cannot signal an index (only a DC level): the unit is then coded
    /// with its default transform.
    // Kept out of `encode_block`, whose loop codes every other unit.
    #[inline(never)]
    fn reconstruct_luma(
        &mut self,
        (source, reconstruction): (&Source<'_>, &mut Picture),
        (block, direction, search): (&Block, Option<u8>, TransformSearch),
        unit: (usize, usize, usize),
        prediction: &[u8],
        (quant, lambdas): (recon::Quant, [f32; 2]),
    ) -> (Vec<i32>, u8, u8) {
        let intra = direction.is_some();
        let mut code = |backend: &mut Self, quant| {
            backend.reconstruct_unit(
                source,
                reconstruction,
                PlaneIndex::Y,
                unit,
                prediction,
                (quant, lambdas),
            )
        };
        // The default transform first: most blocks keep it, and its coded
        // levels decide whether the others are tried at all.
        let mut level = code(self, quant);
        let nonzero = level.iter().filter(|&&v| v != 0).count();
        if search.mts && nonzero >= self.mts_search.min_levels {
            let index = self.choose_mts(source, block, intra, prediction, quant);
            if index == 0 {
                return (level, 0, 0);
            }
            let chosen = recon::Quant {
                transform: crate::mts::luma(self.tools.mts, intra, false, index),
                ..quant
            };
            level = code(self, chosen);
            if crate::mts::signalled(self.tools.mts, intra, block, &level) {
                return (level, index, 0);
            }
            level = code(self, quant);
        }
        let Some(direction) = direction.filter(|_| search.lfnst) else {
            return (level, 0, 0);
        };
        if nonzero < self.lfnst_search.min_levels {
            return (level, 0, 0);
        }
        let candidate = crate::mts::Candidate {
            source,
            cu: block,
            intra,
            prediction,
            quant,
            lambda: self.lambda * self.lfnst_search.lambda_scale,
        };
        let scratch = &mut self.quant_scratch[0];
        // A MIP CU takes planar's kernel set (§8.7.4.2).
        let direction = crate::mip::as_direction(direction);
        let index = crate::lfnst::choose(&self.dsp, &candidate, direction, &self.contexts, scratch);
        if index == 0 {
            return (level, 0, 0);
        }
        let size = (block.width(), block.height());
        let chosen = recon::Quant {
            transform: crate::mts::Selection::Dct2,
            secondary: crate::lfnst::transform(index, direction, size),
            ..quant
        };
        let coded = code(self, chosen);
        if crate::lfnst::codes_alone(&coded, size) {
            return (coded, 0, index);
        }
        (code(self, quant), 0, 0)
    }

    /// The allowed splits of quadtree node `node` in this slice and their
    /// contexts (§6.4, §9.3.4.2.2).
    pub(super) fn split_choices(
        &self,
        node: &Block,
    ) -> (Allowed, crate::coding_tree::SplitContexts) {
        let node = crate::coding_tree::Node {
            block: *node,
            mtt_depth: 0,
        };
        let limits = self.geometry.partitioning.slice(self.inter);
        let picture = (self.geometry.coded_width, self.geometry.coded_height);
        let allowed = Allowed::of(&node, limits, picture);
        (allowed, self.motion.split_contexts(&node, allowed))
    }

    /// Record quadtree node `node`'s `split` for the slice data. The leaves
    /// of a shape code no split (one multi-type tree level at most).
    pub(super) fn push_split(&mut self, node: &Block, split: TreeSplit) {
        let (allowed, contexts) = self.split_choices(node);
        assert!(allowed.permits(split), "{split:?} at {node:?}");
        if allowed.signals() {
            self.items.push(syntax::Item::Split {
                allowed,
                contexts,
                split,
            });
        }
    }

    /// Copy the engine's cached luma prediction of `block` at `motion`
    /// into `out` if there is one; the cache is consumed either way.
    pub(super) fn take_cached_luma(
        &mut self,
        block: &Block,
        motion: CachedMotion,
        out: &mut [u8],
    ) -> bool {
        let hit = self.cached_luma.take() == Some((*block, motion));
        if hit {
            out.copy_from_slice(&self.cached_luma_samples);
        }
        hit
    }

    /// The current picture's forward quantisers.
    pub(super) fn quantizers(&self) -> recon::Quantizers {
        let mut quantizers = recon::Quantizers {
            qp: [self.qp, self.slice_chroma_qp.map(self.qp)],
            intra_rounding: self.rounding.intra,
            inter_rounding: self.rounding.inter,
            inter_zero_bound_percent: self.inter_zero_bound_percent,
            inter_zero_texture_percent: self.inter_zero_texture_percent,
            shave_gap: self.shave_gap,
            forward: self.forward,
            intra_luma: crate::mts::luma(self.tools.mts, true, false, 0),
            decide_dependent: None,
            headroom_step: self.headroom_step,
            chroma_lambda_scale: self.chroma_lambda_scales.at(self.qp),
        };
        if self.tools.dep_quant && self.dep_quant_search.decide {
            let lambdas = [self.lambda, quantizers.chroma_lambda(self.lambda)];
            quantizers.decide_dependent = Some(self.dep_quant_lambdas(lambdas));
        }
        quantizers
    }
}

/// Which transform choices a CU's luma searches.
#[derive(Debug, Clone, Copy)]
pub(super) struct TransformSearch {
    /// `mts_idx` (`vvc.mts_*`).
    pub(super) mts: bool,
    /// `lfnst_idx` (`vvc.lfnst_*`).
    pub(super) lfnst: bool,
}

/// A coded VVC vector (1/16 samples) in engine quarter samples for
/// [`nc_encoder::KeptInter::mv`]: a finer component rounds away from zero,
/// so a vector off zero is never reported as zero.
fn kept_engine_mv(mv: Mv16) -> Mv {
    const PER_QUARTER: i32 = 4;
    let quarter = |v: i32| {
        let magnitude = (v.abs() + PER_QUARTER - 1) / PER_QUARTER;
        i16::try_from(v.signum() * magnitude).unwrap_or(if v < 0 { i16::MIN } else { i16::MAX })
    };
    Mv {
        x: quarter(mv.x),
        y: quarter(mv.y),
    }
}
