//! Shared eight-lane narrow forward butterflies for AV1 columns and optional
//! HEVC rows. Per-size input shifts keep all graph stages within i16;
//! multiplication widens before rounding. AV1 later rows use32-bit lanes.

#![allow(clippy::inline_always)]

use super::{cospi, dct, forward_lanes::ForwardLanes, generic};
use crate::simd::neon::I32x4;
use core::arch::aarch64::{
    int16x8_t, vaddq_s16, vcombine_s16, vdupq_n_s16, vdupq_n_s32, vget_high_s16, vget_low_s16,
    vld1q_s16, vmlal_n_s16, vmovl_s16, vmovn_s32, vmull_n_s16, vmulq_n_s32, vqrdmulhq_n_s16,
    vreinterpretq_s16_s64, vreinterpretq_s32_s16, vreinterpretq_s64_s32, vrshlq_s32, vrshrq_n_s16,
    vrshrq_n_s32, vshlq_n_s16, vst1q_s16, vst1q_s32, vsubq_s16, vtrn1q_s16, vtrn1q_s32, vtrn1q_s64,
    vtrn2q_s16, vtrn2q_s32, vtrn2q_s64,
};
use core::mem::MaybeUninit;

#[derive(Clone, Copy)]
struct Column(int16x8_t);

impl ForwardLanes for Column {
    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: used only from the NEON forward entry point.
        unsafe { Self(vdupq_n_s16(value as i16)) }
    }
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: NEON is enabled; the 8-bit column stages fit i16.
        unsafe { Self(vaddq_s16(self.0, other.0)) }
    }
    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: NEON is enabled; the 8-bit column stages fit i16.
        unsafe { Self(vsubq_s16(self.0, other.0)) }
    }
    #[inline(always)]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        // SAFETY: NEON is enabled. Q13 weights fit i16; widened product
        // sums fit i32, and the rounded column result fits i16.
        unsafe {
            // The equal-weight rotations can add/subtract first. For these
            // low-bit-depth columns that intermediate fits i16 (checked by
            // the scalar stage tests). Q15 doubling-high multiplication then
            // performs the exact original Q12/Q13 rounding in one instruction.
            if (w0 == w1 || w0 == -w1) && w0.abs() < (1 << bit) {
                let sum = if w0 == w1 {
                    vaddq_s16(a.0, b.0)
                } else {
                    vsubq_s16(a.0, b.0)
                };
                return Self(vqrdmulhq_n_s16(sum, (w0 << (15 - bit)) as i16));
            }
            let low = vmlal_n_s16(
                vmull_n_s16(vget_low_s16(a.0), w0 as i16),
                vget_low_s16(b.0),
                w1 as i16,
            );
            let high = vmlal_n_s16(
                vmull_n_s16(vget_high_s16(a.0), w0 as i16),
                vget_high_s16(b.0),
                w1 as i16,
            );
            let shift = vdupq_n_s32(-(bit as i32));
            Self(vcombine_s16(
                vmovn_s32(vrshlq_s32(low, shift)),
                vmovn_s32(vrshlq_s32(high, shift)),
            ))
        }
    }
}

/// Transpose one 8x8 i16 tile in registers.
#[inline]
#[target_feature(enable = "neon")]
unsafe fn transpose(rows: [int16x8_t; 8]) -> [int16x8_t; 8] {
    let a = [
        vtrn1q_s16(rows[0], rows[1]),
        vtrn2q_s16(rows[0], rows[1]),
        vtrn1q_s16(rows[2], rows[3]),
        vtrn2q_s16(rows[2], rows[3]),
        vtrn1q_s16(rows[4], rows[5]),
        vtrn2q_s16(rows[4], rows[5]),
        vtrn1q_s16(rows[6], rows[7]),
        vtrn2q_s16(rows[6], rows[7]),
    ]
    .map(|row| vreinterpretq_s32_s16(row));
    let b = [
        vtrn1q_s32(a[0], a[2]),
        vtrn1q_s32(a[1], a[3]),
        vtrn2q_s32(a[0], a[2]),
        vtrn2q_s32(a[1], a[3]),
        vtrn1q_s32(a[4], a[6]),
        vtrn1q_s32(a[5], a[7]),
        vtrn2q_s32(a[4], a[6]),
        vtrn2q_s32(a[5], a[7]),
    ]
    .map(|row| vreinterpretq_s64_s32(row));
    [
        vtrn1q_s64(b[0], b[4]),
        vtrn1q_s64(b[1], b[5]),
        vtrn1q_s64(b[2], b[6]),
        vtrn1q_s64(b[3], b[7]),
        vtrn2q_s64(b[0], b[4]),
        vtrn2q_s64(b[1], b[5]),
        vtrn2q_s64(b[2], b[6]),
        vtrn2q_s64(b[3], b[7]),
    ]
    .map(|row| vreinterpretq_s16_s64(row))
}

