//! The AVX-512 (Ice Lake) instantiations of the high-bit-depth AV1
//! motion-compensation kernels and their function table; the 4-wide put and
//! 8-wide prep stay on the AVX2 kernels.

use super::avx2::{prep_w8, put_w4};
use super::halves::{unscaled_prep_halves, unscaled_put_halves};
use super::{
    Av1Filters, Av1McAxis, Av1Taps, BitDepth, HighAv1McFns, PlaneView, PlaneViewMut,
    scaled_prep_lanes, scaled_put_lanes, unscaled_prep_lanes, unscaled_put_lanes,
};
use crate::mc::av1::high_blend::x86::AVX512_BLENDS;
use crate::simd::avx2::{I16x4, I16x8, I16x16};
use crate::simd::avx512_i16::I16x32;

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl")]
unsafe fn put_w8_512(
    src: (&[u16], usize),
    dst: (&mut [u16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    // SAFETY: this entry uses the complete Ice Lake feature set.
    unsafe { unscaled_put_halves::<I16x16, 8, true>(src, dst, h, taps, depth) }
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl")]
unsafe fn prep_w4_512(
    src: (&[u16], usize),
    dst: (&mut [i16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    // SAFETY: this entry uses the complete Ice Lake feature set.
    unsafe { unscaled_prep_halves::<I16x8, 4, true>(src, dst, h, taps, depth) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn put_w16_512(
    src: (&[u16], usize),
    dst: (&mut [u16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    // SAFETY: AVX-512F/BW/VL is enabled by this wrapper.
    unsafe { unscaled_put_halves::<I16x32, 16, true>(src, dst, h, taps, depth) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn put_w32_512(
    src: (&[u16], usize),
    dst: (&mut [u16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    // SAFETY: AVX-512F/BW/VL is enabled by this wrapper.
    unsafe { unscaled_put_lanes::<I16x32, 32, true>(src, dst, h, taps, depth) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn put_w64_512(
    src: (&[u16], usize),
    dst: (&mut [u16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    // SAFETY: AVX-512F/BW/VL is enabled by this wrapper.
    unsafe { unscaled_put_lanes::<I16x32, 64, true>(src, dst, h, taps, depth) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn prep_w16_512(
    src: (&[u16], usize),
    dst: (&mut [i16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    // SAFETY: AVX-512F/BW/VL is enabled by this wrapper.
    unsafe { unscaled_prep_halves::<I16x32, 16, true>(src, dst, h, taps, depth) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn prep_w32_512(
    src: (&[u16], usize),
    dst: (&mut [i16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    // SAFETY: AVX-512F/BW/VL is enabled by this wrapper.
    unsafe { unscaled_prep_lanes::<I16x32, 32, true>(src, dst, h, taps, depth) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn prep_w64_512(
    src: (&[u16], usize),
    dst: (&mut [i16], usize),
    h: usize,
    taps: Av1Taps<'_>,
    depth: BitDepth,
) {
    // SAFETY: AVX-512F/BW/VL is enabled by this wrapper.
    unsafe { unscaled_prep_lanes::<I16x32, 64, true>(src, dst, h, taps, depth) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn scaled_put_avx512(
    filters: Av1Filters,
    window: &PlaneView<'_, u16>,
    size: (usize, usize),
    axes: (Av1McAxis, Av1McAxis),
    dst: &mut PlaneViewMut<'_, u16>,
    depth: BitDepth,
) {
    // SAFETY: AVX-512F/BW/VL is enabled by this wrapper.
    unsafe {
        scaled_put_lanes::<I16x4, I16x8, I16x32>(filters, window, size, axes, dst, depth);
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn scaled_prep_avx512(
    filters: Av1Filters,
    window: &PlaneView<'_, u16>,
    size: (usize, usize),
    axes: (Av1McAxis, Av1McAxis),
    dst: (&mut [i16], usize),
    depth: BitDepth,
) {
    // SAFETY: AVX-512F/BW/VL is enabled by this wrapper.
    unsafe {
        scaled_prep_lanes::<I16x4, I16x8, I16x32>(filters, window, size, axes, dst, depth);
    }
}

pub(super) const AVX512_FNS: HighAv1McFns = HighAv1McFns {
    put: [put_w4, put_w8_512, put_w16_512, put_w32_512, put_w64_512],
    prep: [
        prep_w4_512,
        prep_w8,
        prep_w16_512,
        prep_w32_512,
        prep_w64_512,
    ],
    scaled_put: scaled_put_avx512,
    scaled_prep: scaled_prep_avx512,
    warp8x8: crate::mc::av1::warp_avx512::word,
    blend: AVX512_BLENDS,
};
