//! Packed high-depth compound mask blending.
//!
//! Word dots, saturating pack and fused difference weights follow dav1d 1.5.4
//! (`src/x86/mc16_avx512.asm`, BSD-2-Clause, see `docs/licenses/dav1d`).

use core::arch::x86_64::{
    __m128i, __m512i, _mm_cvtsi32_si128, _mm_storeu_si128, _mm256_loadu_si256, _mm256_storeu_si256,
    _mm512_abs_epi16, _mm512_add_epi16, _mm512_castsi512_si256, _mm512_cvtepu8_epi16,
    _mm512_cvtusepi16_epi8, _mm512_dpwssd_epi32, _mm512_extracti64x4_epi64, _mm512_loadu_si512,
    _mm512_maddubs_epi16, _mm512_mask_blend_epi16, _mm512_packus_epi32, _mm512_set1_epi8,
    _mm512_set1_epi16, _mm512_set1_epi32, _mm512_srai_epi32, _mm512_srl_epi16, _mm512_srli_epi16,
    _mm512_storeu_si512, _mm512_sub_epi16, _mm512_subs_epi16, _mm512_subs_epu16,
    _mm512_unpackhi_epi16, _mm512_unpacklo_epi16,
};
use nc_common::{BitDepth, PlaneViewMut};

use super::{Av1CompoundPred, Av1Mask, x86::AVX512_MASK_FALLBACK};

#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
fn dot(
    a: __m512i,
    b: __m512i,
    (m, n): (__m512i, __m512i),
    round: __m512i,
    shift: __m128i,
) -> __m512i {
    let lo = _mm512_dpwssd_epi32(
        round,
        _mm512_unpacklo_epi16(a, b),
        _mm512_unpacklo_epi16(m, n),
    );
    let hi = _mm512_dpwssd_epi32(
        round,
        _mm512_unpackhi_epi16(a, b),
        _mm512_unpackhi_epi16(m, n),
    );
    // Saturating at 16 bits after the first shift clips to exactly the
    // depth's pixel range once the remaining unsigned shift has run.
    _mm512_srl_epi16(
        _mm512_packus_epi32(_mm512_srai_epi32::<4>(lo), _mm512_srai_epi32::<4>(hi)),
        shift,
    )
}

#[inline]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn store<const W: usize>(dst: *mut u16, stride: usize, pixels: __m512i) {
    // SAFETY: the packet contains complete rows for narrow widths, or
    // 32 active samples of a validated wider row.
    unsafe {
        match W {
            4 => {
                let rows: [u64; 8] = core::mem::transmute(pixels);
                for (row, data) in rows.into_iter().enumerate() {
                    dst.add(row * stride).cast::<u64>().write_unaligned(data);
                }
            }
            8 => {
                let rows: [__m128i; 4] = core::mem::transmute(pixels);
                for (row, data) in rows.into_iter().enumerate() {
                    _mm_storeu_si128(dst.add(row * stride).cast(), data);
                }
            }
            16 => {
                _mm256_storeu_si256(dst.cast(), _mm512_castsi512_si256(pixels));
                _mm256_storeu_si256(
                    dst.add(stride).cast(),
                    _mm512_extracti64x4_epi64::<1>(pixels),
                );
            }
            _ => _mm512_storeu_si512(dst.cast(), pixels),
        }
    }
}

#[inline(never)]
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn packed<const W: usize, const SUB_X: bool>(
    a: *const i16,
    b: *const i16,
    mask: *const u8,
    dst: *mut u16,
    stride: usize,
    height: usize,
    shift: u32,
) {
    let group = 32 / W.min(32);
    let round = _mm512_set1_epi32(8192 * 64 + (1 << (shift + 3)));
    let shift = _mm_cvtsi32_si128(shift as i32);
    // SAFETY: all packed sources have an exact validated footprint.
    // There are no partial packets, and the destination spans every row.
    unsafe {
        for block in 0..height / group {
            let y = block * group;
            let out = dst.add(y * stride);
            for x in (0..W).step_by(32) {
                let off = y * W + x;
                let m = if SUB_X {
                    let bytes = _mm512_loadu_si512(mask.add(2 * off).cast());
                    let pairs = _mm512_maddubs_epi16(bytes, _mm512_set1_epi8(1));
                    _mm512_srli_epi16::<1>(_mm512_add_epi16(pairs, _mm512_set1_epi16(1)))
                } else {
                    _mm512_cvtepu8_epi16(_mm256_loadu_si256(mask.add(off).cast()))
                };
                let p0 = _mm512_loadu_si512(a.add(off).cast());
                let p1 = _mm512_loadu_si512(b.add(off).cast());
                let complement = _mm512_sub_epi16(_mm512_set1_epi16(64), m);
                store::<W>(
                    out.add(x),
                    stride,
                    dot(p0, p1, (m, complement), round, shift),
                );
            }
        }
    }
}

#[inline]
fn supports(
    p0: Av1CompoundPred<'_>,
    p1: Av1CompoundPred<'_>,
    (w, h): (usize, usize),
    dst: &PlaneViewMut<'_, u16>,
    depth: BitDepth,
) -> bool {
    matches!(depth.bits(), 10 | 12)
        && (4..=128).contains(&w)
        && w.is_power_of_two()
        && (1..=128).contains(&h)
        && (w * h).is_multiple_of(32)
        && p0.stride == w
        && p1.stride == w
        && p0.data.len() >= w * h
        && p1.data.len() >= w * h
        && dst.width() >= w
        && dst.height() >= h
}

