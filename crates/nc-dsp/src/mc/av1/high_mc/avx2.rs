//! The AVX2 instantiations of the high-bit-depth AV1 motion-compensation
//! kernels and their function table.

use super::halves::{unscaled_prep_halves, unscaled_put_halves};
use super::{
    Av1Filters, Av1McAxis, Av1Taps, BitDepth, HighAv1McFns, PlaneView, PlaneViewMut, WarpOut,
    WarpPhases, scaled_prep_lanes, scaled_put_lanes, unscaled_prep_lanes, unscaled_put_lanes,
    warp8x8_u16_lanes,
};
use crate::mc::av1::high_blend::x86::AVX2_BLENDS;
use crate::simd::avx2::{I16x4, I16x8, I16x16};

macro_rules! avx2_unscaled_halves {
    ($put:ident, $prep:ident, $v:ty, $w:literal) => {
        #[target_feature(enable = "avx2")]
        pub(super) unsafe fn $put(
            src: (&[u16], usize),
            dst: (&mut [u16], usize),
            h: usize,
            taps: Av1Taps<'_>,
            depth: BitDepth,
        ) {
            // SAFETY: AVX2 is enabled by this wrapper.
            unsafe { unscaled_put_halves::<$v, $w, false>(src, dst, h, taps, depth) }
        }
        #[target_feature(enable = "avx2")]
        pub(super) unsafe fn $prep(
            src: (&[u16], usize),
            dst: (&mut [i16], usize),
            h: usize,
            taps: Av1Taps<'_>,
            depth: BitDepth,
        ) {
            // SAFETY: AVX2 is enabled by this wrapper.
            unsafe { unscaled_prep_halves::<$v, $w, false>(src, dst, h, taps, depth) }
        }
    };
}

macro_rules! avx2_unscaled {
    ($put:ident, $prep:ident, $v:ty, $w:literal) => {
        #[target_feature(enable = "avx2")]
        unsafe fn $put(
            src: (&[u16], usize),
            dst: (&mut [u16], usize),
            h: usize,
            taps: Av1Taps<'_>,
            depth: BitDepth,
        ) {
            // SAFETY: AVX2 is enabled by this wrapper.
            unsafe { unscaled_put_lanes::<$v, $w, false>(src, dst, h, taps, depth) }
        }
        #[target_feature(enable = "avx2")]
        unsafe fn $prep(
            src: (&[u16], usize),
            dst: (&mut [i16], usize),
            h: usize,
            taps: Av1Taps<'_>,
            depth: BitDepth,
        ) {
            // SAFETY: AVX2 is enabled by this wrapper.
            unsafe { unscaled_prep_lanes::<$v, $w, false>(src, dst, h, taps, depth) }
        }
    };
}

avx2_unscaled_halves!(put_w4, prep_w4, I16x8, 4);
avx2_unscaled_halves!(put_w8, prep_w8, I16x16, 8);
avx2_unscaled!(put_w16, prep_w16, I16x16, 16);
avx2_unscaled!(put_w32, prep_w32, I16x16, 32);
avx2_unscaled!(put_w64, prep_w64, I16x16, 64);

#[target_feature(enable = "avx2")]
unsafe fn scaled_put_avx2(
    filters: Av1Filters,
    window: &PlaneView<'_, u16>,
    size: (usize, usize),
    axes: (Av1McAxis, Av1McAxis),
    dst: &mut PlaneViewMut<'_, u16>,
    depth: BitDepth,
) {
    // SAFETY: AVX2 is enabled by this wrapper.
    unsafe {
        scaled_put_lanes::<I16x4, I16x8, I16x16>(filters, window, size, axes, dst, depth);
    }
}

#[target_feature(enable = "avx2")]
unsafe fn scaled_prep_avx2(
    filters: Av1Filters,
    window: &PlaneView<'_, u16>,
    size: (usize, usize),
    axes: (Av1McAxis, Av1McAxis),
    dst: (&mut [i16], usize),
    depth: BitDepth,
) {
    // SAFETY: AVX2 is enabled by this wrapper.
    unsafe {
        scaled_prep_lanes::<I16x4, I16x8, I16x16>(filters, window, size, axes, dst, depth);
    }
}

#[target_feature(enable = "avx2")]
unsafe fn warp8x8_avx2(
    window: (&[u16], usize),
    phases: &WarpPhases,
    rounds: (u32, u32),
    out: &mut WarpOut,
) {
    // SAFETY: AVX2 is enabled by this wrapper.
    unsafe { warp8x8_u16_lanes::<I16x8>(window, phases, rounds, out) }
}

pub(super) const AVX2_FNS: HighAv1McFns = HighAv1McFns {
    put: [put_w4, put_w8, put_w16, put_w32, put_w64],
    prep: [prep_w4, prep_w8, prep_w16, prep_w32, prep_w64],
    scaled_put: scaled_put_avx2,
    scaled_prep: scaled_prep_avx2,
    warp8x8: warp8x8_avx2,
    blend: AVX2_BLENDS,
};
