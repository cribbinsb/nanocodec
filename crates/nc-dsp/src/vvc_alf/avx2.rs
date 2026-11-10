//! AVX2 ALF kernels: sixteen samples per vector in 16-bit lanes.
//!
//! The filter pairs taps for `vpmaddwd`: interleaving two taps' sums puts
//! the four samples of one 4x4 block in each 128-bit half, so a block's
//! coefficient pair is one broadcast 32-bit value. The Laplacians select
//! the checkerboard's rows per lane before computing, then reduce groups of
//! four columns with two horizontal adds.

use super::{
    VVC_ALF_BLOCK, VVC_ALF_GRAM_ALIGN, VVC_ALF_GRAM_COLUMNS, VVC_ALF_REACH, VVC_ALF_SAMPLES,
    VVC_ALF_TAP_OFFSETS, VVC_ALF_TAPS, filter_row_from, gram_blocks, laplacians_from,
};
use core::arch::x86_64::{
    __m128i, __m256i, _mm_add_epi32, _mm_cvtsi32_si128, _mm_loadl_epi64, _mm_loadu_si128,
    _mm_setr_epi8, _mm_shuffle_epi8, _mm_storeu_si128, _mm_unpackhi_epi32, _mm_unpackhi_epi64,
    _mm_unpacklo_epi32, _mm_unpacklo_epi64, _mm256_abs_epi16, _mm256_add_epi16, _mm256_add_epi32,
    _mm256_adds_epi16, _mm256_blend_epi16, _mm256_castsi256_si128, _mm256_cvtepu8_epi16,
    _mm256_extracti128_si256, _mm256_hadd_epi16, _mm256_hadd_epi32, _mm256_loadu_si256,
    _mm256_madd_epi16, _mm256_packs_epi32, _mm256_packus_epi16, _mm256_permute4x64_epi64,
    _mm256_set_m128i, _mm256_set1_epi32, _mm256_setr_epi8, _mm256_setzero_si256,
    _mm256_shuffle_epi8, _mm256_shuffle_epi32, _mm256_sra_epi32, _mm256_storeu_si256,
    _mm256_sub_epi16, _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
};

/// Samples per vector.
const LANES: usize = 16;
/// Samples one vector of filter output reads from each row.
const WINDOW: usize = LANES + 2 * VVC_ALF_REACH;
/// `vpblendw` mask taking the odd 16-bit lanes from the second operand.
const ODD_LANES: i32 = 0b1010_1010;

/// Sixteen samples of `row` from `at`, widened to 16 bits.
#[target_feature(enable = "avx2")]
fn load(row: &[u8], at: usize) -> __m256i {
    let samples: &[u8; LANES] = row[at..at + LANES].try_into().expect("sixteen samples");
    // SAFETY: AVX2 is enabled; the load reads exactly the sixteen bytes of
    // `samples`.
    _mm256_cvtepu8_epi16(unsafe { _mm_loadu_si128(samples.as_ptr().cast()) })
}

/// Coefficient pairs `(2p, 2p + 1)` of blocks `first` (low half) and
/// `second` (high half), broadcast over each half's four 32-bit lanes.
#[target_feature(enable = "avx2")]
fn coefficient_pairs(first: &[i16; VVC_ALF_TAPS], second: &[i16; VVC_ALF_TAPS]) -> [__m256i; 6] {
    // SAFETY: AVX2 is enabled; each load reads 16 or 8 bytes within a
    // 24-byte coefficient array.
    let (pairs_0_3, pairs_4_5) = unsafe {
        (
            _mm256_set_m128i(
                _mm_loadu_si128(second.as_ptr().cast()),
                _mm_loadu_si128(first.as_ptr().cast()),
            ),
            _mm256_set_m128i(
                _mm_loadl_epi64(second[8..].as_ptr().cast()),
                _mm_loadl_epi64(first[8..].as_ptr().cast()),
            ),
        )
    };
    [
        _mm256_shuffle_epi32::<0x00>(pairs_0_3),
        _mm256_shuffle_epi32::<0x55>(pairs_0_3),
        _mm256_shuffle_epi32::<0xaa>(pairs_0_3),
        _mm256_shuffle_epi32::<0xff>(pairs_0_3),
        _mm256_shuffle_epi32::<0x00>(pairs_4_5),
        _mm256_shuffle_epi32::<0x55>(pairs_4_5),
    ]
}

