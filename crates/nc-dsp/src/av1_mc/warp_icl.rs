//! Ice Lake affine warp for high-depth samples. Lane-wise phase gathers
//! and packed word dots follow dav1d's `mc16_avx512.asm` (BSD-2-Clause).
//! Shared AV1 rounding and the checked phase fallback match the AVX2 API.

#![allow(unsafe_code)]

use core::arch::x86_64::{
    __m128i, __m256i, __m512i, _mm_cvtsi32_si128, _mm_storeu_si128, _mm256_add_epi32,
    _mm256_castsi256_si128, _mm256_cvtepi32_epi16, _mm256_extracti128_si256, _mm256_loadu_si256,
    _mm256_mullo_epi32, _mm256_set1_epi32, _mm256_setr_epi32, _mm256_sra_epi32, _mm256_srai_epi32,
    _mm512_add_epi8, _mm512_add_epi32, _mm512_add_epi64, _mm512_castps_si512,
    _mm512_castsi256_si512, _mm512_castsi512_ps, _mm512_castsi512_si256, _mm512_cvtepi8_epi16,
    _mm512_cvtepi32_epi16, _mm512_cvtepi32_epi64, _mm512_cvtepi64_epi32, _mm512_cvtepu16_epi64,
    _mm512_dpwssd_epi32, _mm512_i32gather_epi64, _mm512_loadu_si512, _mm512_maskz_compress_epi32,
    _mm512_max_epi32, _mm512_min_epi32, _mm512_multishift_epi64_epi8, _mm512_permutex2var_epi64,
    _mm512_permutexvar_epi16, _mm512_permutexvar_epi32, _mm512_set1_epi8, _mm512_set1_epi32,
    _mm512_set1_epi64, _mm512_setzero_si512, _mm512_shrdi_epi64, _mm512_shuffle_epi8,
    _mm512_shuffle_epi32, _mm512_shuffle_i32x4, _mm512_shuffle_ps, _mm512_slli_epi64,
    _mm512_sra_epi32, _mm512_srai_epi64, _mm512_srli_epi64, _mm512_storeu_si512,
};

use super::high_mc::warp8x8_u16_lanes;
use super::warp::{PHASE_ROUND, PHASE_SHIFT, WARPED_FILTERS};
use super::warp_kernels::{WARP_BLOCK, WINDOW_SIDE, WINDOW_STRIDE, WarpOut, WarpPhases};
use crate::simd::avx2::I16x8;

mod byte;
pub(super) use byte::try_tile as try_byte;

const HALF_TAPS: usize = 4;
const LOOKUP_ROWS: usize = 16;
const EVEN_DWORDS: u16 = 0x5555;
const ADJACENT_DWORDS: i32 = 0xb1;
const SOURCE_BEFORE: i32 = 3;

const fn source_shuffle(first: usize) -> [i16; 32] {
    let mut indices = [0; 32];
    let mut lane = 0;
    while lane < indices.len() {
        indices[lane] = (first + lane / HALF_TAPS + lane % HALF_TAPS) as i16;
        lane += 1;
    }
    indices
}

// Each dword holds a pair of source samples. Within every qword the
// first pair belongs to the first output row and the second to the next row.
const fn paired_source(first: usize) -> [i16; 32] {
    let mut indices = [0; 32];
    let mut lane = 0;
    while lane < indices.len() {
        let column = lane / 4;
        let row = lane / 2 % 2;
        indices[lane] = (16 * row + column + first + lane % 2) as i16;
        lane += 1;
    }
    indices
}

// VPSHUFB zeroes the low bytes. Each signed tap is in a word's high
// byte; the output shift accounts for the resulting factor of 256.
const fn tap_pair_shuffle(first: usize) -> [u8; 64] {
    let mut indices = [0x80; 64];
    let mut lane = 1;
    while lane < indices.len() {
        let pixel = (lane % 16) / 4;
        indices[lane] = (8 * (pixel % 2) + 4 * (pixel / 2) + first + lane / 2 % 2) as u8;
        lane += 2;
    }
    indices
}

