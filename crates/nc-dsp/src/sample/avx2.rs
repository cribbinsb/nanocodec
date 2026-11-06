//! AVX2 sample kernels (x86-64).
//!
//! Moments: `vpsadbw` against zero gives row sums; squares come from widening
//! to 16 bits and `vpmaddwd` with itself. Downscale: `vpmaddubsw` with ones
//! sums horizontal pairs, the two rows are added, rounded and packed; 32
//! outputs per iteration, with the scalar row function for the tail.
//!
//! Kernel contract: see the `sample` module docs.

use core::arch::x86_64::{
    __m256i, _mm_add_epi32, _mm_cvtsi128_si32, _mm_shuffle_epi32, _mm256_add_epi16,
    _mm256_add_epi32, _mm256_add_epi64, _mm256_castsi256_si128, _mm256_cvtepu8_epi16,
    _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_maddubs_epi16,
    _mm256_packus_epi16, _mm256_permute4x64_epi64, _mm256_sad_epu8, _mm256_set1_epi8,
    _mm256_set1_epi16, _mm256_setr_epi64x, _mm256_setzero_si256, _mm256_srli_epi16,
    _mm256_storeu_si256,
};

use super::{Moments, SampleFns, scalar};

/// Outputs produced per iteration of the downscale loop.
const DOWNSCALE_STEP: usize = 32;

/// The AVX2 kernel table.
///
/// # Safety
///
/// The CPU must support AVX2.
pub(crate) unsafe fn sample_fns() -> SampleFns {
    SampleFns {
        moments_8x8_row,
        downscale_2x,
    }
}

/// [`moments_8x8`] for each block along a row.
#[target_feature(enable = "avx2")]
unsafe fn moments_8x8_row(src: &[u8], src_stride: usize, out: &mut [Moments]) {
    for (i, m) in out.iter_mut().enumerate() {
        // SAFETY: block i lies inside the row (kernel contract).
        *m = unsafe { moments_8x8(&src[8 * i..], src_stride) };
    }
}

/// # Safety
///
/// Kernel contract (`sample` module docs).
#[target_feature(enable = "avx2")]
unsafe fn moments_8x8(src: &[u8], src_stride: usize) -> Moments {
    let row = |y: usize| -> i64 {
        // SAFETY: row y (8 bytes) is inside the block (kernel contract).
        unsafe {
            src.as_ptr()
                .add(y * src_stride)
                .cast::<i64>()
                .read_unaligned()
        }
    };
    let lo = _mm256_setr_epi64x(row(0), row(1), row(2), row(3));
    let hi = _mm256_setr_epi64x(row(4), row(5), row(6), row(7));
    let zero = _mm256_setzero_si256();
    let sums = _mm256_add_epi64(_mm256_sad_epu8(lo, zero), _mm256_sad_epu8(hi, zero));

    let mut squares = _mm256_setzero_si256();
    for v in [lo, hi] {
        for half in [_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v)] {
            let wide = _mm256_cvtepu8_epi16(half);
            // Pairs of 255^2 sum to 130050, well inside i32.
            squares = _mm256_add_epi32(squares, _mm256_madd_epi16(wide, wide));
        }
    }
    Moments {
        sum: sum_u64_lanes(sums),
        sum_sq: sum_i32_lanes(squares),
    }
}

/// # Safety
///
/// Kernel contract (`sample` module docs).
#[target_feature(enable = "avx2")]
unsafe fn downscale_2x(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
) {
    let simd_width = w - w % DOWNSCALE_STEP;
    for y in 0..h {
        let top = &src[2 * y * src_stride..];
        let bottom = &src[(2 * y + 1) * src_stride..];
        let out = &mut dst[y * dst_stride..y * dst_stride + w];
        for x in (0..simd_width).step_by(DOWNSCALE_STEP) {
            // SAFETY: input bytes 2x .. 2x + 64 lie within the 2w-wide
            // source rows, since x + 32 <= w (kernel contract).
            let (left, right) = unsafe {
                (
                    box_means_16(top.as_ptr().add(2 * x), bottom.as_ptr().add(2 * x)),
                    box_means_16(
                        top.as_ptr().add(2 * x + 32),
                        bottom.as_ptr().add(2 * x + 32),
                    ),
                )
            };
            // packus interleaves 128-bit lanes: [l0-7, r0-7, l8-15, r8-15];
            // the permute restores [l0-15, r0-15].
            let packed =
                _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_packus_epi16(left, right));
            // SAFETY: outputs x..x + 32 are inside the w-wide output row.
            unsafe { _mm256_storeu_si256(out.as_mut_ptr().add(x).cast(), packed) };
        }
        scalar::downscale_2x_row(
            &top[2 * simd_width..],
            &bottom[2 * simd_width..],
            &mut out[simd_width..],
        );
    }
}

/// Rounded 2x2 box means for 16 outputs, as 16-bit lanes, from 32 bytes of
/// each input row.
///
/// # Safety
///
/// 32 bytes must be readable at `top` and at `bottom`.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn box_means_16(top: *const u8, bottom: *const u8) -> __m256i {
    // SAFETY: guaranteed by the caller.
    let (t, b) = unsafe {
        (
            _mm256_loadu_si256(top.cast()),
            _mm256_loadu_si256(bottom.cast()),
        )
    };
    let ones = _mm256_set1_epi8(1);
    let sum = _mm256_add_epi16(_mm256_maddubs_epi16(t, ones), _mm256_maddubs_epi16(b, ones));
    _mm256_srli_epi16::<2>(_mm256_add_epi16(sum, _mm256_set1_epi16(2)))
}

#[target_feature(enable = "avx2")]
#[inline]
fn sum_u64_lanes(v: __m256i) -> u32 {
    let sum = _mm_add_epi32(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
    let high = _mm_shuffle_epi32::<0b10_10_10_10>(sum);
    _mm_cvtsi128_si32(_mm_add_epi32(sum, high)) as u32
}

#[target_feature(enable = "avx2")]
#[inline]
fn sum_i32_lanes(v: __m256i) -> u32 {
    let v = _mm_add_epi32(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
    let v = _mm_add_epi32(v, _mm_shuffle_epi32::<0b01_00_11_10>(v));
    let v = _mm_add_epi32(v, _mm_shuffle_epi32::<0b10_11_00_01>(v));
    _mm_cvtsi128_si32(v) as u32
}
