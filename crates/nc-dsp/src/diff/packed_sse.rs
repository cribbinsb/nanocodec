//! Squared error over four strided rows and a packed 4×4 predictor.

use nc_common::PlaneView;

pub(super) fn scalar(src: &PlaneView<'_>, pred: &[u8; 16]) -> u32 {
    pred.as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .flat_map(|(y, row)| src.row(y)[..4].iter().zip(row))
        .map(|(&source, &prediction)| {
            let delta = i32::from(source) - i32::from(prediction);
            (delta * delta) as u32
        })
        .sum()
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
pub(super) unsafe fn avx2(src: &PlaneView<'_>, pred: &[u8; 16]) -> u32 {
    use core::arch::x86_64::{
        _mm_add_epi32, _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_insert_epi32, _mm_loadu_si128,
        _mm_srli_si128, _mm256_castsi256_si128, _mm256_cvtepu8_epi16, _mm256_extracti128_si256,
        _mm256_madd_epi16, _mm256_sub_epi16,
    };
    let (ptr, stride) = (src.data().as_ptr(), src.stride());
    // SAFETY: the caller checked four readable bytes per source row and
    // the predictor holds a complete vector. The row operands fold into memory loads.
    let (source, prediction) = unsafe {
        let row = |y| ptr.add(y * stride).cast::<i32>().read_unaligned();
        let packed = _mm_cvtsi32_si128(row(0));
        let packed = _mm_insert_epi32::<1>(packed, row(1));
        let packed = _mm_insert_epi32::<2>(packed, row(2));
        let packed = _mm_insert_epi32::<3>(packed, row(3));
        (packed, _mm_loadu_si128(pred.as_ptr().cast()))
    };
    let difference = _mm256_sub_epi16(
        _mm256_cvtepu8_epi16(source),
        _mm256_cvtepu8_epi16(prediction),
    );
    let squares = _mm256_madd_epi16(difference, difference);
    let four = _mm_add_epi32(
        _mm256_castsi256_si128(squares),
        _mm256_extracti128_si256::<1>(squares),
    );
    let two = _mm_add_epi32(four, _mm_srli_si128::<8>(four));
    _mm_cvtsi128_si32(_mm_add_epi32(two, _mm_srli_si128::<4>(two))) as u32
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
pub(super) unsafe fn neon(src: &PlaneView<'_>, pred: &[u8; 16]) -> u32 {
    use core::arch::aarch64::{
        vabdq_u8, vaddvq_u32, vget_low_u8, vld1q_u8, vmull_high_u8, vmull_u8, vpadalq_u16,
        vpaddlq_u16,
    };
    // SAFETY: Dsp checked four pixels in each row. The predictor holds 16 bytes.
    let (source, prediction) = unsafe {
        (
            crate::simd::neon::load_u8_4x4(src.data().as_ptr(), src.stride()),
            vld1q_u8(pred.as_ptr()),
        )
    };
    let difference = vabdq_u8(source, prediction);
    let low = vget_low_u8(difference);
    let low = vmull_u8(low, low);
    let high = vmull_high_u8(difference, difference);
    vaddvq_u32(vpadalq_u16(vpaddlq_u16(low), high))
}

/// Byte absolute differences and a dot product follow libvpx v1.16.0
/// `vpx_dsp/arm/variance_neon_dotprod.c` (BSD-3-Clause, `THIRD_PARTY.md`).
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon,dotprod")]
pub(super) unsafe fn neon_dotprod(src: &PlaneView<'_>, pred: &[u8; 16]) -> u32 {
    use crate::simd::neon_dot::udot;
    use core::arch::aarch64::{vabdq_u8, vaddvq_u32, vdupq_n_u32, vld1q_u8};
    // SAFETY: Dsp checked four pixels in each row. The predictor holds 16 bytes.
    let (source, prediction) = unsafe {
        (
            crate::simd::neon::load_u8_4x4(src.data().as_ptr(), src.stride()),
            vld1q_u8(pred.as_ptr()),
        )
    };
    let difference = vabdq_u8(source, prediction);
    vaddvq_u32(udot(vdupq_n_u32(0), difference, difference))
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[target_feature(enable = "simd128")]
pub(super) unsafe fn simd128(src: &PlaneView<'_>, pred: &[u8; 16]) -> u32 {
    use core::arch::wasm32::{
        i16x8_sub, i32x4_add, i32x4_dot_i16x8, i32x4_extract_lane, i32x4_shuffle,
        u16x8_extend_high_u8x16, u16x8_extend_low_u8x16, v128_load, v128_load32_lane,
        v128_load32_zero,
    };
    let (ptr, stride) = (src.data().as_ptr(), src.stride());
    // SAFETY: lane loads read exactly four bytes per checked source row,
    // and the predictor holds exactly sixteen readable bytes.
    let (source, prediction) = unsafe {
        let packed = v128_load32_zero(ptr.cast());
        let packed = v128_load32_lane::<1>(packed, ptr.add(stride).cast());
        let packed = v128_load32_lane::<2>(packed, ptr.add(2 * stride).cast());
        let packed = v128_load32_lane::<3>(packed, ptr.add(3 * stride).cast());
        (packed, v128_load(pred.as_ptr().cast()))
    };
    let low = i16x8_sub(
        u16x8_extend_low_u8x16(source),
        u16x8_extend_low_u8x16(prediction),
    );
    let high = i16x8_sub(
        u16x8_extend_high_u8x16(source),
        u16x8_extend_high_u8x16(prediction),
    );
    let four = i32x4_add(i32x4_dot_i16x8(low, low), i32x4_dot_i16x8(high, high));
    let two = i32x4_add(four, i32x4_shuffle::<2, 3, 0, 1>(four, four));
    i32x4_extract_lane::<0>(i32x4_add(two, i32x4_shuffle::<1, 0, 3, 2>(two, two))) as u32
}
