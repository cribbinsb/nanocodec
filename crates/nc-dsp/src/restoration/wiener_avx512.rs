//! Ice Lake byte Wiener restoration. The byte and word VNNI dots and fused
//! horizontal/vertical step follow dav1d 1.5.4's
//! `src/x86/looprestoration_avx512.asm` (`wiener_filter7_8bpc`, BSD-2-Clause,
//! see `THIRD_PARTY.md`). The padded stripe supplies 32 columns at a time
//! to a sliding register window, avoiding intermediate stores.

#![allow(clippy::inline_always, unsafe_code)]

use core::arch::x86_64::{
    __m256i, __m512i, _mm_loadu_si128, _mm256_mask_storeu_epi8, _mm512_add_epi16,
    _mm512_broadcast_i32x4, _mm512_cvtusepi16_epi8, _mm512_dpbusd_epi32, _mm512_dpwssds_epi32,
    _mm512_maskz_loadu_epi8, _mm512_max_epi16, _mm512_packs_epi32, _mm512_permutexvar_epi64,
    _mm512_set1_epi32, _mm512_setr_epi64, _mm512_setzero_si512, _mm512_shuffle_epi8,
    _mm512_srai_epi16, _mm512_srai_epi32, _mm512_unpackhi_epi16, _mm512_unpacklo_epi16,
};

use nc_common::PlaneViewMut;

use super::kernels::WIENER_ROWS;
use super::wiener::{FILTER_BITS, ROUND0, ROUND1, SATURATION_BIAS, SATURATION_OFFSET, WienerTaps};
use super::wiener_stripe::checked_window;
use crate::simd::packed_pair;

const STEP: usize = 32;
const DOT_BYTES: usize = 4;
const LANE_BYTES: usize = 16;
/// A packet reads 32 outputs plus six samples of horizontal context.
const SOURCE_MASK: u64 = (1 << (STEP + WIENER_ROWS - 1)) - 1;

/// Order the dword dots so the lane-local pack produces contiguous words.
const fn dot_indices<const SECOND: bool>(taps: [u8; DOT_BYTES]) -> [u8; LANE_BYTES] {
    let mut indices = [0; LANE_BYTES];
    let mut lane = 0;
    while lane < LANE_BYTES / DOT_BYTES {
        let x = lane + if SECOND { LANE_BYTES / DOT_BYTES } else { 0 };
        let mut tap = 0;
        while tap < DOT_BYTES {
            indices[lane * DOT_BYTES + tap] = x as u8 + taps[tap];
            tap += 1;
        }
        lane += 1;
    }
    indices
}

const OUTER_FIRST: [u8; LANE_BYTES] = dot_indices::<false>([0, 1, 5, 6]);
const OUTER_SECOND: [u8; LANE_BYTES] = dot_indices::<true>([0, 1, 5, 6]);
const INNER_FIRST: [u8; LANE_BYTES] = dot_indices::<false>([2, 3, 4, 3]);
const INNER_SECOND: [u8; LANE_BYTES] = dot_indices::<true>([2, 3, 4, 3]);

struct Horizontal {
    outer: __m512i,
    inner: __m512i,
    outer_first: __m512i,
    outer_second: __m512i,
    inner_first: __m512i,
    inner_second: __m512i,
    offset: __m512i,
    lane_offsets: __m512i,
}

impl Horizontal {
    #[inline(always)]
    unsafe fn new([outer, middle, inner, centre]: WienerTaps) -> Self {
        // Split the centre's implicit +128 into +1 and +127. The reduced
        // centre is -128..=90 over the legal outer taps, so both fit i8.
        let outer = i32::from_le_bytes([outer as u8, middle as u8, middle as u8, outer as u8]);
        let inner = i32::from_le_bytes([inner as u8, (centre + 1) as u8, inner as u8, 127]);
        // SAFETY: the Ice Lake features are enabled in the stripe entry.
        unsafe {
            let pattern = |bytes: &[u8; LANE_BYTES]| {
                _mm512_broadcast_i32x4(_mm_loadu_si128(bytes.as_ptr().cast()))
            };
            Self {
                outer: _mm512_set1_epi32(outer),
                inner: _mm512_set1_epi32(inner),
                outer_first: pattern(&OUTER_FIRST),
                outer_second: pattern(&OUTER_SECOND),
                inner_first: pattern(&INNER_FIRST),
                inner_second: pattern(&INNER_SECOND),
                offset: _mm512_set1_epi32(i32::from(SATURATION_OFFSET)),
                // Each 16-byte lane starts eight source samples after the preceding one.
                lane_offsets: _mm512_setr_epi64(0, 1, 1, 2, 2, 3, 3, 4),
            }
        }
    }