/// Approximate HEVC row transforms in eight parallel 16-bit lanes.
/// # Safety
/// NEON is enabled; N is16/32, slices cover the block, residuals are8-bit differences.
#[target_feature(enable = "neon")]
pub(crate) unsafe fn hevc_rows<const N: usize>(
    residual: &[i16],
    stride: usize,
    out: &mut [MaybeUninit<i32>],
) {
    assert!(matches!(N, 16 | 32));
    let mut input = [Column::splat(0); N];
    let mut output = input;
    for r0 in (0..N).step_by(8) {
        for c0 in (0..N).step_by(8) {
            let rows = core::array::from_fn(|i| {
                let row = &residual[(r0 + i) * stride + c0..][..8];
                // SAFETY: checked eight-sample slice.
                unsafe { vld1q_s16(row.as_ptr()) }
            });
            // SAFETY: NEON is enabled; transpose only uses registers.
            let tile = unsafe { transpose(rows) };
            for (i, row) in tile.into_iter().enumerate() {
                input[c0 + i] = Column(vshlq_n_s16::<2>(row));
            }
        }
        let mut dc = Column::splat(0);
        for value in &input {
            dc = dc.add(*value);
        }
        match N {
            16 => dct::fdct16::<Column>(
                input.as_slice().try_into().unwrap(),
                output.as_mut_slice().try_into().unwrap(),
                cospi(12),
                12,
            ),
            32 => dct::fdct32::<Column>(
                input.as_slice().try_into().unwrap(),
                output.as_mut_slice().try_into().unwrap(),
                cospi(12),
                12,
            ),
            _ => unreachable!(),
        }
        for k in (0..N).step_by(8) {
            // SAFETY: complete register tile and enabled NEON.
            let tile = unsafe { transpose(core::array::from_fn(|i| output[k + i].0)) };
            for (i, row) in tile.into_iter().enumerate() {
                let low = vmulq_n_s32(vmovl_s16(vget_low_s16(row)), 181);
                let high = vmulq_n_s32(vmovl_s16(vget_high_s16(row)), 181);
                let (low, high) = if N == 16 {
                    (vrshrq_n_s32::<6>(low), vrshrq_n_s32::<6>(high))
                } else {
                    (vrshrq_n_s32::<7>(low), vrshrq_n_s32::<7>(high))
                };
                let dest = &mut out[(r0 + i) * N + k..][..8];
                // SAFETY: two stores initialize all eight output coefficients.
                unsafe {
                    let ptr = dest.as_mut_ptr().cast::<i32>();
                    vst1q_s32(ptr, low);
                    vst1q_s32(ptr.add(4), high);
                }
            }
        }
        let mut dc_lanes = [0_i16; 8];
        // SAFETY: eight valid slots; lane sums fit i16 for8-bit inputs scaled4.
        unsafe { vst1q_s16(dc_lanes.as_mut_ptr(), dc.0) };
        for (i, value) in dc_lanes.into_iter().enumerate() {
            out[(r0 + i) * N].write(i32::from(value) << (5 - N.ilog2()));
        }
    }
}

/// Computing only retained outputs saves 1.05% native encode CPU on the
/// 240-frame studio static case (three paired runs, identical stream/recon).
/// The full scalar graph remains the independent coefficient oracle.
#[target_feature(enable = "neon")]
pub(crate) unsafe fn forward_64(residual: &[i16], stride: usize, out: &mut [i32]) {
    const N: usize = 64;
    const CODED: usize = 32;
    let mut buf = [MaybeUninit::<i32>::uninit(); N * CODED];
    let mut input = [Column::splat(0); N];
    let mut output = input;
    for x in (0..N).step_by(8) {
        for (r, column) in input.iter_mut().enumerate() {
            let row = &residual[r * stride + x..][..8];
            // SAFETY: the checked slice contains eight residual samples.
            *column = Column(unsafe { vld1q_s16(row.as_ptr()) });
        }
        dct::fdct64_low32(&input, &mut output, cospi(13), 13);
        for k in (0..CODED).step_by(8) {
            let tile = core::array::from_fn(|i| vrshrq_n_s16::<2>(output[k + i].0));
            // SAFETY: NEON is enabled and the tile contains only registers.
            let tile = unsafe { transpose(tile) };
            for (i, row) in tile.into_iter().enumerate() {
                let dest = &mut buf[(x + i) * CODED + k..][..8];
                // SAFETY: dest has eight i32 slots; all are initialized by
                // these two widening stores. Every tile is written once.
                unsafe {
                    let ptr = dest.as_mut_ptr().cast::<i32>();
                    vst1q_s32(ptr, vmovl_s16(vget_low_s16(row)));
                    vst1q_s32(ptr.add(4), vmovl_s16(vget_high_s16(row)));
                }
            }
        }
    }
    // SAFETY: x covers all64 columns and k covers their32 kept outputs;
    // the tiled stores initialize every i32 in the inter-pass buffer.
    let transposed = unsafe { core::slice::from_raw_parts(buf.as_ptr().cast::<i32>(), N * CODED) };
    generic::forward_64_rows_low32::<I32x4>(transposed, out);
}