/// AVX2 [`super::FilterRowFn`].
#[target_feature(enable = "avx2")]
pub(super) unsafe fn filter_row(
    rows: &[&[u8]; 7],
    coefficients: &[[i16; VVC_ALF_TAPS]],
    shift: u32,
    out: &mut [u8],
) {
    let round = _mm256_set1_epi32(1 << (shift - 1));
    let shift_count = _mm_cvtsi32_si128(shift as i32);
    let (vectors, _) = out.as_chunks_mut::<LANES>();
    let whole = vectors.len() * LANES;
    let (block_groups, _) = coefficients.as_chunks::<{ LANES / VVC_ALF_BLOCK }>();
    for (i, (out, blocks)) in vectors.iter_mut().zip(block_groups).enumerate() {
        // Each row's window once (one bounds check); taps index it at
        // constant offsets.
        let windows: [&[u8; WINDOW]; 7] = rows.map(|row| {
            row[i * LANES..i * LANES + WINDOW]
                .try_into()
                .expect("window")
        });
        let x = VVC_ALF_REACH;
        let centre = load(windows[3], x);
        let twice = _mm256_add_epi16(centre, centre);
        let sums: [__m256i; VVC_ALF_TAPS] = std::array::from_fn(|k| {
            let (dx, dy) = VVC_ALF_TAP_OFFSETS[k];
            let a = load(windows[(3 + dy) as usize], (x as isize + dx) as usize);
            let b = load(windows[(3 - dy) as usize], (x as isize - dx) as usize);
            _mm256_sub_epi16(_mm256_add_epi16(a, b), twice)
        });
        // Unpacking two taps' sums puts blocks 0 and 2 in the low unpack,
        // 1 and 3 in the high one.
        let low = coefficient_pairs(&blocks[0], &blocks[2]);
        let high = coefficient_pairs(&blocks[1], &blocks[3]);
        let mut sum_low = round;
        let mut sum_high = round;
        for p in 0..VVC_ALF_TAPS / 2 {
            let (a, b) = (sums[2 * p], sums[2 * p + 1]);
            sum_low = _mm256_add_epi32(
                sum_low,
                _mm256_madd_epi16(_mm256_unpacklo_epi16(a, b), low[p]),
            );
            sum_high = _mm256_add_epi32(
                sum_high,
                _mm256_madd_epi16(_mm256_unpackhi_epi16(a, b), high[p]),
            );
        }
        // Saturating to 16 bits keeps every out-of-range result out of
        // range after adding the centre, so the final clamp is exact.
        let offsets = _mm256_packs_epi32(
            _mm256_sra_epi32(sum_low, shift_count),
            _mm256_sra_epi32(sum_high, shift_count),
        );
        let filtered = _mm256_adds_epi16(centre, offsets);
        let bytes = _mm256_permute4x64_epi64::<0b1000>(_mm256_packus_epi16(filtered, filtered));
        // SAFETY: AVX2 is enabled; the store writes exactly `out`.
        unsafe { _mm_storeu_si128(out.as_mut_ptr().cast(), _mm256_castsi256_si128(bytes)) };
    }
    filter_row_from(rows, coefficients, shift, out, whole);
}

