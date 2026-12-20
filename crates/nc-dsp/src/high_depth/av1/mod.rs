//! The AV1 kernels at any bit depth: the routing behind [`DepthKernels`]'
//! `av1_*` methods (`docs/handoff/high-bit-depth.md`).
//!
//! For `u8` each method is the 8-bit [`Dsp`] method, with its SIMD tiers;
//! for `u16` it is the family's scalar reference instantiated at `u16`
//! with the depth (the `*_at` functions: `txfm::av1_inverse::high`,
//! `intra::shared::av1_block`, `av1_mc`, `deblock::av1`, `cdef::band`,
//! `av1_restoration`), until a vector tier pays for a hot path.
//!
//! The codec-side depth arithmetic (dequantiser tables, palette colours,
//! film grain parameters) stays in nc-av1; blends that have no 8-bit SIMD
//! kernel are called there directly at the depth (`mc::av1::blend::*_at`).

use super::DepthKernels;
use crate::cdef::band::{CdefLines, CdefSets, CdefUnit};
use crate::deblock::runs::EdgeRun;
use crate::film_grain::Av1FilmGrainParams;
use crate::intra::shared::av1_block::cfl::{CFL_420, cfl_predict_scalar};
use crate::intra::shared::av1_block::{BlockEdges, IntraKind};
use crate::intra::shared::filter::FilterIntraMode;
use crate::mc::av1::blend::{Av1CompoundPred, Av1Mask, Av1ObmcEdge};
use crate::mc::av1::convolve::Av1McAxis;
use crate::mc::av1::filter::Av1Filters;
use crate::mc::av1::warp::Av1Shear;
use crate::restoration::{Av1LoopRestoration, Av1LrScratch, Av1StripeBoundaries};
use crate::{Av1EdgeFilter, Av1TxSize, Av1TxType};
use core::fmt::Debug;
use core::ops::Range;
use nc_common::{ChromaFormat, Picture, PlaneView, PlaneViewMut, Sample};

mod eight_bit;
mod high_bit;

/// A dequantised AV1 coefficient as a decoder stores it: §7.12.3 clamps it
/// to `BitDepth + 8` bits, so `i16` holds every 8-bit one and `i32` every
/// deeper one.
pub trait Av1Coefficient: Copy + Default + Debug + Send + Sync + 'static {
    /// `value` stored (the caller has clamped it to the depth's range).
    fn from_i32(value: i32) -> Self;
    /// The coefficient as `i32`.
    fn to_i32(self) -> i32;
}

impl Av1Coefficient for i16 {
    #[inline]
    fn from_i32(value: i32) -> Self {
        value as i16
    }
    #[inline]
    fn to_i32(self) -> i32 {
        i32::from(self)
    }
}

impl Av1Coefficient for i32 {
    #[inline]
    fn from_i32(value: i32) -> Self {
        value
    }
    #[inline]
    fn to_i32(self) -> i32 {
        self
    }
}

/// The AV1 kernels of a sample type (see the module docs); generic decoder
/// code calls them through [`DepthKernels`].
#[allow(clippy::too_many_arguments)]
pub trait Av1Pixel: Sample {
    /// The coefficient storage of this depth.
    type Coefficient: Av1Coefficient;

