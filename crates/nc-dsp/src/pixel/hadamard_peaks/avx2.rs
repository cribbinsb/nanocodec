//! AVX2 half-resolution Hadamard peaks (module docs: `hadamard_peaks`).
//!
//! A 32-byte load of each row is four cells: `vpmaddubsw` with ones sums
//! each horizontal pair into a 16-bit lane, two rows add to the box sums
//! and a rounding shift gives the half level's samples, four tiles of four
//! lanes in one 256-bit register. The vertical butterflies run across the
//! four half rows; each horizontal stage is a lane swap inside the tile and
//! a signed add, so a tile's coefficients stay in its own four lanes with
//! the DC in the first lane of the first row register.

use core::arch::x86_64::{
    __m256i, _mm_extract_epi16, _mm_loadl_epi64, _mm_loadu_si128, _mm_max_epu16, _mm_minpos_epu16,
    _mm_set1_epi16, _mm_xor_si128, _mm256_abs_epi16, _mm256_add_epi16, _mm256_and_si256,
    _mm256_andnot_si256, _mm256_castsi256_si128, _mm256_extracti128_si256, _mm256_loadu_si256,
    _mm256_maddubs_epi16, _mm256_max_epu16, _mm256_set1_epi8, _mm256_set1_epi16,
    _mm256_set1_epi64x, _mm256_setzero_si256, _mm256_shuffle_epi32, _mm256_shufflehi_epi16,
    _mm256_shufflelo_epi16, _mm256_sign_epi16, _mm256_srli_epi16, _mm256_sub_epi16,
    _mm256_zextsi128_si256,
};

use super::{CELL, HadamardPeaks, step_cells};

/// Cells of one 256-bit step.
const CELLS_256: usize = 4;
/// Half of a box of four samples, and the shift that divides by it: the
/// rounded mean.
pub(super) const BOX_ROUND: i16 = 2;
pub(super) const BOX_SHIFT: i32 = 2;
/// The 16-bit lanes `[1, -1, 1, -1]` and `[1, 1, -1, -1]` of a tile: the
/// signs of the first and second horizontal stage.
const STAGE_1_SIGNS: i64 = 0xFFFF_0001_FFFF_0001_u64 as i64;
const STAGE_2_SIGNS: i64 = 0xFFFF_FFFF_0001_0001_u64 as i64;
/// The DC lane of a tile: its first.
pub(super) const DC_LANE: i64 = 0xFFFF;
/// Swap adjacent lanes (`pshuflw` / `pshufhw` / `pshufd` order 1, 0, 3, 2).
pub(super) const SWAP_PAIRS: i32 = 0b10_11_00_01;

/// Half-level row `y` of `cells` (1, 2 or 4) cells at `plane`: the
/// rounded 2x2 means of its rows `2y` and `2y + 1`, a 16-bit lane each;
/// the lanes past the cells are zero.
///
/// # Safety
///
/// Rows `2y` and `2y + 1` hold `8 * cells` readable bytes at the pointer.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn half_row((plane, stride): (*const u8, usize), y: usize, cells: usize) -> __m256i {
    let load = |row: *const u8| -> __m256i {
        // SAFETY: the caller covers 32 bytes of the row for four cells,
        // 16 for two and 8 for one.
        unsafe {
            match cells {
                CELLS_256 => _mm256_loadu_si256(row.cast()),
                2 => _mm256_zextsi128_si256(_mm_loadu_si128(row.cast())),
                _ => _mm256_zextsi128_si256(_mm_loadl_epi64(row.cast())),
            }
        }
    };
    let ones = _mm256_set1_epi8(1);
    // SAFETY: both rows are inside the block.
    let (top, bottom) = unsafe {
        (
            load(plane.add(2 * y * stride)),
            load(plane.add((2 * y + 1) * stride)),
        )
    };
    let boxes = _mm256_add_epi16(
        _mm256_maddubs_epi16(top, ones),
        _mm256_maddubs_epi16(bottom, ones),
    );
    _mm256_srli_epi16::<BOX_SHIFT>(_mm256_add_epi16(boxes, _mm256_set1_epi16(BOX_ROUND)))
}

