//! Inter coding units: uni- and bi-predicted prediction, the early merge
//! chroma check, the inter residual's transform units, and the motion-vector
//! difference's bits.

use super::references::Predictors;
use super::residual::{
    TuPositions, chroma_quadrants, coarse_energy, copy_square, plane_area, plane_rect,
    transform_units,
};
use super::{HevcBackend, Predicted, Quantisation};
use crate::grid::Cell;
use crate::inter::{Component, predict_bi_into, predict_chroma, predict_luma, predict_samples};
use crate::mvpred::{ListMotion, Motion};
use crate::scan::ScanKind;
use crate::syntax::{
    AmvpList, CuKind, MVD_EG_ORDER, PlaneResidual, TransformUnit, TransformUnits, UnitMotion,
};
use crate::transform::forward_bound;
use nc_common::{Picture, PlaneIndex, PlaneView, PlaneViewMut, Source};
use nc_dsp::{BlockSize, Dsp};
use nc_encoder::{Block, Mv};

/// A confidence hint belongs to exactly one integer merge prediction.
#[derive(Debug, Clone, Copy)]
pub(super) struct EarlyMergeHint {
    pub(super) frame_index: u64,
    pub(super) block: Block,
    pub(super) motion: Motion,
    pub(super) sse_per_sample: f32,
}

impl EarlyMergeHint {
    pub(super) fn matches(self, frame_index: u64, block: &Block, motion: Motion) -> bool {
        self.frame_index == frame_index && self.block == *block && self.motion == motion
    }
}

impl HevcBackend {
    /// Consume only a matching exact luma prediction. The one-reference frame
    /// contract guarantees its reference pixels stay unchanged until this CU.
    pub(super) fn predict_inter_cu(&mut self, block: &Block, mv: Mv, reference: &Picture) {
        let reuse_luma = self.take_cached_luma(block, Motion::uni(mv, self.active_ref));
        predict_cu(
            &self.dsp,
            block,
            mv,
            reference,
            &mut self.inter_pred,
            reuse_luma,
        );
    }

    /// Whether `inter_pred` holds the luma prediction of `block` at `motion`
    /// from its ranking, which is forgotten.
    fn take_cached_luma(&mut self, block: &Block, motion: Motion) -> bool {
        self.cached_luma.take().is_some_and(|cached| {
            cached.block == *block
                && cached.motion == motion
                && cached.filter == nc_dsp::Filter::HevcLuma
                && cached.frame_index == self.frame_index
        })
    }

    /// The uni-directional prediction of `planes` of `block` at `mv`
    /// (the luma and chroma interpolation of HEVC §8.5.3.3, as
    /// [`predict_cu`] makes it), written into `recon`: the skip test reads
    /// it there and an accepted block keeps it
    /// (`CodecBackend::predict_at`).
    pub(super) fn predict_skip_planes(
        &mut self,
        block: &Block,
        mv: Mv,
        reference: &Picture,
        planes: nc_encoder::SkipPlanes,
        recon: &mut Picture,
    ) {
        for &plane in planes.planes() {
            let (x, y, n) = plane_rect(plane, block.x, block.y, block.log2_size());
            let predict = if plane == PlaneIndex::Y {
                // The luma buffer no longer holds a cached candidate's.
                self.cached_luma = None;
                predict_luma
            } else {
                predict_chroma
            };
            let pred = &mut self.inter_pred[plane as usize][..n * n];
            predict(&self.dsp, reference.plane(plane), x, y, n, n, mv, pred);
            let mut out = recon.plane_mut(plane).view_mut();
            copy_square(&mut out, (x, y), n, pred, n);
        }
    }

    fn early_merge_chroma_confident(&self, block: &Block, source: &Source<'_>, limit: f32) -> bool {
        [PlaneIndex::U, PlaneIndex::V].into_iter().all(|plane| {
            let (x, y, n) = plane_rect(plane, block.x, block.y, block.log2_size());
            let src = source.plane(plane).block(x, y, n, n);
            let pred =
                PlaneView::new(&self.inter_pred[plane as usize], n, n, n).expect("CU prediction");
            let size = BlockSize::new(n, n).expect("chroma CU size");
            self.dsp.variance(size, &src, &pred).sse as f32 <= limit * (n * n) as f32
        })
    }

