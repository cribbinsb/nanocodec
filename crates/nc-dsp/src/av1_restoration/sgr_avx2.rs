//! The AVX2 self-guided filter of one 8-bit stripe (AV1 §7.17.3) in dav1d's
//! layout: a port of dav1d 1.5.4 `src/x86/looprestoration_avx2.asm`
//! (`sgr_filter_5x5_8bpc`, `sgr_filter_3x3_8bpc`, `sgr_filter_mix_8bpc`;
//! BSD-2-Clause, see `THIRD_PARTY.md`), written over our padded stripe
//! window (so none of its edge cases).
//!
//! What it does differently from the shared row kernels
//! ([`super::sgr_lanes`], eight 32-bit lanes per step, each statistic in its
//! own row):
//!
//! - **One pass per window row.** Sixteen columns a step: the bytes are
//!   widened to 16-bit taps by `pshufb`, the box sums kept in 16 bits, the
//!   squares summed by `pmaddwd` on tap pairs; the vertical sum, `A` and `B`
//!   follow in the same step. Mixed sets take both radii from one load.
//! - **Running vertical sums.** Radius 2 keeps sums of row pairs, so a box
//!   row adds two pairs and one row; radius 1 keeps the two rows before.
//! - **`A` and `B` in one 32-bit word.** dav1d keeps `x = 256 − A` (at most
//!   255) in the low 12 bits and `B` (at most 16 bits, plus its rounding)
//!   above them. A neighbourhood weighted by 16 then still fits each field
//!   (`16 · 255 < 2^12`), so the weighted sums of both are one add; radius 1
//!   splits its 32 weights into two such halves (222 + 343 of a box row each
//!   side).
//! - **No filtered rows.** With `A = 256 − x` the filtered sample is
//!   `16 · src + ((Σ B − Σ x · src + round) >> 9)`, so the projection works
//!   on the difference `d` alone: `src + ((w0 · d0 + w1 · d1 + 2^10) >> 11)`,
//!   for one pass `src + pmulhrsw(d, 16 · w)`; both are exactly the scalar
//!   reference's blend ([`super::self_guided::blend_at`]).
//!
//! `x` is `round(256 / (z + 1))` from `rcpps`, exact over `0 < z < 255` (see
//! the proof at [`super::avx2`]'s `sgr_factor`), capped at 255 and 0 for
//! `z ≥ 255`.

#![allow(
    clippy::many_single_char_names,
    reason = "the spec's and dav1d's sample, tap and statistic names"
)]
#![allow(clippy::inline_always)]
#![allow(unsafe_code)]

use core::arch::x86_64::{
    __m256i, _mm_loadl_epi64, _mm_loadu_si128, _mm_packs_epi32, _mm_packus_epi16,
    _mm_shuffle_epi32, _mm_storel_epi64, _mm_storeu_si128, _mm256_add_epi16, _mm256_add_epi32,
    _mm256_and_si256, _mm256_andnot_si256, _mm256_blend_epi16, _mm256_castps_si256,
    _mm256_castsi128_si256, _mm256_castsi256_ps, _mm256_castsi256_si128, _mm256_cmpgt_epi32,
    _mm256_cvtepi32_ps, _mm256_cvtepu8_epi32, _mm256_cvtps_epi32, _mm256_extracti128_si256,
    _mm256_inserti128_si256, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_min_epi16,
    _mm256_mul_ps, _mm256_mulhrs_epi16, _mm256_mullo_epi16, _mm256_mullo_epi32, _mm256_or_si256,
    _mm256_packs_epi32, _mm256_rcp_ps, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_set1_ps,
    _mm256_setr_epi8, _mm256_setzero_si256, _mm256_shuffle_epi8, _mm256_shuffle_ps,
    _mm256_slli_epi32, _mm256_srai_epi32, _mm256_srli_epi32, _mm256_storeu_si256, _mm256_sub_epi32,
    _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
};

use nc_common::PlaneViewMut;

use super::AV1_LR_BORDER;
use super::self_guided::{
    MTABLE_BITS, RECIP_BITS, SGR_BITS, SgrStripe, SgrStripeScratch, one_by_x,
};

/// Box columns per step: one 256-bit register of 16-bit sums.
const STEP: usize = 16;
/// Output columns per step of the mixed projection (32-bit lanes).
const MIX_STEP: usize = 8;
/// Bits of the packed word below `B`: the field of `x`.
const X_BITS: i32 = 12;
/// `B`'s rounding, added once per box (`2^3 · 32 = 2^8`, the rounding of
/// the shift by 9 after a neighbourhood weighted by 32), above the `x` field.
const B_ROUND: i32 = (1 << (RECIP_BITS - 1)) + (1 << (X_BITS + 3));
/// `(1 << (MTABLE_BITS - 1)) + (1 << MTABLE_BITS)`: rounds `z = p · s >>
/// 20` and adds one, giving `z + 1`, the reciprocal's denominator.
const Z_ROUND_PLUS_ONE: i32 = 3 << (MTABLE_BITS - 1);
/// Shift of an output between two radius-2 box rows, and of every radius-1
/// output (neighbourhood weights summing to 32, as `TWO_ROW_SHIFT`).
const TWO_ROW_SHIFT: i32 = 9;
/// Shift of an output on a radius-2 box row (weights summing to 16).
const ONE_ROW_SHIFT: i32 = 8;
/// The projection's shift (`SGRPROJ_PRJ_BITS + SGRPROJ_RST_BITS`).
const BLEND_SHIFT: i32 = 11;

// ------------------------------------------------------------- layout ----

/// One row of horizontal (or running vertical) sums of 16-column steps:
/// the sums in 16 bits, the squares in two 32-bit registers per step
/// (columns 0–3 and 8–11, then 4–7 and 12–15: `punpck` order).
#[derive(Clone, Copy)]
struct SumRow {
    sum: *mut i16,
    squares: *mut i32,
}