    #[inline(always)]
    unsafe fn packet(&self, src: *const u8) -> __m512i {
        // SAFETY: the stripe checks all rounded source packets.
        unsafe {
            let pixels = _mm512_maskz_loadu_epi8(SOURCE_MASK, src.cast());
            let panels = _mm512_permutexvar_epi64(self.lane_offsets, pixels);
            let dot = |outer_indices, inner_indices| {
                let sum = _mm512_dpbusd_epi32(
                    self.offset,
                    _mm512_shuffle_epi8(panels, outer_indices),
                    self.outer,
                );
                _mm512_dpbusd_epi32(sum, _mm512_shuffle_epi8(panels, inner_indices), self.inner)
            };
            let first = dot(self.outer_first, self.inner_first);
            let second = dot(self.outer_second, self.inner_second);
            let clipped = _mm512_packs_epi32(first, second);
            _mm512_srai_epi16::<ROUND0>(clipped)
        }
    }
}

/// The centred horizontal values are -4096..=4095, so row pairs fit i16.
#[inline(always)]
unsafe fn vertical<const FIVE: bool>(
    [top, upper, above, centre, below, lower, bottom]: [__m512i; WIENER_ROWS],
    (outer, inner): (__m512i, __m512i),
) -> __m256i {
    // SAFETY: the stripe entry enables the Ice Lake ISA.
    unsafe {
        let b = _mm512_add_epi16(upper, lower);
        let a = if FIVE {
            b
        } else {
            _mm512_add_epi16(top, bottom)
        };
        let c = _mm512_add_epi16(above, below);
        let zero = _mm512_setzero_si512();
        // The vertical taps sum to 128. Restore the horizontal bias once
        // in the final dot. Signed 32-bit saturation cannot activate:
        // the legal taps and centred rows bound both dots below 2^22.
        let bias = _mm512_set1_epi32(i32::from(SATURATION_BIAS) << FILTER_BITS);
        let dot = |ab, cd| {
            let sum = _mm512_dpwssds_epi32(bias, ab, outer);
            let sum = _mm512_dpwssds_epi32(sum, cd, inner);
            _mm512_srai_epi32::<ROUND1>(sum)
        };
        let low = dot(
            _mm512_unpacklo_epi16(a, b),
            _mm512_unpacklo_epi16(c, centre),
        );
        let high = dot(
            _mm512_unpackhi_epi16(a, b),
            _mm512_unpackhi_epi16(c, centre),
        );
        let words = _mm512_packs_epi32(low, high);
        _mm512_cvtusepi16_epi8(_mm512_max_epi16(words, zero))
    }
}

#[inline(always)]
unsafe fn columns<const FIVE: bool>(
    horizontal: &Horizontal,
    vertical_taps: (__m512i, __m512i),
    (source, stride): (*const u8, usize),
    (destination, dst_stride): (*mut u8, usize),
    (w, h): (usize, usize),
) {
    // SAFETY: the complete source and destination rectangles were checked
    // by the entry point. Masked stores write only the active columns.
    unsafe {
        for x in (0..w).step_by(STEP) {
            let mask = u32::MAX >> (STEP - (w - x).min(STEP));
            let input = source.add(x);
            let mut rows: [__m512i; WIENER_ROWS - 1] =
                core::array::from_fn(|y| horizontal.packet(input.add(y * stride)));
            for y in 0..h {
                let next = horizontal.packet(input.add((y + WIENER_ROWS - 1) * stride));
                let [top, upper, above, centre, below, lower] = rows;
                let bytes = vertical::<FIVE>(
                    [top, upper, above, centre, below, lower, next],
                    vertical_taps,
                );
                _mm256_mask_storeu_epi8(destination.add(y * dst_stride + x).cast(), mask, bytes);
                rows = [upper, above, centre, below, lower, next];
            }
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
pub(super) unsafe fn stripe(
    horizontal: WienerTaps,
    [outer, middle, inner, centre]: WienerTaps,
    (window, stride): (&[u8], usize),
    (w, h): (usize, usize),
    _ring: &mut [i16],
    (dst, x, y): (&mut PlaneViewMut<'_>, usize, usize),
) {
    if checked_window((window, stride), (w, h), (dst, x, y), (STEP, STEP)).is_none() {
        return;
    }
    let dst_stride = dst.stride();
    // SAFETY: the shared checks cover each source packet and exact output.
    unsafe {
        let destination = dst.data_mut().as_mut_ptr().add(y * dst_stride + x);
        let horizontal = Horizontal::new(horizontal);
        let vertical_taps = (
            _mm512_set1_epi32(packed_pair(outer, middle)),
            _mm512_set1_epi32(packed_pair(inner, centre)),
        );
        if outer == 0 {
            columns::<true>(
                &horizontal,
                vertical_taps,
                (window.as_ptr(), stride),
                (destination, dst_stride),
                (w, h),
            );
        } else {
            columns::<false>(
                &horizontal,
                vertical_taps,
                (window.as_ptr(), stride),
                (destination, dst_stride),
                (w, h),
            );
        }
    }
}