static SOURCE_LOW: [i16; 32] = source_shuffle(0);
static SOURCE_HIGH: [i16; 32] = source_shuffle(HALF_TAPS);
static PAIR_SOURCE_LOW: [i16; 32] = paired_source(0);
static PAIR_SOURCE_HIGH: [i16; 32] = paired_source(6);
static TAP_PAIR_FIRST: [u8; 64] = tap_pair_shuffle(0);
static TAP_PAIR_LAST: [u8; 64] = tap_pair_shuffle(2);
static DEINTERLEAVE_ROWS: [i32; 16] = [0, 2, 4, 6, 8, 10, 12, 14, 1, 3, 5, 7, 9, 11, 13, 15];

#[derive(Clone, Copy)]
enum FilterTable {
    Gather,
    Lookup([usize; 2]),
}

/// Reuse the affine range check to choose one contiguous table per axis.
#[inline]
fn checked(src_len: usize, stride: usize, phases: &WarpPhases) -> Option<FilterTable> {
    let extent = stride
        .checked_mul(WINDOW_SIDE - 1)?
        .checked_add(WINDOW_STRIDE)?;
    if extent > src_len {
        return None;
    }
    let [(x0, x1), (y0, y1)] = phases.rounded_bounds(PHASE_ROUND);
    let limit = (WARPED_FILTERS.len() as i64) << PHASE_SHIFT;
    if x0 < 0 || y0 < 0 || x1 >= limit || y1 >= limit {
        return None;
    }
    let x = (x0 >> PHASE_SHIFT) as usize;
    let y = (y0 >> PHASE_SHIFT) as usize;
    let fits = ((x1 >> PHASE_SHIFT) as usize - x) < LOOKUP_ROWS
        && ((y1 >> PHASE_SHIFT) as usize - y) < LOOKUP_ROWS;
    let last = WARPED_FILTERS.len() - LOOKUP_ROWS;
    if fits {
        Some(FilterTable::Lookup([x.min(last), y.min(last)]))
    } else {
        Some(FilterTable::Gather)
    }
}

#[inline]
#[target_feature(enable = "avx2,avx512f")]
unsafe fn taps<const LOOKUP: bool>(phases: __m512i, table: (__m512i, __m512i)) -> __m512i {
    if LOOKUP {
        let rows = _mm512_srai_epi64::<PHASE_SHIFT>(phases);
        _mm512_permutex2var_epi64(table.0, rows, table.1)
    } else {
        let rows = _mm256_srai_epi32::<{ PHASE_SHIFT as i32 }>(_mm512_castsi512_si256(phases));
        // SAFETY: every rounded phase was validated against the filter table.
        unsafe { _mm512_i32gather_epi64::<8>(rows, WARPED_FILTERS.as_ptr().cast()) }
    }
}

#[inline]
#[target_feature(enable = "avx512f")]
unsafe fn lookup_table<const LOOKUP: bool>(origin: usize) -> (__m512i, __m512i) {
    if LOOKUP {
        // SAFETY: the origin leaves room for sixteen complete rows.
        unsafe {
            let start = WARPED_FILTERS.as_ptr().add(origin);
            (
                _mm512_loadu_si512(start.cast()),
                _mm512_loadu_si512(start.add(LOOKUP_ROWS / 2).cast()),
            )
        }
    } else {
        (_mm512_setzero_si512(), _mm512_setzero_si512())
    }
}

#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
fn phase_grid(start: i32, step: i32) -> __m256i {
    _mm256_add_epi32(
        _mm256_set1_epi32(start + PHASE_ROUND),
        _mm256_mullo_epi32(
            _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7),
            _mm256_set1_epi32(step),
        ),
    )
}

/// Register lookup indexes both tap vectors with qword phases.
#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
fn axis<const LOOKUP: bool>(
    start: i32,
    column: i32,
    row: i32,
    origin: usize,
) -> (__m512i, __m512i) {
    if LOOKUP {
        let start = start - ((origin as i32) << PHASE_SHIFT);
        (
            _mm512_cvtepi32_epi64(phase_grid(start, column)),
            _mm512_set1_epi64(i64::from(row)),
        )
    } else {
        (
            _mm512_castsi256_si512(phase_grid(start, column)),
            _mm512_castsi256_si512(_mm256_set1_epi32(row)),
        )
    }
}

#[inline]
#[target_feature(enable = "avx2,avx512f")]
fn advance<const LOOKUP: bool>(phases: __m512i, step: __m512i) -> __m512i {
    if LOOKUP {
        _mm512_add_epi64(phases, step)
    } else {
        _mm512_castsi256_si512(_mm256_add_epi32(
            _mm512_castsi512_si256(phases),
            _mm512_castsi512_si256(step),
        ))
    }
}