impl SumRow {
    /// Step `k`'s sums.
    #[inline(always)]
    unsafe fn load(self, k: usize) -> Sums {
        // SAFETY: the caller's step is inside the row (`Layout`).
        unsafe {
            Sums {
                sum: _mm256_loadu_si256(self.sum.add(k * STEP).cast()),
                squares: [
                    _mm256_loadu_si256(self.squares.add(k * STEP).cast()),
                    _mm256_loadu_si256(self.squares.add(k * STEP + 8).cast()),
                ],
            }
        }
    }

    /// Store step `k`'s sums.
    #[inline(always)]
    unsafe fn store(self, k: usize, v: Sums) {
        // SAFETY: as `load`.
        unsafe {
            _mm256_storeu_si256(self.sum.add(k * STEP).cast(), v.sum);
            _mm256_storeu_si256(self.squares.add(k * STEP).cast(), v.squares[0]);
            _mm256_storeu_si256(self.squares.add(k * STEP + 8).cast(), v.squares[1]);
        }
    }
}

/// The rows of the stripe's scratch, carved from the caller's buffers.
struct Layout {
    /// 16-column steps of box columns (`-1 ..= w`).
    steps: usize,
    /// Values per row: the steps and a margin for the neighbourhood's reads
    /// one and two columns on.
    row: usize,
}

/// 16-bit rows: radius-1 sums (2), radius-2 sums (3).
const WORD_ROWS: usize = 5;
/// 32-bit rows: the squares of those (5), packed radius-2 statistics (1),
/// packed radius-1 statistics (2), the radius-2 neighbourhood's `x` and
/// `B` sums (2), the radius-1 222 row (1) and 343 rows (2).
const DWORD_ROWS: usize = 13;

impl Layout {
    fn new(w: usize) -> Self {
        let steps = (w + 2).div_ceil(STEP);
        Self {
            steps,
            row: steps * STEP + STEP,
        }
    }
}

/// Pointers to the rows of one stripe.
struct Rows {
    sums3: [SumRow; 2],
    sums5: [SumRow; 3],
    packed5: *mut i32,
    packed3: [*mut i32; 2],
    x565: *mut i32,
    b565: *mut i32,
    ab222: *mut i32,
    ab343: [*mut i32; 2],
}

impl Rows {
    fn carve(layout: &Layout, scratch: &mut SgrStripeScratch) -> Self {
        let words = super::grow(&mut scratch.words, WORD_ROWS * layout.row).as_mut_ptr();
        let dwords = super::grow(&mut scratch.dwords, DWORD_ROWS * layout.row).as_mut_ptr();
        // `wrapping_add` keeps this safe; every offset is inside the
        // buffers just grown (row index < WORD_ROWS / DWORD_ROWS).
        let word = |i: usize| words.wrapping_add(i * layout.row);
        let dword = |i: usize| dwords.wrapping_add(i * layout.row);
        let sum_row = |i: usize, j: usize| SumRow {
            sum: word(i),
            squares: dword(j),
        };
        Self {
            sums3: [sum_row(0, 0), sum_row(1, 1)],
            sums5: [sum_row(2, 2), sum_row(3, 3), sum_row(4, 4)],
            packed5: dword(5),
            packed3: [dword(6), dword(7)],
            x565: dword(8),
            b565: dword(9),
            ab222: dword(10),
            ab343: [dword(11), dword(12)],
        }
    }
}

// --------------------------------------------------- horizontal sums ----

/// One step's box sums: 16 sums in 16 bits, their squares in 32.
#[derive(Clone, Copy)]
struct Sums {
    sum: __m256i,
    squares: [__m256i; 2],
}

impl Sums {
    #[inline(always)]
    unsafe fn add(self, other: Self) -> Self {
        // SAFETY: AVX2 is enabled in the calling kernel.
        unsafe {
            Self {
                sum: _mm256_add_epi16(self.sum, other.sum),
                squares: [
                    _mm256_add_epi32(self.squares[0], other.squares[0]),
                    _mm256_add_epi32(self.squares[1], other.squares[1]),
                ],
            }
        }
    }
}

/// `pshufb` patterns widening bytes `k ..= k + 7` of each 128-bit lane to
/// 16-bit lanes (dav1d's `sgr_shuf`).
#[derive(Clone, Copy)]
struct Taps {
    shuffle: [__m256i; 5],
}

impl Taps {
    #[inline(always)]
    unsafe fn new() -> Self {
        let pattern = |k: i8| {
            // SAFETY: AVX2 is enabled in the calling kernel.
            unsafe {
                _mm256_setr_epi8(
                    k,
                    -1,
                    k + 1,
                    -1,
                    k + 2,
                    -1,
                    k + 3,
                    -1,
                    k + 4,
                    -1,
                    k + 5,
                    -1,
                    k + 6,
                    -1,
                    k + 7,
                    -1,
                    k,
                    -1,
                    k + 1,
                    -1,
                    k + 2,
                    -1,
                    k + 3,
                    -1,
                    k + 4,
                    -1,
                    k + 5,
                    -1,
                    k + 6,
                    -1,
                    k + 7,
                    -1,
                )
            }
        };
        Self {
            shuffle: [pattern(0), pattern(1), pattern(2), pattern(3), pattern(4)],
        }
    }

    /// The window bytes of one step: box column `c` of the step reads
    /// bytes `c ..= c + 4` (radius 2) of `src`; the high lane starts 8 on.
    #[inline(always)]
    unsafe fn bytes(src: *const u8) -> __m256i {
        // SAFETY: the caller's window row holds 24 bytes from `src`.
        unsafe {
            _mm256_inserti128_si256::<1>(
                _mm256_castsi128_si256(_mm_loadu_si128(src.cast())),
                _mm_loadu_si128(src.add(8).cast()),
            )
        }
    }

    /// Tap `k` (0 to 4) of each of the step's 16 box columns.
    #[inline(always)]
    unsafe fn tap(self, bytes: __m256i, k: usize) -> __m256i {
        // SAFETY: AVX2 is enabled in the calling kernel.
        unsafe { _mm256_shuffle_epi8(bytes, self.shuffle[k]) }
    }
}

