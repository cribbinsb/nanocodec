//! Row-major ramp loads and stores following dav2d's AV2 AVX2 deblock
//! (`src/x86/deblock_avx2.asm`, BSD-2-Clause, see `THIRD_PARTY.md`).

use core::arch::x86_64::{
    __m256i, _mm_avg_epu16, _mm_loadu_si128, _mm_unpacklo_epi32, _mm256_abs_epi16,
    _mm256_add_epi16, _mm256_broadcastsi128_si256, _mm256_castsi256_si128, _mm256_cvtepu8_epi16,
    _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_max_epi16, _mm256_min_epi16,
    _mm256_mulhrs_epi16, _mm256_mullo_epi16, _mm256_packus_epi16, _mm256_permute4x64_epi64,
    _mm256_set1_epi16, _mm256_setzero_si256, _mm256_shuffle_epi8, _mm256_slli_epi16,
    _mm256_storeu_si256, _mm256_sub_epi16,
};

use super::{Av2Segments, Chunk, Endpoints, Rows, Widths, checked_rows, filter, ramp_weights};
use crate::deblock::bytes::{MaskWords, QuadBytes, Words, avx2::W};

struct PackedRows(Rows);

struct WideEnds([__m256i; 8]);

#[inline(always)]
unsafe fn endpoint_average(value: __m256i) -> W {
    // SAFETY: this helper is inlined into the AVX2 entry. The two halves
    // hold the non-negative measurements for the first and last lines.
    unsafe {
        W(_mm_avg_epu16(
            _mm256_castsi256_si128(value),
            _mm256_extracti128_si256::<1>(value),
        ))
    }
}

impl Endpoints<W> for WideEnds {
    type Pair = __m256i;

    #[inline(always)]
    fn at(&self, position: usize) -> __m256i {
        self.0[position]
    }

    #[inline(always)]
    fn curvature(a: __m256i, b: __m256i, c: __m256i) -> W {
        // SAFETY: this implementation is only used inside the AVX2 entry.
        unsafe {
            let derivative = _mm256_sub_epi16(_mm256_add_epi16(a, c), _mm256_slli_epi16::<1>(b));
            endpoint_average(_mm256_abs_epi16(derivative))
        }
    }

    #[inline(always)]
    fn bend(edge: __m256i, next: __m256i, far: __m256i, distance: usize) -> W {
        // SAFETY: this implementation is only used inside the AVX2 entry.
        unsafe {
            let delta = _mm256_sub_epi16(edge, next);
            let projected = _mm256_mullo_epi16(delta, _mm256_set1_epi16(distance as i16));
            let deviation = _mm256_sub_epi16(_mm256_sub_epi16(edge, far), projected);
            endpoint_average(_mm256_abs_epi16(deviation))
        }
    }
}

#[inline(always)]
unsafe fn gather_endpoints(row: *const u8) -> __m256i {
    const MASK: [i8; 16] = [0, 4, 8, 12, 3, 7, 11, 15, -1, -1, -1, -1, -1, -1, -1, -1];
    // SAFETY: the checked row holds 32 bytes and AVX2 is enabled. The
    // low half of the result is every first line, the high half every last.
    unsafe {
        let mask = _mm256_broadcastsi128_si256(_mm_loadu_si128(MASK.as_ptr().cast()));
        let ends = _mm256_shuffle_epi8(_mm256_loadu_si256(row.cast()), mask);
        let lo = _mm256_castsi256_si128(ends);
        let hi = _mm256_extracti128_si256::<1>(ends);
        _mm256_cvtepu8_epi16(_mm_unpacklo_epi32(lo, hi))
    }
}

/// Byte indices that repeat each segment factor in four consecutive lanes.
const fn factors(first: i8) -> [i8; 32] {
    let mut indices = [0; 32];
    let mut i = 0;
    while i < 32 {
        indices[i] = 2 * (first + (i / 8) as i8) + (i & 1) as i8;
        i += 1;
    }
    indices
}
static FACTORS_LOW: [i8; 32] = factors(0);
static FACTORS_HIGH: [i8; 32] = factors(4);

#[inline(always)]
unsafe fn repeat_factors(factor: W) -> [__m256i; 2] {
    // SAFETY: called in AVX2 paths; the constants each hold 32 bytes.
    unsafe {
        let factor = _mm256_broadcastsi128_si256(factor.0);
        [
            _mm256_shuffle_epi8(factor, _mm256_loadu_si256(FACTORS_LOW.as_ptr().cast())),
            _mm256_shuffle_epi8(factor, _mm256_loadu_si256(FACTORS_HIGH.as_ptr().cast())),
        ]
    }
}