    /// The SSE limit per sample of the early merge `block` was decided with
    /// at `motion`, if any: this decision's hint, or the one a replayed
    /// re-code repeats while `motion` is still merge candidate 0 (a
    /// neighbour may have changed between intra and inter at the re-code's
    /// quantizer).
    fn early_merge_limit(
        &mut self,
        block: &Block,
        motion: Motion,
        predictors: &Predictors,
    ) -> Option<f32> {
        let decided = self
            .early_merge
            .take()
            .filter(|hint| hint.matches(self.frame_index, block, motion))
            .map(|hint| hint.sse_per_sample);
        let limit = decided.or_else(|| {
            self.leaf_choices
                .replayed_early_merge()
                .filter(|_| predictors.merge.get(0).as_uni() == Some(motion))
        })?;
        self.leaf_choices.note_early_merge(limit);
        Some(limit)
    }

    /// An inter CU, or half of one, predicted with `mv` from `reference`.
    pub(super) fn encode_inter_cu(
        &mut self,
        block: &Block,
        mv: Mv,
        source: &Source<'_>,
        reference: &Picture,
        recon: &mut Picture,
    ) {
        let motion = Motion::uni(mv, self.active_ref);
        if !block.is_square() {
            self.predict_inter_cu(block, mv, reference);
            return self.code_half(block, motion, source, recon);
        }
        let predictors = self
            .current
            .get(block, self.active_ref)
            .unwrap_or_else(|| self.predictors(block));
        if self.still_skipped.take() == Some((block.x, block.y)) {
            // `try_static_skip` wrote the reconstruction (the co-located
            // reference samples); only the syntax remains.
            let tus = self.uncoded_transform_units(block);
            self.record_inter_cu(block, motion, &predictors, &tus);
            return;
        }
        self.predict_inter_cu(block, mv, reference);
        let limit = self.early_merge_limit(block, motion, &predictors);
        if limit.is_some_and(|limit| self.early_merge_chroma_confident(block, source, limit)) {
            // Prediction remains normative. Chroma must independently pass:
            // quiet luma does not imply quiet colour residuals. A failed UV
            // check retains normal residual coding for the early-selected MV.
            self.place_prediction(block, recon);
            let merged = predictors.merge.get(0);
            self.record_cu(
                block,
                Cell {
                    skip: true,
                    mv,
                    ref_idx: self.active_ref,
                    l1: merged.l1,
                    tu: u32::MAX,
                    ..Cell::default()
                },
                &[],
            );
            self.push_cu(block, CuKind::Skip { merge_idx: 0 }, &[]);
            return;
        }
        let mut tus = TransformUnits::default();
        self.code_inter_residual(block, source, recon, &mut tus);
        self.record_inter_cu(block, motion, &predictors, &tus);
    }

    /// A bi-predicted CU, or half of one (B slices): `motion`'s list 0 half from
    /// `references[0]`, its list 1 half from `references[1]`.
    pub(super) fn encode_bi_cu(
        &mut self,
        block: &Block,
        motion: Motion,
        source: &Source<'_>,
        references: [&Picture; 2],
        recon: &mut Picture,
    ) {
        let reuse_luma = self.take_cached_luma(block, motion);
        predict_bi_cu(
            &self.dsp,
            block,
            (motion, reuse_luma),
            references,
            (&mut self.bi_first, &mut self.inter_pred),
        );
        if !block.is_square() {
            return self.code_half(block, motion, source, recon);
        }
        let predictors = self
            .current
            .get(block, motion.ref_idx)
            .unwrap_or_else(|| self.predictors_for(block, motion.ref_idx));
        let mut tus = TransformUnits::default();
        self.code_inter_residual(block, source, recon, &mut tus);
        self.record_inter_cu(block, motion, &predictors, &tus);
    }

    /// Code the residual of an inter CU from its prediction (`inter_pred`)
    /// into `tus` (empty; filled in place, being too wide to return) and
    /// write its reconstruction.
    pub(super) fn code_inter_residual(
        &mut self,
        block: &Block,
        source: &Source<'_>,
        recon: &mut Picture,
        tus: &mut TransformUnits,
    ) {
        if self.tools.inter_tu_split {
            self.code_inter_tree(block, source, recon, tus);
        } else {
            // The whole CU's prediction is copied once (long rows); its
            // uncoded transform blocks then need no copy of their own. Exact;
            // HEVC Fast Jetson time -1.3% (4 clips), x86 P instructions
            // 0.0% crowd09 / -1.3% lowlight_city_night.
            self.place_prediction(block, recon);
            for position in self.inter_transform_units(block, source).iter() {
                tus.push(self.code_inter_tu(block, position, source, recon));
            }
        }
    }

