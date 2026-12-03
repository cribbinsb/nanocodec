//! AVX-512 variance with 32 signed-16-bit differences per vector. As in
//! SVT-AV1 v4.3.0 `variance_avx512.c` (Intel 2021, BSD-2-Clause and AOM
//! patent licence), sums stay narrow until the final reduction; squared
//! differences use paired widening multiplies. Our block contract bounds
//! each narrow lane by 2*64*255=32640, including 64-wide blocks.
//!
//! Sixteen-wide blocks pack two rows into a vector: a half-empty 512-bit
//! vector was slower than AVX2 on Zen 5 and Sapphire Rapids (0.65–0.84x, docs/handoff/avx512.md). Every
//! block height is a multiple of four, so packed rows never leave the block.
//!
//! Widths 4 and 8 keep the AVX2 tier's packed-byte rows (`x86_narrow`):
//! on Zen 5 (c8a, `nc-checkasm --bench`, 2026-11-17) eight rows per 512-bit
//! step with VNNI squares were 1.2-1.5x slower than them from 4x4 to 8x8
//! (variance 4x4 3.55 vs 2.66 ns) and no more than 4 % faster at 8x16 and
//! 8x32.
//!
//! Sub-pixel variance at widths 32 and 64 runs the shared bilinear graph
//! (`generic::sub_pixel_variance`) on 32 word lanes; width 16 packs two rows
//! per vector and shares each first-pass row between the two output rows
//! that use it. Its horizontal pass applies the packed byte dot used in
//! SVT-AV1 v4.3.0 `variance_impl_avx2.c` (BSD-2-Clause).

use super::generic::{self, covers};
use super::{DiffFns, Variance, VarianceEnergy, bilinear_taps};
use crate::simd::avx2::{I16x4, I16x8, I16x16};
use crate::simd::avx512_i16::I16x32;
use core::arch::x86_64::{
    __m128i, __m256i, __m512i, _mm_loadu_si128, _mm256_add_epi32, _mm256_avg_epu8,
    _mm256_castsi128_si256, _mm256_inserti128_si256, _mm256_loadu_si256, _mm256_maskz_loadu_epi8,
    _mm256_zextsi128_si256, _mm512_add_epi16, _mm512_add_epi32, _mm512_avg_epu8,
    _mm512_broadcast_i32x4, _mm512_castsi128_si512, _mm512_castsi256_si512, _mm512_castsi512_si256,
    _mm512_cvtepu8_epi16, _mm512_dpbusd_epi32, _mm512_dpwssd_epi32, _mm512_extracti64x4_epi64,
    _mm512_inserti32x4, _mm512_inserti64x4, _mm512_loadu_si512, _mm512_madd_epi16,
    _mm512_maddubs_epi16, _mm512_maskz_compress_epi64, _mm512_mulhrs_epi16,
    _mm512_permutex2var_epi8, _mm512_reduce_add_epi32, _mm512_set1_epi8, _mm512_set1_epi16,
    _mm512_setzero_si512, _mm512_shuffle_epi32, _mm512_shuffle_i64x2, _mm512_sub_epi16,
    _mm512_unpackhi_epi8, _mm512_unpackhi_epi32, _mm512_unpacklo_epi8, _mm512_unpacklo_epi32,
    _mm512_xor_si512,
};
use core::arch::x86_64::{
    _mm_add_epi32, _mm256_castsi256_si128, _mm256_extracti128_si256, _mm512_slli_epi32,
    _mm512_unpackhi_epi64, _mm512_unpacklo_epi64,
};

/// Word lanes per vector.
const LANES: usize = 32;

pub(crate) fn install(table: &mut DiffFns) {
    table.variance_8x8_row = Some(super::x86_variance_row::icl);
    table.plane_sse = plane_sse;
    table.batch = Some([batch8, batch16]);
    table.halfpel_cross = Some([halfpel_cross16, halfpel_cross::<32>, halfpel_cross::<64>]);
    table.variance[2..].copy_from_slice(&[variance16, variance_wide::<32>, variance_wide::<64>]);
    table.variance_energy[2..].copy_from_slice(&[energy16, energy::<32>, energy::<64>]);
    table.sub_pixel_variance[2..].copy_from_slice(&[
        sub_pixel_variance_w16,
        sub_pixel_variance_wide::<32>,
        sub_pixel_variance_wide::<64>,
    ]);
}