#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
fn pairs_in_two_rows(low: __m256i, high: __m256i) -> __m512i {
    _mm512_shuffle_i32x4::<0x44>(_mm512_castsi256_si512(low), _mm512_castsi256_si512(high))
}

#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
unsafe fn horizontal_row(
    source: *const u16,
    filter: __m512i,
    (low, high): (__m512i, __m512i),
    (rounding, shift): (__m256i, __m128i),
) -> __m128i {
    // SAFETY: the checked window covers a full sixteen-word input row.
    unsafe {
        let pixels = _mm512_castsi256_si512(_mm256_loadu_si256(source.cast()));
        let taps0 = _mm512_cvtepi8_epi16(_mm512_cvtepi64_epi32(filter));
        let taps1 = _mm512_cvtepi8_epi16(_mm512_cvtepi64_epi32(_mm512_srli_epi64::<32>(filter)));
        let products = _mm512_dpwssd_epi32(
            _mm512_setzero_si512(),
            _mm512_permutexvar_epi16(low, pixels),
            taps0,
        );
        let sums = _mm512_dpwssd_epi32(products, _mm512_permutexvar_epi16(high, pixels), taps1);
        let sums = _mm512_add_epi32(sums, _mm512_shuffle_epi32::<ADJACENT_DWORDS>(sums));
        let sums = _mm512_castsi512_si256(_mm512_maskz_compress_epi32(EVEN_DWORDS, sums));
        let rounded = _mm256_sra_epi32(_mm256_add_epi32(sums, rounding), shift);
        // At 12 bits, (4095 * 222 + 16) / 32 < i16::MAX.
        // The narrower depth with rounding by three is also in range.
        _mm256_cvtepi32_epi16(rounded)
    }
}

#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
fn tap_pairs(first: __m512i, second: __m512i) -> (__m512i, __m512i) {
    let a = _mm512_castsi512_ps(first);
    let b = _mm512_castsi512_ps(second);
    (
        _mm512_castps_si512(_mm512_shuffle_ps::<0x88>(a, b)),
        _mm512_castps_si512(_mm512_shuffle_ps::<0xdd>(a, b)),
    )
}

/// Source pairs one and two reuse the outer pairs' 128-bit subgroups.
#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
unsafe fn horizontal_pair(
    source: (*const u16, usize),
    (first, last): (__m512i, __m512i),
    (taps0, taps1): (__m512i, __m512i),
    (round, pack): (__m512i, __m512i),
) -> __m512i {
    // SAFETY: both selected rows contain sixteen words. The tables contain
    // a full vector, and this caller enables the gather and dot ISA.
    unsafe {
        let pixels = pairs_in_two_rows(
            _mm256_loadu_si256(source.0.cast()),
            _mm256_loadu_si256(source.0.add(source.1).cast()),
        );
        let low =
            _mm512_permutexvar_epi16(_mm512_loadu_si512(PAIR_SOURCE_LOW.as_ptr().cast()), pixels);
        let high =
            _mm512_permutexvar_epi16(_mm512_loadu_si512(PAIR_SOURCE_HIGH.as_ptr().cast()), pixels);
        let middle0 = _mm512_shuffle_i32x4::<0x49>(low, high);
        let middle1 = _mm512_shuffle_i32x4::<0x9e>(low, high);
        let a = _mm512_dpwssd_epi32(round, low, _mm512_shuffle_epi8(taps0, first));
        let b = _mm512_dpwssd_epi32(
            _mm512_setzero_si512(),
            high,
            _mm512_shuffle_epi8(taps1, last),
        );
        let a = _mm512_dpwssd_epi32(a, middle0, _mm512_shuffle_epi8(taps0, last));
        let b = _mm512_dpwssd_epi32(b, middle1, _mm512_shuffle_epi8(taps1, first));
        // Each qword carries A, A, B, B where A and B are the two rounded
        // output samples in that column. Pull their low 16 bits directly.
        _mm512_multishift_epi64_epi8(pack, _mm512_add_epi32(a, b))
    }
}