    /// The transform units of an inter CU coded with no residual (as the
    /// residual path lays them out, every block uncoded).
    fn uncoded_transform_units(&self, block: &Block) -> TransformUnits {
        let mut tus = TransformUnits::default();
        for (x, y, log2) in transform_units(block, self.info.max_transform_log2).iter() {
            tus.push(TransformUnit {
                x,
                y,
                log2,
                luma: PlaneResidual::default(),
                cb: PlaneResidual::default(),
                cr: PlaneResidual::default(),
            });
        }
        tus
    }

    /// Choose the syntax of an inter CU with `motion` and residual `tus`
    /// (skip, merge or AMVP) and record it. `predictors` hold the AMVP list
    /// of `motion`'s reference.
    fn record_inter_cu(
        &mut self,
        block: &Block,
        motion: Motion,
        predictors: &Predictors,
        tus: &TransformUnits,
    ) {
        let residual = tus.as_slice().iter().any(TransformUnit::coded);
        let (motion, unit) = self.unit_motion(block, motion, predictors);
        let kind = match unit {
            UnitMotion::Merge { merge_idx } if !residual => CuKind::Skip { merge_idx },
            UnitMotion::Merge { merge_idx } => CuKind::Merge { merge_idx },
            UnitMotion::Amvp { l0, l1 } => CuKind::Amvp { l0, l1 },
        };
        let skip = matches!(kind, CuKind::Skip { .. });
        let cell = Cell {
            skip,
            mv: motion.mv,
            ref_idx: motion.ref_idx,
            l1: motion.l1,
            ..Cell::default()
        };
        self.record_cu(block, cell, tus.as_slice());
        self.push_cu(block, kind, tus.as_slice());
    }