#[inline(always)]
unsafe fn dispatch<const SUB_X: bool>(
    a: *const i16,
    b: *const i16,
    mask: *const u8,
    dst: *mut u16,
    stride: usize,
    (w, h): (usize, usize),
    shift: u32,
) {
    // SAFETY: the checked entry validated the shape and all row spans.
    unsafe {
        match w {
            4 => packed::<4, SUB_X>(a, b, mask, dst, stride, h, shift),
            8 => packed::<8, SUB_X>(a, b, mask, dst, stride, h, shift),
            16 => packed::<16, SUB_X>(a, b, mask, dst, stride, h, shift),
            32 => packed::<32, SUB_X>(a, b, mask, dst, stride, h, shift),
            64 => packed::<64, SUB_X>(a, b, mask, dst, stride, h, shift),
            _ => {}
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
pub(super) unsafe fn blend(
    p0: Av1CompoundPred<'_>,
    p1: Av1CompoundPred<'_>,
    mask: Av1Mask<'_>,
    (w, h): (usize, usize),
    dst: &mut PlaneViewMut<'_, u16>,
    depth: BitDepth,
) {
    if !mask.sub_y
        && w <= 64
        && supports(p0, p1, (w, h), dst, depth)
        && mask.stride == w << usize::from(mask.sub_x)
        && mask.data.len() >= (w * h) << usize::from(mask.sub_x)
    {
        let a = p0.data.as_ptr();
        let b = p1.data.as_ptr();
        let weights = mask.data.as_ptr();
        let stride = dst.stride();
        let out = dst.data_mut().as_mut_ptr();
        // SAFETY: the entry validates complete packed footprints.
        unsafe {
            let shift = 2 + super::inter_post_round(depth);
            if mask.sub_x {
                dispatch::<true>(a, b, weights, out, stride, (w, h), shift);
            } else {
                dispatch::<false>(a, b, weights, out, stride, (w, h), shift);
            }
        }
        return;
    }
    // SAFETY: dispatched on Ice Lake, and the generic path validates its inputs.
    unsafe { AVX512_MASK_FALLBACK(p0, p1, mask, (w, h), dst, depth) };
}

#[inline(never)]
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn packed_difference<const W: usize>(
    a: *const i16,
    b: *const i16,
    mask: *mut u8,
    dst: *mut u16,
    stride: usize,
    height: usize,
    shift: u32,
    inverse: bool,
) {
    let group = 32 / W.min(32);
    let maximum = _mm512_set1_epi16(64);
    // For 10 and 12 bits, the 14-bit intermediate makes the same
    // difference weight. The minor weight reaches zero well before
    // the signed subtraction saturates.
    let limit = _mm512_set1_epi16((64 - super::DIFFERENCE_BASE + 1) * 1024 - 33);
    let select_minor = 0u32.wrapping_sub(u32::from(inverse));
    let round = _mm512_set1_epi32(8192 * 64 + (1 << (shift + 3)));
    let shift = _mm_cvtsi32_si128(shift as i32);
    // SAFETY: all packed sources and outputs have one full span per packet.
    unsafe {
        for block in 0..height / group {
            let y = block * group;
            let out = dst.add(y * stride);
            for x in (0..W).step_by(32) {
                let off = y * W + x;
                let p0 = _mm512_loadu_si512(a.add(off).cast());
                let p1 = _mm512_loadu_si512(b.add(off).cast());
                let diff = _mm512_abs_epi16(_mm512_subs_epi16(p0, p1));
                let minor = _mm512_srli_epi16::<10>(_mm512_subs_epu16(limit, diff));
                let major = _mm512_sub_epi16(maximum, minor);
                let first = _mm512_mask_blend_epi16(select_minor, major, minor);
                let second = _mm512_mask_blend_epi16(select_minor, minor, major);
                _mm256_storeu_si256(mask.add(off).cast(), _mm512_cvtusepi16_epi8(first));
                store::<W>(
                    out.add(x),
                    stride,
                    dot(p0, p1, (first, second), round, shift),
                );
            }
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
pub(super) unsafe fn blend_difference(
    p0: Av1CompoundPred<'_>,
    p1: Av1CompoundPred<'_>,
    inverse: bool,
    (w, h): (usize, usize),
    mask: &mut [u8],
    dst: &mut PlaneViewMut<'_, u16>,
    depth: BitDepth,
) -> bool {
    if !supports(p0, p1, (w, h), dst, depth) || mask.len() < w * h {
        return false;
    }
    let a = p0.data.as_ptr();
    let b = p1.data.as_ptr();
    let weights = mask.as_mut_ptr();
    let stride = dst.stride();
    let out = dst.data_mut().as_mut_ptr();
    let shift = 2 + super::inter_post_round(depth);
    // SAFETY: the checked spans cover complete packed source packets and
    // every requested sample in both outputs.
    unsafe {
        match w {
            4 => packed_difference::<4>(a, b, weights, out, stride, h, shift, inverse),
            8 => packed_difference::<8>(a, b, weights, out, stride, h, shift, inverse),
            16 => packed_difference::<16>(a, b, weights, out, stride, h, shift, inverse),
            32 => packed_difference::<32>(a, b, weights, out, stride, h, shift, inverse),
            64 => packed_difference::<64>(a, b, weights, out, stride, h, shift, inverse),
            128 => packed_difference::<128>(a, b, weights, out, stride, h, shift, inverse),
            _ => return false,
        }
    }
    true
}
