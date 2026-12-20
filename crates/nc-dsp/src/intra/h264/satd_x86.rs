//! AVX2 and AVX-512 `Intra_8x8` mode ranking (the `satd` module): the
//! nine predictions in a stack buffer, then the shared 8x8 Hadamard graph
//! (`pixel::satd_x86::satd_half`) over two modes per 256-bit register
//! (AVX2) or four per 512-bit register (AVX-512, the ninth mode on the
//! 128-bit graph). Each difference row is one byte interleave of the source
//! row with the prediction rows and one `maddubs` against (1, −1); the
//! per-tile partial sums of all modes are reduced together.

use core::arch::x86_64::{
    __m128i, __m256i, __m512i, _mm_add_epi32, _mm_cvtsi128_si32, _mm_loadu_si128, _mm_madd_epi16,
    _mm_maddubs_epi16, _mm_set1_epi16, _mm_shuffle_epi32, _mm_unpackhi_epi8, _mm_unpacklo_epi8,
    _mm256_broadcastsi128_si256, _mm256_hadd_epi32, _mm256_loadu2_m128i, _mm256_madd_epi16,
    _mm256_maddubs_epi16, _mm256_set1_epi16, _mm256_storeu_si256, _mm256_unpackhi_epi8,
    _mm256_unpacklo_epi8, _mm512_add_epi32, _mm512_broadcast_i32x4, _mm512_castsi256_si512,
    _mm512_inserti64x4, _mm512_madd_epi16, _mm512_maddubs_epi16, _mm512_set1_epi16,
    _mm512_shuffle_epi32, _mm512_storeu_si512, _mm512_unpackhi_epi8, _mm512_unpackhi_epi32,
    _mm512_unpacklo_epi8, _mm512_unpacklo_epi32,
};

use super::satd::MODES;
use super::{H264Intra8x8Refs, avx2};
use crate::pixel::normalise_satd_8x8;
use crate::pixel::satd_x86::satd_half;
use crate::simd::avx2::{I16x8, I16x16};
use crate::simd::avx512_i16::I16x32;

/// The byte pairs (sample, prediction) `maddubs` turns into differences:
/// `1 · s + (−1) · p` (the word 0xFF01).
const DIFFERENCE: i16 = -255;

/// Block side and samples.
const SIDE: usize = 8;
const AREA: usize = SIDE * SIDE;

/// The source block packed two rows per 16 bytes.
///
/// # Safety
///
/// Eight rows of eight bytes must be readable at `src` with `stride`.
#[inline]
unsafe fn packed_source(src: *const u8, stride: usize) -> [u8; AREA] {
    let mut packed = [0u8; AREA];
    for (y, row) in packed.as_chunks_mut::<SIDE>().0.iter_mut().enumerate() {
        // SAFETY: row `y` of the block is readable (caller contract).
        *row = unsafe { src.add(y * stride).cast::<[u8; SIDE]>().read_unaligned() };
    }
    packed
}

/// The nine predictions, by mode.
#[target_feature(enable = "avx2")]
#[inline]
fn predictions(refs: &H264Intra8x8Refs) -> [[u8; AREA]; MODES] {
    let mut preds = [[0u8; AREA]; MODES];
    for (m, pred) in preds.iter_mut().enumerate() {
        // SAFETY: every mode is in range and reads only the padded border.
        unsafe { avx2::predict(refs, m as u8, pred) };
    }
    preds
}

/// The nine predictions on Ice Lake, by mode.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vbmi")]
#[inline]
fn predictions_icl(refs: &H264Intra8x8Refs) -> [[u8; AREA]; MODES] {
    let mut preds = [[0u8; AREA]; MODES];
    for (m, pred) in preds.iter_mut().enumerate() {
        // SAFETY: every mode is in range and reads only the padded border.
        unsafe { avx2::predict_icl(refs, m as u8, pred) };
    }
    preds
}

/// Half the Hadamard absolute sum of mode `m` alone, as four 32-bit
/// partial sums (the 128-bit graph).
#[target_feature(enable = "avx2")]
#[inline]
fn single(src: &[u8; AREA], pred: &[u8; AREA]) -> __m128i {
    let mut rows = [I16x8(_mm_set1_epi16(0)); SIDE];
    for (k, pair) in rows.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        // SAFETY: 16 bytes at `16 k` lie in both 64-byte blocks.
        let (s, p) = unsafe {
            (
                _mm_loadu_si128(src.as_ptr().add(16 * k).cast()),
                _mm_loadu_si128(pred.as_ptr().add(16 * k).cast()),
            )
        };
        let difference = _mm_set1_epi16(DIFFERENCE);
        pair[0] = I16x8(_mm_maddubs_epi16(_mm_unpacklo_epi8(s, p), difference));
        pair[1] = I16x8(_mm_maddubs_epi16(_mm_unpackhi_epi8(s, p), difference));
    }
    // Pair maxima of at most 4 · 8160 fit signed words.
    _mm_madd_epi16(satd_half(rows).0, _mm_set1_epi16(1))
}

/// Half the Hadamard absolute sums of two modes, `a` in the low 128-bit
/// lane and `b` in the high, as four 32-bit partial sums per lane.
#[target_feature(enable = "avx2")]
#[inline]
fn pair(src: &[u8; AREA], a: &[u8; AREA], b: &[u8; AREA]) -> __m256i {
    let mut rows = [I16x16(_mm256_set1_epi16(0)); SIDE];
    for (k, rows) in rows.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        // SAFETY: 16 bytes at `16 k` lie in each 64-byte block.
        let (s, p) = unsafe {
            (
                _mm256_broadcastsi128_si256(_mm_loadu_si128(src.as_ptr().add(16 * k).cast())),
                _mm256_loadu2_m128i(b.as_ptr().add(16 * k).cast(), a.as_ptr().add(16 * k).cast()),
            )
        };
        let difference = _mm256_set1_epi16(DIFFERENCE);
        rows[0] = I16x16(_mm256_maddubs_epi16(_mm256_unpacklo_epi8(s, p), difference));
        rows[1] = I16x16(_mm256_maddubs_epi16(_mm256_unpackhi_epi8(s, p), difference));
    }
    _mm256_madd_epi16(satd_half(rows).0, _mm256_set1_epi16(1))
}

