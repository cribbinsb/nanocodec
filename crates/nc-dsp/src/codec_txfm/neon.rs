//! NEON transforms; staged HEVC rows reuse eight narrow AV1 butterfly lanes,
//! HEVC dequantisation runs four independent vectors per step, and the
//! H.264 8x8 forward runs its row pass in eight 16-bit lanes.

#![allow(clippy::inline_always)]

use core::arch::aarch64::{
    int16x8_t, int32x4_t, vaddq_s16, vdupq_n_s32, vget_high_s16, vget_low_s16, vld1q_s16,
    vld1q_s32, vmaxq_s32, vminq_s32, vmlaq_n_s16, vmovl_s16, vmulq_n_s16, vmulq_s32, vqmovn_s32,
    vqshlq_s32, vrshlq_s32, vshlq_n_s16, vst1q_s32, vsubq_s16,
};

use super::generic::{H264Forward8x8, HEVC_DEQUANT_LEVEL_LIMIT};
use super::{H264Quantizer, HevcForwardStaging, HevcQuantizer};
use crate::simd::neon::I32x4;
use crate::txfm::neon_forward::transpose;

mod wide {
    use crate::simd::neon::I32x4;
    super::super::generic::codec_txfm_kernels!(#[target_feature(enable = "neon")]; I32x4, I32x4, I32x4);
    super::super::generic::hevc_bounded_inverse_kernels!(#[target_feature(enable = "neon")]; I32x4);
}

pub(crate) fn codec_txfm_fns() -> super::CodecTxfmFns {
    let mut table = wide::codec_txfm_fns();
    wide::install_bounded_inverse(&mut table);
    table.hevc_forward_bounded[2] = staged16_bounded;
    table.hevc_forward_bounded[3] = staged32_bounded;
    table.hevc_dequantize = hevc_dequantize;
    table.h264_forward_8x8 = h264_forward_8x8;
    table.h264_forward_quantize_mb = h264_forward_quantize_mb;
    table
}

/// H.264 forward 8x8, as `generic::h264_forward_8x8`. With `|r| <= 255`
/// (module docs) every row-pass output stays within ±16320 (DC: 64 · 255),
/// so the row pass runs on eight 16-bit lanes between two in-register
/// transposes; the column pass (outputs up to 64 times larger) widens to 32
/// bits and is the generic one.
#[target_feature(enable = "neon")]
unsafe fn h264_forward_8x8(residual: &[i16], stride: usize, out: &mut [i32; 64]) {
    let rows: [int16x8_t; 8] = core::array::from_fn(|r| {
        let row = &residual[r * stride..][..8];
        // SAFETY: NEON is enabled here; `row` holds 8 values.
        unsafe { vld1q_s16(row.as_ptr()) }
    });
    // SAFETY: NEON is enabled here.
    unsafe {
        // Lane r of columns[c] is residual (r, c); lane j of coefficients[r]
        // is row r's coefficient j.
        let columns = transpose(rows);
        let coefficients = transpose(h264_fdct8_rows(columns));
        for half in 0..2 {
            let widened: [I32x4; 8] = core::array::from_fn(|r| {
                let lanes = if half == 0 {
                    vget_low_s16(coefficients[r])
                } else {
                    vget_high_s16(coefficients[r])
                };
                I32x4::from_raw(vmovl_s16(lanes))
            });
            let y = super::generic::h264_forward_8x8_columns(&widened);
            for (u, lanes) in y.iter().enumerate() {
                let dst = &mut out[u * 8 + 4 * half..][..4];
                vst1q_s32(dst.as_mut_ptr(), lanes.into_raw());
            }
        }
    }
}

/// `generic::H264Fdct8` on eight 16-bit lanes: `x[c]` holds sample `c` of
/// eight lines, the result holds their coefficients `0..8`.
#[inline]
#[target_feature(enable = "neon")]
fn h264_fdct8_rows(x: [int16x8_t; 8]) -> [int16x8_t; 8] {
    let s = [0, 1, 2, 3].map(|i| vaddq_s16(x[i], x[7 - i]));
    let d = [0, 1, 2, 3].map(|i| vsubq_s16(x[i], x[7 - i]));
    let (e0, e1) = (vaddq_s16(s[0], s[3]), vaddq_s16(s[1], s[2]));
    let (e2, e3) = (vsubq_s16(s[0], s[3]), vsubq_s16(s[1], s[2]));
    let dot4 = |w: [i16; 4]| {
        let mut sum = vmulq_n_s16(d[0], w[0]);
        for k in 1..4 {
            sum = vmlaq_n_s16(sum, d[k], w[k]);
        }
        sum
    };
    [
        vshlq_n_s16::<3>(vaddq_s16(e0, e1)),
        dot4([12, 10, 6, 3]),
        vaddq_s16(vshlq_n_s16::<3>(e2), vshlq_n_s16::<2>(e3)),
        dot4([10, -3, -12, -6]),
        vshlq_n_s16::<3>(vsubq_s16(e0, e1)),
        dot4([6, -12, 3, 10]),
        vsubq_s16(vshlq_n_s16::<2>(e2), vshlq_n_s16::<3>(e3)),
        dot4([3, -6, 10, -12]),
    ]
}

/// [`h264_forward_8x8`] for the macroblock driver.
struct NarrowForward8x8;

impl H264Forward8x8 for NarrowForward8x8 {
    #[inline(always)]
    unsafe fn forward(residual: &[i16], stride: usize, out: &mut [i32; 64]) {
        // SAFETY: forwarded contract (NEON is always present on AArch64).
        unsafe { h264_forward_8x8(residual, stride, out) }
    }
}

/// `generic::h264_forward_quantize_mb` with [`h264_forward_8x8`].
#[target_feature(enable = "neon")]
unsafe fn h264_forward_quantize_mb(
    residual: &[i16],
    stride: usize,
    zero_mask: u8,
    q: &H264Quantizer,
    out: &mut [[i32; 64]; 4],
) -> [u32; 4] {
    // SAFETY: NEON is enabled here and the caller's contract is forwarded.
    unsafe {
        super::generic::h264_forward_quantize_mb::<NarrowForward8x8, I32x4>(
            residual, stride, zero_mask, q, out,
        )
    }
}

/// Levels per step: four independent vectors.
const DEQUANT_STEP: usize = 16;

/// HEVC scaling (eq. 8-309, flat lists) with the arithmetic of
/// `generic::hevc_dequantize`, 16 levels per step. The generic 4-lane loop
/// was latency-bound: each step was one serial 9-instruction chain behind
/// four slice bounds checks. The ragged tail uses the generic kernel.
#[target_feature(enable = "neon")]
unsafe fn hevc_dequantize(levels: &[i32], q: &HevcQuantizer, out: &mut [i32]) {
    let scaler = HevcScaler::new(q);
    let n = levels.len();
    let (src, _) = levels.as_chunks::<DEQUANT_STEP>();
    let (dst, _) = out[..n].as_chunks_mut::<DEQUANT_STEP>();
    for (s, d) in src.iter().zip(dst) {
        for k in (0..DEQUANT_STEP).step_by(4) {
            // SAFETY: `k + 4 <= 16` values of each chunk.
            unsafe {
                let value = scaler.value(vld1q_s32(s.as_ptr().add(k)));
                vst1q_s32(d.as_mut_ptr().add(k), value);
            }
        }
    }
    let done = src.len() * DEQUANT_STEP;
    // SAFETY: NEON is enabled for this function.
    unsafe {
        super::generic::hevc_dequantize::<crate::simd::neon::I32x4>(
            &levels[done..],
            q,
            &mut out[done..n],
        );
    }
}

/// The HEVC scaling constants as lanes.
struct HevcScaler {
    level_min: int32x4_t,
    level_max: int32x4_t,
    level_scale: int32x4_t,
    per: int32x4_t,
    /// `-bdShift`: a negative count makes `vrshl` a rounding right shift.
    bd_shift: int32x4_t,
}

impl HevcScaler {
    #[inline(always)]
    fn new(q: &HevcQuantizer) -> Self {
        // SAFETY: NEON kernels only.
        unsafe {
            Self {
                level_min: vdupq_n_s32(-HEVC_DEQUANT_LEVEL_LIMIT),
                level_max: vdupq_n_s32(HEVC_DEQUANT_LEVEL_LIMIT),
                level_scale: vdupq_n_s32(q.level_scale),
                per: vdupq_n_s32(q.per as i32),
                bd_shift: vdupq_n_s32(-(q.bd_shift as i32)),
            }
        }
    }

    /// `clamp16(round_shift(clamp(l) * levelScale << per, bdShift))`.
    ///
    /// The generic kernel clamps the product to `±2^(16 + bdShift) >> per`
    /// before the shift. Here the left shift saturates instead: any product
    /// beyond that limit (saturated or not) still shifts to at least `2^16`
    /// in magnitude, which the final clamp maps to the same ±32767 / -32768.
    /// The level clamp keeps the product itself within 32 bits
    /// (`2^16 * 1152 < 2^27`).
    #[inline(always)]
    fn value(&self, level: int32x4_t) -> int32x4_t {
        // SAFETY: NEON kernels only.
        unsafe {
            let level = vminq_s32(vmaxq_s32(level, self.level_min), self.level_max);
            let product = vmulq_s32(level, self.level_scale);
            let scaled = vrshlq_s32(vqshlq_s32(product, self.per), self.bd_shift);
            // Saturating narrowing is the clamp to 16 bits.
            vmovl_s16(vqmovn_s32(scaled))
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn staged16_bounded(
    residual: &[i16],
    stride: usize,
    limit: u32,
    out: &mut [i32],
    staging: HevcForwardStaging,
) -> bool {
    use super::generic::{self as g, HevcFdct16};
    // SAFETY: checked caller slices and this entry enables NEON.
    unsafe {
        if staging == HevcForwardStaging::Exact {
            g::hevc_forward_bounded::<crate::simd::neon::I32x4, HevcFdct16, 16, 4>(
                residual, stride, limit, out, staging,
            )
        } else {
            let staged_columns = staging == HevcForwardStaging::RowsAndColumns;
            g::hevc_forward_neon_rows::<HevcFdct16, 16, 4>(
                residual,
                stride,
                limit,
                out,
                staged_columns,
            )
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn staged32_bounded(
    residual: &[i16],
    stride: usize,
    limit: u32,
    out: &mut [i32],
    staging: HevcForwardStaging,
) -> bool {
    use super::generic::{self as g, HevcFdct32};
    // SAFETY: checked caller slices and this entry enables NEON.
    unsafe {
        if staging == HevcForwardStaging::Exact {
            g::hevc_forward_bounded::<crate::simd::neon::I32x4, HevcFdct32, 32, 5>(
                residual, stride, limit, out, staging,
            )
        } else {
            let staged_columns = staging == HevcForwardStaging::RowsAndColumns;
            g::hevc_forward_neon_rows::<HevcFdct32, 32, 5>(
                residual,
                stride,
                limit,
                out,
                staged_columns,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hevc_dequantize_matches_scalar_on_ragged_lengths_and_extremes() {
        let reference = super::super::scalar::codec_txfm_fns();
        let mut state = 0x2545_f491_u32;
        for qp in [0_u8, 5, 22, 37, 51] {
            for log2 in 2..=5_u8 {
                let q = HevcQuantizer::new(qp, log2, false);
                for len in [0, 1, 3, 4, 15, 16, 17, 31, 33, 100, 1024] {
                    let levels: Vec<i32> = (0..len)
                        .map(|i| {
                            state ^= state << 13;
                            state ^= state >> 17;
                            state ^= state << 5;
                            match i % 5 {
                                0 => state as i32,
                                1 => (state % 2001) as i32 - 1000,
                                2 => [i32::MIN, i32::MAX, 1 << 16, -(1 << 16) - 1][(i / 5) % 4],
                                3 => (state % 65_537) as i32 - 32_768,
                                _ => (state % (1 << 18)) as i32 - (1 << 17),
                            }
                        })
                        .collect();
                    let mut expected = vec![0x1234; len + 2];
                    let mut actual = expected.clone();
                    // SAFETY: NEON is mandatory on AArch64; outputs cover the levels.
                    unsafe {
                        (reference.hevc_dequantize)(&levels, &q, &mut expected);
                        hevc_dequantize(&levels, &q, &mut actual);
                    }
                    assert_eq!(actual, expected, "qp {qp} log2 {log2} len {len}");
                }
            }
        }
    }

    /// Every level magnitude near the saturation threshold, at every QP:
    /// the saturating shift must match the generic product clamp.
    #[test]
    fn hevc_dequantize_saturation_threshold_matches_scalar() {
        let reference = super::super::scalar::codec_txfm_fns();
        for qp in 0..=51_u8 {
            for log2 in 2..=5_u8 {
                let q = HevcQuantizer::new(qp, log2, true);
                let threshold =
                    super::super::generic::hevc_dequant_product_limit(&q) / q.level_scale;
                let levels: Vec<i32> = (-40..=40)
                    .flat_map(|d| [threshold + d, -threshold + d])
                    .collect();
                let mut expected = vec![0; levels.len()];
                let mut actual = expected.clone();
                // SAFETY: NEON is mandatory on AArch64; outputs cover the levels.
                unsafe {
                    (reference.hevc_dequantize)(&levels, &q, &mut expected);
                    hevc_dequantize(&levels, &q, &mut actual);
                }
                assert_eq!(actual, expected, "qp {qp} log2 {log2}");
            }
        }
    }
}