#[inline(always)]
unsafe fn clamped_steps(
    [p1, p0, q0, q1]: [*const u8; 4],
    offset: usize,
    clamp: __m256i,
) -> __m256i {
    // SAFETY: each checked row holds 32 bytes; offset is 0 or 16, AVX2 enabled.
    unsafe {
        let p1 = _mm256_cvtepu8_epi16(_mm_loadu_si128(p1.add(offset).cast()));
        let p0 = _mm256_cvtepu8_epi16(_mm_loadu_si128(p0.add(offset).cast()));
        let q0 = _mm256_cvtepu8_epi16(_mm_loadu_si128(q0.add(offset).cast()));
        let q1 = _mm256_cvtepu8_epi16(_mm_loadu_si128(q1.add(offset).cast()));
        let near = _mm256_sub_epi16(q0, p0);
        let far = _mm256_sub_epi16(q1, p1);
        let three_near = _mm256_add_epi16(near, _mm256_slli_epi16::<1>(near));
        let delta = _mm256_slli_epi16::<2>(_mm256_sub_epi16(three_near, far));
        let low = _mm256_sub_epi16(_mm256_setzero_si256(), clamp);
        _mm256_min_epi16(clamp, _mm256_max_epi16(low, delta))
    }
}

#[inline(always)]
unsafe fn ramp_row<const NEGATIVE: bool>(row: *mut u8, factor: W, steps: [__m256i; 2]) {
    // SAFETY: the checked row holds 32 bytes and the caller enables AVX2.
    unsafe {
        let [low, high] = repeat_factors(factor);
        let dl = _mm256_mulhrs_epi16(steps[0], low);
        let dh = _mm256_mulhrs_epi16(steps[1], high);
        let pl = _mm256_cvtepu8_epi16(_mm_loadu_si128(row.cast()));
        let ph = _mm256_cvtepu8_epi16(_mm_loadu_si128(row.add(16).cast()));
        let (lo, hi) = if NEGATIVE {
            (_mm256_add_epi16(pl, dl), _mm256_add_epi16(ph, dh))
        } else {
            (_mm256_sub_epi16(pl, dl), _mm256_sub_epi16(ph, dh))
        };
        let bytes = _mm256_permute4x64_epi64::<0xd8>(_mm256_packus_epi16(lo, hi));
        _mm256_storeu_si256(row.cast(), bytes);
    }
}

impl<B: QuadBytes<W = W>> Chunk<B> for PackedRows {
    type Ends = WideEnds;
    type Steps = [__m256i; 2];

    #[inline(always)]
    fn ends(&self, [left, right]: [isize; 2]) -> Self::Ends {
        WideEnds(
            [
                left,
                left + 1,
                left + 2,
                left + 3,
                right,
                right + 1,
                right + 2,
                right + 3,
            ]
            .map(|position| {
                // SAFETY: each checked row holds 32 pixels.
                unsafe { gather_endpoints(self.0.row(position)) }
            }),
        )
    }

    #[inline(always)]
    fn steps(&self, _inner: &Self::Ends, clamp: W) -> Self::Steps {
        let rows = [-2, -1, 0, 1].map(|position| self.0.row(position).cast_const());
        // SAFETY: all four rows are within the checked chunk.
        unsafe {
            let [clamp_lo, clamp_hi] = repeat_factors(clamp);
            [
                clamped_steps(rows, 0, clamp_lo),
                clamped_steps(rows, 16, clamp_hi),
            ]
        }
    }

    #[inline(always)]
    fn ramp(&mut self, widths: Widths<W>, steps: Self::Steps) {
        let zero = W::splat(0);
        let weights = (ramp_weights(widths.neg), ramp_weights(widths.pos));
        for i in 0..super::AV2_MAX_RAMP {
            let distance = W::splat(i as i16);
            let (neg, pos) = (widths.neg.gt(distance), widths.pos.gt(distance));
            if !neg.or(pos).any() {
                break;
            }
            if neg.any() {
                let factor = widths.neg.sub(distance).max(zero).mul(weights.0);
                // SAFETY: each row lies within the checked chunk.
                unsafe { ramp_row::<true>(self.0.row(-(i as isize) - 1), factor, steps) };
            }
            if pos.any() {
                let factor = widths.pos.sub(distance).max(zero).mul(weights.1);
                // SAFETY: each row lies within the checked chunk.
                unsafe { ramp_row::<false>(self.0.row(i as isize), factor, steps) };
            }
        }
    }
}

/// Filter a horizontal row with the shared decisions and AVX2 ramp stores.
///
/// # Safety
/// The caller has enabled both AVX2 and the ISA of `B`.
#[inline(always)]
pub(crate) unsafe fn horizontal_avx2<B: QuadBytes<W = W>>(
    plane: &mut [u8],
    segments: &Av2Segments,
) {
    filter::<B, _>(&mut PackedRows(checked_rows(plane, segments)), segments);
}