/// The SATD of a tile from half its Hadamard absolute sum.
#[inline]
fn satd(half: u32) -> u32 {
    normalise_satd_8x8(2 * half)
}

/// The total of four 32-bit lanes.
#[target_feature(enable = "avx2")]
#[inline]
fn lane_total(v: __m128i) -> u32 {
    let v = _mm_add_epi32(v, _mm_shuffle_epi32::<0b01_00_11_10>(v));
    let v = _mm_add_epi32(v, _mm_shuffle_epi32::<0b10_11_00_01>(v));
    _mm_cvtsi128_si32(v) as u32
}

/// AVX2 kernel (`satd::SatdFn`): modes (0, 1), (2, 3), (4, 5), (6, 7) in
/// pairs, mode 8 alone.
///
/// # Safety
///
/// AVX2 must be available; eight rows of eight bytes readable at `src`.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn satd_all(
    refs: &H264Intra8x8Refs,
    src: *const u8,
    stride: usize,
) -> [u32; MODES] {
    // SAFETY: forwarded caller contract.
    let src = unsafe { packed_source(src, stride) };
    let preds = predictions(refs);
    let sums: [__m256i; 4] = core::array::from_fn(|k| pair(&src, &preds[2 * k], &preds[2 * k + 1]));
    // Each 128-bit lane: [m0, m1, m2, m3] totals of its tile in pair k.
    let totals = _mm256_hadd_epi32(
        _mm256_hadd_epi32(sums[0], sums[1]),
        _mm256_hadd_epi32(sums[2], sums[3]),
    );
    let mut lanes = [0u32; 8];
    // SAFETY: `lanes` holds 32 writable bytes.
    unsafe { _mm256_storeu_si256(lanes.as_mut_ptr().cast(), totals) };
    let last = lane_total(single(&src, &preds[MODES - 1]));
    // Low lanes hold the even modes, high lanes the odd ones.
    core::array::from_fn(|m| match m {
        8 => satd(last),
        _ => satd(lanes[(m / 2) + 4 * (m % 2)]),
    })
}

/// Half the Hadamard absolute sums of four modes, one per 128-bit lane, as
/// four 32-bit partial sums per lane.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl")]
#[inline]
fn quad(src: &[u8; AREA], modes: [&[u8; AREA]; 4]) -> __m512i {
    let mut rows = [I16x32(_mm512_set1_epi16(0)); SIDE];
    for (k, rows) in rows.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let at = |block: &[u8; AREA]| block.as_ptr().wrapping_add(16 * k);
        // SAFETY: 16 bytes at `16 k` lie in each 64-byte block.
        let (s, p) = unsafe {
            (
                _mm512_broadcast_i32x4(_mm_loadu_si128(at(src).cast())),
                _mm512_inserti64x4::<1>(
                    _mm512_castsi256_si512(_mm256_loadu2_m128i(
                        at(modes[1]).cast(),
                        at(modes[0]).cast(),
                    )),
                    _mm256_loadu2_m128i(at(modes[3]).cast(), at(modes[2]).cast()),
                ),
            )
        };
        let difference = _mm512_set1_epi16(DIFFERENCE);
        rows[0] = I16x32(_mm512_maddubs_epi16(_mm512_unpacklo_epi8(s, p), difference));
        rows[1] = I16x32(_mm512_maddubs_epi16(_mm512_unpackhi_epi8(s, p), difference));
    }
    _mm512_madd_epi16(satd_half(rows).0, _mm512_set1_epi16(1))
}

/// AVX-512 kernel (`satd::SatdFn`): modes 0..4 and 4..8 as quads (four
/// tiles per register halve the AVX2 pairs' transform work), mode 8 on the
/// 128-bit graph.
///
/// # Safety
///
/// The Ice Lake AVX-512 set must be available; eight rows of eight bytes
/// readable at `src`.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi")]
pub(super) unsafe fn satd_all_avx512(
    refs: &H264Intra8x8Refs,
    src: *const u8,
    stride: usize,
) -> [u32; MODES] {
    // SAFETY: forwarded caller contract.
    let src = unsafe { packed_source(src, stride) };
    let preds = predictions_icl(refs);
    let low = quad(&src, [&preds[0], &preds[1], &preds[2], &preds[3]]);
    let high = quad(&src, [&preds[4], &preds[5], &preds[6], &preds[7]]);
    // Per lane g: [low g, high g, low g, high g] totals.
    let mixed = _mm512_add_epi32(
        _mm512_unpacklo_epi32(low, high),
        _mm512_unpackhi_epi32(low, high),
    );
    let totals = _mm512_add_epi32(mixed, _mm512_shuffle_epi32::<0b01_00_11_10>(mixed));
    let mut lanes = [0u32; 16];
    // SAFETY: `lanes` holds 64 writable bytes.
    unsafe { _mm512_storeu_si512(lanes.as_mut_ptr().cast(), totals) };
    let last = lane_total(single(&src, &preds[MODES - 1]));
    core::array::from_fn(|m| match m {
        8 => satd(last),
        _ => satd(lanes[4 * (m % 4) + m / 4]),
    })
}
