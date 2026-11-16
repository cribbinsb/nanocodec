//! ICL directional runs: VBMI forms adjacent byte pairs directly in one
//! ZMM register, then one `vpmaddubsw` evaluates thirty-two outputs. Masked
//! loads/stores also handle sixteen outputs without reading past the exact
//! window. Narrow tails retain AVX2; scalar equations stay in `super`.
//!
//! The byte-pair arithmetic is shared with AVX2: weights sum to 32 (run2)
//! or 64 (run4), with signed i8 taps, word sums and clipping on final store.
#![allow(clippy::inline_always)]

use super::{FOUR_TAP_BITS, Runs};
use core::arch::x86_64::{
    __m512i, _mm512_add_epi8, _mm512_add_epi16, _mm512_loadu_si512, _mm512_maddubs_epi16,
    _mm512_mask_cvtusepi16_storeu_epi8, _mm512_maskz_loadu_epi8, _mm512_max_epi16,
    _mm512_mulhrs_epi16, _mm512_permutexvar_epi8, _mm512_set1_epi8, _mm512_set1_epi16,
    _mm512_setzero_si512, _mm512_srai_epi16,
};

/// The indirect dispatch entry; predictor adapters inline `run2` directly.
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vbmi")]
pub(crate) unsafe fn run2_entry(window: &[u8], weight: usize, out: &mut [u8]) {
    // SAFETY: enabled ICL features, forwarded exact-window contract.
    unsafe { run2(window, weight, out) }
}

const STEP: usize = 32;
const HALF_STEP: usize = 16;
const WEIGHT_SUM: usize = 32;
const ROUND_Q15: i16 = 1 << 10;
const PAIRS: [u8; 64] = {
    let mut indices = [0u8; 64];
    let mut k = 0;
    while k < 64 {
        indices[k] = (k / 2 + k % 2) as u8;
        k += 1;
    }
    indices
};

#[inline(always)]
unsafe fn window_pairs(window: &[u8], count: usize, extra: usize) -> (__m512i, __m512i) {
    let bytes = &window[..count + extra];
    // SAFETY: the mask reads exactly the checked window. The selector is
    // a full constant vector; every selected active byte is in that window.
    unsafe {
        let data = _mm512_maskz_loadu_epi8((1u64 << (count + extra)) - 1, bytes.as_ptr().cast());
        let indices = _mm512_loadu_si512(PAIRS.as_ptr().cast());
        (data, indices)
    }
}

#[inline(always)]
unsafe fn store(value: __m512i, out: &mut [u8], count: usize) {
    let out = &mut out[..count];
    // SAFETY: the mask writes exactly the checked output. vpmovuswb
    // treats words as unsigned, so clamp negative lobes first.
    unsafe {
        let nonnegative = _mm512_max_epi16(value, _mm512_setzero_si512());
        _mm512_mask_cvtusepi16_storeu_epi8(
            out.as_mut_ptr().cast(),
            u32::MAX >> (STEP - count),
            nonnegative,
        );
    }
}

#[inline(always)]
unsafe fn run2_step(window: &[u8], weight: usize, out: &mut [u8], count: usize) {
    // SAFETY: private caller enables ICL and count is 16 or 32.
    unsafe {
        let (data, indices) = window_pairs(window, count, 1);
        let samples = _mm512_permutexvar_epi8(indices, data);
        let pair = i16::from_le_bytes([(WEIGHT_SUM - weight) as u8, weight as u8]);
        let sums = _mm512_maddubs_epi16(samples, _mm512_set1_epi16(pair));
        store(
            _mm512_mulhrs_epi16(sums, _mm512_set1_epi16(ROUND_Q15)),
            out,
            count,
        );
    }
}