    /// The syntax of prediction unit `block` with `motion` (merge or AMVP),
    /// and its motion as coded.
    ///
    /// Inlined for the whole CU's sake: its result is wide.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    pub(super) fn unit_motion(
        &mut self,
        block: &Block,
        motion: Motion,
        predictors: &Predictors,
    ) -> (Motion, UnitMotion) {
        debug_assert_eq!(predictors.ref_idx, motion.ref_idx);
        // A merge candidate predicting the same samples is coded instead,
        // and its motion is the unit's (what later units derive from).
        if let Some((merge_idx, candidate)) = predictors.merge.predicting(motion) {
            return (candidate, UnitMotion::Merge { merge_idx });
        }
        let l0_ref = (self.reference_list.count() > 1).then_some(motion.ref_idx);
        let l0 = amvp_choice(motion.mv, l0_ref, &predictors.amvp);
        let l1 = motion.l1.map(|l1| {
            let candidates = self.l1_amvp(block, l1.ref_idx);
            let l1_ref = self.codes_ref_idx_l1().then_some(l1.ref_idx);
            amvp_choice(l1.mv, l1_ref, &candidates)
        });
        (motion, UnitMotion::Amvp { l0, l1 })
    }

    /// Copy the inter prediction of `block` (all planes) into `recon`.
    fn place_prediction(&self, block: &Block, recon: &mut Picture) {
        for plane in PlaneIndex::ALL {
            let (x, y, n) = plane_rect(plane, block.x, block.y, block.log2_size());
            let mut out = recon.plane_mut(plane).view_mut();
            copy_square(&mut out, (x, y), n, &self.inter_pred[plane as usize], n);
        }
    }

    /// Code the three planes of the inter transform unit `(x, y, log2)` of
    /// `block` from the CU's prediction.
    #[inline]
    fn code_inter_tu(
        &self,
        block: &Block,
        (x, y, log2): (usize, usize, u8),
        source: &Source<'_>,
        recon: &mut Picture,
    ) -> TransformUnit {
        let [luma, cb, cr] = PlaneIndex::ALL.map(|plane| {
            self.code_inter_plane(
                block,
                plane,
                (x, y, log2),
                (source, recon),
                Predicted::InterInPlace,
                Quantisation::Final,
            )
        });
        TransformUnit {
            x,
            y,
            log2,
            luma,
            cb,
            cr,
        }
    }

    /// Code `plane` of the inter transform unit `(x, y, log2)` (luma
    /// position and size) of `block` from the CU's prediction.
    #[inline]
    pub(super) fn code_inter_plane(
        &self,
        block: &Block,
        plane: PlaneIndex,
        (x, y, log2): (usize, usize, u8),
        (source, recon): (&Source<'_>, &mut Picture),
        predicted: Predicted,
        quantisation: Quantisation,
    ) -> PlaneResidual {
        let (px, py, size) = plane_rect(plane, x, y, log2);
        // The transform unit's part of the CU prediction.
        let (cu_x, cu_y, cu_n) = plane_rect(plane, block.x, block.y, block.log2_size());
        let start = (py - cu_y) * cu_n + px - cu_x;
        let pred = &self.inter_pred[plane as usize][start..];
        self.code_residual(
            plane,
            px,
            py,
            size,
            (pred, cu_n),
            source,
            recon,
            predicted,
            ScanKind::Diagonal,
            quantisation,
        )
    }

    /// Preserve large chroma transforms for coherent residuals, while
    /// allowing smaller/faster transforms for diffuse fine detail. This is an
    /// approximate size decision; reconstruction and syntax remain normative.
    /// Threshold0.5 saves12.36%/8.07% native CPU (bodycam/crowd). Full21 TRAIN
    /// BD-rate is +0.104% PSNR/-1.199% VMAF v1; worst fixed-noise losses are
    /// 0.0941dB/0.2411V1. Together with SAO row2, supported VAL improves
    /// 0.562% PSNR/1.648% VMAF v1 and native CPU falls17.53%/12.82%;
    /// one high-noise400kbps point loses0.246V1. This measured combination
    /// is the default; both controls remain tunable.
    pub(super) fn inter_transform_units(&self, block: &Block, source: &Source<'_>) -> TuPositions {
        let base = transform_units(block, self.info.max_transform_log2);
        if self.info.inter_transform_depth == 0 || block.log2_size() < 5 {
            return base;
        }
        let mut out = TuPositions::default();
        for (x, y, log2) in base.iter() {
            if log2 == 5 && self.prefer_tu16(block, source, x, y) {
                for child in (Block::square(x, y, 5)).quadrants() {
                    out.push((child.x, child.y, child.log2_size()));
                }
            } else {
                out.push((x, y, log2));
            }
        }
        out
    }

    pub(super) fn prefer_tu16(
        &self,
        block: &Block,
        source: &Source<'_>,
        x: usize,
        y: usize,
    ) -> bool {
        let zero_limit = self.frame_quantization.planes[1].transforms[0][2].zero_limit;
        // The four 8x8 quadrants' statistics of each plane: their SSEs add
        // up to the 16x16 SSE of the zero bound, and their sums give the
        // coarse energy. (One 16x16 variance per plane, then the quadrants
        // for nearly every TU, measured 10 kernel calls and ~900
        // instructions of glue per call; HEVC Faster.)
        let quadrants = [PlaneIndex::U, PlaneIndex::V].map(|plane| {
            let (px, py, _) = plane_rect(plane, x, y, 5);
            let (cu_x, cu_y, stride) = plane_rect(plane, block.x, block.y, block.log2_size());
            let offset = (py - cu_y) * stride + px - cu_x;
            let src = source.plane(plane).block(px, py, 16, 16);
            let pred = PlaneView::new(&self.inter_pred[plane as usize][offset..], stride, 16, 16)
                .expect("chroma prediction");
            chroma_quadrants(&self.dsp, &src, &pred)
        });
        let negligible = quadrants.iter().all(|quads| {
            let sse: u64 = quads.iter().map(|q| u64::from(q.sse)).sum();
            // Cauchy bounds L1 by sqrt(area*SSE), so this avoids quadrant
            // analysis for residuals whose large chroma transform is zero.
            let squared_bound = sse * 256;
            let root = squared_bound.isqrt();
            let abs_bound = root + u64::from(root * root != squared_bound);
            forward_bound(4, abs_bound) <= zero_limit
        });
        if negligible {
            return false;
        }
        let (energy, squared_error) = quadrants
            .iter()
            .map(coarse_energy)
            .fold((0, 0), |(e, s), (qe, qs)| (e + qe, s + qs));
        energy * 65536 < squared_error * 64 * u64::from(self.tu16_chroma_concentration_q16)
    }
}

/// One list's AMVP syntax for `mv`, naming its reference by `ref_idx` where
/// the list has more than one: the candidate of `candidates` with the
/// cheapest difference.
fn amvp_choice(mv: Mv, ref_idx: Option<u8>, candidates: &[Mv]) -> AmvpList {
    let (mvp_idx, pred) = candidates
        .iter()
        .copied()
        .enumerate()
        .min_by(|a, b| mvd_bits(mv, a.1).total_cmp(&mvd_bits(mv, b.1)))
        .expect("two AMVP candidates");
    AmvpList {
        mv,
        ref_idx,
        pred,
        mvp_idx,
    }
}

/// One `N`x`N` copy through `nc_dsp::copy_square`: a single range check,
/// then one fixed-size row move per row (the per-row slice checks here
/// cost about as much as the copies; HEVC Faster x86 callgrind).
#[inline]
pub(super) fn copy_prediction<const N: usize>(
    out: &mut PlaneViewMut<'_>,
    x: usize,
    y: usize,
    pred: &[u8],
    stride: usize,
) {
    let mut dst = out.sub_view_mut(x, y, N, N).expect("block inside the view");
    nc_dsp::copy_square::<N>(&mut dst, pred, stride);
}

