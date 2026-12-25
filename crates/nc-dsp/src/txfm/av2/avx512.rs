//! AVX-512 AV2 forward transforms at 16, 32 and 64 points: the paired
//! 16-bit butterflies of [`super::paired`] (as AVX2) on 16 lanes, so each
//! pass covers sixteen lines per vector instead of eight. The arithmetic is
//! shared with AVX2. The two widest entries fuse bounded word products in
//! independent dword accumulators.

use core::arch::x86_64::{
    _mm512_add_epi16, _mm512_loadu_si512, _mm512_packus_epi16, _mm512_setzero_si512,
    _mm512_storeu_si512, _mm512_unpackhi_epi8, _mm512_unpackhi_epi16, _mm512_unpacklo_epi8,
    _mm512_unpacklo_epi16,
};
use nc_common::PlaneViewMut;

use super::typed::Av2TxType;
use super::typed_lanes::{self, Av2TypedFns};
use super::{Av2TxSize, Av2TxfmFns, generic as g, paired, size_of_side};
use crate::simd::avx512::I32x16;

/// Overrides the forward transforms of 16 points and more.
pub(crate) fn install(table: &mut Av2TxfmFns) {
    table.forward[2..].copy_from_slice(&[forward::<16>, forward_vnni::<32>, forward64_vnni]);
}

pub(crate) fn install_typed(table: &mut Av2TypedFns) {
    table.forward[2..].copy_from_slice(&[typed_forward::<16>, typed_forward::<32>]);
    table.inverse[2..].copy_from_slice(&[typed_inverse::<16>, typed_inverse::<32>]);
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn typed_forward<const N: usize>(
    transform: Av2TxType,
    residual: &[i16],
    stride: usize,
    output: &mut [i32],
) {
    // SAFETY: AVX-512 is enabled, and both installed sizes have sixteen lanes per tile.
    unsafe { typed_lanes::forward::<I32x16, N>(transform, residual, stride, output) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn typed_inverse<const N: usize>(
    transform: Av2TxType,
    coefficients: &[i16],
    output: &mut [i16],
) {
    // SAFETY: same ISA and tile-size contract as the forward entry.
    unsafe { typed_lanes::inverse::<I32x16, N>(transform, coefficients, output) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn forward<const N: usize>(residual: &[i16], stride: usize, out: &mut [i32]) {
    let shifts = const { size_of_side(N) }.forward_shifts();
    // SAFETY: AVX-512F/BW/VL are enabled for this function; 16 lanes <= C.
    unsafe { paired::forward::<I32x16, N, N>(residual, stride, shifts, out) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn forward_vnni<const N: usize>(residual: &[i16], stride: usize, out: &mut [i32]) {
    let shifts = const { size_of_side(N) }.forward_shifts();
    // SAFETY: AVX-512F/BW/VL/VNNI are enabled for this function.
    unsafe { forward_dots::<N>(residual, stride, shifts, out) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn forward64_vnni(residual: &[i16], stride: usize, out: &mut [i32]) {
    let folded = g::fold_residual64(residual, stride);
    // SAFETY: AVX-512F/BW/VL/VNNI are enabled for this function.
    unsafe { forward_dots::<32>(&folded, 32, Av2TxSize::Tx64.forward_shifts(), out) }
}

/// The paired forward of side `N` with VNNI word dots.
///
/// # Safety
/// As [`paired::forward_with_dots`]; AVX-512 VNNI must be available.
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn forward_dots<const N: usize>(
    residual: &[i16],
    stride: usize,
    shifts: (u32, u32),
    out: &mut [i32],
) {
    // SAFETY: the caller checked the full typed block. A highest odd
    // level has at most 16 signed word terms with |weight| <= 90, so
    // the independent dword chains cannot reach saturation.
    unsafe {
        paired::forward_with_dots::<I32x16, N, N, true>(
            residual,
            stride,
            shifts,
            out,
            |acc, pairs, weight| pairs.add_dot_sat_vnni(acc, weight),
        );
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
pub(super) unsafe fn inverse_large(
    coefficients: &[i16],
    rows: usize,
    narrow: bool,
    shifts: (u32, u32),
    residual: &mut [i16; 1024],
) {
    // SAFETY: the caller has checked the coded area, ISA and row bound.
    unsafe {
        paired::inverse_from_columns::<I32x16, 32>(
            coefficients,
            rows,
            narrow,
            shifts,
            residual,
            |acc, pairs, weight| {
                // A paired odd half contains at most 16 signed word products
                // with weights within ±90. The sum is bounded by 47,185,920.
                // Saturation is unreachable and keeps LLVM from splitting
                // the word dot into multiply-add and add instructions.
                pairs.add_dot_sat_vnni(acc, weight)
            },
        );
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(super) unsafe fn add_repeated_residual(dst: &mut PlaneViewMut<'_>, residual: &[i16; 1024]) {
    let stride = dst.stride();
    let dst = &mut dst.data_mut()[..63 * stride + 64];
    let zero = _mm512_setzero_si512();
    // SAFETY: each checked row has one vector of residuals and a vector
    // of pixels. The residual plus prediction fits signed i16.
    unsafe {
        for (y, row) in residual.as_chunks::<32>().0.iter().enumerate() {
            let r = _mm512_loadu_si512(row.as_ptr().cast());
            let lo = _mm512_unpacklo_epi16(r, r);
            let hi = _mm512_unpackhi_epi16(r, r);
            let pair = dst.as_mut_ptr().add(2 * y * stride);
            for offset in [0, stride] {
                let ptr = pair.add(offset);
                let pred = _mm512_loadu_si512(ptr.cast());
                let a = _mm512_add_epi16(_mm512_unpacklo_epi8(pred, zero), lo);
                let b = _mm512_add_epi16(_mm512_unpackhi_epi8(pred, zero), hi);
                _mm512_storeu_si512(ptr.cast(), _mm512_packus_epi16(a, b));
            }
        }
    }
}
