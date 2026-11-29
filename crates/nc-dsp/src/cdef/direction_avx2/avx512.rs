//! Parallel CDEF direction search of two adjacent 8×8 blocks.
//! The two mirrored groups of each block stay in their own YMM half.
//! Reuses the dav1d 1.5.4 mirror schedule of the shared AVX2 kernel.

use super::{
    CENTRE, COST_ORDER, DIAGONAL_WEIGHTS, FULL_WEIGHT, N, REVERSE_7, SKEW_SHORT_WEIGHTS,
    best_direction,
};
use core::arch::x86_64::{
    __m512i, _mm_loadu_si128, _mm_unpackhi_epi64, _mm_unpacklo_epi64, _mm256_loadu_si256,
    _mm256_permutevar8x32_epi32, _mm256_set_m128i, _mm512_add_epi16, _mm512_add_epi32,
    _mm512_broadcast_i32x4, _mm512_bslli_epi128, _mm512_bsrli_epi128, _mm512_castsi512_si256,
    _mm512_cvtepu8_epi16, _mm512_extracti64x4_epi64, _mm512_madd_epi16, _mm512_mask_blend_epi16,
    _mm512_mullo_epi32, _mm512_packs_epi32, _mm512_permutex2var_epi32, _mm512_set1_epi16,
    _mm512_set1_epi32, _mm512_setr_epi32, _mm512_shuffle_epi8, _mm512_shuffle_i64x2,
    _mm512_shufflelo_epi16, _mm512_sub_epi16, _mm512_unpackhi_epi16, _mm512_unpacklo_epi16,
};

/// Every 16-bit lane of each 128-bit half moved up by `$k` lanes (zeros
/// in).
macro_rules! lanes_up {
    ($v:expr, $k:literal) => {
        _mm512_bslli_epi128::<{ 2 * $k }>($v)
    };
}

/// Every 16-bit lane of each 128-bit half moved down by `$k` lanes.
macro_rules! lanes_down {
    ($v:expr, $k:literal) => {
        _mm512_bsrli_epi128::<{ 2 * $k }>($v)
    };
}

/// Cost terms of interleaved line pairs: each pair's two squares summed
/// (`pmaddwd`), times the pair's weight.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl")]
#[inline]
fn weighted_squares(pairs: __m512i, weights: __m512i) -> __m512i {
    _mm512_mullo_epi32(_mm512_madd_epi16(pairs, pairs), weights)
}

/// The four lanes `weights` in both 128-bit halves.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl")]
#[inline]
fn set_halves([a, b, c, d]: [i32; 4]) -> __m512i {
    _mm512_setr_epi32(a, b, c, d, a, b, c, d, a, b, c, d, a, b, c, d)
}

/// The 128-bit halves of `v` exchanged.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl")]
#[inline]
fn swap_halves(v: __m512i) -> __m512i {
    _mm512_shuffle_i64x2::<0xb1>(v, v)
}

