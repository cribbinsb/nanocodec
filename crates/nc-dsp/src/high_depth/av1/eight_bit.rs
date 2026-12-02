//! [`Av1Pixel`] for `u8`: every AV1 kernel is the 8-bit [`Dsp`](crate::Dsp)
//! method, with its SIMD tiers.

use super::super::DepthKernels;
use super::Av1Pixel;
use crate::av1_film_grain::Av1FilmGrainParams;
use crate::av1_mc::blend::{Av1CompoundPred, Av1Mask, Av1ObmcEdge};
use crate::av1_mc::convolve::{Av1McAxis, KERNEL_EDGE};
use crate::av1_mc::filter::Av1Filters;
use crate::av1_mc::warp::{Av1Shear, av1_warp, av1_warp_compound};
use crate::av1_restoration::{Av1LoopRestoration, Av1LrScratch, Av1StripeBoundaries};
use crate::cdef::band::{CdefLines, CdefSets, CdefUnit};
use crate::deblock::runs::EdgeRun;
use crate::intra_prediction::av1_block::{BlockEdges, IntraKind};
use crate::intra_prediction::filter::FilterIntraMode;
use crate::{Av1EdgeFilter, Av1TxSize, Av1TxType, BlockSize};
use core::ops::Range;
use nc_common::{ChromaFormat, Picture, PlaneView, PlaneViewMut};

impl Av1Pixel for u8 {
    type Coefficient = i16;

    fn av1_inverse_add(
        kernels: DepthKernels<'_>,
        tx: Av1TxSize,
        kind: Av1TxType,
        coeffs: &mut [i16],
        eob: usize,
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        kernels.dsp.av1_inverse_add_i16(tx, kind, coeffs, eob, dst);
    }

    fn av1_inverse_wht_add(
        kernels: DepthKernels<'_>,
        coeffs: &[i32; 16],
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        kernels.dsp.av1_inverse_wht_add(coeffs, dst);
    }

    #[inline]
    fn av1_intra_predict_block(
        kernels: DepthKernels<'_>,
        edges: &BlockEdges<u8>,
        kind: IntraKind,
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        kernels.dsp.av1_intra_predict_block(edges, kind, dst);
    }

    fn av1_intra_predict_filter_block(
        kernels: DepthKernels<'_>,
        edges: &BlockEdges<u8>,
        mode: FilterIntraMode,
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        kernels.dsp.av1_intra_predict_filter_block(edges, mode, dst);
    }

    fn av1_cfl_predict(
        kernels: DepthKernels<'_>,
        luma: &PlaneView<'_, u8>,
        luma_extent: (usize, usize),
        dc: u8,
        alpha_q3: i32,
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        // SAFETY: `high` matches this CPU; `cfl_u8` validates views and extents.
        unsafe {
            (kernels.dsp.high.av1_intra.cfl_u8)(
                luma,
                luma_extent,
                dc,
                alpha_q3,
                dst,
                kernels.depth,
            );
        }
    }

    #[inline]
    fn av1_put_samples(
        kernels: DepthKernels<'_>,
        filters: Av1Filters,
        src: (&[u8], usize),
        size: (usize, usize),
        fracs: (usize, usize),
        dst: (&mut [u8], usize),
    ) {
        kernels.dsp.av1_put_samples(filters, src, size, fracs, dst);
    }

    #[inline]
    fn av1_prep_samples(
        kernels: DepthKernels<'_>,
        filters: Av1Filters,
        src: (&[u8], usize),
        size: (usize, usize),
        fracs: (usize, usize),
        dst: (&mut [i16], usize),
    ) {
        kernels.dsp.av1_prep_samples(filters, src, size, fracs, dst);
    }

    #[inline]
    fn av1_predict(
        kernels: DepthKernels<'_>,
        filters: Av1Filters,
        window: &PlaneView<'_, u8>,
        size: (usize, usize),
        axes: (Av1McAxis, Av1McAxis),
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        kernels.dsp.av1_predict(filters, window, size, axes, dst);
    }

    fn av1_predict_compound(
        kernels: DepthKernels<'_>,
        filters: Av1Filters,
        window: &PlaneView<'_, u8>,
        size: (usize, usize),
        axes: (Av1McAxis, Av1McAxis),
        (dst, stride): (&mut [i16], usize),
    ) {
        kernels
            .dsp
            .av1_predict_compound(filters, window, size, axes, dst, stride);
    }

    fn av1_average_compound(
        kernels: DepthKernels<'_>,
        (p0, p1): (&[i16], &[i16]),
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        let (w, h) = size;
        // The average kernels take edges up to 64: a 128-sample edge
        // (128x128, 128x64 and 64x128 blocks) is averaged as 64-sample
        // tiles read at the block's stride. Scalar, those blocks were 4 % of
        // a libaom "good" 720p decode (2026-11-19).
        match BlockSize::new(w.min(KERNEL_EDGE), h.min(KERNEL_EDGE)) {
            Some(tile) => {
                for y in (0..h).step_by(tile.height()) {
                    for x in (0..w).step_by(tile.width()) {
                        let at = y * w + x;
                        let mut window = dst
                            .sub_view_mut(x, y, tile.width(), tile.height())
                            .expect("AV1 compound destination covers the block");
                        kernels
                            .dsp
                            .average_compound(tile, (&p0[at..], &p1[at..]), w, &mut window);
                    }
                }
            }
            None => crate::av1_mc::blend::av1_blend_average(
                Av1CompoundPred {
                    data: p0,
                    stride: size.0,
                },
                Av1CompoundPred {
                    data: p1,
                    stride: size.0,
                },
                size,
                dst,
            ),
        }
    }

