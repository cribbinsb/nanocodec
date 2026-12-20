//! AVX-512 half-resolution Hadamard peaks (module docs:
//! `hadamard_peaks`): the AVX2 kernel's graph on eight tiles of four lanes
//! in one 512-bit register from a 64-byte load of each row, the first and
//! second horizontal stage negating lanes by mask. Cells past the last
//! full step go to the AVX2 kernel.

use core::arch::x86_64::{
    __m512i, _mm256_max_epu16, _mm512_abs_epi16, _mm512_add_epi16, _mm512_and_si512,
    _mm512_andnot_si512, _mm512_castsi512_si256, _mm512_extracti64x4_epi64, _mm512_loadu_si512,
    _mm512_maddubs_epi16, _mm512_mask_sub_epi16, _mm512_max_epu16, _mm512_set1_epi8,
    _mm512_set1_epi16, _mm512_set1_epi64, _mm512_setzero_si512, _mm512_shuffle_epi32,
    _mm512_shufflehi_epi16, _mm512_shufflelo_epi16, _mm512_srli_epi16, _mm512_sub_epi16,
};

use super::avx2::{BOX_ROUND, BOX_SHIFT, DC_LANE, SWAP_PAIRS, largest_lane, row_peaks_avx2};
use super::{CELL, HadamardPeaks};

/// Cells of one 512-bit step.
const CELLS_512: usize = 8;
/// The lanes the first and the second stage negate, as 512-bit lane
/// masks.
const STAGE_1_NEGATED: u32 = 0xAAAA_AAAA;
const STAGE_2_NEGATED: u32 = 0xCCCC_CCCC;

/// As the AVX2 `half_row` for eight cells from a 64-byte load of each row.
///
/// # Safety
///
/// Rows `2y` and `2y + 1` hold 64 readable bytes at the pointer.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
#[inline]
unsafe fn half_row_512((plane, stride): (*const u8, usize), y: usize) -> __m512i {
    let ones = _mm512_set1_epi8(1);
    // SAFETY: both rows are inside the block (caller).
    let (top, bottom) = unsafe {
        (
            _mm512_loadu_si512(plane.add(2 * y * stride).cast()),
            _mm512_loadu_si512(plane.add((2 * y + 1) * stride).cast()),
        )
    };
    let boxes = _mm512_add_epi16(
        _mm512_maddubs_epi16(top, ones),
        _mm512_maddubs_epi16(bottom, ones),
    );
    _mm512_srli_epi16::<{ BOX_SHIFT as u32 }>(_mm512_add_epi16(boxes, _mm512_set1_epi16(BOX_ROUND)))
}

/// The horizontal 4-point transform of every tile's four lanes.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
#[inline]
fn across_512(v: __m512i) -> __m512i {
    let zero = _mm512_setzero_si512();
    let swapped = _mm512_shufflehi_epi16::<SWAP_PAIRS>(_mm512_shufflelo_epi16::<SWAP_PAIRS>(v));
    let pairs = _mm512_add_epi16(_mm512_mask_sub_epi16(v, STAGE_1_NEGATED, zero, v), swapped);
    let swapped = _mm512_shuffle_epi32::<SWAP_PAIRS>(pairs);
    _mm512_add_epi16(
        _mm512_mask_sub_epi16(pairs, STAGE_2_NEGATED, zero, pairs),
        swapped,
    )
}

/// AVX-512: eight cells a step, the rest as AVX2.
///
/// # Safety
///
/// The module's kernel contract; the CPU supports AVX-512 F, BW and VL.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(crate) unsafe fn row_peaks_avx512(
    src: &[u8],
    ss: usize,
    rf: &[u8],
    rs: usize,
    cells: usize,
) -> HadamardPeaks {
    let dc_lane = _mm512_set1_epi64(DC_LANE);
    let mut peaks = [_mm512_setzero_si512(); 2];
    let wide = cells / CELLS_512;
    for step in 0..wide {
        let x = CELL * CELLS_512 * step;
        // SAFETY: eight cells from column `x` are inside the row, eight
        // rows deep, in both slices.
        let d = unsafe {
            let ours = (src.as_ptr().add(x), ss);
            let theirs = (rf.as_ptr().add(x), rs);
            let row = |y| _mm512_sub_epi16(half_row_512(ours, y), half_row_512(theirs, y));
            [row(0), row(1), row(2), row(3)]
        };
        let (sum_top, diff_top) = (_mm512_add_epi16(d[0], d[1]), _mm512_sub_epi16(d[0], d[1]));
        let (sum_low, diff_low) = (_mm512_add_epi16(d[2], d[3]), _mm512_sub_epi16(d[2], d[3]));
        let first = _mm512_abs_epi16(across_512(_mm512_add_epi16(sum_top, sum_low)));
        let rest = [
            _mm512_add_epi16(diff_top, diff_low),
            _mm512_sub_epi16(sum_top, sum_low),
            _mm512_sub_epi16(diff_top, diff_low),
        ]
        .map(|row| _mm512_abs_epi16(across_512(row)));
        let ac = _mm512_max_epu16(
            _mm512_max_epu16(_mm512_andnot_si512(dc_lane, first), rest[0]),
            _mm512_max_epu16(rest[1], rest[2]),
        );
        peaks = [
            _mm512_max_epu16(peaks[0], _mm512_and_si512(dc_lane, first)),
            _mm512_max_epu16(peaks[1], ac),
        ];
    }
    let halves = peaks
        .map(|v| _mm256_max_epu16(_mm512_castsi512_si256(v), _mm512_extracti64x4_epi64::<1>(v)));
    let wide_peaks = HadamardPeaks {
        dc: largest_lane(halves[0]),
        ac: largest_lane(halves[1]),
    };
    let done = CELLS_512 * wide;
    if done == cells {
        return wide_peaks;
    }
    // SAFETY: the kernel contract, for the cells past the wide steps.
    let rest = unsafe {
        row_peaks_avx2(
            &src[CELL * done..],
            ss,
            &rf[CELL * done..],
            rs,
            cells - done,
        )
    };
    wide_peaks.max(rest)
}