/// Each 128-bit group holds one direction's 16 pixels in byte order.
/// Wider blocks keep their separately accumulated 32-word directions.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn halfpel_cross16(src: &[u8], ss: usize, rf: &[u8], rs: usize, h: usize) -> [Variance; 4] {
    let zero = _mm512_setzero_si512();
    let mut cross = HalfpelCross16 {
        sum: zero,
        first: zero,
        second: zero,
    };
    // SAFETY: the dispatch validated the full block and cross window.
    unsafe { super::halfpel_cross::measure::<_, 16>(&mut cross, src, ss, rf, rs, h) };
    let sum = _mm512_madd_epi16(cross.sum, _mm512_set1_epi16(1));
    let squares = _mm512_add_epi32(cross.first, cross.second);
    let partial = _mm512_add_epi32(
        _mm512_unpacklo_epi32(sum, squares),
        _mm512_unpackhi_epi32(sum, squares),
    );
    let totals = _mm512_add_epi32(partial, _mm512_shuffle_epi32::<0x4e>(partial));
    let packed = _mm512_castsi512_si256(_mm512_maskz_compress_epi64(0x55, totals));
    // SAFETY: the four 64-bit lanes have no padding and all are initialized.
    let packed = unsafe { core::mem::transmute::<__m256i, [u64; 4]>(packed) };
    packed.map(|v| Variance {
        sum: v as i32,
        sse: (v >> 32) as u32,
    })
}

struct HalfpelCross16 {
    sum: __m512i,
    first: __m512i,
    second: __m512i,
}

impl super::halfpel_cross::Cross for HalfpelCross16 {
    type Pixels = __m128i;
    const LANES: usize = 16;

    #[allow(clippy::inline_always)]
    #[inline(always)]
    unsafe fn load(ptr: *const u8) -> Self::Pixels {
        // SAFETY: the cross traversal provides all sixteen pixels.
        unsafe { _mm_loadu_si128(ptr.cast()) }
    }

    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn update(&mut self, source: Self::Pixels, middle: Self::Pixels, taps: [Self::Pixels; 4]) {
        // SAFETY: only the Ice Lake wrapper uses this batch.
        unsafe {
            let taps = _mm512_inserti32x4::<3>(
                _mm512_inserti32x4::<2>(
                    _mm512_inserti32x4::<1>(_mm512_castsi128_si512(taps[0]), taps[1]),
                    taps[2],
                ),
                taps[3],
            );
            let pred = _mm512_avg_epu8(_mm512_broadcast_i32x4(middle), taps);
            let source = _mm512_broadcast_i32x4(source);
            let subtract = _mm512_set1_epi16(-255);
            let first = _mm512_maddubs_epi16(_mm512_unpacklo_epi8(source, pred), subtract);
            let second = _mm512_maddubs_epi16(_mm512_unpackhi_epi8(source, pred), subtract);
            // Each lane adds at most 2 * 64 differences of magnitude 255.
            self.sum = _mm512_add_epi16(self.sum, _mm512_add_epi16(first, second));
            self.first = _mm512_dpwssd_epi32(self.first, first, first);
            self.second = _mm512_dpwssd_epi32(self.second, second, second);
        }
    }
}

/// Share the four half-pel averages in byte lanes before widening the
/// differences. Keep their sums in signed words and square with VNNI.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn halfpel_cross<const W: usize>(
    src: &[u8],
    ss: usize,
    rf: &[u8],
    rs: usize,
    h: usize,
) -> [Variance; 4] {
    let zero = _mm512_setzero_si512();
    let mut cross = HalfpelCross::<W> {
        sum: [zero; 4],
        squares: [zero; 4],
    };
    // SAFETY: the validated source and reference extents are forwarded.
    unsafe { super::halfpel_cross::measure::<_, W>(&mut cross, src, ss, rf, rs, h) };
    [
        reduce(cross.sum[0], cross.squares[0]),
        reduce(cross.sum[1], cross.squares[1]),
        reduce(cross.sum[2], cross.squares[2]),
        reduce(cross.sum[3], cross.squares[3]),
    ]
}

struct HalfpelCross<const W: usize> {
    sum: [__m512i; 4],
    squares: [__m512i; 4],
}