/// `Σ a² + b²` of 16-bit lane pairs, in `punpck` order.
#[inline(always)]
unsafe fn pair_squares(a: __m256i, b: __m256i) -> [__m256i; 2] {
    // SAFETY: AVX2 is enabled in the calling kernel.
    unsafe {
        let lo = _mm256_unpacklo_epi16(a, b);
        let hi = _mm256_unpackhi_epi16(a, b);
        [_mm256_madd_epi16(lo, lo), _mm256_madd_epi16(hi, hi)]
    }
}

/// The centre tap's square (at most `255²`, exact in 16 bits), widened.
#[inline(always)]
unsafe fn centre_square(t: __m256i) -> [__m256i; 2] {
    // SAFETY: AVX2 is enabled in the calling kernel.
    unsafe {
        let square = _mm256_mullo_epi16(t, t);
        let zero = _mm256_setzero_si256();
        [
            _mm256_unpacklo_epi16(square, zero),
            _mm256_unpackhi_epi16(square, zero),
        ]
    }
}

#[inline(always)]
unsafe fn add_pairs(a: [__m256i; 2], b: [__m256i; 2]) -> [__m256i; 2] {
    // SAFETY: AVX2 is enabled in the calling kernel.
    unsafe { [_mm256_add_epi32(a[0], b[0]), _mm256_add_epi32(a[1], b[1])] }
}

/// Tap 2 from taps 0 and 4 (`shufps`, dav1d's saving of one `pshufb`):
/// columns 0–3 are tap 0's columns 2–5, columns 4–7 tap 4's columns 2–5.
#[inline(always)]
unsafe fn middle_tap(t0: __m256i, t4: __m256i) -> __m256i {
    /// dav1d's `q2121`.
    const MIDDLE: i32 = 0b10_01_10_01;
    // SAFETY: AVX2 is enabled in the calling kernel.
    unsafe {
        _mm256_castps_si256(_mm256_shuffle_ps::<MIDDLE>(
            _mm256_castsi256_ps(t0),
            _mm256_castsi256_ps(t4),
        ))
    }
}

/// Radius-1 sums of one step (taps 1 to 3).
#[inline(always)]
unsafe fn sums3(taps: Taps, bytes: __m256i) -> Sums {
    // SAFETY: AVX2 is enabled in the calling kernel.
    unsafe {
        let (t1, t2, t3) = (taps.tap(bytes, 1), taps.tap(bytes, 2), taps.tap(bytes, 3));
        Sums {
            sum: _mm256_add_epi16(_mm256_add_epi16(t1, t2), t3),
            squares: add_pairs(pair_squares(t1, t3), centre_square(t2)),
        }
    }
}

/// Radius-1 and radius-2 sums of one step from one set of taps.
#[inline(always)]
unsafe fn sums35(taps: Taps, bytes: __m256i) -> (Sums, Sums) {
    // SAFETY: AVX2 is enabled in the calling kernel.
    unsafe {
        let (t0, t4) = (taps.tap(bytes, 0), taps.tap(bytes, 4));
        let (t1, t3) = (taps.tap(bytes, 1), taps.tap(bytes, 3));
        let t2 = middle_tap(t0, t4);
        let three = Sums {
            sum: _mm256_add_epi16(_mm256_add_epi16(t1, t2), t3),
            squares: add_pairs(pair_squares(t1, t3), centre_square(t2)),
        };
        let five = Sums {
            sum: _mm256_add_epi16(three.sum, _mm256_add_epi16(t0, t4)),
            squares: add_pairs(three.squares, pair_squares(t0, t4)),
        };
        (three, five)
    }
}

/// Radius-2 sums of one step.
#[inline(always)]
unsafe fn sums5(taps: Taps, bytes: __m256i) -> Sums {
    // SAFETY: AVX2 is enabled in the calling kernel.
    unsafe {
        let (t0, t4) = (taps.tap(bytes, 0), taps.tap(bytes, 4));
        let (t1, t3) = (taps.tap(bytes, 1), taps.tap(bytes, 3));
        let t2 = middle_tap(t0, t4);
        let outer = _mm256_add_epi16(_mm256_add_epi16(t0, t4), _mm256_add_epi16(t1, t3));
        Sums {
            sum: _mm256_add_epi16(outer, t2),
            squares: add_pairs(
                add_pairs(pair_squares(t0, t4), pair_squares(t1, t3)),
                centre_square(t2),
            ),
        }
    }
}

// ------------------------------------------------------- statistics ----

/// The constants of one radius's statistics.
#[derive(Clone, Copy)]
struct Statistics {
    /// Box size `n` (9 or 25).
    count: i32,
    /// `s`.
    scale: __m256i,
    /// `one_by_x(n)` in 16-bit lane 0 of each 32-bit lane.
    reciprocal: __m256i,
}

impl Statistics {
    #[inline(always)]
    fn new(count: i32, scale: u32) -> Self {
        // SAFETY: AVX2 is enabled in the calling kernel.
        unsafe {
            Self {
                count,
                // `s` is below 2^12 (`Sgr_Params`).
                scale: _mm256_set1_epi32(scale as i32),
                reciprocal: _mm256_set1_epi32(one_by_x(count as u32) as i32),
            }
        }
    }

    /// The packed `x | B << 12` words of one step's box sums, in `punpck`
    /// order (AV1 §7.17.3 `p`, `z`, `a2`, `b2`).
    #[inline(always)]
    unsafe fn packed(self, box_sums: Sums) -> [__m256i; 2] {
        // SAFETY: AVX2 is enabled in the calling kernel.
        unsafe {
            let zero = _mm256_setzero_si256();
            let sums = [
                _mm256_unpacklo_epi16(box_sums.sum, zero),
                _mm256_unpackhi_epi16(box_sums.sum, zero),
            ];
            [
                self.packed_half(sums[0], box_sums.squares[0]),
                self.packed_half(sums[1], box_sums.squares[1]),
            ]
        }
    }

