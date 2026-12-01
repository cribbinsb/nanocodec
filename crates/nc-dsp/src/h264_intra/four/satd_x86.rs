//! All nine H.264 4×4 intra costs in one call, AVX2 and AVX-512 (module
//! docs of `four`: one mode per 16-bit lane, one register per position).
//!
//! A 256-bit register holds two sample positions, `p` in its low half and
//! `p + 8` in its high half, so the eight registers of a block hold rows
//! 0–1 against rows 2–3: three of the four butterfly stages are between
//! registers, and the fourth, across the halves, is the max of the two
//! halves' magnitudes. The differences `pred − src` come widened from
//! interleaved bytes by one `vpmaddubsw` with weights (1, −1).
//!
//! The AVX-512 tier differs only in how it gathers the predictions: one VBMI
//! `vpermi2b` over the whole 48-byte source per register instead of three
//! `vpshufb` and two ORs. Wider registers do not pay: a block's sixteen
//! positions times eight modes are exactly eight 256-bit registers, and in
//! 512-bit ones a second stage would cross register quarters.

#![allow(
    clippy::inline_always,
    reason = "helpers inlined into the target-feature kernels"
)]

use core::arch::x86_64::{
    __m128i, __m256i, _mm_add_epi16, _mm_add_epi32, _mm_cvtsi128_si32, _mm_loadu_si128,
    _mm_madd_epi16, _mm_max_epi16, _mm_set1_epi16, _mm_shuffle_epi32, _mm256_abs_epi16,
    _mm256_add_epi16, _mm256_blend_epi16, _mm256_broadcastsi128_si256, _mm256_castsi128_si256,
    _mm256_castsi256_si128, _mm256_cvtepu8_epi16, _mm256_cvtepu16_epi32, _mm256_extracti128_si256,
    _mm256_loadu_si256, _mm256_maddubs_epi16, _mm256_max_epi16, _mm256_or_si256,
    _mm256_permute2x128_si256, _mm256_permutex2var_epi8, _mm256_set_m128i, _mm256_set1_epi16,
    _mm256_setzero_si256, _mm256_shuffle_epi8, _mm256_shuffle_epi32, _mm256_storeu_si256,
    _mm256_sub_epi16, _mm256_unpackhi_epi8, _mm256_unpacklo_epi8,
};

use super::{COUNT, LANE_SOURCES, LANES, PositionLanes, hadamard_two_rows, mode_order};

/// Registers of byte predictions: four positions each (two per half).
const GROUPS: usize = 4;
/// Registers of differences: two positions each.
const REGISTERS: usize = 2 * GROUPS;
/// Source tables of the shuffle gather: the line, the pairs, the triples.
const TABLES: usize = 3;
/// A `vpshufb` index that yields zero.
const ZERO: u8 = 0x80;

/// The sample position of byte `b` of byte register `j`. Unpacking pairs
/// each half's low quarters (bytes 0–7 with 16–23: register `2j`) and high
/// quarters (8–15 with 24–31: register `2j + 1`), so each difference
/// register holds position `k` low and `k + 8` high.
const fn position(j: usize, b: usize) -> usize {
    2 * j + (b % 16) / 8 + 8 * (b / 16)
}

/// The byte of the 48-byte source that byte `b` of register `j` takes.
const fn source_index(j: usize, b: usize) -> u8 {
    LANE_SOURCES[b % LANES][position(j, b)]
}

/// `vpermi2b` indices: the two tables are `[line, pairs]` and `[triples,
/// …]`, whose bytes are numbered exactly as the 48-byte source.
const PERMUTE: [[u8; 32]; GROUPS] = {
    let mut masks = [[0; 32]; GROUPS];
    let mut j = 0;
    while j < GROUPS {
        let mut b = 0;
        while b < 32 {
            masks[j][b] = source_index(j, b);
            b += 1;
        }
        j += 1;
    }
    masks
};