#[inline]
#[target_feature(enable = "avx512f,avx512vbmi2")]
fn vertical_pair(previous: __m512i, next: __m512i) -> __m512i {
    // [P, P, Q, Q] and [R, R, S, S] become [Q, R, R, S].
    _mm512_shrdi_epi64::<48>(previous, next)
}

/// Output of the two vertical rows. Direct destinations hold complete tiles.
pub(super) enum Output<'a> {
    Raw(&'a mut WarpOut),
    Put(&'a mut [u16], usize, i32),
    Prep(&'a mut [i16], usize, i32),
}

impl Output<'_> {
    fn bias(&self) -> i32 {
        match self {
            Self::Prep(_, _, bias) => *bias,
            _ => 0,
        }
    }

    fn covers_tile(&self) -> bool {
        let (len, stride) = match self {
            Self::Raw(_) => return true,
            Self::Put(out, stride, _) => (out.len(), *stride),
            Self::Prep(out, stride, _) => (out.len(), *stride),
        };
        stride >= WARP_BLOCK
            && stride
                .checked_mul(WARP_BLOCK - 1)
                .and_then(|rows| rows.checked_add(WARP_BLOCK))
                .is_some_and(|span| span <= len)
    }

    #[inline]
    #[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl")]
    unsafe fn store(&mut self, row: usize, sums: __m512i) {
        // SAFETY: all 8×8 target extents are checked before calling the filter.
        unsafe {
            let (dst, stride, packed) = match self {
                Self::Raw(out) => {
                    _mm512_storeu_si512(out.as_mut_ptr().add(row * WARP_BLOCK).cast(), sums);
                    return;
                }
                Self::Put(out, stride, max) => {
                    let clipped = _mm512_min_epi32(
                        _mm512_max_epi32(sums, _mm512_setzero_si512()),
                        _mm512_set1_epi32(*max),
                    );
                    (out.as_mut_ptr(), *stride, _mm512_cvtepi32_epi16(clipped))
                }
                Self::Prep(out, stride, _) => (
                    out.as_mut_ptr().cast::<u16>(),
                    *stride,
                    _mm512_cvtepi32_epi16(sums),
                ),
            };
            _mm_storeu_si128(dst.add(row * stride).cast(), _mm256_castsi256_si128(packed));
            _mm_storeu_si128(
                dst.add((row + 1) * stride).cast(),
                _mm256_extracti128_si256::<1>(packed),
            );
        }
    }
}

/// Filter a complete tile to a validated word destination.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vbmi2,avx512vnni")]
pub(super) unsafe fn try_word(
    window: (&[u16], usize),
    phases: &WarpPhases,
    rounds: (u32, u32),
    output: Output<'_>,
) -> bool {
    if !output.covers_tile() {
        return false;
    }
    let Some(table) = checked(window.0.len(), window.1, phases) else {
        return false;
    };
    // SAFETY: both tile extents and all affine phases have been checked.
    unsafe { apply_checked((window.0.as_ptr(), window.1), phases, rounds, output, table) };
    true
}

/// Select the tap source once per tile.
#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vbmi2,avx512vnni")]
unsafe fn apply_checked(
    source: (*const u16, usize),
    phases: &WarpPhases,
    rounds: (u32, u32),
    out: Output<'_>,
    table: FilterTable,
) {
    // SAFETY: the caller validated both axis ranges and the tile extents.
    unsafe {
        match table {
            FilterTable::Lookup(origins) => apply::<true>(source, phases, rounds, out, origins),
            FilterTable::Gather => apply::<false>(source, phases, rounds, out, [0; 2]),
        }
    }
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vbmi2,avx512vnni")]
unsafe fn apply<const LOOKUP: bool>(
    source: (*const u16, usize),
    phases: &WarpPhases,
    (round0, round1): (u32, u32),
    mut out: Output<'_>,
    [origin_x, origin_y]: [usize; 2],
) {
    // SAFETY: valid window, filter and destination extents are preconditions.
    unsafe {
        let (sx, alpha, beta) = phases.x;
        let table_x = lookup_table::<LOOKUP>(origin_x);
        let (mut x, beta) = axis::<LOOKUP>(sx - SOURCE_BEFORE * beta, alpha, beta, origin_x);
        let shuffle = (
            _mm512_loadu_si512(SOURCE_LOW.as_ptr().cast()),
            _mm512_loadu_si512(SOURCE_HIGH.as_ptr().cast()),
        );
        let horizontal_round = (
            _mm256_set1_epi32(1 << (round0 - 1)),
            _mm_cvtsi32_si128(round0 as i32),
        );
        let first = _mm512_loadu_si512(TAP_PAIR_FIRST.as_ptr().cast());
        let last = _mm512_loadu_si512(TAP_PAIR_LAST.as_ptr().cast());
        let shift0 = 8 + round0;
        let low_bytes = i64::from_le_bytes([8, 16, 8, 16, 40, 48, 40, 48]);
        let pack = _mm512_add_epi8(_mm512_set1_epi64(low_bytes), _mm512_set1_epi8(round0 as i8));
        let pair_round = (_mm512_set1_epi32(1 << (shift0 - 1)), pack);
        let initial = horizontal_row(
            source.0,
            taps::<LOOKUP>(x, table_x),
            shuffle,
            horizontal_round,
        );
        x = advance::<LOOKUP>(x, beta);
        let mut horizontal = |row| {
            let next = advance::<LOOKUP>(x, beta);
            let filters = tap_pairs(taps::<LOOKUP>(x, table_x), taps::<LOOKUP>(next, table_x));
            x = advance::<LOOKUP>(next, beta);
            horizontal_pair(
                (source.0.add(row * source.1), source.1),
                (first, last),
                filters,
                pair_round,
            )
        };
        let mut previous = _mm512_slli_epi64::<48>(_mm512_cvtepu16_epi64(initial));
        // The first two outputs use the initial nine rows. Each later pair
        // keeps three groups and reads just two new rows.
        let mut rows: [__m512i; HALF_TAPS] = core::array::from_fn(|i| {
            let fresh = horizontal(2 * i + 1);
            let pair = vertical_pair(previous, fresh);
            previous = fresh;
            pair
        });

        let (sy, gamma, delta) = phases.y;
        let table_y = lookup_table::<LOOKUP>(origin_y);
        let (mut y, delta) = axis::<LOOKUP>(sy, gamma, delta, origin_y);
        let shift = _mm_cvtsi32_si128((round1 + 8) as i32);
        // The maximum absolute tap sum is 222. Each narrowed horizontal
        // sample is signed i16, so the scaled word dot stays below 2^31
        // even with the standard 8192 compound bias at round1 = 7.
        let rounding = _mm512_set1_epi32(((1 << (round1 - 1)) - (out.bias() << round1)) << 8);
        let order = _mm512_loadu_si512(DEINTERLEAVE_ROWS.as_ptr().cast());
        for row in (0..WARP_BLOCK).step_by(2) {
            let next = advance::<LOOKUP>(y, delta);
            let (lo, hi) = tap_pairs(taps::<LOOKUP>(y, table_y), taps::<LOOKUP>(next, table_y));
            y = advance::<LOOKUP>(next, delta);
            let weights = [
                _mm512_shuffle_epi8(lo, first),
                _mm512_shuffle_epi8(lo, last),
                _mm512_shuffle_epi8(hi, first),
                _mm512_shuffle_epi8(hi, last),
            ];
            let mut sum = rounding;
            for (pixels, weight) in rows.into_iter().zip(weights) {
                sum = _mm512_dpwssd_epi32(sum, pixels, weight);
            }
            let sum = _mm512_permutexvar_epi32(order, _mm512_sra_epi32(sum, shift));
            out.store(row, sum);
            if row + 2 < WARP_BLOCK {
                let fresh = horizontal(row + WARP_BLOCK + 1);
                rows = [rows[1], rows[2], rows[3], vertical_pair(previous, fresh)];
                previous = fresh;
            }
        }
    }
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vbmi2,avx512vnni")]
pub(super) unsafe fn word(
    window: (&[u16], usize),
    phases: &WarpPhases,
    rounds: (u32, u32),
    out: &mut WarpOut,
) {
    // SAFETY: the target enables the required ISA. Both paths accept
    // the same validated source and destination. The gather checks all taps.
    unsafe {
        if let Some(table) = checked(window.0.len(), window.1, phases) {
            apply_checked(
                (window.0.as_ptr(), window.1),
                phases,
                rounds,
                Output::Raw(out),
                table,
            );
        } else {
            warp8x8_u16_lanes::<I16x8>(window, phases, rounds, out);
        }
    }
}