    /// [`Self::packed`] of 8 columns: box sums and sums of squares in
    /// 32-bit lanes.
    #[inline(always)]
    unsafe fn packed_half(self, sum: __m256i, square: __m256i) -> __m256i {
        // SAFETY: AVX2 is enabled in the calling kernel.
        unsafe {
            let unit = _mm256_set1_ps(f32::from(1_u16 << SGR_BITS));
            let unit_bits = _mm256_castps_si256(unit);
            let b_mask = _mm256_set1_epi32(-1 << X_BITS);
            let rounding = _mm256_set1_epi32(B_ROUND);
            let z_round = _mm256_set1_epi32(Z_ROUND_PLUS_ONE);
            {
                // p = n · Σx² − (Σx)², at most about 2^23 (radius 2) and
                // 1.3 · 2^20 (radius 1): exact; `p · s` below 2^32.
                let scaled_squares = if self.count == 25 {
                    _mm256_mullo_epi32(square, _mm256_set1_epi32(25))
                } else {
                    _mm256_add_epi32(_mm256_slli_epi32::<3>(square), square)
                };
                let p = _mm256_sub_epi32(scaled_squares, _mm256_madd_epi16(sum, sum));
                let z1 = _mm256_srli_epi32::<{ MTABLE_BITS as i32 }>(_mm256_add_epi32(
                    _mm256_mullo_epi32(p, self.scale),
                    z_round,
                ));
                let z1_float = _mm256_cvtepi32_ps(z1);
                let x = _mm256_cvtps_epi32(_mm256_mul_ps(_mm256_rcp_ps(z1_float), unit));
                // Positive floats order as their bits: z + 1 < 256 caps x
                // at 255 (z = 0), else x = 0 (A = 256).
                let cap = _mm256_srli_epi32::<24>(_mm256_cmpgt_epi32(
                    unit_bits,
                    _mm256_castps_si256(z1_float),
                ));
                let x = _mm256_min_epi16(x, cap);
                let b = _mm256_and_si256(
                    _mm256_add_epi32(
                        _mm256_mullo_epi32(_mm256_madd_epi16(sum, self.reciprocal), x),
                        rounding,
                    ),
                    b_mask,
                );
                _mm256_or_si256(b, x)
            }
        }
    }
}

/// Store one step's packed words in column order (dav1d's four 128-bit
/// stores undo the `punpck` order).
#[inline(always)]
unsafe fn store_packed(dst: *mut i32, k: usize, [lo, hi]: [__m256i; 2]) {
    // SAFETY: the caller's step is inside the row (`Layout`).
    unsafe {
        let dst = dst.add(k * STEP);
        _mm_storeu_si128(dst.cast(), _mm256_castsi256_si128(lo));
        _mm_storeu_si128(dst.add(4).cast(), _mm256_castsi256_si128(hi));
        _mm_storeu_si128(dst.add(8).cast(), _mm256_extracti128_si256::<1>(lo));
        _mm_storeu_si128(dst.add(12).cast(), _mm256_extracti128_si256::<1>(hi));
    }
}

// ------------------------------------------------------ window rows ----

/// What a window row does to a radius's running sums.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Nothing (the radius does not run, or the row is not in its boxes).
    Skip,
    /// Start a running sum: `target = row`.
    Store,
    /// Complete a radius-2 row pair: `target += row`.
    Add,
    /// Complete a box (`row + running[0] + running[1]`) into its packed
    /// statistics, and keep the row in `target`.
    Box,
}

/// One radius's work on a window row.
#[derive(Clone, Copy)]
struct RowWork {
    step: Step,
    target: SumRow,
    running: [SumRow; 2],
    packed: *mut i32,
}

impl RowWork {
    const SKIP: Self = Self {
        step: Step::Skip,
        target: SumRow {
            sum: core::ptr::null_mut(),
            squares: core::ptr::null_mut(),
        },
        running: [SumRow {
            sum: core::ptr::null_mut(),
            squares: core::ptr::null_mut(),
        }; 2],
        packed: core::ptr::null_mut(),
    };

    #[inline(always)]
    unsafe fn apply(self, k: usize, row: Sums, statistics: Statistics) {
        // SAFETY: the rows were carved for this stripe; `k` is a step.
        unsafe {
            match self.step {
                Step::Skip => {}
                Step::Store => self.target.store(k, row),
                Step::Add => self.target.store(k, row.add(self.target.load(k))),
                Step::Box => {
                    let total = row
                        .add(self.running[0].load(k))
                        .add(self.running[1].load(k));
                    self.target.store(k, row);
                    store_packed(self.packed, k, statistics.packed(total));
                }
            }
        }
    }
}

/// One window row (`src` at box column −1's radius-2 tap 0) through both
/// radii's work: the horizontal sums, then each radius's running sums and
/// box statistics.
#[inline(always)]
unsafe fn window_row(
    src: *const u8,
    steps: usize,
    (three, five): (RowWork, RowWork),
    (stat3, stat5): (Statistics, Statistics),
) {
    // SAFETY: AVX2 is enabled in the calling kernel; the row holds
    // `steps · 16 + 8` bytes and the overread.
    unsafe {
        let taps = Taps::new();
        for k in 0..steps {
            let bytes = Taps::bytes(src.add(k * STEP));
            match (three.step == Step::Skip, five.step == Step::Skip) {
                (false, false) => {
                    let (row3, row5) = sums35(taps, bytes);
                    three.apply(k, row3, stat3);
                    five.apply(k, row5, stat5);
                }
                (false, true) => three.apply(k, sums3(taps, bytes), stat3),
                (true, false) => five.apply(k, sums5(taps, bytes), stat5),
                (true, true) => {}
            }
        }
    }
}

// ------------------------------------------------- neighbourhoods ----

