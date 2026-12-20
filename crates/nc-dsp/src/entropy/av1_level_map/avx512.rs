//! Ice Lake dense AV1 coefficient maps. The byte-level packing follows
//! the SVT-AV1 AVX-512 level initialiser (BSD-2-Clause, see `THIRD_PARTY.md`).
//! Our one-based EOB mask and five AV1 base-context neighbours stay in
//! registers along with the magnitude bytes.

use super::Av1DenseLevels;
use core::arch::x86_64::{
    __m256i, __m512i, _mm512_abs_epi16, _mm512_add_epi8, _mm512_alignr_epi64, _mm512_avg_epu8,
    _mm512_bsrli_epi128, _mm512_castsi256_si512, _mm512_cmple_epu16_mask,
    _mm512_extracti64x4_epi64, _mm512_inserti64x4, _mm512_loadu_si512, _mm512_mask_storeu_epi8,
    _mm512_maskz_cvtsepi16_epi8, _mm512_maskz_expand_epi8, _mm512_min_epu8, _mm512_min_epu16,
    _mm512_set1_epi8, _mm512_set1_epi16, _mm512_setzero_si512, _mm512_srli_epi64,
    _mm512_storeu_si512,
};

#[target_feature(enable = "avx512f,avx512bw")]
#[inline]
unsafe fn capped(levels: *const i16, scan: *const u16, eob: __m512i) -> __m256i {
    // SAFETY: the caller supplies 32 readable coefficients and scan entries.
    unsafe {
        let levels = _mm512_loadu_si512(levels.cast());
        let scan = _mm512_loadu_si512(scan.cast());
        let coded = _mm512_cmple_epu16_mask(scan, eob);
        let cap = _mm512_set1_epi16(i16::from(Av1DenseLevels::CAP));
        let levels = _mm512_min_epu16(_mm512_abs_epi16(levels), cap);
        _mm512_maskz_cvtsepi16_epi8(coded, levels)
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi2")]
pub(super) unsafe fn prepare<const SIDE: usize>(
    (levels, scan, eob): (*const i16, *const u16, u16),
    (magnitudes, contexts): (*mut u8, *mut u8),
) {
    const { assert!(SIDE == 8 || SIDE == 16) };
    let stride = SIDE + Av1DenseLevels::REACH;
    let columns = 32 / SIDE;
    let span = columns * stride;
    let padded_mask = (1u64 << span) - 1;
    let lane_mask = (0..columns).fold(0, |mask, x| mask | (((1u64 << SIDE) - 1) << (x * stride)));
    let eob = _mm512_set1_epi16(eob as i16);
    let zero = _mm512_setzero_si512();
    // SAFETY: prepare checked the full square and the padded magnitude map.
    // The final chunk uses zero for the neighbours beyond the last column.
    unsafe {
        let pack = |i| {
            let first = capped(levels.add(i), scan.add(i), eob);
            let second = capped(levels.add(i + 32), scan.add(i + 32), eob);
            _mm512_inserti64x4::<1>(_mm512_castsi256_si512(first), second)
        };
        let mut active = pack(0);
        for (chunk, i) in (0..SIDE * SIDE).step_by(64).enumerate() {
            let next = if i + 64 < SIDE * SIDE {
                pack(i + 64)
            } else {
                zero
            };
            let first = _mm512_maskz_expand_epi8(lane_mask, active);
            let upper = _mm512_castsi256_si512(_mm512_extracti64x4_epi64::<1>(active));
            let second = _mm512_maskz_expand_epi8(lane_mask, upper);
            let out = magnitudes.add(2 * chunk * span).cast::<i8>();
            _mm512_mask_storeu_epi8(out, padded_mask, first);
            _mm512_mask_storeu_epi8(out.add(span), padded_mask, second);

            // A column occupies one qword or one 128-bit lane. Shift
            // within that lane for the rows below it, clearing its edges.
            let (row1, row2, col1, diagonal, col2) = if SIDE == 8 {
                let col1 = _mm512_alignr_epi64::<1>(next, active);
                (
                    _mm512_srli_epi64::<8>(active),
                    _mm512_srli_epi64::<16>(active),
                    col1,
                    _mm512_srli_epi64::<8>(col1),
                    _mm512_alignr_epi64::<2>(next, active),
                )
            } else {
                let col1 = _mm512_alignr_epi64::<2>(next, active);
                (
                    _mm512_bsrli_epi128::<1>(active),
                    _mm512_bsrli_epi128::<2>(active),
                    col1,
                    _mm512_bsrli_epi128::<1>(col1),
                    _mm512_alignr_epi64::<4>(next, active),
                )
            };
            // Five neighbours capped at three give a sum at most fifteen.
            let sum = _mm512_add_epi8(_mm512_add_epi8(row1, row2), _mm512_add_epi8(col1, diagonal));
            let sum = _mm512_add_epi8(sum, col2);
            let context = _mm512_min_epu8(_mm512_avg_epu8(sum, zero), _mm512_set1_epi8(4));
            _mm512_storeu_si512(contexts.add(i).cast(), context);
            active = next;
        }
    }
}