impl<const W: usize> super::halfpel_cross::Cross for HalfpelCross<W> {
    type Pixels = __m256i;
    const LANES: usize = if W == 16 { 16 } else { 32 };

    #[allow(clippy::inline_always)]
    #[inline(always)]
    unsafe fn load(ptr: *const u8) -> Self::Pixels {
        // SAFETY: the wrapper enables AVX2 and validates each load's extent.
        unsafe {
            if W == 16 {
                _mm256_zextsi128_si256(_mm_loadu_si128(ptr.cast()))
            } else {
                _mm256_loadu_si256(ptr.cast())
            }
        }
    }

    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn update(&mut self, source: Self::Pixels, middle: Self::Pixels, taps: [Self::Pixels; 4]) {
        // SAFETY: only the ICL wrapper uses this. Each word accumulates at
        // most 2 * 64 differences of magnitude at most 255.
        unsafe {
            let source = _mm512_cvtepu8_epi16(source);
            for (i, tap) in taps.into_iter().enumerate() {
                let pred = _mm512_cvtepu8_epi16(_mm256_avg_epu8(middle, tap));
                let difference = _mm512_sub_epi16(source, pred);
                self.sum[i] = _mm512_add_epi16(self.sum[i], difference);
                self.squares[i] = _mm512_dpwssd_epi32(self.squares[i], difference, difference);
            }
        }
    }
}

/// Square four rows in independent VNNI accumulators. Alternating them
/// keeps the dot-product latency off the loop-carried accumulation path.
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn variance16(src: &[u8], ss: usize, pred: &[u8], ps: usize, h: usize) -> Variance {
    debug_assert!(
        h.is_multiple_of(4) && covers(src.len(), ss, h, 16) && covers(pred.len(), ps, h, 16)
    );
    let zero = _mm512_setzero_si512();
    let (mut sum, mut first, mut second) = (zero, zero, zero);
    // SAFETY: each pair lies wholly in the validated plane. Word sums fit
    // even when both row pairs accumulate in the same lanes (module docs).
    unsafe {
        let difference = |row| {
            _mm512_sub_epi16(
                _mm512_cvtepu8_epi16(load_byte_pair(src, ss, row, row + 1, 0)),
                _mm512_cvtepu8_epi16(load_byte_pair(pred, ps, row, row + 1, 0)),
            )
        };
        for y in (0..h).step_by(4) {
            let (a, b) = (difference(y), difference(y + 2));
            sum = _mm512_add_epi16(sum, _mm512_add_epi16(a, b));
            first = _mm512_dpwssd_epi32(first, a, a);
            second = _mm512_dpwssd_epi32(second, b, b);
        }
    }
    finish_variance(sum, first, second)
}