/// Split packed words into `x` sums and `B` sums.
#[inline(always)]
unsafe fn unpack(v: __m256i) -> (__m256i, __m256i) {
    // SAFETY: AVX2 is enabled in the calling kernel.
    unsafe {
        let x_mask = _mm256_set1_epi32(-1 << X_BITS);
        (
            _mm256_andnot_si256(x_mask, v),
            _mm256_srli_epi32::<X_BITS>(v),
        )
    }
}

/// Packed words of box columns `j − 1`, `j`, `j + 1` for 8 output columns
/// from `j` (`packed` starts at box column −1).
#[inline(always)]
unsafe fn neighbours(packed: *const i32, j: usize) -> [__m256i; 3] {
    // SAFETY: the caller's columns are inside the row (`Layout`).
    unsafe {
        [
            _mm256_loadu_si256(packed.add(j).cast()),
            _mm256_loadu_si256(packed.add(j + 1).cast()),
            _mm256_loadu_si256(packed.add(j + 2).cast()),
        ]
    }
}

/// A radius-2 box row's weights 5, 6, 5 (one packed add: at most
/// `16 · 255` in the `x` field).
#[inline(always)]
unsafe fn weigh565([l, c, r]: [__m256i; 3]) -> __m256i {
    // SAFETY: AVX2 is enabled in the calling kernel.
    unsafe {
        let s = _mm256_add_epi32(_mm256_add_epi32(l, c), r);
        _mm256_add_epi32(_mm256_add_epi32(_mm256_slli_epi32::<2>(s), s), c)
    }
}

/// A radius-1 box row's weights 2, 2, 2 and 3, 4, 3 (together 16 a side:
/// the centre row's 4, 4, 4 is split between the two halves).
#[inline(always)]
unsafe fn weigh222_343([l, c, r]: [__m256i; 3]) -> (__m256i, __m256i) {
    // SAFETY: AVX2 is enabled in the calling kernel.
    unsafe {
        let outer = _mm256_add_epi32(l, r);
        let s = _mm256_add_epi32(outer, c);
        let w222 = _mm256_add_epi32(s, s);
        (w222, _mm256_sub_epi32(_mm256_add_epi32(w222, w222), outer))
    }
}

/// `B − x · src` of one radius, with its rounding (in `B`), shifted.
#[inline(always)]
unsafe fn difference<const SHIFT: i32>(x: __m256i, b: __m256i, src: __m256i) -> __m256i {
    // SAFETY: AVX2 is enabled in the calling kernel. `x` and `src` are
    // below 2^15, so `pmaddwd` is their product.
    unsafe { _mm256_srai_epi32::<SHIFT>(_mm256_sub_epi32(b, _mm256_madd_epi16(x, src))) }
}

/// The radius-1 `x` and `B` sums of output row `i` from the new box row
/// `i + 1`: the 222 row of box row `i` with the 343 rows of `i − 1` and
/// `i + 1`. Leaves box row `i + 1`'s 222 and 343 rows for row `i + 1`.
#[inline(always)]
unsafe fn radius1_sums(
    packed: *const i32,
    (ab222, ab343): (*mut i32, *mut i32),
    j: usize,
) -> (__m256i, __m256i) {
    // SAFETY: AVX2 is enabled in the calling kernel; columns inside rows.
    unsafe {
        let (new222, new343) = weigh222_343(neighbours(packed, j));
        let old222 = _mm256_loadu_si256(ab222.add(j).cast());
        let above = _mm256_add_epi32(old222, _mm256_loadu_si256(ab343.add(j).cast()));
        let below = _mm256_add_epi32(old222, new343);
        _mm256_storeu_si256(ab222.add(j).cast(), new222);
        _mm256_storeu_si256(ab343.add(j).cast(), new343);
        let (above, below) = (unpack(above), unpack(below));
        (
            _mm256_add_epi32(above.0, below.0),
            _mm256_add_epi32(above.1, below.1),
        )
    }
}

/// Keep a radius-1 box row's 222 and 343 rows (the first two box rows,
/// which have no output row of their own).
#[inline(always)]
unsafe fn radius1_start(packed: *const i32, (ab222, ab343): (*mut i32, *mut i32), w: usize) {
    // SAFETY: AVX2 is enabled in the calling kernel; columns inside rows.
    unsafe {
        for j in (0..w).step_by(MIX_STEP) {
            let (w222, w343) = weigh222_343(neighbours(packed, j));
            _mm256_storeu_si256(ab222.add(j).cast(), w222);
            _mm256_storeu_si256(ab343.add(j).cast(), w343);
        }
    }
}

/// Keep the first radius-2 box row's 565 sums.
#[inline(always)]
unsafe fn radius2_start(packed: *const i32, (x565, b565): (*mut i32, *mut i32), w: usize) {
    // SAFETY: AVX2 is enabled in the calling kernel; columns inside rows.
    unsafe {
        for j in (0..w).step_by(MIX_STEP) {
            let (x, b) = unpack(weigh565(neighbours(packed, j)));
            _mm256_storeu_si256(x565.add(j).cast(), x);
            _mm256_storeu_si256(b565.add(j).cast(), b);
        }
    }
}

/// The radius-2 `x` and `B` sums of an output row: between two box rows
/// (the new one's 565 sums plus those kept, which it replaces), or on the
/// kept one.
#[inline(always)]
unsafe fn radius2_sums<const BETWEEN: bool>(
    packed: *const i32,
    (x565, b565): (*mut i32, *mut i32),
    j: usize,
) -> (__m256i, __m256i) {
    // SAFETY: AVX2 is enabled in the calling kernel; columns inside rows.
    unsafe {
        let kept = (
            _mm256_loadu_si256(x565.add(j).cast()),
            _mm256_loadu_si256(b565.add(j).cast()),
        );
        if !BETWEEN {
            return kept;
        }
        let (x, b) = unpack(weigh565(neighbours(packed, j)));
        _mm256_storeu_si256(x565.add(j).cast(), x);
        _mm256_storeu_si256(b565.add(j).cast(), b);
        (_mm256_add_epi32(x, kept.0), _mm256_add_epi32(b, kept.1))
    }
}