/// `vpshufb` indices per table: where the byte lies in that table, else
/// zero.
const SHUFFLE: [[[u8; 32]; TABLES]; GROUPS] = {
    let mut masks = [[[ZERO; 32]; TABLES]; GROUPS];
    let mut j = 0;
    while j < GROUPS {
        let mut b = 0;
        while b < 32 {
            let index = source_index(j, b);
            masks[j][(index / 16) as usize][b] = index % 16;
            b += 1;
        }
        j += 1;
    }
    masks
};

/// `vpshufb` indices that place each byte's source sample beside it.
const SOURCE: [[u8; 32]; GROUPS] = {
    let mut masks = [[0; 32]; GROUPS];
    let mut j = 0;
    while j < GROUPS {
        let mut b = 0;
        while b < 32 {
            masks[j][b] = position(j, b) as u8;
            b += 1;
        }
        j += 1;
    }
    masks
};

/// Swap the samples of each row `distance` apart (1 or 2), in 16-bit lanes.
const fn swap_samples(distance: u8) -> [u8; 32] {
    let mut mask = [0; 32];
    let mut i = 0;
    while i < 32 {
        mask[i] = (i as u8 ^ (2 * distance)) & 15;
        i += 1;
    }
    mask
}
const SWAP_ONE: [u8; 32] = swap_samples(1);
const SWAP_TWO: [u8; 32] = swap_samples(2);

/// The `vpmaddubsw` weights of an interleaved (prediction, source) pair.
const PRED_MINUS_SOURCE: i16 = i16::from_le_bytes([1, 0xff]);

#[inline(always)]
fn load(mask: &[u8; 32]) -> __m256i {
    // SAFETY: the mask is 32 readable bytes; every caller enables AVX2.
    unsafe { _mm256_loadu_si256(mask.as_ptr().cast()) }
}

#[inline(always)]
fn load16(bytes: &[u8]) -> __m128i {
    // SAFETY: the slice is indexed to 16 readable bytes first; SSE2 is
    // baseline on x86_64.
    unsafe { _mm_loadu_si128(bytes[..16].as_ptr().cast()) }
}

/// `table` broadcast to both halves, shuffled by `mask`.
#[inline(always)]
fn shuffled(table: __m128i, mask: &[u8; 32]) -> __m256i {
    // SAFETY: every caller enables AVX2.
    unsafe { _mm256_shuffle_epi8(_mm256_broadcastsi128_si256(table), load(mask)) }
}

impl PositionLanes for __m256i {
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: only called from the AVX2 and AVX-512 kernels below.
        unsafe { _mm256_add_epi16(self, other) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: only called from the AVX2 and AVX-512 kernels below.
        unsafe { _mm256_sub_epi16(self, other) }
    }
}

/// The eight lane modes' SATDs from their byte predictions and the source.
#[inline(always)]
fn lane_costs(src: __m128i, predictions: &[__m256i; GROUPS]) -> [u32; LANES] {
    // SAFETY: every caller enables AVX2.
    unsafe {
        let src = _mm256_broadcastsi128_si256(src);
        let weights = _mm256_set1_epi16(PRED_MINUS_SOURCE);
        let mut r = [_mm256_setzero_si256(); REGISTERS];
        for j in 0..GROUPS {
            let beside = _mm256_shuffle_epi8(src, load(&SOURCE[j]));
            let pred = predictions[j];
            r[2 * j] = _mm256_maddubs_epi16(_mm256_unpacklo_epi8(pred, beside), weights);
            r[2 * j + 1] = _mm256_maddubs_epi16(_mm256_unpackhi_epi8(pred, beside), weights);
        }
        // Register k holds position k = 4y + x of rows 0–1 (and k + 8 of
        // rows 2–3).
        let r = hadamard_two_rows(r);
        // The last stage pairs each register's halves: sum their maxima.
        let mut sum = _mm256_setzero_si256();
        for k in (0..REGISTERS).step_by(2) {
            let first = _mm256_abs_epi16(r[k]);
            let second = _mm256_abs_epi16(r[k + 1]);
            let lows = _mm256_permute2x128_si256::<0x20>(first, second);
            let highs = _mm256_permute2x128_si256::<0x31>(first, second);
            sum = _mm256_add_epi16(sum, _mm256_max_epi16(lows, highs));
        }
        // Each lane is at most 8 · 2040 (three stages over ±255).
        let sum = _mm_add_epi16(
            _mm256_castsi256_si128(sum),
            _mm256_extracti128_si256::<1>(sum),
        );
        let mut out = [0u32; LANES];
        _mm256_storeu_si256(out.as_mut_ptr().cast(), _mm256_cvtepu16_epi32(sum));
        out
    }
}