/// Low-bit-depth32-point columns: shift2, Q12 cosines, mid-shift4.
#[target_feature(enable = "neon")]
pub(crate) unsafe fn forward_32(residual: &[i16], stride: usize, out: &mut [i32]) {
    const N: usize = 32;
    let mut buf = [MaybeUninit::<i32>::uninit(); N * N];
    let mut input = [Column::splat(0); N];
    let mut output = input;
    for x in (0..N).step_by(8) {
        for (r, column) in input.iter_mut().enumerate() {
            let row = &residual[r * stride + x..][..8];
            // SAFETY: eight valid8-bit residuals, shifted values fit i16.
            *column = Column(unsafe { vshlq_n_s16::<2>(vld1q_s16(row.as_ptr())) });
        }
        dct::fdct32(&input, &mut output, cospi(12), 12);
        for k in (0..N).step_by(8) {
            let tile = core::array::from_fn(|i| vrshrq_n_s16::<4>(output[k + i].0));
            // SAFETY: NEON is enabled and tile contains only registers.
            let tile = unsafe { transpose(tile) };
            for (i, row) in tile.into_iter().enumerate() {
                let dest = &mut buf[(x + i) * N + k..][..8];
                // SAFETY: both widening stores initialize eight i32 slots.
                unsafe {
                    let ptr = dest.as_mut_ptr().cast::<i32>();
                    vst1q_s32(ptr, vmovl_s16(vget_low_s16(row)));
                    vst1q_s32(ptr.add(4), vmovl_s16(vget_high_s16(row)));
                }
            }
        }
    }
    // SAFETY: tiled stores cover all32x32 inter-pass slots exactly once.
    let transposed = unsafe { core::slice::from_raw_parts(buf.as_ptr().cast::<i32>(), N * N) };
    generic::forward_32_rows::<I32x4>(transposed, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowbd_columns_match_scalar_on_extremes_and_unaligned_strides() {
        let stride = 69;
        let mut residual = vec![0_i16; stride * 64 + 1];
        let mut state = 0x84f7_u32;
        for case in 0..24 {
            for (i, sample) in residual.iter_mut().enumerate() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *sample = match case {
                    0 => 255,
                    1 => -255,
                    2 => {
                        if i % 2 == 0 {
                            255
                        } else {
                            -255
                        }
                    }
                    3 => {
                        if i / stride % 2 == 0 {
                            255
                        } else {
                            -255
                        }
                    }
                    _ => (state % 511) as i16 - 255,
                };
            }
            let mut actual = [0x12345; 1026];
            let mut expected = actual;
            // SAFETY: AArch64 has NEON, residuals are8-bit differences,
            // and both buffers include the full64x64 input/32x32 output.
            unsafe {
                forward_64(&residual[1..], stride, &mut actual[1..1025]);
                generic::forward_64::<i32>(&residual[1..], stride, &mut expected[1..1025]);
            }
            assert_eq!(actual, expected, "case {case}");
        }
    }
    #[test]
    fn lowbd_32_columns_match_scalar_on_extremes_and_unaligned_strides() {
        let stride = 37;
        let mut residual = vec![0_i16; stride * 32 + 1];
        let mut state = 0x84f7_u32;
        for case in 0..24 {
            for (i, sample) in residual.iter_mut().enumerate() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *sample = match case {
                    0 => 255,
                    1 => -255,
                    2 => {
                        if i % 2 == 0 {
                            255
                        } else {
                            -255
                        }
                    }
                    3 => {
                        if i / stride % 2 == 0 {
                            255
                        } else {
                            -255
                        }
                    }
                    _ => (state % 511) as i16 - 255,
                };
            }
            let mut actual = [0x12345; 1026];
            let mut expected = actual;
            // SAFETY: AArch64 has NEON, residuals are8-bit differences,
            // and both buffers include the full32x32 input/output.
            unsafe {
                forward_32(&residual[1..], stride, &mut actual[1..1025]);
                generic::forward_32::<i32>(&residual[1..], stride, &mut expected[1..1025]);
            }
            assert_eq!(actual, expected, "case {case}");
        }
    }
}
