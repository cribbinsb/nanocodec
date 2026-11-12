//! AVX-512 sample rows, using the existing AVX2 pair-sum and moments
//! layouts. Masked tails read only the caller's visible pixels. Narrowing
//! words to bytes directly preserves raster order without lane shuffles.
use super::{Moments, SampleFns};
use core::arch::x86_64::{
    _mm256_add_epi64, _mm256_mask_storeu_epi8, _mm256_maskz_loadu_epi8, _mm256_sad_epu8,
    _mm256_setzero_si256, _mm256_storeu_si256, _mm512_add_epi16, _mm512_add_epi32,
    _mm512_and_si512, _mm512_cvtepu8_epi16, _mm512_cvtusepi16_epi8, _mm512_madd_epi16,
    _mm512_maddubs_epi16, _mm512_maskz_loadu_epi8, _mm512_set1_epi8, _mm512_set1_epi16,
    _mm512_setzero_si512, _mm512_srli_epi16, _mm512_storeu_si512,
};

pub(crate) fn install(table: &mut SampleFns) {
    table.moments_8x8_row = moments::<8>;
    table.moments_8x4_row = moments::<4>;
    table.downscale_2x = resize::<true, false>;
    table.pair_mean_2x = resize::<false, false>;
    table.pair_pick_2x = resize::<false, true>;
}
const OUTPUTS: usize = 32;
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn resize<const BOX: bool, const PICK: bool>(
    src: &[u8],
    ss: usize,
    dst: &mut [u8],
    ds: usize,
    w: usize,
    h: usize,
) {
    for y in 0..h {
        for x in (0..w).step_by(OUTPUTS) {
            let count = (w - x).min(OUTPUTS);
            let mask = u64::MAX >> (64 - 2 * count);
            let row = y * if BOX { 2 } else { 1 };
            // SAFETY: the mask covers exactly twice the remaining outputs.
            let a =
                unsafe { _mm512_maskz_loadu_epi8(mask, src.as_ptr().add(row * ss + 2 * x).cast()) };
            let value = if PICK {
                _mm512_and_si512(a, _mm512_set1_epi16(255))
            } else {
                let mut sum = _mm512_maddubs_epi16(a, _mm512_set1_epi8(1));
                if BOX {
                    // SAFETY: the second row has the same validated width.
                    let b = unsafe {
                        _mm512_maskz_loadu_epi8(
                            mask,
                            src.as_ptr().add((row + 1) * ss + 2 * x).cast(),
                        )
                    };
                    sum = _mm512_add_epi16(sum, _mm512_maddubs_epi16(b, _mm512_set1_epi8(1)));
                    _mm512_srli_epi16::<2>(_mm512_add_epi16(sum, _mm512_set1_epi16(2)))
                } else {
                    _mm512_srli_epi16::<1>(_mm512_add_epi16(sum, _mm512_set1_epi16(1)))
                }
            };
            // SAFETY: masked output contains only count writable pixels.
            unsafe {
                _mm256_mask_storeu_epi8(
                    dst.as_mut_ptr().add(y * ds + x).cast(),
                    u32::MAX >> (32 - count),
                    _mm512_cvtusepi16_epi8(value),
                );
            }
        }
    }
}

/// Four blocks per pass. Each group of four i32 square sums belongs to
/// one block; no cross-block rounding or signed overflow is possible.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn moments<const ROWS: usize>(src: &[u8], stride: usize, out: &mut [Moments]) {
    for (batch, blocks) in out.chunks_mut(4).enumerate() {
        let mask = u32::MAX >> (32 - 8 * blocks.len());
        let mut sums = _mm256_setzero_si256();
        let mut squares = _mm512_setzero_si512();
        for y in 0..ROWS {
            // SAFETY: only bytes belonging to these complete blocks are read.
            let bytes = unsafe {
                _mm256_maskz_loadu_epi8(mask, src.as_ptr().add(y * stride + batch * 32).cast())
            };
            sums = _mm256_add_epi64(sums, _mm256_sad_epu8(bytes, _mm256_setzero_si256()));
            let words = _mm512_cvtepu8_epi16(bytes);
            squares = _mm512_add_epi32(squares, _mm512_madd_epi16(words, words));
        }
        let mut sum = [0u64; 4];
        let mut square = [0u32; 16];
        // SAFETY: complete vector-sized output arrays.
        unsafe {
            _mm256_storeu_si256(sum.as_mut_ptr().cast(), sums);
            _mm512_storeu_si512(square.as_mut_ptr().cast(), squares);
        }
        for (i, m) in blocks.iter_mut().enumerate() {
            *m = Moments {
                sum: sum[i] as u32,
                sum_sq: square[4 * i..4 * i + 4].iter().sum(),
            };
        }
    }
}