/// AVX2 [`super::LaplacianFn`]: four groups (sixteen columns) per step.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn laplacians(rows: &[&[u8]; 4], out: &mut [[u16; 4]]) {
    // Per 128-bit half, after the two horizontal adds: [v0, v1, h0, h1,
    // d0_0, d0_1, d1_0, d1_1] (two groups) into [v0, h0, d0_0, d1_0, v1, ...].
    let to_groups = _mm256_setr_epi8(
        0, 1, 4, 5, 8, 9, 12, 13, 2, 3, 6, 7, 10, 11, 14, 15, 0, 1, 4, 5, 8, 9, 12, 13, 2, 3, 6, 7,
        10, 11, 14, 15,
    );
    let (steps, _) = out.as_chunks_mut::<4>();
    let whole = steps.len() * 4;
    for (step, out) in steps.iter_mut().enumerate() {
        // Index of the first column (4q − 2, offset by the rows' 3 lead).
        let x = 16 * step + 1;
        // Per offset (−1, 0, +1): rows above, at and below each column's
        // centre: rows 0..3 for even columns, 1..4 for odd ones.
        let pick = |row: usize, at: usize| {
            _mm256_blend_epi16::<ODD_LANES>(load(rows[row], at), load(rows[row + 1], at))
        };
        let [up, centre, down] = [0, 1, 2].map(|row| [x - 1, x, x + 1].map(|at| pick(row, at)));
        let twice = _mm256_add_epi16(centre[1], centre[1]);
        let laplacian = |a, b| _mm256_abs_epi16(_mm256_sub_epi16(twice, _mm256_add_epi16(a, b)));
        let vertical = laplacian(up[1], down[1]);
        let horizontal = laplacian(centre[0], centre[2]);
        let diagonal0 = laplacian(up[0], down[2]);
        let diagonal1 = laplacian(down[0], up[2]);
        let sums = _mm256_hadd_epi16(
            _mm256_hadd_epi16(vertical, horizontal),
            _mm256_hadd_epi16(diagonal0, diagonal1),
        );
        let groups = _mm256_shuffle_epi8(sums, to_groups);
        // SAFETY: AVX2 is enabled; the store writes exactly the 32 bytes of `out`.
        unsafe { _mm256_storeu_si256(out.as_mut_ptr().cast(), groups) };
    }
    laplacians_from(rows, out, whole);
}

/// Bytes of a row a full [`super::TapSumsFn`] call reads: two 64-byte
/// deinterleaving loads, 4 bytes apart.
const SAMPLED_WINDOW: usize = 4 * VVC_ALF_SAMPLES + 4;

/// The sixteen bytes at every fourth column from `row[base]`, for each
/// phase 0..4: per 16-byte chunk, a shuffle groups its bytes by phase, then
/// a 4x4 transpose of 32-bit groups gathers each phase across the chunks.
#[target_feature(enable = "avx2")]
fn deinterleave4(row: &[u8; SAMPLED_WINDOW], base: usize) -> [__m128i; 4] {
    let by_phase = _mm_setr_epi8(0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15);
    let chunks: [__m128i; 4] = std::array::from_fn(|c| {
        let bytes: &[u8; 16] = row[base + 16 * c..base + 16 * c + 16]
            .try_into()
            .expect("chunk");
        // SAFETY: AVX2 is enabled; the load reads exactly `bytes`.
        _mm_shuffle_epi8(unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) }, by_phase)
    });
    let low01 = _mm_unpacklo_epi32(chunks[0], chunks[1]);
    let high01 = _mm_unpackhi_epi32(chunks[0], chunks[1]);
    let low23 = _mm_unpacklo_epi32(chunks[2], chunks[3]);
    let high23 = _mm_unpackhi_epi32(chunks[2], chunks[3]);
    [
        _mm_unpacklo_epi64(low01, low23),
        _mm_unpackhi_epi64(low01, low23),
        _mm_unpacklo_epi64(high01, high23),
        _mm_unpackhi_epi64(high01, high23),
    ]
}

