//! Eight super-resolution outputs in two independent byte-shuffle lanes.
//! The signed tap pairs follow dav1d's AVX2 resize. Words split into two
//! unsigned byte planes and recombine exactly before rounding.

use core::arch::x86_64::{
    __m128i, __m256i, _mm_and_si128, _mm_cvtsi128_si64, _mm_loadu_si128, _mm_packs_epi32,
    _mm_packus_epi16, _mm_packus_epi32, _mm_set1_epi16, _mm_srli_epi16, _mm_srli_si128,
    _mm_storel_epi64, _mm_storeu_si128, _mm256_add_epi8, _mm256_add_epi16, _mm256_add_epi32,
    _mm256_and_si256, _mm256_broadcastsi128_si256, _mm256_castsi256_si128,
    _mm256_extracti128_si256, _mm256_i32gather_epi32, _mm256_madd_epi16, _mm256_maddubs_epi16,
    _mm256_max_epi8, _mm256_max_epi32, _mm256_min_epi8, _mm256_min_epi32, _mm256_mullo_epi32,
    _mm256_set1_epi8, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_setr_epi32,
    _mm256_setzero_si256, _mm256_shuffle_epi8, _mm256_slli_epi32, _mm256_srai_epi32,
    _mm256_sub_epi32,
};
use nc_common::{BitDepth, Sample};

use super::{BYTE_TAPS, EXTRA_BITS, FILTER_BITS, SCALE_BITS, TAPS_BEFORE, UPSCALE_POSITIONS};

const LANES: usize = 8;
pub(super) const SOURCE_WINDOW: usize = 16;
const LAST_SAMPLE: i32 = SOURCE_WINDOW as i32 - 1;

/// Eight sums of eight unsigned-byte by signed-byte products. Even the
/// combined halfword pairs stay exact by the shared negative tap bounds.
#[inline]
#[target_feature(enable = "avx2")]
fn dot(
    row: __m128i,
    (first, second): (__m256i, __m256i),
    (low, high): (__m256i, __m256i),
) -> __m256i {
    let row = _mm256_broadcastsi128_si256(row);
    let a = _mm256_maddubs_epi16(_mm256_shuffle_epi8(row, first), low);
    let b = _mm256_maddubs_epi16(_mm256_shuffle_epi8(row, second), high);
    _mm256_madd_epi16(_mm256_add_epi16(a, b), _mm256_set1_epi16(1))
}

/// The packet length is known. Copy its low bytes without a call that
/// would otherwise spill the live convolution vectors at the last packet.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn store(mut value: __m128i, mut dst: *mut u8, len: usize) {
    // SAFETY: the destination covers the stated number of bytes, and the
    // bit decomposition writes exactly that length.
    unsafe {
        if len == 16 {
            _mm_storeu_si128(dst.cast(), value);
            return;
        }
        if len & 8 != 0 {
            _mm_storel_epi64(dst.cast(), value);
            dst = dst.add(8);
            value = _mm_srli_si128::<8>(value);
        }
        let mut tail = _mm_cvtsi128_si64(value) as u64;
        if len & 4 != 0 {
            dst.cast::<u32>().write_unaligned(tail as u32);
            dst = dst.add(4);
            tail >>= 32;
        }
        if len & 2 != 0 {
            dst.cast::<u16>().write_unaligned(tail as u16);
            dst = dst.add(2);
            tail >>= 16;
        }
        if len & 1 != 0 {
            dst.write(tail as u8);
        }
    }
}