    fn av1_blend_mask(
        kernels: DepthKernels<'_>,
        (p0, p1): (Av1CompoundPred<'_>, Av1CompoundPred<'_>),
        mask: Av1Mask<'_>,
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        // SAFETY: `high` matches this CPU; kernel validates `p0`, `p1`, `mask`, and `dst`.
        unsafe {
            (kernels.dsp.high.av1_mc.blend.mask_u8)(p0, p1, mask, size, dst, kernels.depth);
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        crate::av1_mc::blend::av1_blend_mask(kernels.dsp, p0, p1, mask, size, dst);
    }

    fn av1_blend_distance(
        kernels: DepthKernels<'_>,
        (p0, p1): (Av1CompoundPred<'_>, Av1CompoundPred<'_>),
        weights: [u8; 2],
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        // SAFETY: `high` matches this CPU; kernel validates `p0`, `p1`, and `dst`.
        unsafe {
            (kernels.dsp.high.av1_mc.blend.distance_u8)(p0, p1, weights, size, dst, kernels.depth);
        }
    }

    fn av1_blend_interintra(
        kernels: DepthKernels<'_>,
        intra: &PlaneView<'_, u8>,
        mask: Av1Mask<'_>,
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        // SAFETY: `high` matches this CPU; kernel validates `intra`, `mask`, and `dst`.
        unsafe { (kernels.dsp.high.av1_mc.blend.interintra_u8)(intra, mask, size, dst) };
    }

    fn av1_obmc_blend(
        kernels: DepthKernels<'_>,
        obmc: &PlaneView<'_, u8>,
        edge: Av1ObmcEdge,
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        // SAFETY: `high` matches this CPU; kernel validates `obmc` and `dst`.
        unsafe { (kernels.dsp.high.av1_mc.blend.obmc_u8)(obmc, edge, size, dst) };
    }

    fn av1_warp(
        kernels: DepthKernels<'_>,
        reference: &PlaneView<'_, u8>,
        (model, shear): (&[i32; 6], Av1Shear),
        position: (usize, usize),
        size: (usize, usize),
        sub: (bool, bool),
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        av1_warp(
            kernels.dsp,
            reference,
            model,
            shear,
            position,
            size,
            sub,
            dst,
        );
    }

    fn av1_warp_compound(
        kernels: DepthKernels<'_>,
        reference: &PlaneView<'_, u8>,
        (model, shear): (&[i32; 6], Av1Shear),
        position: (usize, usize),
        size: (usize, usize),
        sub: (bool, bool),
        (dst, stride): (&mut [i16], usize),
    ) {
        av1_warp_compound(
            kernels.dsp,
            reference,
            model,
            shear,
            position,
            size,
            sub,
            dst,
            stride,
        );
    }

    fn av1_loop_filter_runs(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, u8>,
        vertical: bool,
        runs: &[EdgeRun<Av1EdgeFilter>],
        lanes: &mut crate::LoopFilterLanes,
    ) {
        kernels.dsp.av1_loop_filter_runs(dst, vertical, runs, lanes);
    }

    fn av1_lane_pass(
        kernels: DepthKernels<'_>,
        dst: &PlaneViewMut<'_, u8>,
        vertical: bool,
        chroma: bool,
        lanes: &mut crate::LoopFilterLanes,
    ) -> bool {
        kernels.dsp.av1_lane_pass(dst, vertical, chroma, lanes)
    }

    fn av1_loop_filter_lanes(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, u8>,
        vertical: bool,
        lanes: &mut crate::LoopFilterLanes,
    ) {
        kernels.dsp.av1_loop_filter_lanes(dst, vertical, lanes);
    }

    fn cdef_filter_band(
        kernels: DepthKernels<'_>,
        lines: &mut CdefLines<u8>,
        picture: &mut Picture<u8>,
        rows: Range<usize>,
        units: &[CdefUnit],
        sets: &CdefSets,
    ) {
        kernels
            .dsp
            .cdef_filter_band(lines, picture, rows, units, sets);
    }

    fn av1_loop_restoration(
        kernels: DepthKernels<'_>,
        restoration: &Av1LoopRestoration<'_>,
        plane: &mut PlaneViewMut<'_, u8>,
        (boundaries, sub_y): (&Av1StripeBoundaries<u8>, bool),
        scratch: &mut Av1LrScratch<u8>,
    ) {
        restoration.apply(kernels.dsp, plane, boundaries, sub_y, scratch);
    }

    fn av1_add_film_grain(
        kernels: DepthKernels<'_>,
        (params, format): (&Av1FilmGrainParams, ChromaFormat),
        input: [&PlaneView<'_, u8>; 3],
        size: (usize, usize),
        output: [&mut PlaneViewMut<'_, u8>; 3],
    ) {
        kernels
            .dsp
            .av1_add_film_grain_in(params, format, input, size, output);
    }
}