// ----------------------------------------------------------- output ----

/// Write 8 output samples (32-bit lanes, saturated to bytes) from column
/// `j`, or those left at the row's end.
#[inline(always)]
unsafe fn store8(dst: &mut [u8], j: usize, v: __m256i) {
    // SAFETY: AVX2 is enabled in the calling kernel; the 8-byte store is
    // inside `dst` (checked), else the tail goes through a local.
    unsafe {
        let words = _mm_packs_epi32(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
        let bytes = _mm_packus_epi16(words, words);
        if j + MIX_STEP <= dst.len() {
            _mm_storel_epi64(dst.as_mut_ptr().add(j).cast(), bytes);
        } else {
            let mut tail = [0_u8; 16];
            _mm_storeu_si128(tail.as_mut_ptr().cast(), bytes);
            let n = dst.len() - j;
            dst[j..].copy_from_slice(&tail[..n]);
        }
    }
}

/// The two passes' projection weights, `w0` in 16-bit lane 0 and `w1` in
/// lane 1, scaled by 4 so the rounding is dav1d's `−4096`... `>> 13`.
#[inline(always)]
unsafe fn mix_weights([w0, w1]: [i32; 2]) -> __m256i {
    // SAFETY: AVX2 is enabled in the calling kernel. |4 · w| < 2^15.
    unsafe { _mm256_set1_epi32(((w1 << 2) << 16) | ((w0 << 2) & 0xffff)) }
}

/// One output row of a mixed set: `src + ((w0 · d5 + w1 · d3 + 2^10) >>
/// 11)` (dav1d's `pblendw` of the two differences into one `pmaddwd`).
#[inline(always)]
unsafe fn mix_row<const BETWEEN: bool>(
    src: &[u8],
    dst: &mut [u8],
    (packed5, five): (*const i32, (*mut i32, *mut i32)),
    (packed3, three): (*const i32, (*mut i32, *mut i32)),
    weights: [i32; 2],
) {
    let w = dst.len();
    assert!(src.len() >= w.next_multiple_of(MIX_STEP));
    // SAFETY: AVX2 is enabled in the calling kernel; `src` covers each
    // 8-byte load (checked), the rows each step's columns (`Layout`).
    unsafe {
        let weights = mix_weights(weights);
        let rounding = _mm256_set1_epi32(1 << (BLEND_SHIFT + 1));
        for j in (0..w).step_by(MIX_STEP) {
            let s = _mm256_cvtepu8_epi32(_mm_loadl_epi64(src.as_ptr().add(j).cast()));
            let (x5, b5) = radius2_sums::<BETWEEN>(packed5, five, j);
            let (x3, b3) = radius1_sums(packed3, three, j);
            // The differences' low 16 bits (they fit): radius 2's from a
            // logical shift, radius 1's in the high half after `<< 7`.
            let d5 = _mm256_sub_epi32(b5, _mm256_madd_epi16(x5, s));
            let d5 = if BETWEEN {
                _mm256_srli_epi32::<TWO_ROW_SHIFT>(d5)
            } else {
                _mm256_srli_epi32::<ONE_ROW_SHIFT>(d5)
            };
            let d3 = _mm256_slli_epi32::<{ 16 - TWO_ROW_SHIFT }>(_mm256_sub_epi32(
                b3,
                _mm256_madd_epi16(x3, s),
            ));
            let pair = _mm256_blend_epi16::<0b1010_1010>(d5, d3);
            let delta = _mm256_srai_epi32::<{ BLEND_SHIFT + 2 }>(_mm256_add_epi32(
                _mm256_madd_epi16(pair, weights),
                rounding,
            ));
            store8(dst, j, _mm256_add_epi32(delta, s));
        }
    }
}

/// Which neighbourhood a single-pass output row takes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Single {
    /// Radius 2, between the kept box row and the new one.
    FiveBetween,
    /// Radius 2, on the kept box row.
    FiveOn,
    /// Radius 1.
    Three,
}

impl Single {
    /// The `x` and `B` sums of 8 columns from `j`, and the difference.
    #[inline(always)]
    unsafe fn difference(
        self,
        packed: *const i32,
        kept: (*mut i32, *mut i32),
        j: usize,
        src: __m256i,
    ) -> __m256i {
        // SAFETY: as the sums' functions.
        unsafe {
            match self {
                Self::FiveBetween => {
                    let (x, b) = radius2_sums::<true>(packed, kept, j);
                    difference::<TWO_ROW_SHIFT>(x, b, src)
                }
                Self::FiveOn => {
                    let (x, b) = radius2_sums::<false>(packed, kept, j);
                    difference::<ONE_ROW_SHIFT>(x, b, src)
                }
                Self::Three => {
                    let (x, b) = radius1_sums(packed, kept, j);
                    difference::<TWO_ROW_SHIFT>(x, b, src)
                }
            }
        }
    }
}