#[inline(always)]
pub(crate) unsafe fn run2(window: &[u8], weight: usize, out: &mut [u8]) {
    assert_eq!(window.len(), out.len() + 1);
    // All callers normalize the phase to 0..=32, as in the AVX2 family.
    // Keep short projected runs on their existing direct path.
    if out.len() < HALF_STEP {
        // SAFETY: AVX2 is included in ICL and the exact window is checked.
        unsafe { super::avx2::run2(window, weight, out) };
        return;
    }
    if weight == 0 || weight == WEIGHT_SUM {
        let start = usize::from(weight == WEIGHT_SUM);
        out.copy_from_slice(&window[start..start + out.len()]);
        return;
    }
    let mut at = 0;
    while at + STEP <= out.len() {
        // SAFETY: one complete thirty-two-output step, ICL enabled.
        unsafe { run2_step(&window[at..], weight, &mut out[at..], STEP) };
        at += STEP;
    }
    if at + HALF_STEP <= out.len() {
        // SAFETY: the same operation with an exact sixteen-output mask.
        unsafe { run2_step(&window[at..], weight, &mut out[at..], HALF_STEP) };
        at += HALF_STEP;
    }
    // SAFETY: AVX2 is inherited; the remaining slice keeps its exact halo.
    unsafe { super::avx2::run2(&window[at..], weight, &mut out[at..]) };
}

#[inline(always)]
unsafe fn run4_step(window: &[u8], taps: [i8; 4], out: &mut [u8], count: usize) {
    // SAFETY: same checked masked window/store contract as run2_step.
    unsafe {
        let (data, indices) = window_pairs(window, count, 3);
        let a = _mm512_permutexvar_epi8(indices, data);
        let b = _mm512_permutexvar_epi8(_mm512_add_epi8(indices, _mm512_set1_epi8(2)), data);
        let w0 = _mm512_set1_epi16(i16::from_le_bytes([taps[0] as u8, taps[1] as u8]));
        let w1 = _mm512_set1_epi16(i16::from_le_bytes([taps[2] as u8, taps[3] as u8]));
        let sum = _mm512_add_epi16(_mm512_maddubs_epi16(a, w0), _mm512_maddubs_epi16(b, w1));
        let rounded = _mm512_srai_epi16::<FOUR_TAP_BITS>(_mm512_add_epi16(
            sum,
            _mm512_set1_epi16(1 << (FOUR_TAP_BITS - 1)),
        ));
        store(rounded, out, count);
    }
}

#[inline(always)]
pub(crate) unsafe fn run4(window: &[u8], taps: [i8; 4], out: &mut [u8]) {
    assert_eq!(window.len(), out.len() + 3);
    let mut at = 0;
    while at + STEP <= out.len() {
        // SAFETY: complete checked thirty-two-output step, ICL enabled.
        unsafe { run4_step(&window[at..], taps, &mut out[at..], STEP) };
        at += STEP;
    }
    if at + HALF_STEP <= out.len() {
        // SAFETY: the same operation with sixteen active output lanes.
        unsafe { run4_step(&window[at..], taps, &mut out[at..], HALF_STEP) };
        at += HALF_STEP;
    }
    // SAFETY: AVX2 is inherited; the remaining window has the required halo.
    unsafe { super::avx2::run4(&window[at..], taps, &mut out[at..]) };
}

pub(crate) struct Avx512Runs;
impl Runs for Avx512Runs {
    #[inline(always)]
    unsafe fn run2(window: &[u8], weight: usize, out: &mut [u8]) {
        // SAFETY: forwarded ICL and exact-window contracts.
        unsafe { run2(window, weight, out) }
    }
    #[inline(always)]
    unsafe fn run2_fixed<const N: usize>(window: &[u8], weight: usize, out: &mut [u8]) {
        // SAFETY: the checked fixed window makes length dispatch constant.
        unsafe { run2(&window[..=N], weight, &mut out[..N]) }
    }
    #[inline(always)]
    unsafe fn run4(window: &[u8], taps: [i8; 4], out: &mut [u8]) {
        // SAFETY: forwarded ICL and exact-window contracts.
        unsafe { run4(window, taps, out) }
    }
}