/// The caller validates AVX2, source windows and all dword phase positions.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn row<T: Sample>(
    src: &[T],
    dst: &mut [T],
    initial: i32,
    step: i32,
    depth: BitDepth,
) {
    let last_load = (src.len() - SOURCE_WINDOW) as i32;
    let mut position = initial;
    let cols = _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7);
    let mut positions = _mm256_add_epi32(
        _mm256_set1_epi32(initial),
        _mm256_mullo_epi32(cols, _mm256_set1_epi32(step)),
    );
    let step = step * LANES as i32;
    let advance = _mm256_set1_epi32(step);
    let expand = _mm256_setr_epi32(
        0,
        0x0404_0404,
        0x0808_0808,
        0x0c0c_0c0c,
        0,
        0x0404_0404,
        0x0808_0808,
        0x0c0c_0c0c,
    );
    let taps = BYTE_TAPS.as_ptr().cast::<i32>();
    let peak = _mm256_set1_epi32(depth.max());
    // SAFETY: each origin covers sixteen samples. Sample is sealed to
    // u8/u16, and the selected loads and output length use that width.
    unsafe {
        for out in dst.chunks_mut(LANES) {
            let natural = (position >> SCALE_BITS) - TAPS_BEFORE as i32;
            let origin = natural.max(0).min(last_load);
            let edge = origin != natural;
            let relative = _mm256_sub_epi32(
                _mm256_srai_epi32::<{ SCALE_BITS as i32 }>(positions),
                _mm256_set1_epi32(origin + TAPS_BEFORE as i32),
            );
            let relative = if edge {
                _mm256_min_epi32(relative, _mm256_set1_epi32(LAST_SAMPLE))
            } else {
                relative
            };
            let first = _mm256_add_epi8(
                _mm256_shuffle_epi8(relative, expand),
                _mm256_set1_epi32(0x0302_0100),
            );
            let second = _mm256_add_epi8(first, _mm256_set1_epi8(4));
            let clip = |v| {
                _mm256_min_epi8(
                    _mm256_max_epi8(v, _mm256_setzero_si256()),
                    _mm256_set1_epi8(LAST_SAMPLE as i8),
                )
            };
            let indices = if edge {
                (clip(first), clip(second))
            } else {
                (first, second)
            };
            let phase = _mm256_and_si256(
                _mm256_srai_epi32::<{ EXTRA_BITS as i32 }>(positions),
                _mm256_set1_epi32(UPSCALE_POSITIONS as i32 - 1),
            );
            let weights = (
                _mm256_i32gather_epi32::<8>(taps, phase),
                _mm256_i32gather_epi32::<8>(taps.add(1), phase),
            );
            let source = src.as_ptr().add(origin as usize);
            let a = _mm_loadu_si128(source.cast());
            let sum = if T::BYTES == 1 {
                dot(a, indices, weights)
            } else {
                let b = _mm_loadu_si128(source.add(8).cast());
                let mask = _mm_set1_epi16(255);
                let low = _mm_packus_epi16(_mm_and_si128(a, mask), _mm_and_si128(b, mask));
                let high = _mm_packus_epi16(_mm_srli_epi16::<8>(a), _mm_srli_epi16::<8>(b));
                _mm256_add_epi32(
                    dot(low, indices, weights),
                    _mm256_slli_epi32::<8>(dot(high, indices, weights)),
                )
            };
            let rounded = _mm256_srai_epi32::<{ FILTER_BITS as i32 }>(_mm256_sub_epi32(
                _mm256_set1_epi32(1 << (FILTER_BITS - 1)),
                sum,
            ));
            let pixels = if T::BYTES == 1 {
                let words = _mm_packs_epi32(
                    _mm256_castsi256_si128(rounded),
                    _mm256_extracti128_si256::<1>(rounded),
                );
                _mm_packus_epi16(words, words)
            } else {
                let clipped =
                    _mm256_min_epi32(_mm256_max_epi32(rounded, _mm256_setzero_si256()), peak);
                _mm_packus_epi32(
                    _mm256_castsi256_si128(clipped),
                    _mm256_extracti128_si256::<1>(clipped),
                )
            };
            store(pixels, out.as_mut_ptr().cast(), T::BYTES * out.len());
            positions = _mm256_add_epi32(positions, advance);
            position += step;
        }
    }
}