/// The horizontal 4-point transform of every tile's four lanes.
#[target_feature(enable = "avx2")]
#[inline]
fn across_256(v: __m256i) -> __m256i {
    let swapped = _mm256_shufflehi_epi16::<SWAP_PAIRS>(_mm256_shufflelo_epi16::<SWAP_PAIRS>(v));
    let signs = _mm256_set1_epi64x(STAGE_1_SIGNS);
    // (x0 + x1, x0 - x1, x2 + x3, x2 - x3)
    let pairs = _mm256_add_epi16(_mm256_sign_epi16(v, signs), swapped);
    let swapped = _mm256_shuffle_epi32::<SWAP_PAIRS>(pairs);
    let signs = _mm256_set1_epi64x(STAGE_2_SIGNS);
    _mm256_add_epi16(_mm256_sign_epi16(pairs, signs), swapped)
}

/// The DC and AC magnitudes of up to four tiles' rows `d`, each folded
/// into `peaks` (`[dc, ac]`, a lane per coefficient position).
#[target_feature(enable = "avx2")]
#[inline]
fn fold_256(d: [__m256i; 4], peaks: [__m256i; 2]) -> [__m256i; 2] {
    let (sum_top, diff_top) = (_mm256_add_epi16(d[0], d[1]), _mm256_sub_epi16(d[0], d[1]));
    let (sum_low, diff_low) = (_mm256_add_epi16(d[2], d[3]), _mm256_sub_epi16(d[2], d[3]));
    let first = _mm256_abs_epi16(across_256(_mm256_add_epi16(sum_top, sum_low)));
    let rest = [
        _mm256_add_epi16(diff_top, diff_low),
        _mm256_sub_epi16(sum_top, sum_low),
        _mm256_sub_epi16(diff_top, diff_low),
    ]
    .map(|row| _mm256_abs_epi16(across_256(row)));
    let dc_lane = _mm256_set1_epi64x(DC_LANE);
    let ac = _mm256_max_epu16(
        _mm256_max_epu16(_mm256_andnot_si256(dc_lane, first), rest[0]),
        _mm256_max_epu16(rest[1], rest[2]),
    );
    [
        _mm256_max_epu16(peaks[0], _mm256_and_si256(dc_lane, first)),
        _mm256_max_epu16(peaks[1], ac),
    ]
}

/// The largest unsigned 16-bit lane.
#[target_feature(enable = "avx2")]
#[inline]
pub(super) fn largest_lane(v: __m256i) -> u16 {
    let halves = _mm_max_epu16(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
    // `phminposuw` of the complement: the smallest complement is the
    // largest lane.
    let smallest = _mm_minpos_epu16(_mm_xor_si128(halves, _mm_set1_epi16(-1)));
    !(_mm_extract_epi16::<0>(smallest) as u16)
}

/// AVX2: four cells a step, then two, then one.
///
/// # Safety
///
/// The module's kernel contract; the CPU supports AVX2.
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn row_peaks_avx2(
    src: &[u8],
    ss: usize,
    rf: &[u8],
    rs: usize,
    cells: usize,
) -> HadamardPeaks {
    let mut peaks = [_mm256_setzero_si256(); 2];
    let mut cell = 0;
    while cell < cells {
        let step = step_cells(cells - cell);
        // SAFETY: cells `cell..cell + step` are inside the row, eight rows
        // deep, in both slices.
        let rows = unsafe {
            let ours = (src.as_ptr().add(CELL * cell), ss);
            let theirs = (rf.as_ptr().add(CELL * cell), rs);
            let row = |y| _mm256_sub_epi16(half_row(ours, y, step), half_row(theirs, y, step));
            [row(0), row(1), row(2), row(3)]
        };
        peaks = fold_256(rows, peaks);
        cell += step;
    }
    HadamardPeaks {
        dc: largest_lane(peaks[0]),
        ac: largest_lane(peaks[1]),
    }
}
