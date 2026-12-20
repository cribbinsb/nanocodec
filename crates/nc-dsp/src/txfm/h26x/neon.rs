//! NEON transforms; staged HEVC rows reuse eight narrow AV1 butterfly lanes,
//! HEVC dequantisation runs four independent vectors per step, HEVC/VVC
//! quantisation runs on eight 16-bit lanes, the H.264
//! 8x8 forward runs its row pass in eight 16-bit lanes, and the H.264 4x4
//! forward runs entirely in 16-bit lanes, two blocks per vector.

#![allow(clippy::inline_always)]

use core::arch::aarch64::{
    int16x4_t, int16x8_t, int32x4_t, uint16x8_t, uint32x4_t, vabsq_s16, vaddl_s16, vaddlvq_u16,
    vaddq_s16, vaddq_s32, vaddq_u16, vaddv_u8, vaddw_u8, vandq_u8, vceqzq_s16, vcombine_s16,
    vcombine_u8, vdup_n_u32, vdupq_n_s16, vdupq_n_s32, vdupq_n_u16, vdupq_n_u32, veorq_s16,
    vget_high_s16, vget_high_u8, vget_lane_u32, vget_low_s16, vget_low_u8, vget_low_u16, vld1_u8,
    vld1q_s16, vld1q_u8, vld1q_u16, vld4_s16, vmaxq_s32, vmaxvq_u16, vminq_s32, vminq_u16,
    vmlal_high_n_u16, vmlal_high_u16, vmlal_laneq_s16, vmlal_n_u16, vmlal_u16, vmlaq_laneq_s16,
    vmovl_high_s16, vmovl_s16, vmovl_u8, vmovn_u16, vmull_laneq_s16, vmulq_laneq_s16, vmulq_s32,
    vqmovn_high_u32, vqmovn_s32, vqmovn_u32, vqmovun_s16, vqrshrn_high_n_s32, vqrshrn_n_s32,
    vqshlq_s32, vreinterpret_u8_u32, vreinterpret_u32_u8, vreinterpretq_s16_s32,
    vreinterpretq_s16_s64, vreinterpretq_s16_u16, vreinterpretq_s32_s16, vreinterpretq_s64_s16,
    vreinterpretq_u16_s16, vrshlq_s32, vrshrn_high_n_s32, vrshrn_n_s32, vset_lane_u32, vshlq_n_s16,
    vshlq_n_s32, vshlq_u32, vshr_n_s16, vshrq_n_s16, vshrq_n_s32, vst1_u8, vst1q_s16, vst1q_s32,
    vsubl_s16, vsubl_u8, vsubq_s16, vsubq_s32, vsubq_u16, vtrn1q_s16, vtrn1q_s32, vtrn2q_s16,
    vtrn2q_s32, vtstq_s16, vzip1q_s64, vzip2q_s64,
};

use super::generic::{Element, H264AddAc4, HEVC_DEQUANT_LEVEL_LIMIT};
use super::{
    H264_MAX_LEVEL, H264Quantizer, HEVC_MAX_LEVEL, HevcForwardMode, HevcForwardStaging,
    HevcQuantizer, QUANT_MF_4X4_POS, QUANT_MF_8X8_WORDS,
};
use crate::simd::neon::I32x4;
use crate::txfm::neon::Lanes;
use crate::txfm::neon_forward::transpose;

