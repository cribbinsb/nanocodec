//! Ice Lake affine warp for high-depth samples. Lane-wise phase gathers
//! and packed word dots follow dav1d's `mc16_avx512.asm` (BSD-2-Clause).
//! Shared AV1 rounding and the checked phase fallback match the AVX2 API.

#![allow(unsafe_code)]

use core::arch::x86_64::{
    __m128i, __m256i, __m512i, _mm_cvtsi32_si128, _mm_storeu_si128, _mm256_add_epi32,
    _mm256_castsi256_si128, _mm256_cvtepi32_epi16, _mm256_extracti128_si256, _mm256_loadu_si256,
    _mm256_mullo_epi32, _mm256_set1_epi32, _mm256_setr_epi32, _mm256_sra_epi32, _mm256_srai_epi32,
    _mm512_add_epi32, _mm512_castsi256_si512, _mm512_castsi512_si256, _mm512_cvtepi8_epi16,
    _mm512_cvtepi32_epi16, _mm512_cvtepi64_epi32, _mm512_dpwssd_epi32, _mm512_extracti64x4_epi64,
    _mm512_i32gather_epi64, _mm512_loadu_si512, _mm512_maskz_compress_epi32, _mm512_max_epi32,
    _mm512_min_epi32, _mm512_permutex2var_epi8, _mm512_permutexvar_epi16, _mm512_set1_epi32,
    _mm512_setzero_si512, _mm512_shuffle_epi32, _mm512_shuffle_i32x4, _mm512_sra_epi32,
    _mm512_srli_epi64, _mm512_storeu_si512,
};

use super::high_mc::warp8x8_u16_lanes;
use super::warp::{PHASE_ROUND, PHASE_SHIFT, WARPED_FILTERS};
use super::warp_avx2::interleave_rows;
use super::warp_kernels::{WARP_BLOCK, WINDOW_SIDE, WINDOW_STRIDE, WarpOut, WarpPhases};
use crate::simd::avx2::I16x8;

const HALF_TAPS: usize = 4;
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

/// For two output rows, collect pairs 0–1 or 2–3 from the two gathered
/// tables. Each set of 32 bytes sign-extends to 16 packed word pairs.
const fn paired_taps(first: usize) -> [u8; 64] {
    let mut indices = [0; 64];
    let mut lane = 0;
    while lane < indices.len() {
        let pair = first + lane / 32;
        let source = lane / 16 % 2;
        let column = lane / 2 % WARP_BLOCK;
        indices[lane] = (64 * source + column * WARP_BLOCK + 2 * pair + lane % 2) as u8;
        lane += 1;
    }
    indices
}

const fn paired_source(first: usize) -> [i16; 32] {
    let mut indices = [0; 32];
    let mut lane = 0;
    while lane < indices.len() {
        indices[lane] = (16 * (lane / 16) + (lane % 16) / 2 + first + lane % 2) as i16;
        lane += 1;
    }
    indices
}

static SOURCE_LOW: [i16; 32] = source_shuffle(0);
static SOURCE_HIGH: [i16; 32] = source_shuffle(HALF_TAPS);
static VERTICAL_FIRST: [u8; 64] = paired_taps(0);
static VERTICAL_LAST: [u8; 64] = paired_taps(2);
static PAIR_SOURCE: [[i16; 32]; HALF_TAPS] = [
    paired_source(0),
    paired_source(2),
    paired_source(4),
    paired_source(6),
];

fn checked(src_len: usize, stride: usize, phases: &WarpPhases) -> bool {
    stride
        .checked_mul(WINDOW_SIDE - 1)
        .and_then(|extent| extent.checked_add(WINDOW_STRIDE))
        .is_some_and(|extent| extent <= src_len)
        && phases.in_table(PHASE_ROUND, PHASE_SHIFT, WARPED_FILTERS.len())
}

