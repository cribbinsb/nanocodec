//! Byte edge statistics in 32-sample chunks, following uvg266's
//! `calc_sao_edge_dir_avx2` (BSD-3-Clause, see `THIRD_PARTY.md`).
//! Counts and signed differences share one mask per category. Byte SAD
//! against zero adds eight masked samples without widening them individually.

#![allow(clippy::inline_always)]

use super::{Rect, SaoStats};
use core::arch::x86_64::{
    __m256i, _mm_loadl_epi64, _mm_loadu_si128, _mm_unpacklo_epi64, _mm256_add_epi8,
    _mm256_add_epi64, _mm256_and_si256, _mm256_castsi128_si256, _mm256_cmpeq_epi8,
    _mm256_cmpgt_epi8, _mm256_inserti128_si256, _mm256_loadu_si256, _mm256_movemask_epi8,
    _mm256_or_si256, _mm256_sad_epu8, _mm256_set1_epi8, _mm256_set1_epi32, _mm256_setzero_si256,
    _mm256_sign_epi8, _mm256_storeu_si256, _mm256_sub_epi64, _mm256_subs_epi8, _mm256_xor_si256,
    _mm256_zextsi128_si256,
};

const LANES: usize = 32;
const HALF: usize = LANES / 2;
const SMALL_HALF: usize = HALF / 2;
const LANE_INDEX: [i8; LANES] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31,
];
const EDGE_CATEGORIES: [i8; 4] = [-2, -1, 1, 2];

struct Accumulators {
    sums: [__m256i; 4],
    counts: [u32; 4],
}

impl Accumulators {
    #[inline(always)]
    unsafe fn add(
        &mut self,
        source: __m256i,
        center: __m256i,
        a: __m256i,
        b: __m256i,
        valid: __m256i,
    ) {
        // SAFETY: this helper inlines only into the AVX2 and POPCNT entry.
        unsafe {
            let bias = _mm256_set1_epi8(-128);
            let center_signed = _mm256_xor_si256(center, bias);
            let sign = |neighbor| {
                _mm256_sign_epi8(
                    _mm256_set1_epi8(1),
                    _mm256_subs_epi8(center_signed, _mm256_xor_si256(neighbor, bias)),
                )
            };
            let edge = _mm256_and_si256(_mm256_add_epi8(sign(a), sign(b)), valid);
            let zero = _mm256_setzero_si256();
            for (k, category) in EDGE_CATEGORIES.into_iter().enumerate() {
                let mask = _mm256_cmpeq_epi8(edge, _mm256_set1_epi8(category));
                self.counts[k] += (_mm256_movemask_epi8(mask) as u32).count_ones();
                let src_sum = _mm256_sad_epu8(_mm256_and_si256(source, mask), zero);
                let rec_sum = _mm256_sad_epu8(_mm256_and_si256(center, mask), zero);
                self.sums[k] = _mm256_add_epi64(self.sums[k], _mm256_sub_epi64(src_sum, rec_sum));
            }
        }
    }
}

/// Two in-window loads cover the beginning and end of a short row.
/// The caller masks any duplicated samples. An unused upper half is zero.
#[inline(always)]
unsafe fn load_ends(start: *const u8, last: usize, half: usize) -> __m256i {
    // SAFETY: the caller checked both source spans and the ISA.
    unsafe {
        if half == HALF {
            _mm256_inserti128_si256::<1>(
                _mm256_castsi128_si256(_mm_loadu_si128(start.cast())),
                _mm_loadu_si128(start.add(last).cast()),
            )
        } else {
            _mm256_zextsi128_si256(_mm_unpacklo_epi64(
                _mm_loadl_epi64(start.cast()),
                _mm_loadl_epi64(start.add(last).cast()),
            ))
        }
    }
}

/// Accumulate byte edge classes from the same checked rectangle as the generic kernel.
#[target_feature(enable = "avx2,popcnt")]
pub(super) unsafe fn stats(
    src: &[u8],
    src_stride: usize,
    rec: &[u8],
    rec_stride: usize,
    (off_a, off_b): (isize, isize),
    rect: Rect,
) -> SaoStats {
    let width = rect.x1 - rect.x0;
    // A call normally covers one CTB. Keep the wide-count fallback for
    // unusually large checked rectangles so u32 counters cannot wrap.
    let max_samples = u32::MAX as usize;
    let rows = rect.y1 - rect.y0;
    if width < SMALL_HALF
        || rows
            .checked_mul(width)
            .is_none_or(|samples| samples > max_samples)
    {
        // SAFETY: the dispatcher validated the same rectangle and CPU.
        return unsafe {
            super::avx2::stats(src, src_stride, rec, rec_stride, (off_a, off_b), rect)
        };
    }
    // SAFETY: dispatch checked both source and all three reconstruction
    // windows. The full vectors and the overlapping tails stay inside them.
    unsafe {
        let mut accum = Accumulators {
            sums: [_mm256_setzero_si256(); 4],
            counts: [0; 4],
        };
        let index = _mm256_loadu_si256(LANE_INDEX.as_ptr().cast());
        let all = _mm256_set1_epi32(-1);
        let full = width / LANES * LANES;
        let tail = width - full;
        let half = if width < HALF { SMALL_HALF } else { HALF };
        // The last half begins width-half samples into the row. Drop its
        // first 2*half-width lanes, which are already in the first half.
        let last_begin = 3 * half - tail;
        let half_mask = _mm256_or_si256(
            _mm256_cmpgt_epi8(_mm256_set1_epi8(half as i8), index),
            _mm256_cmpgt_epi8(index, _mm256_set1_epi8((last_begin - 1) as i8)),
        );
        let tail_mask = _mm256_cmpgt_epi8(index, _mm256_set1_epi8((LANES - tail - 1) as i8));
        for y in (rect.y0..rect.y1).step_by(rect.row_step) {
            let source = src.as_ptr().add(y * src_stride + rect.x0);
            let center = rec.as_ptr().add(y * rec_stride + rect.x0);
            let a = center.offset(off_a);
            let b = center.offset(off_b);
            if full == 0 {
                let last = width - half;
                accum.add(
                    load_ends(source, last, half),
                    load_ends(center, last, half),
                    load_ends(a, last, half),
                    load_ends(b, last, half),
                    half_mask,
                );
                continue;
            }
            let mut chunk = |x: usize, valid| {
                accum.add(
                    _mm256_loadu_si256(source.add(x).cast()),
                    _mm256_loadu_si256(center.add(x).cast()),
                    _mm256_loadu_si256(a.add(x).cast()),
                    _mm256_loadu_si256(b.add(x).cast()),
                    valid,
                );
            };
            for x in (0..full).step_by(LANES) {
                chunk(x, all);
            }
            if tail != 0 {
                chunk(width - LANES, tail_mask);
            }
        }
        SaoStats {
            sum: accum.sums.map(|total| {
                let mut lanes = [0_i64; 4];
                _mm256_storeu_si256(lanes.as_mut_ptr().cast(), total);
                lanes.into_iter().sum()
            }),
            count: accum.counts.map(i64::from),
        }
    }
}
