//! Four-tap byte interpolation in adjacent pairs, with saturation only
//! where the final u8 result is already clipped.

use core::arch::x86_64::{
    __m128i, _mm_adds_epi16, _mm_cvtsi128_si32, _mm_loadl_epi64, _mm_loadu_si32, _mm_loadu_si128,
    _mm_maddubs_epi16, _mm_mulhrs_epi16, _mm_packus_epi16, _mm_set1_epi16, _mm_setr_epi8,
    _mm_shuffle_epi8, _mm_storel_epi64, _mm_storeu_si128, _mm_unpacklo_epi8, _mm256_adds_epi16,
    _mm256_broadcastsi128_si256, _mm256_loadu_si256, _mm256_maddubs_epi16, _mm256_mulhrs_epi16,
    _mm256_packus_epi16, _mm256_shuffle_epi8, _mm256_storeu_si256,
};

use crate::intra_prediction::av2::{self as reference, FOUR_TAP};

/// A dot with either adjacent pair fits a signed word. Adding both
/// pairs saturates only for sums that round to at least 255 anyway.
/// Multiplication by 256 with rounding and a 15-bit shift is the
/// seven-bit rounding shift, including for negative sums.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn run4(window: &[u8], shift: usize, out: &mut [u8]) {
    let window = &window[..out.len() + 3];
    if shift == 0 {
        out.copy_from_slice(&window[1..=out.len()]);
        return;
    }
    let [a, b, c, d] = FOUR_TAP[shift];
    let weights = [
        _mm_set1_epi16(i16::from_le_bytes([a as u8, b as u8])),
        _mm_set1_epi16(i16::from_le_bytes([c as u8, d as u8])),
    ];
    let [first, second] = [
        _mm256_broadcastsi128_si256(weights[0]),
        _mm256_broadcastsi128_si256(weights[1]),
    ];
    let round = _mm_set1_epi16(256);
    let round_wide = _mm256_broadcastsi128_si256(round);
    let lanes = _mm_setr_epi8(0, 8, 1, 9, 2, 10, 3, 11, 4, 12, 5, 13, 6, 14, 7, 15);
    let lanes_wide = _mm256_broadcastsi128_si256(lanes);
    let final_width = out.len() % 4;
    let (blocks, tail) = out.as_chunks_mut::<32>();
    for (i, dst) in blocks.iter_mut().enumerate() {
        // SAFETY: all four reads fit the checked window, including its
        // last three context samples. Each store writes exactly one block.
        unsafe {
            let src = window.as_ptr().add(32 * i);
            let predict = |offset| {
                let a = _mm256_loadu_si256(src.add(offset).cast());
                let b = _mm256_loadu_si256(src.add(offset + 2).cast());
                _mm256_mulhrs_epi16(
                    _mm256_adds_epi16(
                        _mm256_maddubs_epi16(a, first),
                        _mm256_maddubs_epi16(b, second),
                    ),
                    round_wide,
                )
            };
            let bytes = _mm256_packus_epi16(predict(0), predict(1));
            _mm256_storeu_si256(
                dst.as_mut_ptr().cast(),
                _mm256_shuffle_epi8(bytes, lanes_wide),
            );
        }
    }
    let mut done = 32 * blocks.len();
    let mut tail = tail;
    if tail.len() >= 16 {
        // SAFETY: as above, with sixteen readable and writable lanes.
        unsafe {
            let src = window.as_ptr().add(done);
            let predict = |offset| {
                let a = _mm_loadu_si128(src.add(offset).cast());
                let b = _mm_loadu_si128(src.add(offset + 2).cast());
                _mm_mulhrs_epi16(
                    _mm_adds_epi16(
                        _mm_maddubs_epi16(a, weights[0]),
                        _mm_maddubs_epi16(b, weights[1]),
                    ),
                    round,
                )
            };
            let bytes = _mm_packus_epi16(predict(0), predict(1));
            _mm_storeu_si128(tail.as_mut_ptr().cast(), _mm_shuffle_epi8(bytes, lanes));
        }
        done += 16;
        tail = &mut tail[16..];
    }
    if tail.len() >= 8 {
        // SAFETY: each of the four reads and the store cover eight bytes.
        unsafe {
            let src = window.as_ptr().add(done);
            let read = |offset| _mm_loadl_epi64(src.add(offset).cast());
            let bytes = predict_short(read(0), read(1), read(2), read(3), weights, round);
            _mm_storel_epi64(tail.as_mut_ptr().cast(), bytes);
        }
        done += 8;
        tail = &mut tail[8..];
    }
    if tail.len() >= 4 {
        // SAFETY: the same geometry, with four readable and writable bytes.
        unsafe {
            let src = window.as_ptr().add(done);
            let read = |offset| _mm_loadu_si32(src.add(offset).cast());
            let bytes = predict_short(read(0), read(1), read(2), read(3), weights, round);
            tail.as_mut_ptr()
                .cast::<i32>()
                .write_unaligned(_mm_cvtsi128_si32(bytes));
        }
        done += 4;
        tail = &mut tail[4..];
    }
    reference::run4(&window[done..], shift, &mut tail[..final_width]);
}

#[target_feature(enable = "avx2")]
fn predict_short(
    a: __m128i,
    b: __m128i,
    c: __m128i,
    d: __m128i,
    [first, second]: [__m128i; 2],
    round: __m128i,
) -> __m128i {
    let a = _mm_maddubs_epi16(_mm_unpacklo_epi8(a, b), first);
    let b = _mm_maddubs_epi16(_mm_unpacklo_epi8(c, d), second);
    let sum = _mm_mulhrs_epi16(_mm_adds_epi16(a, b), round);
    _mm_packus_epi16(sum, sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_run_matches_scalar() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        let mut state = 991_333_u32;
        for pattern in 0..5 {
            let input: Vec<u8> = (0..79)
                .map(|i| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    match pattern {
                        0 => (state >> 16) as u8,
                        1 => 255 * (i % 2) as u8,
                        2 => 255 * u8::from(i % 4 < 2),
                        3 => 255,
                        _ => 0,
                    }
                })
                .collect();
            for shift in 0..FOUR_TAP.len() {
                for width in 0..=64 {
                    let src = &input[3..3 + width + 3];
                    let mut actual = [73_u8; 72];
                    let mut expected = actual;
                    reference::run4(src, shift, &mut expected[3..3 + width]);
                    // SAFETY: AVX2 is available and src includes all taps.
                    unsafe {
                        run4(src, shift, &mut actual[3..3 + width]);
                    }
                    assert_eq!(
                        actual, expected,
                        "pattern {pattern}, shift {shift}, width {width}"
                    );
                }
            }
        }
    }
}