/// A coded vector difference component lies in −2^15..2^15 − 1 quarter
/// samples (HEVC §7.4.9.9, `lMvd`).
const MVD_RANGE: std::ops::RangeInclusive<i32> = -(1 << 15)..=(1 << 15) - 1;

/// Bits of `mvd_coding()` for `mv − pred` (exact count of its bins):
/// infinite where a component is outside [`MVD_RANGE`], so that no mode
/// decision chooses a difference the syntax cannot carry. Two engine vectors
/// lie that far apart only on a picture over 4096 samples wide or tall (a
/// second-reference seed at the picture's size against a predicted vector
/// of the other sign; AV1's narrower range was passed at 1280 wide).
pub(super) fn mvd_bits(mv: Mv, pred: Mv) -> f32 {
    let difference = [
        i32::from(mv.x) - i32::from(pred.x),
        i32::from(mv.y) - i32::from(pred.y),
    ];
    if difference.iter().any(|d| !MVD_RANGE.contains(d)) {
        return f32::INFINITY;
    }
    let component = |d: i32| -> u32 {
        match d.unsigned_abs() {
            0 => 1,
            1 => 3, // greater0, greater1, sign
            a => {
                // The order-k tail adds two bins for every doubling of
                // the quotient, as in VVC's order-one MVD estimate.
                let prefix = (((a - 2) >> MVD_EG_ORDER) + 1).ilog2();
                3 + 2 * prefix + 1 + MVD_EG_ORDER
            }
        }
    };
    (component(difference[0]) + component(difference[1])) as f32
}

/// Motion-compensated prediction of all three planes of `block` from
/// `reference` with `mv`, into `planes` (row-major, one per plane, each at
/// least the block's size; reused across CUs).
pub(super) fn predict_cu(
    dsp: &Dsp,
    block: &Block,
    mv: Mv,
    reference: &Picture,
    planes: &mut [Vec<u8>; 3],
    reuse_luma: bool,
) {
    for (plane, pred) in [PlaneIndex::Y, PlaneIndex::U, PlaneIndex::V]
        .into_iter()
        .zip(planes)
    {
        if plane == PlaneIndex::Y && reuse_luma {
            continue;
        }
        let (x, y, width, height) = plane_area(plane, block);
        let predict = if plane == PlaneIndex::Y {
            predict_luma
        } else {
            predict_chroma
        };
        predict(
            dsp,
            reference.plane(plane),
            x,
            y,
            width,
            height,
            mv,
            &mut pred[..width * height],
        );
    }
}

/// Bi-prediction from list 0's first reference at `first_mv` and list 1's
/// reference `ref_idx` at `mv`.
pub(super) fn bi_motion(first_mv: Mv, (mv, ref_idx): (Mv, u8)) -> Motion {
    Motion {
        mv: first_mv,
        ref_idx: 0,
        l1: Some(ListMotion { mv, ref_idx }),
    }
}

/// Default-weight bi-prediction (HEVC eq. 8-251) of all three planes of
/// `block`: list 0's half from `references[0]` at `motion.mv`, list 1's
/// from `references[1]`, into `planes` (as [`predict_cu`]); `first` holds
/// list 0's centred 14-bit samples (reused across CUs).
fn predict_bi_cu(
    dsp: &Dsp,
    block: &Block,
    (motion, reuse_luma): (Motion, bool),
    references: [&Picture; 2],
    (first, planes): (&mut Vec<i16>, &mut [Vec<u8>; 3]),
) {
    let l1 = motion.l1.expect("bi-predicted motion");
    let kernels = dsp.at(nc_common::BitDepth::EIGHT);
    let planes = PlaneIndex::ALL.into_iter().zip(planes);
    for (plane, pred) in planes.skip(usize::from(reuse_luma)) {
        let (x, y, width, height) = plane_area(plane, block);
        let area = width * height;
        let component = if plane == PlaneIndex::Y {
            Component::Luma
        } else {
            Component::CHROMA_420
        };
        predict_samples(
            kernels,
            references[0].plane(plane),
            (x, y),
            (width, height),
            motion.mv,
            component,
            first,
        );
        let mut dst = PlaneViewMut::new(&mut pred[..area], width, width, height)
            .expect("the block's prediction");
        predict_bi_into(
            kernels,
            references[1].plane(plane),
            (x, y),
            l1.mv,
            component,
            &first[..area],
            &mut dst,
        );
    }
}
