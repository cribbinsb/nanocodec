//! Packed high-depth compound mask blending with dav1d's AVX2 word dots
//! (`src/x86/mc16_avx2.asm`, BSD-2-Clause, see `docs/licenses/dav1d`).

use core::arch::x86_64::{
    __m256i, _mm_castsi128_pd, _mm_cvtsi32_si128, _mm_loadu_si128, _mm_storeh_pd, _mm_storel_epi64,
    _mm_storeu_si128, _mm256_add_epi16, _mm256_add_epi32, _mm256_castsi256_si128,
    _mm256_cvtepu8_epi16, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_madd_epi16,
    _mm256_maddubs_epi16, _mm256_packus_epi32, _mm256_set1_epi8, _mm256_set1_epi16,
    _mm256_set1_epi32, _mm256_srai_epi32, _mm256_srl_epi16, _mm256_srli_epi16, _mm256_storeu_si256,
    _mm256_sub_epi16, _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
};
use nc_common::{BitDepth, PlaneViewMut};

use super::{Av1CompoundPred, Av1Mask, packed_word_mask, x86::AVX2_MASK_FALLBACK};

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn store<const WIDTH: usize>(dst: *mut u16, stride: usize, pixels: __m256i) {
    // SAFETY: each narrow packet contains only complete rows. A wide
    // packet is sixteen active samples of a validated row.
    unsafe {
        match WIDTH {
            4 => {
                let top = _mm256_castsi256_si128(pixels);
                let bottom = _mm256_extracti128_si256::<1>(pixels);
                _mm_storel_epi64(dst.cast(), top);
                _mm_storeh_pd(dst.add(stride).cast(), _mm_castsi128_pd(top));
                _mm_storel_epi64(dst.add(2 * stride).cast(), bottom);
                _mm_storeh_pd(dst.add(3 * stride).cast(), _mm_castsi128_pd(bottom));
            }
            8 => {
                _mm_storeu_si128(dst.cast(), _mm256_castsi256_si128(pixels));
                _mm_storeu_si128(
                    dst.add(stride).cast(),
                    _mm256_extracti128_si256::<1>(pixels),
                );
            }
            _ => _mm256_storeu_si256(dst.cast(), pixels),
        }
    }
}

#[inline(never)]
#[target_feature(enable = "avx2")]
unsafe fn packed<const WIDTH: usize, const SUB_X: bool>(
    first: *const i16,
    second: *const i16,
    mask: *const u8,
    dst: *mut u16,
    stride: usize,
    height: usize,
    shift: u32,
) {
    let rows = match WIDTH {
        4 => 4,
        8 => 2,
        _ => 1,
    };
    let round = _mm256_set1_epi32(8192 * 64 + (1 << (shift + 3)));
    let shift = _mm_cvtsi32_si128(shift as i32);
    let maximum = _mm256_set1_epi16(64);
    // SAFETY: the checked entry covers every packed source and
    // destination row with complete sixteen-sample packets.
    unsafe {
        for block in 0..height / rows {
            let row = block * rows;
            let out = dst.add(row * stride);
            for column in (0..WIDTH).step_by(16) {
                let offset = row * WIDTH + column;
                let weights = if SUB_X {
                    let bytes = _mm256_loadu_si256(mask.add(2 * offset).cast());
                    let pairs = _mm256_maddubs_epi16(bytes, _mm256_set1_epi8(1));
                    _mm256_srli_epi16::<1>(_mm256_add_epi16(pairs, _mm256_set1_epi16(1)))
                } else {
                    _mm256_cvtepu8_epi16(_mm_loadu_si128(mask.add(offset).cast()))
                };
                let complement = _mm256_sub_epi16(maximum, weights);
                let pred0 = _mm256_loadu_si256(first.add(offset).cast());
                let pred1 = _mm256_loadu_si256(second.add(offset).cast());
                let lo = _mm256_add_epi32(
                    round,
                    _mm256_madd_epi16(
                        _mm256_unpacklo_epi16(pred0, pred1),
                        _mm256_unpacklo_epi16(weights, complement),
                    ),
                );
                let hi = _mm256_add_epi32(
                    round,
                    _mm256_madd_epi16(
                        _mm256_unpackhi_epi16(pred0, pred1),
                        _mm256_unpackhi_epi16(weights, complement),
                    ),
                );
                // The unsigned saturation clips exactly to the pixel
                // maximum after the remaining 10- or 12-bit shift.
                let pixels = _mm256_srl_epi16(
                    _mm256_packus_epi32(_mm256_srai_epi32::<4>(lo), _mm256_srai_epi32::<4>(hi)),
                    shift,
                );
                store::<WIDTH>(out.add(column), stride, pixels);
            }
        }
    }
}

#[inline(always)]
unsafe fn dispatch<const SUB_X: bool>(
    first: *const i16,
    second: *const i16,
    mask: *const u8,
    dst: *mut u16,
    stride: usize,
    size: (usize, usize),
    shift: u32,
) {
    // SAFETY: blend validated the incoming packed extents.
    unsafe {
        match size.0 {
            4 => packed::<4, SUB_X>(first, second, mask, dst, stride, size.1, shift),
            8 => packed::<8, SUB_X>(first, second, mask, dst, stride, size.1, shift),
            16 => packed::<16, SUB_X>(first, second, mask, dst, stride, size.1, shift),
            32 => packed::<32, SUB_X>(first, second, mask, dst, stride, size.1, shift),
            _ => packed::<64, SUB_X>(first, second, mask, dst, stride, size.1, shift),
        }
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn blend(
    p0: Av1CompoundPred<'_>,
    p1: Av1CompoundPred<'_>,
    mask: Av1Mask<'_>,
    size: (usize, usize),
    dst: &mut PlaneViewMut<'_, u16>,
    depth: BitDepth,
) {
    if packed_word_mask::<16>(p0, p1, mask, size, dst, depth) {
        let first = p0.data.as_ptr();
        let second = p1.data.as_ptr();
        let weights = mask.data.as_ptr();
        let stride = dst.stride();
        let out = dst.data_mut().as_mut_ptr();
        let shift = 2 + super::inter_post_round(depth);
        // SAFETY: the checked entry covers all packed sources and rows.
        unsafe {
            if mask.sub_x {
                dispatch::<true>(first, second, weights, out, stride, size, shift);
            } else {
                dispatch::<false>(first, second, weights, out, stride, size, shift);
            }
        }
        return;
    }
    // SAFETY: selected by the AVX2 table. The generic path checks its spans.
    unsafe { AVX2_MASK_FALLBACK(p0, p1, mask, size, dst, depth) };
}