/// Cost of a skewed direction pair from four registers each shifted up by
/// its index: lines 0..=7 and the overflow lines 8..=10, then three short
/// mirrored pairs and five full lines.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl")]
#[inline]
fn skew_cost(parts: [__m512i; 4]) -> __m512i {
    let lines = _mm512_add_epi16(
        _mm512_add_epi16(parts[0], lanes_up!(parts[1], 1)),
        _mm512_add_epi16(lanes_up!(parts[2], 2), lanes_up!(parts[3], 3)),
    );
    let overflow = _mm512_add_epi16(
        lanes_down!(parts[1], 7),
        _mm512_add_epi16(lanes_down!(parts[2], 6), lanes_down!(parts[3], 5)),
    );
    // Lines 10, 9, 8 against lines 0, 1, 2; lane 3 of the overflow is zero
    // and pairs line 3 with nothing.
    let mirrored = _mm512_shufflelo_epi16::<0b11_00_01_10>(overflow);
    let short = _mm512_unpacklo_epi16(lines, mirrored);
    let full = _mm512_unpackhi_epi16(overflow, lines);
    _mm512_add_epi32(
        weighted_squares(short, set_halves(SKEW_SHORT_WEIGHTS)),
        weighted_squares(full, _mm512_set1_epi32(FULL_WEIGHT)),
    )
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl")]
#[inline]
fn haddw(a: __m512i, b: __m512i) -> __m512i {
    let one = _mm512_set1_epi16(1);
    _mm512_packs_epi32(_mm512_madd_epi16(a, one), _mm512_madd_epi16(b, one))
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl")]
#[inline]
fn haddd(a: __m512i, b: __m512i) -> __m512i {
    let even = _mm512_setr_epi32(0, 2, 16, 18, 4, 6, 20, 22, 8, 10, 24, 26, 12, 14, 28, 30);
    let odd = _mm512_setr_epi32(1, 3, 17, 19, 5, 7, 21, 23, 9, 11, 25, 27, 13, 15, 29, 31);
    _mm512_add_epi32(
        _mm512_permutex2var_epi32(a, even, b),
        _mm512_permutex2var_epi32(a, odd, b),
    )
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl")]
pub(crate) unsafe fn find_pair(src: &[u8], stride: usize) -> [(u8, i32); 2] {
    let block = &src[..(N - 1) * stride + 2 * N];
    let row = |i: usize| {
        // SAFETY: both eight-byte groups of row i are within the checked slice.
        unsafe { _mm_loadu_si128(block.as_ptr().add(i * stride).cast()) }
    };
    let first: [__m512i; N / 2] = core::array::from_fn(|k| {
        let (top, bottom) = (row(k), row(N - 1 - k));
        let a = _mm_unpacklo_epi64(top, bottom);
        let b = _mm_unpackhi_epi64(top, bottom);
        let bytes = _mm256_set_m128i(b, a);
        _mm512_sub_epi16(_mm512_cvtepu8_epi16(bytes), _mm512_set1_epi16(CENTRE))
    });
    let reg: [__m512i; N] = core::array::from_fn(|k| {
        if k < N / 2 {
            first[k]
        } else {
            swap_halves(first[N - 1 - k])
        }
    });
    let quarter = _mm512_add_epi16(
        _mm512_add_epi16(reg[0], reg[1]),
        _mm512_add_epi16(reg[2], reg[3]),
    );
    let columns = _mm512_add_epi16(quarter, swap_halves(quarter));
    let quads = haddw(haddw(reg[0], reg[1]), haddw(reg[2], reg[3]));
    let rows = haddw(swap_halves(quads), quads);
    let axis = weighted_squares(
        _mm512_mask_blend_epi16(0xff00_ff00, columns, rows),
        _mm512_set1_epi32(FULL_WEIGHT),
    );
    // Directions 0 (low) and 4 (high): rows shifted by their index.
    let lines = _mm512_add_epi16(
        _mm512_add_epi16(
            _mm512_add_epi16(reg[0], lanes_up!(reg[1], 1)),
            _mm512_add_epi16(lanes_up!(reg[2], 2), lanes_up!(reg[3], 3)),
        ),
        _mm512_add_epi16(
            _mm512_add_epi16(lanes_up!(reg[4], 4), lanes_up!(reg[5], 5)),
            _mm512_add_epi16(lanes_up!(reg[6], 6), lanes_up!(reg[7], 7)),
        ),
    );
    let overflow = _mm512_add_epi16(
        _mm512_add_epi16(
            _mm512_add_epi16(lanes_down!(reg[1], 7), lanes_down!(reg[2], 6)),
            _mm512_add_epi16(lanes_down!(reg[3], 5), lanes_down!(reg[4], 4)),
        ),
        _mm512_add_epi16(
            _mm512_add_epi16(lanes_down!(reg[5], 3), lanes_down!(reg[6], 2)),
            lanes_down!(reg[7], 1),
        ),
    );
    // SAFETY: `REVERSE_7` holds the sixteen bytes loaded.
    let reverse = _mm512_broadcast_i32x4(unsafe { _mm_loadu_si128(REVERSE_7.as_ptr().cast()) });
    let mirrored = _mm512_shuffle_epi8(overflow, reverse);
    let diagonal = _mm512_add_epi32(
        weighted_squares(
            _mm512_unpacklo_epi16(lines, mirrored),
            set_halves(DIAGONAL_WEIGHTS[0]),
        ),
        weighted_squares(
            _mm512_unpackhi_epi16(lines, mirrored),
            set_halves(DIAGONAL_WEIGHTS[1]),
        ),
    );

    // Directions 7 (low) and 5 (high): row pairs shifted by the pair index.
    let pairs_down = skew_cost(core::array::from_fn(|k| {
        _mm512_add_epi16(reg[2 * k], reg[2 * k + 1])
    }));
    // Directions 1 (low) and 3 (high): column pairs shifted by the row;
    // register k holds rows k and k + 4 (7 - k and 3 - k above).
    let pairs_across = skew_cost(core::array::from_fn(|k| haddw(reg[k], reg[k + N / 2])));

    let sums = haddd(haddd(diagonal, axis), haddd(pairs_across, pairs_down));
    // SAFETY: all eight i32 indices are present.
    let order = unsafe { _mm256_loadu_si256(COST_ORDER.as_ptr().cast()) };
    [
        best_direction::<true>(_mm256_permutevar8x32_epi32(
            _mm512_castsi512_si256(sums),
            order,
        )),
        best_direction::<true>(_mm256_permutevar8x32_epi32(
            _mm512_extracti64x4_epi64::<1>(sums),
            order,
        )),
    ]
}
