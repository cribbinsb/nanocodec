//! Ice Lake byte affine filtering for a contiguous phase window. The
//! packed horizontal byte dots follow dav1d 1.5.4's `mc_avx512.asm`
//! (BSD-2-Clause, see `THIRD_PARTY.md`). Both sample widths share the
//! phase lookup and rolling vertical pairs.

use core::arch::x86_64::{
    __m512i, _mm_loadu_si128, _mm_srli_si128, _mm_storeu_si64, _mm_storeu_si128,
    _mm256_castsi128_si256, _mm256_castsi256_si128, _mm256_extracti128_si256,
    _mm256_inserti128_si256, _mm512_castsi256_si512, _mm512_cvtepi32_epi16, _mm512_cvtusepi32_epi8,
    _mm512_dpbusd_epi32, _mm512_dpwssd_epi32, _mm512_loadu_si512, _mm512_mask_blend_epi32,
    _mm512_max_epi32, _mm512_multishift_epi64_epi8, _mm512_permutexvar_epi8,
    _mm512_permutexvar_epi32, _mm512_set1_epi32, _mm512_set1_epi64, _mm512_setzero_si512,
    _mm512_shldi_epi64, _mm512_shuffle_epi8, _mm512_slli_epi64, _mm512_srai_epi32,
};

use super::{
    DEINTERLEAVE_ROWS, FilterTable, SOURCE_BEFORE, TAP_PAIR_FIRST, TAP_PAIR_LAST, WARP_BLOCK,
    WarpPhases, advance, axis, checked, lookup_table, tap_pairs, taps, vertical_pair,
};

/// A qword holds four taps for each of the output column's two rows.
/// The two vectors exchange low and high taps for the second row.
const fn pair_source(first: usize) -> [u8; 64] {
    let mut indices = [0; 64];
    let mut lane = 0;
    while lane < indices.len() {
        let row = (lane / 4) % 2;
        let tap = if row == 0 { first } else { 4 - first };
        indices[lane] = (row * 16 + lane / 8 + tap + lane % 4) as u8;
        lane += 1;
    }
    indices
}

static LOW: [u8; 64] = pair_source(0);
static HIGH: [u8; 64] = pair_source(4);

#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vbmi2,avx512vnni")]
unsafe fn horizontal(
    (first, next): (*const u8, *const u8),
    (tap0, tap1): (__m512i, __m512i),
    (low, high): (__m512i, __m512i),
) -> __m512i {
    // SAFETY: both source rows supply sixteen readable bytes.
    let input = unsafe {
        _mm256_inserti128_si256::<1>(
            _mm256_castsi128_si256(_mm_loadu_si128(first.cast())),
            _mm_loadu_si128(next.cast()),
        )
    };
    let pixels = _mm512_castsi256_si512(input);
    let left = _mm512_mask_blend_epi32(0x5555, tap1, tap0);
    let right = _mm512_shldi_epi64::<32>(tap1, tap0);
    let sum = _mm512_dpbusd_epi32(
        _mm512_set1_epi32(4),
        _mm512_permutexvar_epi8(low, pixels),
        left,
    );
    let sum = _mm512_dpbusd_epi32(sum, _mm512_permutexvar_epi8(high, pixels), right);
    // The rounded samples fit signed words. Repeat each in the two
    // positions of its qword used by the four vertical row-pair dots.
    let pack = _mm512_set1_epi64(i64::from_le_bytes([3, 11, 3, 11, 35, 43, 35, 43]));
    _mm512_multishift_epi64_epi8(pack, sum)
}