/// All eight gathers address complete filter rows, as proved by dispatch.
#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
unsafe fn taps(base: __m256i, step: __m256i, row: i32) -> __m512i {
    let phases = _mm256_add_epi32(base, _mm256_mullo_epi32(step, _mm256_set1_epi32(row)));
    let rows = _mm256_srai_epi32::<{ PHASE_SHIFT as i32 }>(phases);
    // SAFETY: the affine range check bounds each row index.
    unsafe { _mm512_i32gather_epi64::<8>(rows, WARPED_FILTERS.as_ptr().cast()) }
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

/// Three consecutive word rows contribute one tap pair to each output row.
#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
fn vertical_input(first: __m128i, middle: __m128i, last: __m128i) -> __m512i {
    pairs_in_two_rows(
        interleave_rows(first, middle),
        interleave_rows(middle, last),
    )
}

#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
fn row_weights(first: __m512i, second: __m512i, (low, high): (__m512i, __m512i)) -> [__m256i; 4] {
    let low = _mm512_permutex2var_epi8(first, low, second);
    let high = _mm512_permutex2var_epi8(first, high, second);
    [
        _mm512_castsi512_si256(low),
        _mm512_extracti64x4_epi64::<1>(low),
        _mm512_castsi512_si256(high),
        _mm512_extracti64x4_epi64::<1>(high),
    ]
}

/// Keep each output in one dword across all four horizontal tap pairs.
#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
unsafe fn horizontal_pair(
    source: (*const u16, usize),
    weights: [__m256i; 4],
    (rounding, shift): (__m512i, __m128i),
) -> [__m128i; 2] {
    // SAFETY: both selected rows contain sixteen words.
    unsafe {
        let pixels = pairs_in_two_rows(
            _mm256_loadu_si256(source.0.cast()),
            _mm256_loadu_si256(source.0.add(source.1).cast()),
        );
        let mut sum = rounding;
        for (indices, weight) in PAIR_SOURCE.iter().zip(weights) {
            let indices = _mm512_loadu_si512(indices.as_ptr().cast());
            sum = _mm512_dpwssd_epi32(
                sum,
                _mm512_permutexvar_epi16(indices, pixels),
                _mm512_cvtepi8_epi16(weight),
            );
        }
        let words = _mm512_cvtepi32_epi16(_mm512_sra_epi32(sum, shift));
        [
            _mm256_castsi256_si128(words),
            _mm256_extracti128_si256::<1>(words),
        ]
    }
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
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
pub(super) unsafe fn try_word(
    window: (&[u16], usize),
    phases: &WarpPhases,
    rounds: (u32, u32),
    output: Output<'_>,
) -> bool {
    if !output.covers_tile() || !checked(window.0.len(), window.1, phases) {
        return false;
    }
    // SAFETY: required ISA, readable source and filter range, and a full output.
    unsafe { apply((window.0.as_ptr(), window.1), phases, rounds, output) };
    true
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
unsafe fn apply(
    source: (*const u16, usize),
    phases: &WarpPhases,
    (round0, round1): (u32, u32),
    mut out: Output<'_>,
) {
    // SAFETY: valid window, filter and destination extents are preconditions.
    unsafe {
        let (sx, alpha, beta) = phases.x;
        let x = phase_grid(sx - SOURCE_BEFORE * beta, alpha);
        let beta = _mm256_set1_epi32(beta);
        let shuffle = (
            _mm512_loadu_si512(SOURCE_LOW.as_ptr().cast()),
            _mm512_loadu_si512(SOURCE_HIGH.as_ptr().cast()),
        );
        let horizontal_round = (
            _mm256_set1_epi32(1 << (round0 - 1)),
            _mm_cvtsi32_si128(round0 as i32),
        );
        let filter_layout = (
            _mm512_loadu_si512(VERTICAL_FIRST.as_ptr().cast()),
            _mm512_loadu_si512(VERTICAL_LAST.as_ptr().cast()),
        );
        let pair_round = (_mm512_set1_epi32(1 << (round0 - 1)), horizontal_round.1);
        let horizontal = |row| {
            let f0 = taps(x, beta, row as i32);
            let f1 = taps(x, beta, row as i32 + 1);
            let weights = row_weights(f0, f1, filter_layout);
            horizontal_pair(
                (source.0.add(row * source.1), source.1),
                weights,
                pair_round,
            )
        };
        let mut previous = horizontal_row(source.0, taps(x, beta, 0), shuffle, horizontal_round);
        // dav1d's four live tap pairs span nine rows for the first two
        // outputs. Each later output pair consumes just two new rows.
        let mut rows: [__m512i; HALF_TAPS] = core::array::from_fn(|i| {
            let [first, last] = horizontal(2 * i + 1);
            let pair = vertical_input(previous, first, last);
            previous = last;
            pair
        });

        let (sy, gamma, delta) = phases.y;
        let y = phase_grid(sy, gamma);
        let delta = _mm256_set1_epi32(delta);
        let shift = _mm_cvtsi32_si128(round1 as i32);
        let rounding = _mm512_set1_epi32((1 << (round1 - 1)) - (out.bias() << round1));
        for row in (0..WARP_BLOCK).step_by(2) {
            let f0 = taps(y, delta, row as i32);
            let f1 = taps(y, delta, row as i32 + 1);
            let weights = row_weights(f0, f1, filter_layout);
            let mut sum = rounding;
            for (pixels, weight) in rows.into_iter().zip(weights) {
                sum = _mm512_dpwssd_epi32(sum, pixels, _mm512_cvtepi8_epi16(weight));
            }
            out.store(row, _mm512_sra_epi32(sum, shift));
            if row + 2 < WARP_BLOCK {
                let [first, last] = horizontal(row + WARP_BLOCK + 1);
                rows = [
                    rows[1],
                    rows[2],
                    rows[3],
                    vertical_input(previous, first, last),
                ];
                previous = last;
            }
        }
    }
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
pub(super) unsafe fn word(
    window: (&[u16], usize),
    phases: &WarpPhases,
    rounds: (u32, u32),
    out: &mut WarpOut,
) {
    // SAFETY: the target enables the required ISA. Both paths accept
    // the same validated source and destination. The gather checks all taps.
    unsafe {
        if checked(window.0.len(), window.1, phases) {
            apply(
                (window.0.as_ptr(), window.1),
                phases,
                rounds,
                Output::Raw(out),
            );
        } else {
            warp8x8_u16_lanes::<I16x8>(window, phases, rounds, out);
        }
    }
}