/// The SATD of the constant prediction `dc`: rows 0–1 in the low half and
/// 2–3 in the high half; the x stages within rows, y within each half, and
/// the cross-half stage as a max.
#[inline(always)]
fn dc_cost(src: __m128i, dc: u8) -> u32 {
    // SAFETY: every caller enables AVX2.
    unsafe {
        let v = _mm256_sub_epi16(_mm256_cvtepu8_epi16(src), _mm256_set1_epi16(i16::from(dc)));
        let swapped = _mm256_shuffle_epi8(v, load(&SWAP_ONE));
        let v =
            _mm256_blend_epi16::<0xaa>(_mm256_add_epi16(v, swapped), _mm256_sub_epi16(v, swapped));
        let swapped = _mm256_shuffle_epi8(v, load(&SWAP_TWO));
        let v =
            _mm256_blend_epi16::<0xcc>(_mm256_add_epi16(v, swapped), _mm256_sub_epi16(v, swapped));
        let swapped = _mm256_shuffle_epi32::<0x4e>(v);
        let v = _mm256_abs_epi16(_mm256_blend_epi16::<0xf0>(
            _mm256_add_epi16(v, swapped),
            _mm256_sub_epi16(v, swapped),
        ));
        let max = _mm_max_epi16(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
        let pairs = _mm_madd_epi16(max, _mm_set1_epi16(1));
        let pairs = _mm_add_epi32(pairs, _mm_shuffle_epi32::<0x4e>(pairs));
        let total = _mm_add_epi32(pairs, _mm_shuffle_epi32::<0xb1>(pairs));
        _mm_cvtsi128_si32(total) as u32
    }
}

/// AVX2: the nine costs in mode order (`four::SatdAllFn`).
#[target_feature(enable = "avx2")]
pub(super) unsafe fn satd_all(
    src: &[u8; 16],
    line: &[u8; 16],
    table: &[u8; 32],
    dc: u8,
) -> [u32; COUNT as usize] {
    let (line, pairs, triples) = (load16(line), load16(&table[..16]), load16(&table[16..]));
    let mut predictions = [_mm256_setzero_si256(); GROUPS];
    for (j, prediction) in predictions.iter_mut().enumerate() {
        let [from_line, from_pairs, from_triples] = &SHUFFLE[j];
        *prediction = _mm256_or_si256(
            _mm256_or_si256(shuffled(line, from_line), shuffled(pairs, from_pairs)),
            shuffled(triples, from_triples),
        );
    }
    let src = load16(src);
    mode_order(lane_costs(src, &predictions), dc_cost(src, dc))
}

/// AVX-512 (VBMI): the nine costs in mode order (`four::SatdAllFn`).
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi")]
pub(super) unsafe fn satd_all_icl(
    src: &[u8; 16],
    line: &[u8; 16],
    table: &[u8; 32],
    dc: u8,
) -> [u32; COUNT as usize] {
    let low = _mm256_set_m128i(load16(&table[..16]), load16(line));
    let high = _mm256_castsi128_si256(load16(&table[16..]));
    let mut predictions = [_mm256_setzero_si256(); GROUPS];
    for (j, prediction) in predictions.iter_mut().enumerate() {
        *prediction = _mm256_permutex2var_epi8(low, load(&PERMUTE[j]), high);
    }
    let src = load16(src);
    mode_order(lane_costs(src, &predictions), dc_cost(src, dc))
}
