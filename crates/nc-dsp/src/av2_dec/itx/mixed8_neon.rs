//! Eight-point 8-bit AV2 inverse axes and reconstruction.
//!
//! The dense axes follow dav2d `inv_dst8_1d_transpose_8bpc_neon`
//! in `src/arm/64/itx.S` (237229e; Copyright © 2018-2026 `VideoLAN` and
//! dav2d authors, BSD-2-Clause, see `docs/licenses/dav2d`).
//! DCT uses the common AV2 butterfly. Both passes saturate their shifted
//! outputs before the word transpose or byte reconstruction.

use core::arch::aarch64::{
    int16x8_t, vcombine_s16, vdup_n_s16, vdupq_n_s16, vdupq_n_s32, vget_low_s16, vld1_s16, vld1_u8,
    vld1q_s16, vmlal_high_laneq_s16, vmlal_laneq_s16, vmovl_high_s16, vmovl_s16, vmovl_u8,
    vmull_high_laneq_s16, vmull_laneq_s16, vqaddq_s16, vqmovun_s16, vqrshrn_high_n_s32,
    vqrshrn_n_s32, vreinterpretq_s16_s64, vreinterpretq_s16_u16, vreinterpretq_s32_s16,
    vreinterpretq_s64_s32, vst1_u8, vtrn1q_s16, vtrn1q_s32, vtrn1q_s64, vtrn2q_s16, vtrn2q_s32,
    vtrn2q_s64,
};

use super::super::itx_kernels::{ADST8, DDT8};
use super::{Block, Tx1d};
use crate::simd::neon::I32x4;
use crate::txfm::av2::generic::Av2Basis;
use crate::txfm::h26x::butterfly::inverse_dct;

const N: usize = 8;
const AREA: usize = N * N;
type Weights = [[i16; N]; N];

const fn widen(matrix: &[i8; AREA], flip: bool) -> [[i16; N]; N] {
    let mut out = [[0; N]; N];
    let mut row = 0;
    while row < N {
        let source = if flip { N - 1 - row } else { row };
        let mut col = 0;
        while col < N {
            out[row][col] = matrix[source * N + col] as i16;
            col += 1;
        }
        row += 1;
    }
    out
}

const ADST: Weights = widen(&ADST8, false);
const FLIP_ADST: Weights = widen(&ADST8, true);
const DDT: Weights = widen(&DDT8, false);
const FLIP_DDT: Weights = widen(&DDT8, true);