/// One output row of a single-pass set, 16 columns a step: `src +
/// pmulhrsw(d, 16 · w)`, which is `src + ((w · d + 2^10) >> 11)`.
#[inline(always)]
unsafe fn single_row(
    src: &[u8],
    dst: &mut [u8],
    weight: i32,
    (kind, packed, kept): (Single, *const i32, (*mut i32, *mut i32)),
) {
    let w = dst.len();
    assert!(src.len() >= w.next_multiple_of(STEP));
    // SAFETY: AVX2 is enabled in the calling kernel; `src` covers each
    // 16-byte load (checked).
    unsafe {
        // |16 · w| < 2^15 for every legal weight.
        let weight = _mm256_set1_epi16((weight << (15 - BLEND_SHIFT)) as i16);
        for j in (0..w).step_by(STEP) {
            let bytes = _mm_loadu_si128(src.as_ptr().add(j).cast());
            let s = [
                _mm256_cvtepu8_epi32(bytes),
                _mm256_cvtepu8_epi32(_mm_shuffle_epi32::<0b11_10>(bytes)),
            ];
            let d = [
                kind.difference(packed, kept, j, s[0]),
                kind.difference(packed, kept, j + MIX_STEP, s[1]),
            ];
            // Both packs interleave the 128-bit halves alike.
            let v = _mm256_add_epi16(
                _mm256_mulhrs_epi16(_mm256_packs_epi32(d[0], d[1]), weight),
                _mm256_packs_epi32(s[0], s[1]),
            );
            let bytes =
                _mm_packus_epi16(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
            let bytes = _mm_shuffle_epi32::<0b11_01_10_00>(bytes);
            if j + STEP <= w {
                _mm_storeu_si128(dst.as_mut_ptr().add(j).cast(), bytes);
            } else {
                let mut tail = [0_u8; STEP];
                _mm_storeu_si128(tail.as_mut_ptr().cast(), bytes);
                dst[j..].copy_from_slice(&tail[..w - j]);
            }
        }
    }
}

// ----------------------------------------------------------- stripe ----

/// Self-guided-filter a `w`x`h` region of a stripe window (the contract of
/// [`super::self_guided::self_guided`]) into `dst` at `(x, y)`.
///
/// # Safety
///
/// AVX2 must be available. Extents are checked here.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn sgr_stripe(
    params: SgrStripe,
    (window, stride): (&[u8], usize),
    (w, h): (usize, usize),
    scratch: &mut SgrStripeScratch,
    (dst, x, y): (&mut PlaneViewMut<'_>, usize, usize),
) {
    let layout = Layout::new(w);
    // Bytes read from a row's start: the steps' 24-byte loads, and the
    // projection's source loads (16 bytes per step from column 3). Rows
    // may read on into the next; the last must end inside the window.
    let row_bytes = (layout.steps * STEP + 8).max(AV1_LR_BORDER + w.next_multiple_of(STEP));
    assert!(w > 0 && h > 0 && stride >= w + 2 * AV1_LR_BORDER);
    assert!(window.len() >= (h + 2 * AV1_LR_BORDER - 1) * stride + row_bytes);
    let rows = Rows::carve(&layout, scratch);
    let stripe = Stripe {
        window,
        stride,
        w,
        h,
        steps: layout.steps,
    };
    let [s5, s3] = params.scales;
    let (stat5, stat3) = (Statistics::new(25, s5), Statistics::new(9, s3));
    let out = |dst: &mut PlaneViewMut<'_>, i: usize| -> *mut [u8] {
        core::ptr::from_mut(&mut dst.row_mut(y + i)[x..x + w])
    };
    // SAFETY: AVX2 is enabled; every row pointer was carved for `layout`,
    // the window covers every row read (checked above), and each output
    // row is borrowed alone.
    unsafe {
        match (s5 > 0, s3 > 0) {
            (true, true) => {
                stripe.mix(&rows, (stat3, stat5), params.weights, |i| &mut *out(dst, i));
            }
            (true, false) => stripe.five(&rows, stat5, params.weights[0], |i| &mut *out(dst, i)),
            (false, true) => stripe.three(&rows, stat3, params.weights[1], |i| &mut *out(dst, i)),
            (false, false) => {}
        }
    }
}

/// The stripe window being filtered.
struct Stripe<'a> {
    window: &'a [u8],
    stride: usize,
    w: usize,
    h: usize,
    steps: usize,
}