#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vbmi2,avx512vnni")]
unsafe fn apply<const PREP: bool>(
    (src, stride): (*const u8, usize),
    phases: &WarpPhases,
    [origin_x, origin_y]: [usize; 2],
    (dst, pitch): (*mut u8, usize),
) {
    // SAFETY: phase origins and both source and output spans were checked.
    unsafe {
        let (sx, alpha, beta) = phases.x;
        let (sy, gamma, delta) = phases.y;
        let table_x = lookup_table::<true>(origin_x);
        let table_y = lookup_table::<true>(origin_y);
        let (mut x, beta) = axis::<true>(sx - SOURCE_BEFORE * beta, alpha, beta, origin_x);
        let (mut y, delta) = axis::<true>(sy, gamma, delta, origin_y);
        let shuffle = (
            _mm512_loadu_si512(LOW.as_ptr().cast()),
            _mm512_loadu_si512(HIGH.as_ptr().cast()),
        );
        let initial_taps = taps::<true>(x, table_x);
        let initial = horizontal((src, src), (initial_taps, initial_taps), shuffle);
        let mut previous = _mm512_slli_epi64::<48>(initial);
        x = advance::<true>(x, beta);
        let mut horizontal = |row| {
            let next = advance::<true>(x, beta);
            let weights = (taps::<true>(x, table_x), taps::<true>(next, table_x));
            x = advance::<true>(next, beta);
            let start = src.add(row * stride);
            horizontal((start, start.add(stride)), weights, shuffle)
        };
        let mut rows: [__m512i; 4] = core::array::from_fn(|i| {
            let fresh = horizontal(2 * i + 1);
            let pair = vertical_pair(previous, fresh);
            previous = fresh;
            pair
        });
        let first = _mm512_loadu_si512(TAP_PAIR_FIRST.as_ptr().cast());
        let last = _mm512_loadu_si512(TAP_PAIR_LAST.as_ptr().cast());
        let order = _mm512_loadu_si512(DEINTERLEAVE_ROWS.as_ptr().cast());
        // Vertical taps live in the high byte of each signed word, so
        // compound and final projection carry eight extra fractional bits.
        let rounding = _mm512_set1_epi32(if PREP { 1 << 14 } else { 1 << 18 });
        for row in (0..WARP_BLOCK).step_by(2) {
            let next = advance::<true>(y, delta);
            let (lo, hi) = tap_pairs(taps::<true>(y, table_y), taps::<true>(next, table_y));
            y = advance::<true>(next, delta);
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
            let out0 = dst.add(row * pitch);
            let out1 = out0.add(pitch);
            if PREP {
                let rounded = _mm512_srai_epi32::<15>(sum);
                let values = _mm512_cvtepi32_epi16(_mm512_permutexvar_epi32(order, rounded));
                _mm_storeu_si128(out0.cast(), _mm256_castsi256_si128(values));
                _mm_storeu_si128(out1.cast(), _mm256_extracti128_si256::<1>(values));
            } else {
                let rounded = _mm512_srai_epi32::<19>(sum);
                let clipped = _mm512_max_epi32(rounded, _mm512_setzero_si512());
                let values = _mm512_cvtusepi32_epi8(_mm512_permutexvar_epi32(order, clipped));
                _mm_storeu_si64(out0, values);
                _mm_storeu_si64(out1, _mm_srli_si128::<8>(values));
            }
            if row + 2 < WARP_BLOCK {
                let fresh = horizontal(row + WARP_BLOCK + 1);
                rows = [rows[1], rows[2], rows[3], vertical_pair(previous, fresh)];
                previous = fresh;
            }
        }
    }
}

/// Try an AV1 byte-source tile when each phase axis fits in sixteen rows.
///
/// # Safety
///
/// The Ice Lake tier must be enabled. `T` is `i16` with `PREP`, otherwise
/// it is `u8`. The checked extent is in units of `T`.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vbmi,avx512vbmi2,avx512vnni")]
pub(in crate::mc::av1) unsafe fn try_tile<const PREP: bool, T>(
    (src, stride): (&[u8], usize),
    phases: &WarpPhases,
    (dst, pitch): (&mut [T], usize),
) -> bool {
    let Some(FilterTable::Lookup(origins)) = checked(src.len(), stride, phases) else {
        return false;
    };
    if pitch < WARP_BLOCK
        || pitch
            .checked_mul(WARP_BLOCK - 1)
            .and_then(|rows| rows.checked_add(WARP_BLOCK))
            .is_none_or(|extent| extent > dst.len())
    {
        return false;
    }
    let pitch = pitch * core::mem::size_of::<T>();
    // SAFETY: both spans and the filter phase origins were checked.
    unsafe {
        apply::<PREP>(
            (src.as_ptr(), stride),
            phases,
            origins,
            (dst.as_mut_ptr().cast(), pitch),
        );
    }
    true
}