mod wide {
    use crate::simd::neon::I32x4;
    super::super::generic::codec_txfm_kernels!(#[target_feature(enable = "neon")]; I32x4, I32x4, I32x4);
    super::super::generic::hevc_bounded_inverse_kernels!(#[target_feature(enable = "neon")]; I32x4);
}

pub(crate) fn codec_txfm_fns() -> super::CodecTxfmFns {
    let mut table = wide::codec_txfm_fns();
    table.vvc_forward_dct = super::vvc_forward_simd::neon;
    wide::install_bounded_inverse(&mut table);
    table.hevc_inverse[super::HevcTransform::Dct8 as usize] = super::neon_inverse8::inverse;
    table.hevc_inverse[super::HevcTransform::Dct16 as usize] = super::neon_inverse16::inverse;
    table.hevc_inverse[super::HevcTransform::Dst4 as usize] = super::neon_inverse4::inverse::<true>;
    table.hevc_inverse[super::HevcTransform::Dct4 as usize] =
        super::neon_inverse4::inverse::<false>;
    table.hevc_inverse_add[super::HevcTransform::Dst4 as usize] =
        super::neon_inverse4::add_u8::<true>;
    table.hevc_inverse_add[super::HevcTransform::Dct4 as usize] =
        super::neon_inverse4::add_u8::<false>;
    table.hevc_inverse_add[super::HevcTransform::Dct8 as usize] = super::neon_inverse8::add_u8;
    table.hevc_inverse_add[super::HevcTransform::Dct16 as usize] = super::neon_inverse16::add_u8;
    table.hevc_inverse_add[super::HevcTransform::Dct32 as usize] = hevc_add_dct32;
    table.hevc_forward_bounded[2] = staged16_bounded;
    table.hevc_forward_bounded[3] = staged32_bounded;
    table.hevc_dequantize = hevc_dequantize;
    table.vvc_dequantize = vvc_dequantize;
    table.hevc_quantize_from = hevc_quantize_from;
    table.vvc_quantize_from = vvc_quantize_from;
    table.h264_forward_8x8 = h264_forward_8x8;
    table.h264_forward_4x4 = h264_forward_4x4;
    table.h264_forward_quantize_mb = h264_forward_quantize_mb;
    table.h264_quantize_8x8 = h264_quantize_8x8_words;
    table.h264_quantize_luma_from = h264_quantize_luma_from;
    table.h264_quantize_luma = h264_quantize_luma;
    table.h264_forward_quantize_chroma = h264_forward_quantize_chroma;
    table.h264_add_inverse_4x4 = h264_add_inverse_4x4;
    table.h264_add_scaled_4x4 = h264_add_scaled_4x4;
    table.h264_add_scaled_mb = h264_add_scaled_mb;
    table.h264_add_inverse_8x8 = Some(h264_add_inverse_8x8);
    table.h264_add_scaled_8x8 = h264_add_scaled_8x8;
    table.nonzero_mask = nonzero_mask;
    table.h264_scan_mask_4x4 = super::h264_levels::neon_scan_mask;
    table.h264_eliminate_luma_4x4 = super::h264_levels::neon;
    table.h264_eliminate_luma_8x8 = super::h264_levels8::neon;
    table
}

#[target_feature(enable = "neon")]
unsafe fn h264_add_inverse_4x4(
    levels: &[[i16; 16]],
    dc: &[i16],
    scale: (&[i32; 16], i32),
    blocks_wide: usize,
    dst: &mut [u8],
    stride: usize,
) {
    // SAFETY: the dispatcher provides the destination region and selects NEON.
    unsafe {
        super::generic::h264_add_inverse_4x4::<I32x4, I32x4>(
            levels,
            dc,
            scale,
            blocks_wide,
            dst,
            stride,
            H264AddAc4::single(h264_inverse_add_ac),
        );
    }
}

#[target_feature(enable = "neon")]
unsafe fn h264_add_scaled_4x4(
    coeffs: &[[i16; 16]],
    blocks_wide: usize,
    dst: &mut [u8],
    stride: usize,
) {
    // SAFETY: the dispatcher provides the destination region and selects NEON.
    unsafe {
        super::generic::h264_add_scaled_4x4::<I32x4>(
            coeffs,
            blocks_wide,
            dst,
            stride,
            H264AddAc4::single(h264_inverse_add_ac),
        );
    }
}

#[target_feature(enable = "neon")]
unsafe fn h264_add_scaled_mb(
    coeffs: &[[i16; 16]; 16],
    masks: (u16, u16),
    dst: &mut [u8],
    stride: usize,
) {
    // SAFETY: the dispatcher provides the destination region and selects NEON.
    unsafe {
        super::generic::h264_add_scaled_mb::<I32x4>(
            coeffs,
            masks,
            dst,
            stride,
            H264AddAc4 {
                single: h264_inverse_add_ac,
                pair: Some(h264_inverse_add_pair),
            },
        );
    }
}

/// One H.264 inverse butterfly, on four parallel 32-bit lines.
#[inline]
#[target_feature(enable = "neon")]
fn h264_idct4(c: [int32x4_t; 4]) -> [int32x4_t; 4] {
    let e0 = vaddq_s32(c[0], c[2]);
    let e1 = vsubq_s32(c[0], c[2]);
    let e2 = vsubq_s32(vshrq_n_s32::<1>(c[1]), c[3]);
    let e3 = vaddq_s32(c[1], vshrq_n_s32::<1>(c[3]));
    [
        vaddq_s32(e0, e3),
        vaddq_s32(e1, e2),
        vsubq_s32(e1, e2),
        vsubq_s32(e0, e3),
    ]
}

/// Full-range inverse transform before its final rounding and add.
#[inline]
#[target_feature(enable = "neon")]
fn h264_inverse_rows(coeffs: &[i16; 16]) -> [int32x4_t; 4] {
    use crate::simd::neon::transpose_i32x4_vectors;

    // SAFETY: LD4 reads all 16 coefficients into four column vectors.
    let c = unsafe { vld4_s16(coeffs.as_ptr()) };
    // The half shifts fit signed words. The first additions and
    // subtractions widen before any two coefficients are combined.
    let e0 = vaddl_s16(c.0, c.2);
    let e1 = vsubl_s16(c.0, c.2);
    let e2 = vsubl_s16(vshr_n_s16::<1>(c.1), c.3);
    let e3 = vaddl_s16(c.1, vshr_n_s16::<1>(c.3));
    let first = [
        vaddq_s32(e0, e3),
        vaddq_s32(e1, e2),
        vsubq_s32(e1, e2),
        vsubq_s32(e0, e3),
    ];
    h264_idct4(transpose_i32x4_vectors(first))
}

/// Keep the two H.264 inverse passes and predictor addition in registers.
/// Fused reconstruction follows `OpenH264`'s `WelsIDctT4Rec_AArch64_neon`
/// (BSD-2-Clause, see `THIRD_PARTY.md`). Wide butterflies preserve the full
/// signed 16-bit range of the scaled coefficient input.
///
/// # Safety
/// NEON is enabled and the destination covers a 4x4 block at `stride`.
#[inline]
#[target_feature(enable = "neon")]
unsafe fn h264_inverse_add_ac(coeffs: &[i16; 16], dst: &mut [u8], stride: usize) {
    let residual = h264_inverse_rows(coeffs);
    let dst = dst.as_mut_ptr();
    for (r, [upper, lower]) in residual.as_chunks::<2>().0.iter().enumerate() {
        // SAFETY: the checked destination has four readable and writable bytes
        // in each row, including when the rows are unaligned.
        unsafe {
            // Only read and written unaligned.
            #[allow(clippy::cast_ptr_alignment)]
            let [top, bottom] = [2 * r, 2 * r + 1].map(|row| dst.add(row * stride).cast::<u32>());
            let samples = vset_lane_u32::<0>(top.read_unaligned(), vdup_n_u32(0));
            let samples = vreinterpret_u8_u32(vset_lane_u32::<1>(bottom.read_unaligned(), samples));
            // The rounded result plus a byte fits i16. Widening the bytes
            // on addition preserves the bit pattern of the signed sum.
            let delta = vrshrn_high_n_s32::<6>(vrshrn_n_s32::<6>(*upper), *lower);
            let sum = vreinterpretq_s16_u16(vaddw_u8(vreinterpretq_u16_s16(delta), samples));
            let clipped = vreinterpret_u32_u8(vqmovun_s16(sum));
            top.write_unaligned(vget_lane_u32::<0>(clipped));
            bottom.write_unaligned(vget_lane_u32::<1>(clipped));
        }
    }
}

/// Round and join the rows of two adjacent AC blocks for eight-byte
/// prediction loads and stores. The transforms keep their full range.
///
/// # Safety
/// NEON is enabled and the destination covers an 8x4 block at `stride`.
#[inline]
#[target_feature(enable = "neon")]
unsafe fn h264_inverse_add_pair([left, right]: [&[i16; 16]; 2], dst: &mut [u8], stride: usize) {
    let left = h264_inverse_rows(left);
    let right = h264_inverse_rows(right);
    let dst = dst.as_mut_ptr();
    for row in 0..4 {
        let delta = vrshrn_high_n_s32::<6>(vrshrn_n_s32::<6>(left[row]), right[row]);
        // SAFETY: each joined row has eight readable and writable bytes.
        unsafe {
            let dst = dst.add(row * stride);
            let samples = vld1_u8(dst);
            let sum = vreinterpretq_s16_u16(vaddw_u8(vreinterpretq_u16_s16(delta), samples));
            vst1_u8(dst, vqmovun_s16(sum));
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn h264_add_inverse_8x8(
    levels: &[i16; 64],
    q: &H264Quantizer,
    dst: &mut [u8],
    stride: usize,
) {
    use crate::simd::neon::I16x8Kernel;
    use core::arch::aarch64::{
        vmaxvq_u16, vmull_high_s16, vmull_s16, vorrq_u16, vqmovn_high_s32, vsetq_lane_u16,
    };

    let factors = q.level_scale_8x8_words();
    let shift = q.per as i32 - 6;
    let scale_dc = || super::h264_scale_level(i32::from(levels[0]), i32::from(factors[0]), shift);
    // SAFETY: all eight rows are present, NEON is available, and the
    // dispatcher checked that dst covers the strided 8x8 region.
    unsafe {
        let has_ac = (levels[1] | levels[8] | levels[9]) != 0 || {
            let levels_ptr = levels.as_ptr().cast::<u16>();
            let first = vsetq_lane_u16::<0>(0, vld1q_u16(levels_ptr));
            let first_pair = vorrq_u16(first, vld1q_u16(levels_ptr.add(8)));
            let second_pair =
                vorrq_u16(vld1q_u16(levels_ptr.add(16)), vld1q_u16(levels_ptr.add(24)));
            let third_pair =
                vorrq_u16(vld1q_u16(levels_ptr.add(32)), vld1q_u16(levels_ptr.add(40)));
            let last_pair = vorrq_u16(vld1q_u16(levels_ptr.add(48)), vld1q_u16(levels_ptr.add(56)));
            vmaxvq_u16(vorrq_u16(
                vorrq_u16(first_pair, second_pair),
                vorrq_u16(third_pair, last_pair),
            )) != 0
        };
        let shifts = vdupq_n_s32(shift);
        let scale_row = |start| {
            let row = vld1q_s16(levels.as_ptr().add(start));
            let scale = vld1q_s16(factors.as_ptr().add(start));
            let lo = vrshlq_s32(vmull_s16(vget_low_s16(row), vget_low_s16(scale)), shifts);
            let hi = vrshlq_s32(vmull_high_s16(row, scale), shifts);
            I16x8Kernel::<false>(vqmovn_high_s32(vqmovn_s32(lo), hi))
        };
        super::h264_inverse8::add_inverse_8x8_rows(has_ac, scale_dc, scale_row, dst, stride);
    }
}

/// The H.264 8x8 decoder inverse in eight 16-bit lanes (`h264_inverse8`).
///
/// # Safety
///
/// Kernel contract (`codec_txfm` module docs).
#[target_feature(enable = "neon")]
unsafe fn h264_add_scaled_8x8(coeffs: &[i16; 64], dst: &mut [u8], stride: usize) {
    // SAFETY: NEON is available here; the caller's contract is forwarded.
    unsafe {
        super::h264_inverse8::add_scaled_8x8_lanes::<crate::simd::neon::I16x8>(coeffs, dst, stride);
    }
}

/// Lane bits of 16 byte flags (two bytes of mask).
const BYTE_LANE_BITS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];

/// `generic::nonzero_mask`: sixteen levels at a time (two 128-bit loads)
/// are compared with zero, narrowed to byte flags, masked with their lane
/// bits and summed per half (scalar: about four instructions per level).
#[target_feature(enable = "neon")]
unsafe fn nonzero_mask(levels: &[i16]) -> u64 {
    let (rows, rest) = levels.as_chunks::<16>();
    // SAFETY: NEON is enabled here; the table holds 16 bytes.
    let bits = unsafe { vld1q_u8(BYTE_LANE_BITS.as_ptr()) };
    let mut mask = 0;
    for (r, row) in rows.iter().enumerate() {
        // SAFETY: NEON is enabled here; each half of `row` holds 8 levels.
        let flags: [uint16x8_t; 2] = core::array::from_fn(|h| unsafe {
            let v = vld1q_s16(row[8 * h..].as_ptr());
            vtstq_s16(v, v)
        });
        let bytes = vandq_u8(vcombine_u8(vmovn_u16(flags[0]), vmovn_u16(flags[1])), bits);
        let low = u64::from(vaddv_u8(vget_low_u8(bytes)));
        let high = u64::from(vaddv_u8(vget_high_u8(bytes)));
        mask |= (low | high << 8) << (16 * r);
    }
    if !rest.is_empty() {
        mask |= super::generic::nonzero_mask(rest) << (16 * rows.len());
    }
    mask
}

/// H.264 forward 8x8, as `generic::h264_forward_8x8`. With `|r| <= 255`
/// the row-pass values stay within ±16320, so the row pass and the first
/// column butterfly fit in 16 bits. Widen the remaining column arithmetic
/// before the final rounded narrow.
#[target_feature(enable = "neon")]
unsafe fn h264_forward_8x8(residual: &[i16], stride: usize, out: &mut [i16; 64]) {
    assert!(
        stride
            .checked_mul(7)
            .and_then(|offset| offset.checked_add(8))
            .is_some_and(|len| residual.len() >= len),
        "H.264 8x8 forward source window is too small",
    );
    let rows: [int16x8_t; 8] = core::array::from_fn(|r| {
        // SAFETY: the last row bound covers each eight-sample load.
        unsafe { vld1q_s16(residual.as_ptr().add(r * stride)) }
    });
    h264_forward_8x8_rows(rows, out);
}

/// # Safety
///
/// NEON is enabled and the source view covers eight rows of eight samples.
#[target_feature(enable = "neon")]
pub(crate) unsafe fn h264_forward_8x8_pixels(
    src: &nc_common::PlaneView<'_>,
    pred: &[u8; 64],
    out: &mut [i16; 64],
) {
    let source = src.data().as_ptr();
    let stride = src.stride();
    let rows = core::array::from_fn(|r| {
        // SAFETY: each source and predictor row contains eight bytes.
        unsafe {
            let source = vld1_u8(source.add(r * stride));
            let prediction = vld1_u8(pred.as_ptr().add(r * 8));
            vreinterpretq_s16_u16(vsubl_u8(source, prediction))
        }
    });
    h264_forward_8x8_rows(rows, out);
}

#[inline(always)]
fn h264_forward_8x8_rows(rows: [int16x8_t; 8], out: &mut [i16; 64]) {
    // SAFETY: NEON is enabled here.
    unsafe {
        // Lane r of columns[c] is residual (r, c); lane j of coefficients[r]
        // is row r's coefficient j.
        // Keep the coefficients in one vector for both passes. LLVM otherwise
        // duplicates each constant and uses separate whole-vector multiplies.
        let mut weights = vld1q_s16([12, 10, 6, 3, -3, -12, -6, -10].as_ptr());
        core::arch::asm!("// {weights:v}", weights = inout(vreg_low16) weights,
                         options(pure, nomem, nostack, preserves_flags));
        let columns = transpose(rows);
        let coefficients = transpose(h264_fdct8_rows(columns, weights));
        for (u, block) in h264_fdct8_columns(coefficients, weights)
            .into_iter()
            .enumerate()
        {
            vst1q_s16(out.as_mut_ptr().add(u * 8), block);
        }
    }
}

#[inline]
#[target_feature(enable = "neon")]
fn h264_fdct8_dot4<const A: i32, const B: i32, const C: i32, const D: i32>(
    x: [int16x8_t; 4],
    w: int16x8_t,
) -> int16x8_t {
    let sum = vmulq_laneq_s16::<A>(x[0], w);
    let sum = vmlaq_laneq_s16::<B>(sum, x[1], w);
    let sum = vmlaq_laneq_s16::<C>(sum, x[2], w);
    vmlaq_laneq_s16::<D>(sum, x[3], w)
}

#[inline]
#[target_feature(enable = "neon")]
fn h264_fdct8_widening_dot4<const A: i32, const B: i32, const C: i32, const D: i32>(
    x: [int16x4_t; 4],
    w: int16x8_t,
) -> int32x4_t {
    let sum = vmull_laneq_s16::<A>(x[0], w);
    let sum = vmlal_laneq_s16::<B>(sum, x[1], w);
    let sum = vmlal_laneq_s16::<C>(sum, x[2], w);
    vmlal_laneq_s16::<D>(sum, x[3], w)
}

/// The first column butterfly fits in i16. Accumulate the remaining terms in
/// i32 and fold the common factors of eight or four in the even coefficients
/// into their rounding shifts.
#[inline]
#[target_feature(enable = "neon")]
fn h264_fdct8_columns(x: [int16x8_t; 8], weights: int16x8_t) -> [int16x8_t; 8] {
    let s = [
        vaddq_s16(x[0], x[7]),
        vaddq_s16(x[1], x[6]),
        vaddq_s16(x[2], x[5]),
        vaddq_s16(x[3], x[4]),
    ];
    let d = [
        vsubq_s16(x[0], x[7]),
        vsubq_s16(x[1], x[6]),
        vsubq_s16(x[2], x[5]),
        vsubq_s16(x[3], x[4]),
    ];
    let mut y = [[vdupq_n_s32(0); 2]; 8];
    for half in 0..2 {
        let pick = |v: int16x8_t| {
            if half == 0 {
                vget_low_s16(v)
            } else {
                vget_high_s16(v)
            }
        };
        let (s, d) = (
            [pick(s[0]), pick(s[1]), pick(s[2]), pick(s[3])],
            [pick(d[0]), pick(d[1]), pick(d[2]), pick(d[3])],
        );
        let (e0, e1) = (vaddl_s16(s[0], s[3]), vaddl_s16(s[1], s[2]));
        let (e2, e3) = (vsubl_s16(s[0], s[3]), vsubl_s16(s[1], s[2]));

        let coefficients = [
            vaddq_s32(e0, e1),
            h264_fdct8_widening_dot4::<0, 1, 2, 3>(d, weights),
            vaddq_s32(vshlq_n_s32::<1>(e2), e3),
            h264_fdct8_widening_dot4::<1, 4, 5, 6>(d, weights),
            vsubq_s32(e0, e1),
            h264_fdct8_widening_dot4::<2, 5, 3, 1>(d, weights),
            vsubq_s32(e2, vshlq_n_s32::<1>(e3)),
            h264_fdct8_widening_dot4::<3, 6, 1, 5>(d, weights),
        ];
        for (row, value) in y.iter_mut().zip(coefficients) {
            row[half] = value;
        }
    }
    core::array::from_fn(|row| {
        let [low, high] = y[row];
        match row {
            0 | 4 => vqrshrn_high_n_s32::<3>(vqrshrn_n_s32::<3>(low), high),
            2 | 6 => vqrshrn_high_n_s32::<4>(vqrshrn_n_s32::<4>(low), high),
            _ => vqrshrn_high_n_s32::<6>(vqrshrn_n_s32::<6>(low), high),
        }
    })
}

/// Row pass on eight i16 lanes, with one independent row per lane.
#[inline]
#[target_feature(enable = "neon")]
fn h264_fdct8_rows(x: [int16x8_t; 8], weights: int16x8_t) -> [int16x8_t; 8] {
    let s = [0, 1, 2, 3].map(|i| vaddq_s16(x[i], x[7 - i]));
    let d = [0, 1, 2, 3].map(|i| vsubq_s16(x[i], x[7 - i]));
    let (e0, e1) = (vaddq_s16(s[0], s[3]), vaddq_s16(s[1], s[2]));
    let (e2, e3) = (vsubq_s16(s[0], s[3]), vsubq_s16(s[1], s[2]));

    [
        vshlq_n_s16::<3>(vaddq_s16(e0, e1)),
        h264_fdct8_dot4::<0, 1, 2, 3>(d, weights),
        vaddq_s16(vshlq_n_s16::<3>(e2), vshlq_n_s16::<2>(e3)),
        h264_fdct8_dot4::<1, 4, 5, 6>(d, weights),
        vshlq_n_s16::<3>(vsubq_s16(e0, e1)),
        h264_fdct8_dot4::<2, 5, 3, 1>(d, weights),
        vsubq_s16(vshlq_n_s16::<2>(e2), vshlq_n_s16::<3>(e3)),
        h264_fdct8_dot4::<3, 6, 1, 5>(d, weights),
    ]
}

/// Samples per block row of the H.264 4x4 transform.
const BLOCK4: usize = 4;

/// H.264 forward 4x4 of every block, as `generic::h264_forward_4x4`: two
/// horizontally adjacent blocks per eight 16-bit lanes. With `|r| <= 255`
/// (module docs) the first pass stays within ±1530 and the second within
/// ±9180, so neither overflows; the transform has no rounding, so
/// columns-then-rows equals the reference's rows-then-columns exactly.
/// An odd number of blocks per row takes the generic kernel.
#[target_feature(enable = "neon")]
unsafe fn h264_forward_4x4(
    residual: &[i16],
    stride: usize,
    blocks_wide: usize,
    out: &mut [[i16; 16]],
) {
    if !blocks_wide.is_multiple_of(2) {
        // SAFETY: NEON is enabled here; the caller's contract is forwarded.
        unsafe { super::generic::h264_forward_4x4::<I32x4>(residual, stride, blocks_wide, out) };
        return;
    }
    for (pair, blocks) in out.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let b = 2 * pair;
        let origin = (b / blocks_wide) * BLOCK4 * stride + (b % blocks_wide) * BLOCK4;
        let rows: [int16x8_t; 4] = core::array::from_fn(|r| {
            let row = &residual[origin + r * stride..][..2 * BLOCK4];
            // SAFETY: NEON is enabled here; `row` holds 8 values.
            unsafe { vld1q_s16(row.as_ptr()) }
        });
        h264_forward_4x4_pair(rows, blocks);
    }
}

/// Transform two adjacent blocks. Lanes are (block, column) before the
/// vertical pass, then (block, vertical frequency) before the horizontal
/// pass. The last transpose restores raster coefficient order.
#[inline]
#[target_feature(enable = "neon")]
fn h264_forward_4x4_pair(rows: [int16x8_t; 4], [left, right]: &mut [[i16; 16]; 2]) {
    let coefficients = transpose4(h264_fdct4(transpose4(h264_fdct4(rows))));
    // Two coefficient rows per 128-bit store, for the quantiser's loads.
    for (u, pair) in coefficients.as_chunks::<2>().0.iter().enumerate() {
        let (upper, lower) = (
            vreinterpretq_s64_s16(pair[0]),
            vreinterpretq_s64_s16(pair[1]),
        );
        // SAFETY: NEON is enabled here; each destination holds 8 values.
        unsafe {
            vst1q_s16(
                left[2 * BLOCK4 * u..][..2 * BLOCK4].as_mut_ptr(),
                vreinterpretq_s16_s64(vzip1q_s64(upper, lower)),
            );
            vst1q_s16(
                right[2 * BLOCK4 * u..][..2 * BLOCK4].as_mut_ptr(),
                vreinterpretq_s16_s64(vzip2q_s64(upper, lower)),
            );
        }
    }
}

/// Subtract pixels and transform the four 4x4 blocks of an 8x8 region.
/// Fuses the widening loads with the existing two-block butterfly, as in
/// `OpenH264`'s `WelsDctFourT4_AArch64_neon` (BSD-2-Clause, see `THIRD_PARTY.md`).
///
/// # Safety
/// NEON must be available. Each view contains an 8x8 region.
#[target_feature(enable = "neon")]
pub(crate) unsafe fn h264_forward_chroma_pixels(
    src: &nc_common::PlaneView<'_>,
    pred: &nc_common::PlaneView<'_>,
    out: &mut [[i16; 16]; 4],
) {
    let [top, bottom] = <&mut [_; 2]>::try_from(out.as_chunks_mut::<2>().0).expect("four blocks");
    // SAFETY: both views cover 8x8 and NEON is enabled.
    unsafe {
        forward_four_pixels(
            (src.data().as_ptr(), src.stride()),
            (pred.data().as_ptr(), pred.stride()),
            [top, bottom],
        );
    }
}

/// Subtract and transform the luma macroblock's sixteen 4x4 blocks.
///
/// # Safety
/// Both views cover 16x16 and NEON is enabled.
#[target_feature(enable = "neon")]
pub(crate) unsafe fn h264_forward_luma_pixels(
    src: &nc_common::PlaneView<'_>,
    pred: &nc_common::PlaneView<'_>,
    out: &mut [[i16; 16]; 16],
) {
    // SAFETY: forwarded ISA and view contracts.
    unsafe { super::generic::h264_forward_luma_pixels(src, pred, out, forward_four_pixels) };
}

#[inline]
#[target_feature(enable = "neon")]
unsafe fn forward_four_pixels(
    (s, ss): (*const u8, usize),
    (p, ps): (*const u8, usize),
    out: [&mut [[i16; 16]; 2]; 2],
) {
    for (band, blocks) in out.into_iter().enumerate() {
        let rows = core::array::from_fn(|row| {
            let y = band * BLOCK4 + row;
            // SAFETY: the caller provides eight readable bytes on each of
            // the eight rows of both views.
            unsafe {
                vreinterpretq_s16_u16(vsubl_u8(vld1_u8(s.add(y * ss)), vld1_u8(p.add(y * ps))))
            }
        });
        h264_forward_4x4_pair(rows, blocks);
    }
}

/// One block's packed pixel loads and 16-bit forward butterfly. The
/// `OpenH264` `WelsDctT4_AArch64_neon` schedule packs four source rows
/// before widening. Our predictor can already be loaded as one vector.
///
/// # Safety
/// NEON is available and `src` covers 4x4.
#[target_feature(enable = "neon")]
pub(crate) unsafe fn h264_forward_4x4_pixels(
    src: &nc_common::PlaneView<'_>,
    pred: &[u8; 16],
    out: &mut [i16; 16],
) {
    use crate::simd::neon::{I16x4, load_u8_4x4};
    use core::arch::aarch64::{
        vget_high_s16, vget_low_s16, vget_low_u8, vld1q_u8, vreinterpret_s16_s32,
        vreinterpret_s32_s16, vst1_s16, vsubl_high_u8, vtrn1_s16, vtrn1_s32, vtrn2_s16, vtrn2_s32,
        vuzp1q_s16, vuzp2q_s16,
    };

    // SAFETY: the source covers four readable bytes in each of four rows,
    // including unaligned rows, and the packed predictor holds one vector.
    let (source, pred) = unsafe {
        (
            load_u8_4x4(src.data().as_ptr(), src.stride()),
            vld1q_u8(pred.as_ptr()),
        )
    };
    let low = vreinterpretq_s16_u16(vsubl_u8(vget_low_u8(source), vget_low_u8(pred)));
    let high = vreinterpretq_s16_u16(vsubl_high_u8(source, pred));

    // Deinterleave the raster residual into the four columns. The
    // horizontal butterfly then operates on four independent rows.
    let even = vuzp1q_s16(low, high);
    let odd = vuzp2q_s16(low, high);
    let [c01, c23] = [vuzp1q_s16(even, odd), vuzp2q_s16(even, odd)];
    let columns = [
        vget_low_s16(c01),
        vget_high_s16(c01),
        vget_low_s16(c23),
        vget_high_s16(c23),
    ];
    let [a, b, c, d] = h264_fdct4_words(columns.map(I16x4)).map(|v| v.0);
    let [even01, odd01, even23, odd23] = [
        vtrn1_s16(a, b),
        vtrn2_s16(a, b),
        vtrn1_s16(c, d),
        vtrn2_s16(c, d),
    ]
    .map(|row| vreinterpret_s32_s16(row));
    let rows = [
        vtrn1_s32(even01, even23),
        vtrn1_s32(odd01, odd23),
        vtrn2_s32(even01, even23),
        vtrn2_s32(odd01, odd23),
    ]
    .map(|row| I16x4(vreinterpret_s16_s32(row)));
    // Direct row stores let the compiler pair the completed butterfly rows.
    for (i, row) in h264_fdct4_words(rows).into_iter().enumerate() {
        // SAFETY: the output holds all four rows.
        unsafe { vst1_s16(out.as_mut_ptr().add(i * BLOCK4), row.0) };
    }
}

/// `generic::H264Fdct4` across four vectors.
#[inline]
#[target_feature(enable = "neon")]
fn h264_fdct4(rows: [int16x8_t; 4]) -> [int16x8_t; 4] {
    use crate::simd::neon::I16x8Kernel;

    h264_fdct4_words(rows.map(I16x8Kernel::<false>)).map(|v| v.0)
}

/// The same H.264 butterfly for one or two adjacent blocks. The input
/// difference is bounded by ±255, and both passes fit in signed words.
#[inline]
#[target_feature(enable = "neon")]
fn h264_fdct4_words<V: crate::simd::I16Lanes>([a, b, c, d]: [V; 4]) -> [V; 4] {
    let (s03, d03) = (a.add(d), a.sub(d));
    let (s12, d12) = (b.add(c), b.sub(c));
    [
        s03.add(s12),
        d03.add(d03).add(d12),
        s03.sub(s12),
        d03.sub(d12.add(d12)),
    ]
}

/// Transpose the 4x4 block in each 64-bit half of four rows.
#[inline]
#[target_feature(enable = "neon")]
fn transpose4(rows: [int16x8_t; 4]) -> [int16x8_t; 4] {
    let even01 = vreinterpretq_s32_s16(vtrn1q_s16(rows[0], rows[1]));
    let odd01 = vreinterpretq_s32_s16(vtrn2q_s16(rows[0], rows[1]));
    let even23 = vreinterpretq_s32_s16(vtrn1q_s16(rows[2], rows[3]));
    let odd23 = vreinterpretq_s32_s16(vtrn2q_s16(rows[2], rows[3]));
    [
        vreinterpretq_s16_s32(vtrn1q_s32(even01, even23)),
        vreinterpretq_s16_s32(vtrn1q_s32(odd01, odd23)),
        vreinterpretq_s16_s32(vtrn2q_s32(even01, even23)),
        vreinterpretq_s16_s32(vtrn2q_s32(odd01, odd23)),
    ]
}

/// Compile-time `u16` H.264 quantisation factor tables (no per-call packing).
const fn pack_mf_u16<const N: usize>(src: &[[i32; N]; 6]) -> ([[u16; N]; 6], u32) {
    let mut out = [[0u16; N]; 6];
    let mut max = 0u32;
    let mut r = 0;
    while r < 6 {
        let mut i = 0;
        while i < N {
            let v = src[r][i];
            assert!(v > 0 && v <= u16::MAX as i32);
            out[r][i] = v as u16;
            if (v as u32) > max {
                max = v as u32;
            }
            i += 1;
        }
        r += 1;
    }
    (out, max)
}

const MF_4X4: ([[u16; 16]; 6], u32) = pack_mf_u16(&QUANT_MF_4X4_POS);

#[target_feature(enable = "neon")]
unsafe fn h264_quantize_8x8_words(block: &mut [i16; 64], q: &H264Quantizer) -> u32 {
    let (qbits, offset) = q.forward_terms(1);
    h264_quantize_u16::<64, { QUANT_MF_8X8_WORDS.1 }>(block, q.quant_mf_8x8_words(), offset, qbits)
}

/// Quantise `coeffs` (length a multiple of `mf16.len()`, which is 16 or 64)
/// in place on eight 16-bit lanes using `umlal` and an all-zero group skip.
#[inline(always)]
fn h264_quantize_u16<const PERIOD: usize, const MAX_MF: u32>(
    coeffs: &mut [i16],
    mf16: &[u16; PERIOD],
    offset: i32,
    qbits: u32,
) -> u32 {
    let len = coeffs.len();
    let data = coeffs.as_mut_ptr();
    // SAFETY: both base pointers refer to the same exclusively borrowed
    // coefficients, and the reused count contract is unchanged.
    unsafe { h264_quantize_u16_into::<PERIOD, MAX_MF, true>(data, data, len, mf16, offset, qbits) }
}

/// The source and destination hold `len` words and are disjoint or identical.
/// Only the complete `PERIOD` groups are written. Counting callers bound
/// the lane totals by `u16::MAX` and select an available NEON table.
#[inline(always)]
unsafe fn h264_quantize_u16_into<const PERIOD: usize, const MAX_MF: u32, const COUNT: bool>(
    source: *const i16,
    output: *mut i16,
    len: usize,
    mf16: &[u16; PERIOD],
    offset: i32,
    qbits: u32,
) -> u32 {
    let offset_u32 = offset as u32;
    let zero_limit = (1u32 << qbits)
        .checked_sub(offset_u32 + 1)
        .map_or(0, |rem| (rem / MAX_MF).min(u32::from(u16::MAX)) as u16);
    // SAFETY: callers validate the input and output spans and NEON availability.
    unsafe {
        let offset_v = vdupq_n_u32(offset_u32);
        let shift = vdupq_n_s32(-(qbits as i32));
        let maximum = vdupq_n_u16(H264_MAX_LEVEL as u16);
        let zero = vdupq_n_s16(0);
        let mut nonzero = vdupq_n_u16(0);
        for block in 0..len / PERIOD {
            for (chunk, m_chunk) in mf16.as_chunks::<QUANT_STEP>().0.iter().enumerate() {
                let i = block * PERIOD + chunk * QUANT_STEP;
                let raw = vld1q_s16(source.add(i));
                let dst = output.add(i);
                let mag = vreinterpretq_u16_s16(vabsq_s16(raw));
                if vmaxvq_u16(mag) <= zero_limit {
                    vst1q_s16(dst, zero);
                    continue;
                }
                let m = vld1q_u16(m_chunk.as_ptr());
                let low = vmlal_u16(offset_v, vget_low_u16(mag), vget_low_u16(m));
                let high = vmlal_high_u16(offset_v, mag, m);
                let narrowed =
                    vqmovn_high_u32(vqmovn_u32(vshlq_u32(low, shift)), vshlq_u32(high, shift));
                let level = vreinterpretq_s16_u16(vminq_u16(narrowed, maximum));
                let sign = vshrq_n_s16::<15>(raw);
                let signed = vsubq_s16(veorq_s16(level, sign), sign);
                vst1q_s16(dst, signed);
                if COUNT {
                    nonzero = vsubq_u16(nonzero, vtstq_s16(signed, signed));
                }
            }
        }
        if COUNT { vaddlvq_u16(nonzero) } else { 0 }
    }
}

#[target_feature(enable = "neon")]
unsafe fn h264_quantize_luma(blocks: &mut [[i16; 16]], q: &H264Quantizer) -> u32 {
    let (qbits, offset) = q.forward_terms(0);
    let mut count = 0u32;
    // Each block contributes twice to each of the kernel's eight u16 counters.
    for batch in blocks.chunks_mut(usize::from(u16::MAX) / 2) {
        count = count.wrapping_add(h264_quantize_u16::<16, { MF_4X4.1 }>(
            batch.as_flattened_mut(),
            &MF_4X4.0[q.rem],
            offset,
            qbits,
        ));
    }
    count
}

#[target_feature(enable = "neon")]
unsafe fn h264_quantize_luma_from(
    input: &[[i16; 16]; 16],
    out: &mut [[i16; 16]; 16],
    q: &H264Quantizer,
) {
    let (qbits, offset) = q.forward_terms(0);
    // SAFETY: both arrays contain 256 coefficients and do not overlap.
    // This caller uses the later scan for counting.
    unsafe {
        h264_quantize_u16_into::<16, { MF_4X4.1 }, false>(
            input.as_flattened().as_ptr(),
            out.as_flattened_mut().as_mut_ptr(),
            256,
            &MF_4X4.0[q.rem],
            offset,
            qbits,
        );
    }
}

/// `generic::h264_forward_quantize_mb` with [`h264_forward_8x8`] and 16-bit
/// NEON [`h264_quantize_u16`].
#[target_feature(enable = "neon")]
unsafe fn h264_forward_quantize_mb(
    residual: &[i16],
    stride: usize,
    zero_mask: u8,
    q: &H264Quantizer,
    out: &mut [[i16; 64]; 4],
) -> [u32; 4] {
    let (qbits, offset) = q.forward_terms(1);
    let mf16 = q.quant_mf_8x8_words();
    let mut counts = [0; 4];
    for (i, block) in out.iter_mut().enumerate() {
        if zero_mask & (1 << i) != 0 {
            block.fill(0);
            continue;
        }
        let start = (i / 2) * 8 * stride + (i % 2) * 8;
        // SAFETY: NEON is enabled; caller covers all four quadrants.
        unsafe { h264_forward_8x8(&residual[start..], stride, block) };
        counts[i] = h264_quantize_u16::<64, { QUANT_MF_8X8_WORDS.1 }>(block, mf16, offset, qbits);
    }
    counts
}

/// `generic::h264_forward_quantize_chroma` using NEON's 16-bit two-block
/// [`h264_forward_4x4`] and 16-bit [`h264_quantize_u16`].
#[target_feature(enable = "neon")]
unsafe fn h264_forward_quantize_chroma(
    residual: &[i16],
    stride: usize,
    q: &H264Quantizer,
    ac: &mut [[i16; 16]; 4],
) -> ([i16; 4], u32) {
    // SAFETY: NEON is enabled; caller covers the 8x8 chroma block.
    unsafe { h264_forward_4x4(residual, stride, 2, ac) };
    h264_quantize_chroma(q, ac)
}

/// Forward transform of an 8x8 pixel pair followed by chroma quantisation.
///
/// # Safety
/// As for [`h264_forward_chroma_pixels`].
#[target_feature(enable = "neon")]
pub(crate) unsafe fn h264_forward_quantize_chroma_pixels(
    src: &nc_common::PlaneView<'_>,
    pred: &nc_common::PlaneView<'_>,
    q: &H264Quantizer,
    ac: &mut [[i16; 16]; 4],
) -> ([i16; 4], u32) {
    // SAFETY: forwarded contract.
    unsafe { h264_forward_chroma_pixels(src, pred, ac) };
    h264_quantize_chroma(q, ac)
}

#[inline]
#[target_feature(enable = "neon")]
fn h264_quantize_chroma(q: &H264Quantizer, ac: &mut [[i16; 16]; 4]) -> ([i16; 4], u32) {
    let c: [i16; 4] = core::array::from_fn(|b| ac[b][0]);
    let mut dc = [
        c[0] + c[1] + c[2] + c[3],
        c[0] - c[1] + c[2] - c[3],
        c[0] + c[1] - c[2] - c[3],
        c[0] - c[1] - c[2] + c[3],
    ];
    let (dc_qbits, dc_offset) = q.forward_terms(1);
    let mf = &QUANT_MF_4X4_POS[q.rem];
    // SAFETY: scalar lane type needs no ISA.
    unsafe {
        super::generic::quantize::<i32, i16>(&mut dc, &mf[..1], dc_offset, dc_qbits, H264_MAX_LEVEL)
    };
    for block in ac.iter_mut() {
        block[0] = 0;
    }
    let (qbits, offset) = q.forward_terms(0);
    let nonzero = h264_quantize_u16::<16, { MF_4X4.1 }>(
        ac.as_flattened_mut(),
        &MF_4X4.0[q.rem],
        offset,
        qbits,
    );
    (dc, nonzero)
}

/// Levels per step: four independent vectors.
const DEQUANT_STEP: usize = 16;

/// HEVC scaling (eq. 8-309, flat lists) with the arithmetic of
/// `generic::hevc_dequantize`, 16 levels per step. The generic 4-lane loop
/// was latency-bound: each step was one serial 9-instruction chain behind
/// four slice bounds checks. The ragged tail uses the generic kernel.
#[target_feature(enable = "neon")]
unsafe fn hevc_dequantize(levels: &[i16], q: &HevcQuantizer, out: &mut [i16]) {
    // SAFETY: the caller's contract is forwarded.
    unsafe { dequantize_levels(levels, q, out) }
}

/// [`hevc_dequantize`] of VVC's 32-bit levels.
#[target_feature(enable = "neon")]
unsafe fn vvc_dequantize(levels: &[i32], q: &HevcQuantizer, out: &mut [i16]) {
    // SAFETY: the caller's contract is forwarded.
    unsafe { dequantize_levels(levels, q, out) }
}

/// The HEVC scaling of levels stored as `L`, 16 per step, the generic
/// kernel on the rest.
#[target_feature(enable = "neon")]
unsafe fn dequantize_levels<L: Lanes + super::generic::Element>(
    levels: &[L],
    q: &HevcQuantizer,
    out: &mut [i16],
) {
    let scaler = HevcScaler::new(q);
    let n = levels.len();
    let (src, _) = levels.as_chunks::<DEQUANT_STEP>();
    let (dst, _) = out[..n].as_chunks_mut::<DEQUANT_STEP>();
    for (s, d) in src.iter().zip(dst) {
        for k in (0..DEQUANT_STEP).step_by(8) {
            // SAFETY: `k + 8 <= 16` values of each chunk.
            unsafe {
                let (low, high) = L::load8(s.as_ptr().add(k));
                vst1q_s16(
                    d.as_mut_ptr().add(k),
                    vcombine_s16(scaler.value(low), scaler.value(high)),
                );
            }
        }
    }
    let done = src.len() * DEQUANT_STEP;
    // SAFETY: NEON is enabled for this function.
    unsafe {
        super::generic::hevc_dequantize::<crate::simd::neon::I32x4, L>(
            &levels[done..],
            q,
            &mut out[done..n],
        );
    }
}

/// Coefficients per step of [`quantize_from`]: one vector of 16-bit lanes.
const QUANT_STEP: usize = 8;

/// HEVC quantisation, `generic::hevc_quantize_from` on eight 16-bit lanes
/// ([`quantize_from`]).
#[target_feature(enable = "neon")]
unsafe fn hevc_quantize_from(coeffs: &[i16], q: &HevcQuantizer, out: &mut [i16]) -> u32 {
    // SAFETY: the caller's contract is forwarded.
    unsafe { quantize_from(coeffs, q, out) }
}

/// [`hevc_quantize_from`] into VVC's 32-bit levels.
#[target_feature(enable = "neon")]
unsafe fn vvc_quantize_from(coeffs: &[i16], q: &HevcQuantizer, out: &mut [i32]) -> u32 {
    // SAFETY: the caller's contract is forwarded.
    unsafe { quantize_from(coeffs, q, out) }
}

/// Levels stored from eight 16-bit lanes.
trait LevelStore: Element {
    /// Store `levels` at `dst`.
    ///
    /// # Safety
    ///
    /// NEON kernels only; `dst` holds eight values.
    unsafe fn store8(dst: &mut [Self; QUANT_STEP], levels: int16x8_t);
}

impl LevelStore for i16 {
    #[inline(always)]
    unsafe fn store8(dst: &mut [Self; QUANT_STEP], levels: int16x8_t) {
        // SAFETY: caller contract.
        unsafe { vst1q_s16(dst.as_mut_ptr(), levels) }
    }
}

impl LevelStore for i32 {
    #[inline(always)]
    unsafe fn store8(dst: &mut [Self; QUANT_STEP], levels: int16x8_t) {
        // SAFETY: caller contract.
        unsafe {
            vst1q_s32(dst.as_mut_ptr(), vmovl_s16(vget_low_s16(levels)));
            vst1q_s32(dst.as_mut_ptr().add(4), vmovl_high_s16(levels));
        }
    }
}

/// `generic::hevc_quantize_from` with the levels in eight 16-bit lanes:
/// `min((|c| · scale + offset) >> qbits, HEVC_MAX_LEVEL)`, signed like `c`.
/// The generic kernel widens each coefficient to 32 bits first, four lanes
/// per vector; here one unsigned widening multiply-add (`umlal`) per half
/// forms the 32-bit numerator straight from the 16-bit magnitude, and the
/// saturating narrow brings the level back to 16 bits.
///
/// Exact: `|c|` as `u16` is exact for every `i16` (`|−32768| = 0x8000`);
/// the scale fits `u16` (quantiser scales are at most 26214) and the offset
/// is below `2^31`, so the numerator, below `2^15 · 2^16 + 2^31 = 2^32`,
/// never wraps; the generic kernel's wrapping 32-bit arithmetic and logical
/// shift give the same value. Narrowing saturates at `u16::MAX` before the
/// `HEVC_MAX_LEVEL` (32767) minimum, so the minimum is unchanged, and a
/// level of at most 32767 negates within `i16`. A quantiser outside these
/// ranges (or with a zero scale), and the ragged tail, take the generic
/// kernel. Jetson `nc-checkasm --bench`, ns per call against the generic
/// kernel: 4x4 18.3 -> 13.7, 8x8 68.1 -> 45.2, 16x16 267 -> 173, 32x32
/// 1068 -> 683 (before the all-zero skip, whose gain depends on the data).
#[target_feature(enable = "neon")]
unsafe fn quantize_from<L: LevelStore>(coeffs: &[i16], q: &HevcQuantizer, out: &mut [L]) -> u32 {
    let n = coeffs.len();
    let (Ok(scale @ 1..), Ok(offset)) = (u16::try_from(q.scale), u32::try_from(q.offset)) else {
        // SAFETY: the caller's contract is forwarded.
        return unsafe { super::generic::hevc_quantize_from::<I32x4, L>(coeffs, q, out) };
    };
    let out = &mut out[..n];
    let (src, _) = coeffs.as_chunks::<QUANT_STEP>();
    let (dst, _) = out.as_chunks_mut::<QUANT_STEP>();
    // SAFETY: NEON is enabled for this function; every load and store is a
    // whole eight-value chunk.
    let vector_nonzero = unsafe {
        let offset = vdupq_n_u32(offset);
        let shift = vdupq_n_s32(-(q.qbits as i32));
        let maximum = vdupq_n_u16(HEVC_MAX_LEVEL as u16);
        // Zero levels per lane (at most n / 8 each, far below 2^16).
        let mut zeros = vdupq_n_u16(0);
        let zero_limit = u16::try_from(q.largest_zero_coefficient()).unwrap_or(u16::MAX);
        for (c, l) in src.iter().zip(dst) {
            let raw = vld1q_s16(c.as_ptr());
            let magnitude = vreinterpretq_u16_s16(vabsq_s16(raw));
            // Eight coefficients at most the largest one that quantises to
            // zero: store zero levels without the products. Exact (the
            // quantiser's own bound); most vectors of coded blocks are zero.
            // Against this kernel without the skip, Jetson HEVC Faster
            // cycles -0.65 / -1.29 / -0.79% (crowd / bodycam / static).
            if vmaxvq_u16(magnitude) <= zero_limit {
                L::store8(l, vdupq_n_s16(0));
                zeros = vaddq_u16(zeros, vdupq_n_u16(1));
                continue;
            }
            let low: uint32x4_t = vmlal_n_u16(offset, vget_low_u16(magnitude), scale);
            let high = vmlal_high_n_u16(offset, magnitude, scale);
            let narrowed =
                vqmovn_high_u32(vqmovn_u32(vshlq_u32(low, shift)), vshlq_u32(high, shift));
            let level = vreinterpretq_s16_u16(vminq_u16(narrowed, maximum));
            let sign = vshrq_n_s16::<15>(raw);
            let level = vsubq_s16(veorq_s16(level, sign), sign);
            L::store8(l, level);
            zeros = vsubq_u16(zeros, vceqzq_s16(level));
        }
        (src.len() * QUANT_STEP) as u32 - vaddlvq_u16(zeros)
    };
    let done = src.len() * QUANT_STEP;
    // SAFETY: NEON is enabled for this function.
    vector_nonzero
        + unsafe {
            super::generic::hevc_quantize_from::<I32x4, L>(&coeffs[done..], q, &mut out[done..])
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
    fn value(&self, level: int32x4_t) -> int16x4_t {
        // SAFETY: NEON kernels only.
        unsafe {
            let level = vminq_s32(vmaxq_s32(level, self.level_min), self.level_max);
            let product = vmulq_s32(level, self.level_scale);
            let scaled = vrshlq_s32(vqshlq_s32(product, self.per), self.bd_shift);
            // Saturating narrowing is the clamp to 16 bits.
            vqmovn_s32(scaled)
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn staged16_bounded(
    residual: &[i16],
    stride: usize,
    limit: u32,
    out: &mut [i16],
    mode: HevcForwardMode,
) -> bool {
    use super::generic::{self as g, HevcFdct16};
    // SAFETY: checked caller slices and this entry enables NEON.
    unsafe {
        if mode.staging == HevcForwardStaging::Exact {
            g::hevc_forward_bounded::<crate::simd::neon::I32x4, HevcFdct16, 16, 4>(
                residual, stride, limit, out, mode,
            )
        } else {
            g::hevc_forward_neon_rows::<HevcFdct16, 16, 4>(residual, stride, limit, out, mode)
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn staged32_bounded(
    residual: &[i16],
    stride: usize,
    limit: u32,
    out: &mut [i16],
    mode: HevcForwardMode,
) -> bool {
    use super::generic::{self as g, HevcFdct32};
    // SAFETY: checked caller slices and this entry enables NEON.
    unsafe {
        if mode.staging == HevcForwardStaging::Exact {
            g::hevc_forward_bounded::<crate::simd::neon::I32x4, HevcFdct32, 32, 5>(
                residual, stride, limit, out, mode,
            )
        } else {
            g::hevc_forward_neon_rows::<HevcFdct32, 32, 5>(residual, stride, limit, out, mode)
        }
    }
}

/// Reconstruct the DCT32 block from the paired packed column passes.
/// # Safety
/// NEON available, coefficient and destination spans cover the block.
#[target_feature(enable = "neon")]
unsafe fn hevc_add_dct32(coeffs: &[i16], extent: (usize, usize), dst: &mut [u8], stride: usize) {
    use core::arch::aarch64::{vqaddq_s16, vqmovun_s16, vst1_u8};

    if extent.0 == 0 || extent.1 == 0 {
        return;
    }
    if extent == (1, 1) {
        super::inverse_add::dc::<I32x4, 32>(coeffs[0], dst, stride);
        return;
    }
    // SAFETY: the dispatcher validated the destination and enabled NEON.
    unsafe {
        super::neon_inverse32::reconstruct_extent::<12, _>(
            coeffs,
            extent,
            dst,
            stride,
            |out, raw| {
                let pred = vreinterpretq_s16_u16(vmovl_u8(vld1_u8(out)));
                vst1_u8(out, vqmovun_s16(vqaddq_s16(raw, pred)));
            },
        );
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
                        (reference.vvc_dequantize)(&levels, &q, &mut expected);
                        vvc_dequantize(&levels, &q, &mut actual);
                    }
                    assert_eq!(actual, expected, "qp {qp} log2 {log2} len {len}");
                    let narrow: Vec<i16> = levels.iter().map(|&l| l as i16).collect();
                    // SAFETY: as above.
                    unsafe {
                        (reference.hevc_dequantize)(&narrow, &q, &mut expected);
                        hevc_dequantize(&narrow, &q, &mut actual);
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
                    (reference.vvc_dequantize)(&levels, &q, &mut expected);
                    vvc_dequantize(&levels, &q, &mut actual);
                }
                assert_eq!(actual, expected, "qp {qp} log2 {log2}");
            }
        }
    }
}