impl Stripe<'_> {
    /// Window row of region row `r` (−3 ..= h + 2), from box column −1's
    /// radius-2 tap 0 (window column 0).
    #[inline(always)]
    fn row_ptr(&self, r: isize) -> *const u8 {
        let t = (r + AV1_LR_BORDER as isize) as usize;
        self.window[t * self.stride..].as_ptr()
    }

    /// Region row `i`'s own samples (the projection's source).
    #[inline(always)]
    fn source(&self, i: usize) -> &[u8] {
        let start = (i + AV1_LR_BORDER) * self.stride + AV1_LR_BORDER;
        &self.window[start..start + self.w.next_multiple_of(STEP)]
    }

    #[inline(always)]
    unsafe fn rows(&self, r: isize, work: (RowWork, RowWork), stats: (Statistics, Statistics)) {
        // SAFETY: the caller's row is in the window.
        unsafe { window_row(self.row_ptr(r), self.steps, work, stats) }
    }

    /// Radius 2 only (sets 14 and 15): box rows −1, 1, 3, …; the output
    /// rows either side of each.
    #[inline(always)]
    unsafe fn five<'d>(
        &self,
        rows: &Rows,
        stat: Statistics,
        weight: i32,
        mut dst: impl FnMut(usize) -> &'d mut [u8],
    ) {
        let none = Statistics::new(9, 0);
        let five = |step, target, running, packed| {
            (
                RowWork::SKIP,
                RowWork {
                    step,
                    target,
                    running,
                    packed,
                },
            )
        };
        let [mut pair_old, mut pair_new, mut single] = rows.sums5;
        let sums565 = (rows.x565, rows.b565);
        // SAFETY: rows carved for this stripe, window rows −3 ..= h + 2.
        unsafe {
            for (r, step, target) in [
                (-3, Step::Store, pair_old),
                (-2, Step::Add, pair_old),
                (-1, Step::Store, pair_new),
                (0, Step::Add, pair_new),
            ] {
                self.rows(
                    r,
                    five(step, target, [target; 2], rows.packed5),
                    (none, stat),
                );
            }
            self.rows(
                1,
                five(Step::Box, single, [pair_old, pair_new], rows.packed5),
                (none, stat),
            );
            radius2_start(rows.packed5, sums565, self.w);
            for m in 1..=self.h.div_ceil(2) {
                // single (row 2m − 1) + row 2m: the pair of box row 2m + 1.
                let r = 2 * m as isize;
                self.rows(
                    r,
                    five(Step::Add, single, [single; 2], rows.packed5),
                    (none, stat),
                );
                let next = pair_old;
                self.rows(
                    r + 1,
                    five(Step::Box, next, [pair_new, single], rows.packed5),
                    (none, stat),
                );
                (pair_old, pair_new, single) = (pair_new, single, next);
                let i = 2 * m - 2;
                let between = (Single::FiveBetween, rows.packed5.cast_const(), sums565);
                single_row(self.source(i), dst(i), weight, between);
                if i + 1 < self.h {
                    let on = (Single::FiveOn, rows.packed5.cast_const(), sums565);
                    single_row(self.source(i + 1), dst(i + 1), weight, on);
                }
            }
        }
    }

    /// Radius 1 only (sets 10 to 13): box rows −1 ..= h, each output row
    /// from the box rows above, on and below.
    #[inline(always)]
    unsafe fn three<'d>(
        &self,
        rows: &Rows,
        stat: Statistics,
        weight: i32,
        mut dst: impl FnMut(usize) -> &'d mut [u8],
    ) {
        let none = Statistics::new(25, 0);
        let three = |step, target, running| {
            (
                RowWork {
                    step,
                    target,
                    running,
                    packed: rows.packed3[0],
                },
                RowWork::SKIP,
            )
        };
        let [mut older, mut newer] = rows.sums3;
        // SAFETY: rows carved for this stripe, window rows −2 ..= h + 1.
        unsafe {
            self.rows(-2, three(Step::Store, older, [older; 2]), (stat, none));
            self.rows(-1, three(Step::Store, newer, [newer; 2]), (stat, none));
            for r in -1..=self.h as isize {
                // Box row r: rows r − 1 ..= r + 1; row r + 1 replaces r − 1.
                self.rows(r + 1, three(Step::Box, older, [older, newer]), (stat, none));
                (older, newer) = (newer, older);
                // Box row r's 343 row goes to slot r & 1.
                let ab = (rows.ab222, rows.ab343[(r & 1) as usize]);
                if r < 1 {
                    radius1_start(rows.packed3[0], ab, self.w);
                    continue;
                }
                let i = (r - 1) as usize;
                let around = (Single::Three, rows.packed3[0].cast_const(), ab);
                single_row(self.source(i), dst(i), weight, around);
            }
        }
    }

    /// Both radii (sets 0 to 9): per pair of window rows, the radius-1 box
    /// rows they complete and one radius-2 box row, then two output rows.
    #[inline(always)]
    unsafe fn mix<'d>(
        &self,
        rows: &Rows,
        stats: (Statistics, Statistics),
        weights: [i32; 2],
        mut dst: impl FnMut(usize) -> &'d mut [u8],
    ) {
        let work = |step, target, running, packed| RowWork {
            step,
            target,
            running,
            packed,
        };
        let [mut pair_old, mut pair_new, mut single] = rows.sums5;
        let sums565 = (rows.x565, rows.b565);
        let [packed_even, packed_odd] = rows.packed3;
        // Box row r (−1 ..= h) of radius 1 from window row r + 1, into
        // `packed`; the row replaces r − 1.
        let three = |sums: &mut [SumRow; 2], packed| {
            let [older, newer] = *sums;
            *sums = [newer, older];
            work(Step::Box, older, [older, newer], packed)
        };
        let mut sums3 = rows.sums3;
        // SAFETY: rows carved for this stripe, window rows −3 ..= h + 2.
        unsafe {
            self.rows(
                -3,
                (
                    RowWork::SKIP,
                    work(Step::Store, pair_old, [pair_old; 2], rows.packed5),
                ),
                stats,
            );
            let [older, newer] = sums3;
            self.rows(
                -2,
                (
                    work(Step::Store, older, [older; 2], packed_even),
                    work(Step::Add, pair_old, [pair_old; 2], rows.packed5),
                ),
                stats,
            );
            self.rows(
                -1,
                (
                    work(Step::Store, newer, [newer; 2], packed_even),
                    work(Step::Store, pair_new, [pair_new; 2], rows.packed5),
                ),
                stats,
            );
            self.rows(
                0,
                (
                    three(&mut sums3, packed_odd),
                    work(Step::Add, pair_new, [pair_new; 2], rows.packed5),
                ),
                stats,
            );
            radius1_start(packed_odd, (rows.ab222, rows.ab343[1]), self.w);
            self.rows(
                1,
                (
                    three(&mut sums3, packed_even),
                    work(Step::Box, single, [pair_old, pair_new], rows.packed5),
                ),
                stats,
            );
            radius1_start(packed_even, (rows.ab222, rows.ab343[0]), self.w);
            radius2_start(rows.packed5, sums565, self.w);
            for m in 1..=self.h.div_ceil(2) {
                let r = 2 * m as isize;
                // Box rows 2m − 1 (radius 1, odd: output row 2m − 2) and
                // 2m − 1 of radius 2's pair.
                self.rows(
                    r,
                    (
                        three(&mut sums3, packed_odd),
                        work(Step::Add, single, [single; 2], rows.packed5),
                    ),
                    stats,
                );
                let next = pair_old;
                self.rows(
                    r + 1,
                    (
                        three(&mut sums3, packed_even),
                        work(Step::Box, next, [pair_new, single], rows.packed5),
                    ),
                    stats,
                );
                (pair_old, pair_new, single) = (pair_new, single, next);
                let i = 2 * m - 2;
                mix_row::<true>(
                    self.source(i),
                    dst(i),
                    (rows.packed5, sums565),
                    (packed_odd, (rows.ab222, rows.ab343[1])),
                    weights,
                );
                if i + 1 < self.h {
                    mix_row::<false>(
                        self.source(i + 1),
                        dst(i + 1),
                        (rows.packed5, sums565),
                        (packed_even, (rows.ab222, rows.ab343[0])),
                        weights,
                    );
                }
            }
        }
    }
}