/// AVX2 [`super::TapSumsFn`]: sixteen samples per call, from columns
/// deinterleaved by four; partial calls take the scalar code.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn tap_sums(
    rows: &[&[u8]; 7],
    count: usize,
    out: &mut [[i16; VVC_ALF_SAMPLES]; VVC_ALF_TAPS],
) {
    if count < VVC_ALF_SAMPLES {
        super::tap_sums(rows, count, out);
        return;
    }
    // Per row, the columns 4i + dx for dx −3..=4 (index dx + 3).
    let phases: [[__m256i; 8]; 7] = std::array::from_fn(|r| {
        let row: &[u8; SAMPLED_WINDOW] = rows[r][..SAMPLED_WINDOW].try_into().expect("window");
        let [a, b] = [0, 4].map(|base| deinterleave4(row, base));
        [a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3]].map(|v| _mm256_cvtepu8_epi16(v))
    });
    let at = |dy: isize, dx: isize| phases[(3 + dy) as usize][(dx + 3) as usize];
    let twice = _mm256_add_epi16(at(0, 0), at(0, 0));
    // Built as an array so that every phase index is a constant (unused
    // phases are never computed).
    let sums: [__m256i; VVC_ALF_TAPS] = std::array::from_fn(|k| {
        let (dx, dy) = VVC_ALF_TAP_OFFSETS[k];
        _mm256_sub_epi16(_mm256_add_epi16(at(dy, dx), at(-dy, -dx)), twice)
    });
    for (out, sum) in out.iter_mut().zip(sums) {
        // SAFETY: AVX2 is enabled; the store writes exactly the 32 bytes of `out`.
        unsafe { _mm256_storeu_si256(out.as_mut_ptr().cast(), sum) };
    }
}

/// Sixteen 16-bit values.
#[target_feature(enable = "avx2")]
fn load_i16(values: &[i16; VVC_ALF_GRAM_ALIGN]) -> __m256i {
    // SAFETY: AVX2 is enabled; the load reads exactly `values`.
    unsafe { _mm256_loadu_si256(values.as_ptr().cast()) }
}

/// The lane sums of four vectors of 32-bit lanes.
#[target_feature(enable = "avx2")]
fn sum_lanes4(v: [__m256i; 4]) -> [i32; 4] {
    let pairs = _mm256_hadd_epi32(_mm256_hadd_epi32(v[0], v[1]), _mm256_hadd_epi32(v[2], v[3]));
    let sums = _mm_add_epi32(
        _mm256_castsi256_si128(pairs),
        _mm256_extracti128_si256::<1>(pairs),
    );
    let mut out = [0; 4];
    // SAFETY: AVX2 is enabled; the store writes exactly the 16 bytes of `out`.
    unsafe { _mm_storeu_si128(out.as_mut_ptr().cast(), sums) };
    out
}

/// AVX2 [`super::GramFn`]: `vpmaddwd` per column pair, four pairs sharing
/// each load of the row's column; every entry fits 32 bits.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn gram(
    columns: &[&[i16]; VVC_ALF_GRAM_COLUMNS],
    out: &mut [[i64; VVC_ALF_GRAM_COLUMNS]; VVC_ALF_GRAM_COLUMNS],
) {
    let chunks = columns.map(|column| column.as_chunks::<VVC_ALF_GRAM_ALIGN>().0);
    for (i, js) in gram_blocks() {
        let mut sums = [_mm256_setzero_si256(); 4];
        for (at, a) in chunks[i].iter().enumerate() {
            let a = load_i16(a);
            for (sum, &j) in sums.iter_mut().zip(&js) {
                *sum = _mm256_add_epi32(*sum, _mm256_madd_epi16(a, load_i16(&chunks[j][at])));
            }
        }
        for (&j, total) in js.iter().zip(sum_lanes4(sums)) {
            out[i][j] = i64::from(total);
            out[j][i] = i64::from(total);
        }
    }
}