/// Two rows of 32 bytes or one 64-byte row. libaom's Highway
/// `variance_hwy.h` (BSD-2-Clause, `8f87187`) interleaves byte pairs
/// before widening their differences. Square each half with its own
/// word-dot accumulator and reduce the sum and SSE together.
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn variance_wide<const W: usize>(
    src: &[u8],
    ss: usize,
    pred: &[u8],
    ps: usize,
    h: usize,
) -> Variance {
    const { assert!(W == 32 || W == 64) };
    let rows = 64 / W;
    debug_assert!(
        h.is_multiple_of(rows) && covers(src.len(), ss, h, W) && covers(pred.len(), ps, h, W)
    );
    let zero = _mm512_setzero_si512();
    let (mut sum, mut first, mut second) = (zero, zero, zero);
    let subtract = _mm512_set1_epi16(i16::from_le_bytes([1, u8::MAX]));
    for y in (0..h).step_by(rows) {
        let load = |base: *const u8, stride| {
            // SAFETY: the checked block covers the one or two input rows.
            unsafe {
                let top = base.add(y * stride);
                if W == 64 {
                    _mm512_loadu_si512(top.cast())
                } else {
                    _mm512_inserti64x4::<1>(
                        _mm512_castsi256_si512(_mm256_loadu_si256(top.cast())),
                        _mm256_loadu_si256(top.add(stride).cast()),
                    )
                }
            }
        };
        let a = load(src.as_ptr(), ss);
        let b = load(pred.as_ptr(), ps);
        let lo = _mm512_maddubs_epi16(_mm512_unpacklo_epi8(a, b), subtract);
        let hi = _mm512_maddubs_epi16(_mm512_unpackhi_epi8(a, b), subtract);
        // Each lane sums at most 128 differences of magnitude at most 255.
        sum = _mm512_add_epi16(sum, _mm512_add_epi16(lo, hi));
        first = _mm512_dpwssd_epi32(first, lo, lo);
        second = _mm512_dpwssd_epi32(second, hi, hi);
    }
    finish_variance(sum, first, second)
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
fn finish_variance(sum: __m512i, first: __m512i, second: __m512i) -> Variance {
    let squares = _mm512_add_epi32(first, second);
    let sum = _mm512_madd_epi16(sum, _mm512_set1_epi16(1));
    // Finish both statistics together using the shared alternating lanes.
    let pairs = variance_pairs(sum, squares);
    let halves = _mm256_add_epi32(
        _mm512_castsi512_si256(pairs),
        _mm512_extracti64x4_epi64::<1>(pairs),
    );
    // SAFETY: the target feature includes AVX2 and the lane order matches.
    unsafe { super::x86_narrow::finish(halves) }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
fn variance_pairs(sum: __m512i, squares: __m512i) -> __m512i {
    _mm512_add_epi32(
        _mm512_unpacklo_epi32(squares, sum),
        _mm512_unpackhi_epi32(squares, sum),
    )
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn energy16(src: &[u8], ss: usize, pred: &[u8], ps: usize, h: usize) -> VarianceEnergy {
    debug_assert!(
        h.is_multiple_of(4) && covers(src.len(), ss, h, 16) && covers(pred.len(), ps, h, 16)
    );
    // SAFETY: both planes cover the block. The packed case has four
    // consecutive prediction rows, as produced by fractional motion search.
    unsafe {
        if ps == 16 {
            energy16_rows::<true>(src, ss, pred, ps, h)
        } else {
            energy16_rows::<false>(src, ss, pred, ps, h)
        }
    }
}

/// Four rows per step. Prediction stays in bytes for both dot products.
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn energy16_rows<const PACKED: bool>(
    src: &[u8],
    ss: usize,
    pred: &[u8],
    ps: usize,
    h: usize,
) -> VarianceEnergy {
    let zero = _mm512_setzero_si512();
    let (mut sum, mut first, mut second) = (zero, zero, zero);
    let (mut psum, mut psquared) = (zero, zero);
    let subtract = _mm512_set1_epi16(i16::from_le_bytes([1, u8::MAX]));
    let sign = _mm512_set1_epi8(i8::MIN);
    let ones = _mm512_set1_epi8(1);
    for batch in 0..h / 4 {
        let y = batch * 4;
        let rows = |data, stride| {
            // SAFETY: four complete rows starting at y fit in each plane.
            unsafe {
                _mm512_inserti64x4::<1>(
                    _mm512_castsi256_si512(load_byte_pair(data, stride, y, y + 1, 0)),
                    load_byte_pair(data, stride, y + 2, y + 3, 0),
                )
            }
        };
        let a = rows(src, ss);
        let b = if PACKED {
            // SAFETY: ps is 16 and the block covers all four rows.
            unsafe { _mm512_loadu_si512(pred.as_ptr().add(y * ps).cast()) }
        } else {
            rows(pred, ps)
        };
        let lo = _mm512_maddubs_epi16(_mm512_unpacklo_epi8(a, b), subtract);
        let hi = _mm512_maddubs_epi16(_mm512_unpackhi_epi8(a, b), subtract);
        sum = _mm512_add_epi16(sum, _mm512_add_epi16(lo, hi));
        first = _mm512_dpwssd_epi32(first, lo, lo);
        second = _mm512_dpwssd_epi32(second, hi, hi);
        psum = _mm512_dpbusd_epi32(psum, b, ones);
        // Interpreting b ^ 128 as signed gives b - 128. Add back
        // 128 * sum(b) before the reduction to recover sum(b * b).
        psquared = _mm512_dpbusd_epi32(psquared, b, _mm512_xor_si512(b, sign));
    }
    // Put one residual and one prediction pair in each 128-bit lane.
    let residual = variance_pairs(
        _mm512_madd_epi16(sum, _mm512_set1_epi16(1)),
        _mm512_add_epi32(first, second),
    );
    let prediction = variance_pairs(
        psum,
        _mm512_add_epi32(psquared, _mm512_slli_epi32::<7>(psum)),
    );
    let both = _mm512_add_epi32(
        _mm512_unpacklo_epi64(residual, prediction),
        _mm512_unpackhi_epi64(residual, prediction),
    );
    let halves = _mm256_add_epi32(
        _mm512_castsi512_si256(both),
        _mm512_extracti64x4_epi64::<1>(both),
    );
    let totals = _mm_add_epi32(
        _mm256_castsi256_si128(halves),
        _mm256_extracti128_si256::<1>(halves),
    );
    // SAFETY: the four initialized dwords contain both pairs of totals.
    let [sse, sum, psse, psum] = unsafe { core::mem::transmute::<__m128i, [u32; 4]>(totals) };
    VarianceEnergy {
        residual: Variance {
            sse,
            sum: sum as i32,
        },
        prediction: Variance {
            sse: psse,
            sum: psum as i32,
        },
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn energy<const W: usize>(
    src: &[u8],
    ss: usize,
    pred: &[u8],
    ps: usize,
    h: usize,
) -> VarianceEnergy {
    // SAFETY: the dispatcher's validated block contract is forwarded.
    unsafe { accumulate::<W>(src, ss, pred, ps, h) }
}

/// Rows of a `W`-wide block packed into one vector (1 from width 32 up).
const fn rows_per_vector(w: usize) -> usize {
    if w >= LANES { 1 } else { LANES / w }
}

/// Samples `x..x + 32` of row `y` (`W` >= 32, masked to `W`), or rows
/// `y..y + 32 / W` side by side (`W` 16), widened to words.
///
/// # Safety
///
/// AVX-512F/BW/VL available; the rows read lie inside `data` at `stride`.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn load_rows<const W: usize>(data: &[u8], stride: usize, y: usize, x: usize) -> __m512i {
    let at = |r: usize| data.as_ptr().wrapping_add(r * stride + x);
    // SAFETY: the caller guarantees every row read is inside `data`.
    let bytes = unsafe {
        if W == 16 {
            return _mm512_cvtepu8_epi16(load_byte_pair(data, stride, y, y + 1, x));
        }
        _mm256_maskz_loadu_epi8(u32::MAX >> (LANES - W.min(LANES)), at(y).cast())
    };
    _mm512_cvtepu8_epi16(bytes)
}

/// Samples `x..x + 16` of rows `y0` and `y1` side by side in bytes.
///
/// # Safety
///
/// AVX-512F/BW/VL available; both rows' 16 samples lie inside `data`.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn load_byte_pair(data: &[u8], stride: usize, y0: usize, y1: usize, x: usize) -> __m256i {
    let at = |r: usize| data.as_ptr().wrapping_add(r * stride + x);
    // SAFETY: the caller guarantees both rows are inside `data`.
    unsafe {
        _mm256_inserti128_si256::<1>(
            _mm256_castsi128_si256(_mm_loadu_si128(at(y0).cast())),
            _mm_loadu_si128(at(y1).cast()),
        )
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn accumulate<const W: usize>(
    src: &[u8],
    ss: usize,
    pred: &[u8],
    ps: usize,
    h: usize,
) -> VarianceEnergy {
    let rows = rows_per_vector(W);
    debug_assert!(
        h.is_multiple_of(rows) && covers(src.len(), ss, h, W) && covers(pred.len(), ps, h, W)
    );
    let zero = _mm512_setzero_si512();
    let (mut sum, mut squared, mut psum, mut psquared) = (zero, zero, zero, zero);
    for y in (0..h).step_by(rows) {
        for x in (0..W).step_by(LANES) {
            // SAFETY: rows y..y + rows of the block, inside both (contract).
            let (a, b) = unsafe {
                (
                    load_rows::<W>(src, ss, y, x),
                    load_rows::<W>(pred, ps, y, x),
                )
            };
            let d = _mm512_sub_epi16(a, b);
            sum = _mm512_add_epi16(sum, d);
            squared = _mm512_add_epi32(squared, _mm512_madd_epi16(d, d));
            psum = _mm512_add_epi16(psum, b);
            psquared = _mm512_add_epi32(psquared, _mm512_madd_epi16(b, b));
        }
    }
    VarianceEnergy {
        residual: reduce(sum, squared),
        prediction: reduce(psum, psquared),
    }
}

/// The [`Variance`] of narrow word sums and i32 squared sums.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
fn reduce(sum: __m512i, squared: __m512i) -> Variance {
    Variance {
        sum: _mm512_reduce_add_epi32(_mm512_madd_epi16(sum, _mm512_set1_epi16(1))),
        sse: _mm512_reduce_add_epi32(squared) as u32,
    }
}

/// Sub-pixel variance of a 32- or 64-wide block: the shared graph on 32
/// word lanes, one row (or half a row) per vector.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn sub_pixel_variance_wide<const W: usize>(
    rf: &[u8],
    ref_stride: usize,
    x_offset: usize,
    y_offset: usize,
    src: &[u8],
    src_stride: usize,
    h: usize,
) -> Variance {
    // SAFETY: AVX-512F/BW/VL are enabled for this function.
    unsafe {
        generic::sub_pixel_variance::<I16x32, W>(
            rf, ref_stride, x_offset, y_offset, src, src_stride, h,
        )
    }
}

/// Sub-pixel variance of a 16-wide block, two rows per vector. The
/// two separable passes keep the original rounding. The two-axis case
/// uses byte-pair horizontal dots followed by the exact word blend.
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
unsafe fn sub_pixel_variance_w16(
    rf: &[u8],
    ref_stride: usize,
    x_offset: usize,
    y_offset: usize,
    src: &[u8],
    src_stride: usize,
    h: usize,
) -> Variance {
    const W: usize = 16;
    // Checked once, so the row loop's raw loads need no bounds checks.
    assert!(
        h >= 2
            && h.is_multiple_of(2)
            && covers(rf.len(), ref_stride, h + 1, W + 1)
            && covers(src.len(), src_stride, h, W)
    );
    let (left, right) = bilinear_taps(x_offset);
    let block = PairBlock {
        rf,
        ref_stride,
        src,
        src_stride,
        h,
        fx: _mm512_set1_epi16(if y_offset == 0 {
            right << 8
        } else {
            (right << 8) | left
        }),
        fy: q15_weight(y_offset),
    };
    // SAFETY: the assertion above covers every row the passes read.
    unsafe {
        match (x_offset, y_offset) {
            (0, 0) => block.variance::<false, false>(),
            (_, 0) => block.variance::<true, false>(),
            (0, _) => block.variance::<false, true>(),
            _ => block.variance::<true, true>(),
        }
    }
}

/// The second bilinear tap at `offset` as a Q15 weight (see
/// `generic::bilinear_blend`: `f1 <= 112`, so `f1 << 8` fits an i16).
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
fn q15_weight(offset: usize) -> __m512i {
    _mm512_set1_epi16(bilinear_taps(offset).1 << 8)
}

/// `(a * (128 - f1) + b * f1 + 64) >> 7` as `a + mulhrs(b - a, f1 << 8)`,
/// exact for `|b - a| <= 255` (`generic::bilinear_blend`).
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
fn blend(a: __m512i, b: __m512i, w: __m512i) -> __m512i {
    _mm512_add_epi16(a, _mm512_mulhrs_epi16(_mm512_sub_epi16(b, a), w))
}

/// The reference window, source block and Q15 tap weights of one 16-wide
/// sub-pixel variance.
struct PairBlock<'a> {
    rf: &'a [u8],
    ref_stride: usize,
    src: &'a [u8],
    src_stride: usize,
    h: usize,
    fx: __m512i,
    fy: __m512i,
}

impl PairBlock<'_> {
    /// First-pass rows `y` and `second` side by side (`second` is `y + 1`,
    /// or `y` again for the window's last row, which has no successor).
    ///
    /// # Safety
    ///
    /// AVX-512F/BW/VL available; rows `y` and `second` (17 samples each)
    /// inside the reference window.
    #[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
    unsafe fn first_pass<const H: bool, const V: bool>(&self, y: usize, second: usize) -> __m512i {
        let (rf, stride) = (self.rf, self.ref_stride);
        // SAFETY: the caller guarantees both rows, 17 samples each.
        unsafe {
            if H && V {
                // For each output word, select [ref[x], ref[x + 1]].
                // Indices 64 and above select the second row.
                const PAIRS: [u8; 64] = [
                    0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12,
                    12, 13, 13, 14, 14, 15, 15, 16, 64, 65, 65, 66, 66, 67, 67, 68, 68, 69, 69, 70,
                    70, 71, 71, 72, 72, 73, 73, 74, 74, 75, 75, 76, 76, 77, 77, 78, 78, 79, 79, 80,
                ];
                const ROW_MASK: u32 = (1 << 17) - 1;
                let row = |index| {
                    _mm256_maskz_loadu_epi8(ROW_MASK, rf.as_ptr().add(index * stride).cast())
                };
                let pairs = _mm512_permutex2var_epi8(
                    _mm512_castsi256_si512(row(y)),
                    _mm512_loadu_si512(PAIRS.as_ptr().cast()),
                    _mm512_castsi256_si512(row(second)),
                );
                // Each signed tap is at most 112 when the offset is nonzero.
                // A zero offset instead uses [128, 0], handled by the caller.
                // Products sum to at most 255 * 128, so no word saturates.
                _mm512_mulhrs_epi16(_mm512_maddubs_epi16(pairs, self.fx), _mm512_set1_epi16(256))
            } else {
                let left = _mm512_cvtepu8_epi16(load_byte_pair(rf, stride, y, second, 0));
                if H {
                    let right = _mm512_cvtepu8_epi16(load_byte_pair(rf, stride, y, second, 1));
                    blend(left, right, self.fx)
                } else {
                    left
                }
            }
        }
    }

    /// The variance with the horizontal and vertical passes enabled or
    /// skipped (`H`, `V`); a skipped pass has offset 0.
    ///
    /// # Safety
    ///
    /// AVX-512F/BW/VL available; `rf` holds `h + 1` rows of 17 samples and
    /// `src` `h` rows of 16 (`h` even).
    #[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vbmi,avx512vnni")]
    unsafe fn variance<const H: bool, const V: bool>(&self) -> Variance {
        let h = self.h;
        let zero = _mm512_setzero_si512();
        let (mut sum, mut squared) = (zero, zero);
        let mut accumulate = |y, pred| {
            // SAFETY: source rows y and y + 1 are inside the block.
            let source = unsafe { load_rows::<16>(self.src, self.src_stride, y, 0) };
            // Each lane sums at most 32 differences of magnitude 255.
            let diff = _mm512_sub_epi16(source, pred);
            sum = _mm512_add_epi16(sum, diff);
            squared = _mm512_dpwssd_epi32(squared, diff, diff);
        };
        if V {
            // SAFETY: rows 0 through h are inside the reference window.
            unsafe {
                let mut upper = self.first_pass::<H, V>(0, 1);
                for y in (0..h - 2).step_by(2) {
                    let next = self.first_pass::<H, V>(y + 2, y + 3);
                    // From (y, y + 1) and (y + 2, y + 3), take (y + 1, y + 2).
                    let lower = _mm512_shuffle_i64x2::<0b01_00_11_10>(upper, next);
                    accumulate(y, blend(upper, lower, self.fy));
                    upper = next;
                }
                let edge = self.first_pass::<H, V>(h, h);
                let lower = _mm512_shuffle_i64x2::<0b01_00_11_10>(upper, edge);
                accumulate(h - 2, blend(upper, lower, self.fy));
            }
        } else {
            for y in (0..h).step_by(2) {
                // SAFETY: both rows are inside the reference window.
                accumulate(y, unsafe { self.first_pass::<H, V>(y, y + 1) });
            }
        }
        finish_variance(sum, squared, zero)
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn plane_sse(a: &nc_common::PlaneView<'_>, b: &nc_common::PlaneView<'_>) -> u64 {
    // SAFETY: the dispatch verifies the ISA and that both planes match.
    unsafe {
        let w = a.width();
        if w < 8 {
            generic::plane_sse::<I16x4>(a, b)
        } else if w < 16 {
            generic::plane_sse::<I16x8>(a, b)
        } else if w < 32 {
            generic::plane_sse::<I16x16>(a, b)
        } else {
            generic::plane_sse::<I16x32>(a, b)
        }
    }
}

super::batch::kernels!("avx2,avx512f,avx512bw,avx512vl,avx512vnni", I16x8, I16x16);