#[derive(Clone, Copy)]
enum Axis {
    Dct,
    Dense(&'static Weights),
}

impl Axis {
    fn get(kind: Tx1d) -> Option<Self> {
        Some(match kind {
            Tx1d::Dct => Self::Dct,
            Tx1d::Adst => Self::Dense(&ADST),
            Tx1d::FlipAdst => Self::Dense(&FLIP_ADST),
            Tx1d::Ddt => Self::Dense(&DDT),
            Tx1d::FlipDdt => Self::Dense(&FLIP_DDT),
            _ => return None,
        })
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn round_axis_row<const SHIFT: i32>(rows: [int16x8_t; N], matrix: &[i16; N]) -> int16x8_t {
    let [row0, row1, row2, row3, row4, row5, row6, row7] = rows;
    // SAFETY: the matrix row contains eight readable i16 weights.
    let w = unsafe { vld1q_s16(matrix.as_ptr()) };
    let lo = vmull_laneq_s16::<0>(vget_low_s16(row0), w);
    let hi = vmull_high_laneq_s16::<0>(row0, w);
    let lo = vmlal_laneq_s16::<1>(lo, vget_low_s16(row1), w);
    let hi = vmlal_high_laneq_s16::<1>(hi, row1, w);
    let lo = vmlal_laneq_s16::<2>(lo, vget_low_s16(row2), w);
    let hi = vmlal_high_laneq_s16::<2>(hi, row2, w);
    let lo = vmlal_laneq_s16::<3>(lo, vget_low_s16(row3), w);
    let hi = vmlal_high_laneq_s16::<3>(hi, row3, w);
    let lo = vmlal_laneq_s16::<4>(lo, vget_low_s16(row4), w);
    let hi = vmlal_high_laneq_s16::<4>(hi, row4, w);
    let lo = vmlal_laneq_s16::<5>(lo, vget_low_s16(row5), w);
    let hi = vmlal_high_laneq_s16::<5>(hi, row5, w);
    let lo = vmlal_laneq_s16::<6>(lo, vget_low_s16(row6), w);
    let hi = vmlal_high_laneq_s16::<6>(hi, row6, w);
    let lo = vmlal_laneq_s16::<7>(lo, vget_low_s16(row7), w);
    let hi = vmlal_high_laneq_s16::<7>(hi, row7, w);
    vqrshrn_high_n_s32::<SHIFT>(vqrshrn_n_s32::<SHIFT>(lo), hi)
}

#[inline]
#[target_feature(enable = "neon")]
fn round_axis<const SHIFT: i32>(rows: [int16x8_t; N], weights: &[[i16; N]; N]) -> [int16x8_t; N] {
    [
        round_axis_row::<SHIFT>(rows, &weights[0]),
        round_axis_row::<SHIFT>(rows, &weights[1]),
        round_axis_row::<SHIFT>(rows, &weights[2]),
        round_axis_row::<SHIFT>(rows, &weights[3]),
        round_axis_row::<SHIFT>(rows, &weights[4]),
        round_axis_row::<SHIFT>(rows, &weights[5]),
        round_axis_row::<SHIFT>(rows, &weights[6]),
        round_axis_row::<SHIFT>(rows, &weights[7]),
    ]
}

#[inline]
#[target_feature(enable = "neon")]
fn round_dct<const SHIFT: i32>(input: [int16x8_t; N]) -> [int16x8_t; N] {
    let mut lo = [I32x4(vdupq_n_s32(0)); N];
    let mut hi = lo;
    for ((lo, hi), src) in lo.iter_mut().zip(&mut hi).zip(input) {
        *lo = I32x4(vmovl_s16(vget_low_s16(src)));
        *hi = I32x4(vmovl_high_s16(src));
    }
    let mut lower = [I32x4(vdupq_n_s32(0)); N];
    let mut upper = lower;
    inverse_dct::<Av2Basis, I32x4, N>(&lo, N, &mut lower);
    inverse_dct::<Av2Basis, I32x4, N>(&hi, N, &mut upper);
    let mut out = [vdupq_n_s16(0); N];
    for ((out, lo), hi) in out.iter_mut().zip(lower).zip(upper) {
        *out = vqrshrn_high_n_s32::<SHIFT>(vqrshrn_n_s32::<SHIFT>(lo.0), hi.0);
    }
    out
}

#[inline]
#[target_feature(enable = "neon")]
fn transpose_words(rows: [int16x8_t; N]) -> [int16x8_t; N] {
    let [row0, row1, row2, row3, row4, row5, row6, row7] = rows;
    let ab0 = vreinterpretq_s32_s16(vtrn1q_s16(row0, row1));
    let ab1 = vreinterpretq_s32_s16(vtrn2q_s16(row0, row1));
    let cd0 = vreinterpretq_s32_s16(vtrn1q_s16(row2, row3));
    let cd1 = vreinterpretq_s32_s16(vtrn2q_s16(row2, row3));
    let ef0 = vreinterpretq_s32_s16(vtrn1q_s16(row4, row5));
    let ef1 = vreinterpretq_s32_s16(vtrn2q_s16(row4, row5));
    let gh0 = vreinterpretq_s32_s16(vtrn1q_s16(row6, row7));
    let gh1 = vreinterpretq_s32_s16(vtrn2q_s16(row6, row7));

    let top0 = vreinterpretq_s64_s32(vtrn1q_s32(ab0, cd0));
    let top1 = vreinterpretq_s64_s32(vtrn1q_s32(ab1, cd1));
    let top2 = vreinterpretq_s64_s32(vtrn2q_s32(ab0, cd0));
    let top3 = vreinterpretq_s64_s32(vtrn2q_s32(ab1, cd1));
    let bot0 = vreinterpretq_s64_s32(vtrn1q_s32(ef0, gh0));
    let bot1 = vreinterpretq_s64_s32(vtrn1q_s32(ef1, gh1));
    let bot2 = vreinterpretq_s64_s32(vtrn2q_s32(ef0, gh0));
    let bot3 = vreinterpretq_s64_s32(vtrn2q_s32(ef1, gh1));
    [
        vreinterpretq_s16_s64(vtrn1q_s64(top0, bot0)),
        vreinterpretq_s16_s64(vtrn1q_s64(top1, bot1)),
        vreinterpretq_s16_s64(vtrn1q_s64(top2, bot2)),
        vreinterpretq_s16_s64(vtrn1q_s64(top3, bot3)),
        vreinterpretq_s16_s64(vtrn2q_s64(top0, bot0)),
        vreinterpretq_s16_s64(vtrn2q_s64(top1, bot1)),
        vreinterpretq_s16_s64(vtrn2q_s64(top2, bot2)),
        vreinterpretq_s16_s64(vtrn2q_s64(top3, bot3)),
    ]
}

#[inline]
#[target_feature(enable = "neon")]
fn transformed<const SHIFT: i32>(input: [int16x8_t; N], axis: Axis) -> [int16x8_t; N] {
    match axis {
        Axis::Dct => round_dct::<SHIFT>(input),
        Axis::Dense(weights) => round_axis::<SHIFT>(input, weights),
    }
}

/// Run the two selected axes and add their clipped residual.
///
/// # Safety
/// NEON must be enabled. The block and coefficients are exactly 8×8
/// and the coefficients are stored by column. The scan has four or
/// eight active rows. Unsupported pairs leave both buffers untouched.
#[target_feature(enable = "neon")]
#[allow(
    clippy::needless_pass_by_value,
    reason = "the caller transfers the validated output block"
)]
pub(super) unsafe fn try_add(
    block: Block<'_, u8>,
    coeffs: &mut [i16],
    axes: (Tx1d, Tx1d),
    rows: usize,
) -> bool {
    let (Some(horizontal), Some(vertical)) = (Axis::get(axes.0), Axis::get(axes.1)) else {
        return false;
    };
    let coeffs = &mut coeffs[..AREA];
    let Block {
        dst,
        offset,
        stride,
        ..
    } = block;

    // SAFETY: every column is a full eight coefficients. The validated
    // output rectangle contains eight pixels at each strided row.
    unsafe {
        let mut input = [vdupq_n_s16(0); N];
        for (out, column) in input.iter_mut().zip(coeffs.as_chunks::<N>().0) {
            *out = if rows == N {
                vld1q_s16(column.as_ptr())
            } else {
                vcombine_s16(vld1_s16(column.as_ptr()), vdup_n_s16(0))
            };
        }
        coeffs.fill(0);

        let intermediate = transpose_words(transformed::<7>(input, horizontal));
        for (y, residual) in transformed::<11>(intermediate, vertical)
            .into_iter()
            .enumerate()
        {
            let start = offset + y * stride;
            let dst = &mut dst[start..][..N];
            let pred = vreinterpretq_s16_u16(vmovl_u8(vld1_u8(dst.as_ptr())));
            vst1_u8(dst.as_mut_ptr(), vqmovun_s16(vqaddq_s16(pred, residual)));
        }
    }
    true
}