    #[doc(hidden)]
    fn av1_inverse_add(
        kernels: DepthKernels<'_>,
        tx: Av1TxSize,
        kind: Av1TxType,
        coeffs: &mut [Self::Coefficient],
        eob: usize,
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn av1_inverse_wht_add(
        kernels: DepthKernels<'_>,
        coeffs: &[i32; 16],
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn av1_intra_predict_block(
        kernels: DepthKernels<'_>,
        edges: &BlockEdges<Self>,
        kind: IntraKind,
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn av1_intra_predict_filter_block(
        kernels: DepthKernels<'_>,
        edges: &BlockEdges<Self>,
        mode: FilterIntraMode,
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn av1_cfl_predict(
        kernels: DepthKernels<'_>,
        luma: &PlaneView<'_, Self>,
        luma_extent: (usize, usize),
        dc: Self,
        alpha_q3: i32,
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn av1_put_samples(
        kernels: DepthKernels<'_>,
        filters: Av1Filters,
        src: (&[Self], usize),
        size: (usize, usize),
        fracs: (usize, usize),
        dst: (&mut [Self], usize),
    );
    #[doc(hidden)]
    fn av1_prep_samples(
        kernels: DepthKernels<'_>,
        filters: Av1Filters,
        src: (&[Self], usize),
        size: (usize, usize),
        fracs: (usize, usize),
        dst: (&mut [i16], usize),
    );
    #[doc(hidden)]
    fn av1_predict(
        kernels: DepthKernels<'_>,
        filters: Av1Filters,
        window: &PlaneView<'_, Self>,
        size: (usize, usize),
        axes: (Av1McAxis, Av1McAxis),
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn av1_predict_compound(
        kernels: DepthKernels<'_>,
        filters: Av1Filters,
        window: &PlaneView<'_, Self>,
        size: (usize, usize),
        axes: (Av1McAxis, Av1McAxis),
        dst: (&mut [i16], usize),
    );
    #[doc(hidden)]
    fn av1_average_compound(
        kernels: DepthKernels<'_>,
        predictions: (&[i16], &[i16]),
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn av1_blend_mask(
        kernels: DepthKernels<'_>,
        predictions: (Av1CompoundPred<'_>, Av1CompoundPred<'_>),
        mask: Av1Mask<'_>,
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn av1_try_blend_difference(
        _kernels: DepthKernels<'_>,
        _predictions: (Av1CompoundPred<'_>, Av1CompoundPred<'_>),
        _inverse: bool,
        _size: (usize, usize),
        _mask: &mut [u8],
        _dst: &mut PlaneViewMut<'_, Self>,
    ) -> bool {
        false
    }
    #[doc(hidden)]
    fn av1_blend_distance(
        kernels: DepthKernels<'_>,
        predictions: (Av1CompoundPred<'_>, Av1CompoundPred<'_>),
        weights: [u8; 2],
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn av1_blend_interintra(
        kernels: DepthKernels<'_>,
        intra: &PlaneView<'_, Self>,
        mask: Av1Mask<'_>,
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn av1_obmc_blend(
        kernels: DepthKernels<'_>,
        obmc: &PlaneView<'_, Self>,
        edge: Av1ObmcEdge,
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn av1_warp(
        kernels: DepthKernels<'_>,
        reference: &PlaneView<'_, Self>,
        model: (&[i32; 6], Av1Shear),
        position: (usize, usize),
        size: (usize, usize),
        sub: (bool, bool),
        dst: &mut PlaneViewMut<'_, Self>,
    );
    #[doc(hidden)]
    fn av1_warp_compound(
        kernels: DepthKernels<'_>,
        reference: &PlaneView<'_, Self>,
        model: (&[i32; 6], Av1Shear),
        position: (usize, usize),
        size: (usize, usize),
        sub: (bool, bool),
        dst: (&mut [i16], usize),
    );
    #[doc(hidden)]
    fn av1_loop_filter_runs(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, Self>,
        vertical: bool,
        runs: &[EdgeRun<Av1EdgeFilter>],
        lanes: &mut crate::LoopFilterLanes,
    );
    #[doc(hidden)]
    fn av1_lane_pass(
        kernels: DepthKernels<'_>,
        dst: &PlaneViewMut<'_, Self>,
        vertical: bool,
        chroma: bool,
        lanes: &mut crate::LoopFilterLanes,
    ) -> bool;
    #[doc(hidden)]
    fn av1_loop_filter_lanes(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, Self>,
        vertical: bool,
        lanes: &mut crate::LoopFilterLanes,
    );
    #[doc(hidden)]
    fn cdef_filter_band(
        kernels: DepthKernels<'_>,
        lines: &mut CdefLines<Self>,
        picture: &mut Picture<Self>,
        rows: Range<usize>,
        units: &[CdefUnit],
        sets: &CdefSets,
    );
    #[doc(hidden)]
    fn av1_loop_restoration(
        kernels: DepthKernels<'_>,
        restoration: &Av1LoopRestoration<'_>,
        plane: &mut PlaneViewMut<'_, Self>,
        boundaries: (&Av1StripeBoundaries<Self>, bool),
        scratch: &mut Av1LrScratch<Self>,
    );
    #[doc(hidden)]
    fn av1_add_film_grain(
        kernels: DepthKernels<'_>,
        grain: (&Av1FilmGrainParams, ChromaFormat),
        input: [&PlaneView<'_, Self>; 3],
        size: (usize, usize),
        output: [&mut PlaneViewMut<'_, Self>; 3],
    );
}

#[allow(clippy::too_many_arguments)]
impl DepthKernels<'_> {
    /// [`Dsp::av1_inverse_add_i16`](crate::Dsp::av1_inverse_add_i16) at
    /// this depth: coefficients of [`Av1Pixel::Coefficient`], the result
    /// clipped to the depth (§7.13.3 with its `BitDepth` ranges).
    pub fn av1_inverse_add<T: Av1Pixel>(
        self,
        tx: Av1TxSize,
        kind: Av1TxType,
        coeffs: &mut [T::Coefficient],
        eob: usize,
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::av1_inverse_add(self, tx, kind, coeffs, eob, dst);
    }

    /// [`Dsp::av1_inverse_wht_add`](crate::Dsp::av1_inverse_wht_add) at this
    /// depth.
    pub fn av1_inverse_wht_add<T: Av1Pixel>(
        self,
        coeffs: &[i32; 16],
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::av1_inverse_wht_add(self, coeffs, dst);
    }

    /// [`Dsp::av1_intra_predict_block`](crate::Dsp::av1_intra_predict_block)
    /// for any sample type (the edges carry the depth).
    pub fn av1_intra_predict_block<T: Av1Pixel>(
        self,
        edges: &BlockEdges<T>,
        kind: IntraKind,
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::av1_intra_predict_block(self, edges, kind, dst);
    }

    /// [`Dsp::av1_intra_predict_filter_block`](crate::Dsp::av1_intra_predict_filter_block)
    /// for any sample type.
    pub fn av1_intra_predict_filter_block<T: Av1Pixel>(
        self,
        edges: &BlockEdges<T>,
        mode: FilterIntraMode,
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::av1_intra_predict_filter_block(self, edges, mode, dst);
    }

    /// One-pass AV1 Chroma-from-Luma (`CfL`, §7.11.5) prediction at this
    /// depth, of a format subsampled by `subsampling` (log2 per axis):
    /// 4:2:0 through this ISA's kernels, the other formats through the
    /// scalar reference.
    pub fn av1_cfl_predict<T: Av1Pixel>(
        self,
        luma: &PlaneView<'_, T>,
        luma_extent: (usize, usize),
        subsampling: (usize, usize),
        dc: T,
        alpha_q3: i32,
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        if subsampling == CFL_420 {
            T::av1_cfl_predict(self, luma, luma_extent, dc, alpha_q3, dst);
        } else {
            cfl_predict_scalar(
                luma,
                luma_extent,
                subsampling,
                dc,
                alpha_q3,
                dst,
                self.depth,
            );
        }
    }

    /// [`Dsp::av1_put_samples`](crate::Dsp::av1_put_samples) at this depth.
    #[inline]
    pub fn av1_put_samples<T: Av1Pixel>(
        self,
        filters: Av1Filters,
        src: (&[T], usize),
        size: (usize, usize),
        fracs: (usize, usize),
        dst: (&mut [T], usize),
    ) {
        T::av1_put_samples(self, filters, src, size, fracs, dst);
    }

    /// [`Dsp::av1_prep_samples`](crate::Dsp::av1_prep_samples) at this
    /// depth (compound values less
    /// [`av1_compound_bias`](crate::mc::av1::av1_compound_bias)).
    #[inline]
    pub fn av1_prep_samples<T: Av1Pixel>(
        self,
        filters: Av1Filters,
        src: (&[T], usize),
        size: (usize, usize),
        fracs: (usize, usize),
        dst: (&mut [i16], usize),
    ) {
        T::av1_prep_samples(self, filters, src, size, fracs, dst);
    }

    /// [`Dsp::av1_predict`](crate::Dsp::av1_predict) at this depth.
    #[inline]
    pub fn av1_predict<T: Av1Pixel>(
        self,
        filters: Av1Filters,
        window: &PlaneView<'_, T>,
        size: (usize, usize),
        axes: (Av1McAxis, Av1McAxis),
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::av1_predict(self, filters, window, size, axes, dst);
    }

    /// [`Dsp::av1_predict_compound`](crate::Dsp::av1_predict_compound) at
    /// this depth, into `dst` (`h` rows at its stride).
    pub fn av1_predict_compound<T: Av1Pixel>(
        self,
        filters: Av1Filters,
        window: &PlaneView<'_, T>,
        size: (usize, usize),
        axes: (Av1McAxis, Av1McAxis),
        dst: (&mut [i16], usize),
    ) {
        T::av1_predict_compound(self, filters, window, size, axes, dst);
    }

    /// The compound average (§7.11.3.1) of two `size` predictions (rows
    /// `size.0` apart) at this depth.
    pub fn av1_average_compound<T: Av1Pixel>(
        self,
        predictions: (&[i16], &[i16]),
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::av1_average_compound(self, predictions, size, dst);
    }

    /// [`av1_blend_mask`](crate::mc::av1::blend::av1_blend_mask) at this
    /// depth.
    pub fn av1_blend_mask<T: Av1Pixel>(
        self,
        predictions: (Av1CompoundPred<'_>, Av1CompoundPred<'_>),
        mask: Av1Mask<'_>,
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::av1_blend_mask(self, predictions, mask, size, dst);
    }

    /// [`av1_blend_distance`] at this depth.
    pub fn av1_blend_distance<T: Av1Pixel>(
        self,
        predictions: (Av1CompoundPred<'_>, Av1CompoundPred<'_>),
        weights: [u8; 2],
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::av1_blend_distance(self, predictions, weights, size, dst);
    }

    /// Blend luma predictions by their difference and retain the mask for chroma.
    pub fn av1_blend_difference<T: Av1Pixel>(
        self,
        predictions: (Av1CompoundPred<'_>, Av1CompoundPred<'_>),
        inverse: bool,
        size: (usize, usize),
        mask: &mut [u8],
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        if !T::av1_try_blend_difference(self, predictions, inverse, size, mask, dst) {
            self.av1_difference_weight_mask(predictions, inverse, size, mask);
            let mask = Av1Mask {
                data: mask,
                stride: size.0,
                sub_x: false,
                sub_y: false,
            };
            self.av1_blend_mask(predictions, mask, size, dst);
        }
    }

    /// [`av1_difference_weight_mask`](crate::mc::av1::mask::av1_difference_weight_mask) at this depth.
    pub fn av1_difference_weight_mask(
        self,
        (p0, p1): (Av1CompoundPred<'_>, Av1CompoundPred<'_>),
        inverse: bool,
        size: (usize, usize),
        mask: &mut [u8],
    ) {
        // SAFETY: `high` matches this CPU; kernel validates `p0`, `p1`, and `mask`.
        unsafe {
            (self.dsp.high.av1_mc.blend.diff_mask)(p0, p1, inverse, size, mask, self.depth);
        }
    }

    /// [`av1_blend_interintra`] at this depth.
    pub fn av1_blend_interintra<T: Av1Pixel>(
        self,
        intra: &PlaneView<'_, T>,
        mask: Av1Mask<'_>,
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::av1_blend_interintra(self, intra, mask, size, dst);
    }

    /// [`av1_obmc_blend`] at this depth.
    pub fn av1_obmc_blend<T: Av1Pixel>(
        self,
        obmc: &PlaneView<'_, T>,
        edge: Av1ObmcEdge,
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::av1_obmc_blend(self, obmc, edge, size, dst);
    }

    /// [`av1_warp`] at this depth.
    pub fn av1_warp<T: Av1Pixel>(
        self,
        reference: &PlaneView<'_, T>,
        model: (&[i32; 6], Av1Shear),
        position: (usize, usize),
        size: (usize, usize),
        sub: (bool, bool),
        dst: &mut PlaneViewMut<'_, T>,
    ) {
        T::av1_warp(self, reference, model, position, size, sub, dst);
    }

    /// [`av1_warp_compound`] at this depth.
    pub fn av1_warp_compound<T: Av1Pixel>(
        self,
        reference: &PlaneView<'_, T>,
        model: (&[i32; 6], Av1Shear),
        position: (usize, usize),
        size: (usize, usize),
        sub: (bool, bool),
        dst: (&mut [i16], usize),
    ) {
        T::av1_warp_compound(self, reference, model, position, size, sub, dst);
    }

    /// [`Dsp::av1_loop_filter_runs`](crate::Dsp::av1_loop_filter_runs) at
    /// this depth (the 8-bit thresholds scaled inside).
    pub fn av1_loop_filter_runs<T: Av1Pixel>(
        self,
        dst: &mut PlaneViewMut<'_, T>,
        vertical: bool,
        runs: &[EdgeRun<Av1EdgeFilter>],
        lanes: &mut crate::LoopFilterLanes,
    ) {
        T::av1_loop_filter_runs(self, dst, vertical, runs, lanes);
    }

    /// [`Dsp::av1_lane_pass`](crate::Dsp::av1_lane_pass) at this depth
    /// (`false` above 8 bits: no lane kernels).
    #[must_use]
    pub fn av1_lane_pass<T: Av1Pixel>(
        self,
        dst: &PlaneViewMut<'_, T>,
        vertical: bool,
        chroma: bool,
        lanes: &mut crate::LoopFilterLanes,
    ) -> bool {
        T::av1_lane_pass(self, dst, vertical, chroma, lanes)
    }

    /// [`Dsp::av1_loop_filter_lanes`](crate::Dsp::av1_loop_filter_lanes)
    /// at this depth, after [`DepthKernels::av1_lane_pass`].
    pub fn av1_loop_filter_lanes<T: Av1Pixel>(
        self,
        dst: &mut PlaneViewMut<'_, T>,
        vertical: bool,
        lanes: &mut crate::LoopFilterLanes,
    ) {
        T::av1_loop_filter_lanes(self, dst, vertical, lanes);
    }

    /// [`Dsp::cdef_filter_band`](crate::Dsp::cdef_filter_band) at this
    /// depth.
    pub fn cdef_filter_band<T: Av1Pixel>(
        self,
        lines: &mut CdefLines<T>,
        picture: &mut Picture<T>,
        rows: Range<usize>,
        units: &[CdefUnit],
        sets: &CdefSets,
    ) {
        T::cdef_filter_band(self, lines, picture, rows, units, sets);
    }

    /// [`Dsp::av1_add_film_grain_in`](crate::Dsp::av1_add_film_grain_in)
    /// at this depth: film grain of a frame in chroma `format`.
    pub fn av1_add_film_grain<T: Av1Pixel>(
        self,
        (params, format): (&Av1FilmGrainParams, ChromaFormat),
        input: [&PlaneView<'_, T>; 3],
        size: (usize, usize),
        output: [&mut PlaneViewMut<'_, T>; 3],
    ) {
        T::av1_add_film_grain(self, (params, format), input, size, output);
    }

    /// [`Av1LoopRestoration::apply`] at this depth.
    pub fn av1_loop_restoration<T: Av1Pixel>(
        self,
        restoration: &Av1LoopRestoration<'_>,
        plane: &mut PlaneViewMut<'_, T>,
        boundaries: (&Av1StripeBoundaries<T>, bool),
        scratch: &mut Av1LrScratch<T>,
    ) {
        T::av1_loop_restoration(self, restoration, plane, boundaries, scratch);
    }
}

#[cfg(test)]
pub(crate) mod tests;
