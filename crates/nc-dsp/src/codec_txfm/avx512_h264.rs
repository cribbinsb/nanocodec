//! Four H.264 4x4 blocks per vector through the shared one-dimensional
//! transform lines. Row-before-column order and the final inverse rounding
//! are preserved. Short batches retain the existing four-lane driver.
use super::generic::{self as g, H264_MAX_LEVEL, H264Fdct4, H264Fdct8Paired, H264Idct4, Line};
use super::{CodecTxfmFns, H264Quantizer, QUANT_MF_4X4_POS};
use crate::simd::{
    I32Lanes,
    avx2::{I32x4, I32x8},
    avx512::{I32x16, WordPairs16},
    packed_pair,
};
use nc_common::PlaneView;

use core::arch::x86_64::{
    __m128i, __m256i, __m512i, _mm_cvtsi32_si128, _mm256_abs_epi16, _mm256_add_epi16,
    _mm256_cmpgt_epu16_mask, _mm256_cmplt_epi16_mask, _mm256_loadu_si256, _mm256_mask_add_epi16,
    _mm256_mask_sub_epi16, _mm256_mulhi_epu16, _mm256_mullo_epi16, _mm256_set1_epi16,
    _mm256_setzero_si256, _mm256_srl_epi16, _mm256_storeu_si256, _mm256_test_epi16_mask,
    _mm512_abs_epi16, _mm512_add_epi16, _mm512_broadcast_i64x4, _mm512_cmpgt_epu16_mask,
    _mm512_cmplt_epi16_mask, _mm512_loadu_si512, _mm512_mask_add_epi16, _mm512_mask_sub_epi16,
    _mm512_mulhi_epu16, _mm512_mullo_epi16, _mm512_set1_epi16, _mm512_setzero_si512,
    _mm512_srl_epi16, _mm512_storeu_si512, _mm512_test_epi16_mask,
};

const MF_4X4_WORDS: [[u16; 16]; 6] = {
    let mut out = [[0u16; 16]; 6];
    let mut r = 0;
    while r < 6 {
        let mut i = 0;
        while i < 16 {
            out[r][i] = QUANT_MF_4X4_POS[r][i] as u16;
            i += 1;
        }
        r += 1;
    }
    out
};

/// Doubled 4x4 multipliers for `qbits == 15` (`qp < 6`), turning `>> 15` into
/// `>> 16` without overflow (`2 * 13107 = 26214 <= i16::MAX`).
const MF_4X4_WORDS_X2: [[u16; 16]; 6] = {
    let mut out = [[0u16; 16]; 6];
    let mut r = 0;
    while r < 6 {
        let mut i = 0;
        while i < 16 {
            out[r][i] = (QUANT_MF_4X4_POS[r][i] * 2) as u16;
            i += 1;
        }
        r += 1;
    }
    out
};

pub(crate) fn install(table: &mut CodecTxfmFns) {
    table.h264_forward_4x4 = forward;
    table.h264_forward_quantize_mb = forward_quantize_mb;
    table.h264_quantize_8x8 = quantize_8x8_words;
    table.h264_quantize_luma = quantize_luma_words;
    table.h264_quantize_luma_from = quantize_luma_from_words;
    table.h264_forward_quantize_chroma = forward_quantize_chroma;
    table.h264_inverse_4x4 = inverse;
    if std::arch::is_x86_feature_detected!("popcnt") {
        table.h264_eliminate_luma_8x8 = super::h264_levels8::icl;
    }
}

/// 32-wide 16-bit H.264 quantisation (`qbits >= 16`).
#[allow(clippy::inline_always, clippy::too_many_arguments)]
#[inline(always)]
unsafe fn quant32_words<const COUNT: bool>(
    src: *const i16,
    dst: *mut i16,
    scale: __m512i,
    rounding: __m512i,
    threshold: __m512i,
    one: __m512i,
    zero: __m512i,
    shift: __m128i,
) -> u32 {
    // SAFETY: caller enables AVX-512F/BW/VL and src/dst cover 32 words.
    unsafe {
        let raw = _mm512_loadu_si512(src.cast());
        let mag = _mm512_abs_epi16(raw);
        let low = _mm512_mullo_epi16(mag, scale);
        let high = _mm512_mulhi_epu16(mag, scale);
        let carry = _mm512_cmpgt_epu16_mask(low, threshold);
        let rounded = _mm512_add_epi16(high, rounding);
        let rounded = _mm512_mask_add_epi16(rounded, carry, rounded, one);
        let mag_out = _mm512_srl_epi16(rounded, shift);
        let neg = _mm512_cmplt_epi16_mask(raw, zero);
        let level = _mm512_mask_sub_epi16(mag_out, neg, zero, mag_out);
        _mm512_storeu_si512(dst.cast(), level);
        if COUNT {
            _mm512_test_epi16_mask(mag_out, mag_out).count_ones()
        } else {
            0
        }
    }
}

/// 16-wide 16-bit H.264 quantisation (`qbits >= 16`) for a single 4x4 block.
#[allow(clippy::inline_always)]
#[inline(always)]
unsafe fn quant16_words(block: &mut [i16; 16], scale: __m256i, offset: i32, shift: __m128i) -> u32 {
    // SAFETY: caller enables AVX-512F/BW/VL and block has 16 words.
    unsafe {
        let rounding = _mm256_set1_epi16((offset >> 16) as i16);
        let threshold = _mm256_set1_epi16(u16::MAX.wrapping_sub(offset as u16) as i16);
        let one = _mm256_set1_epi16(1);
        let zero = _mm256_setzero_si256();
        let raw = _mm256_loadu_si256(block.as_ptr().cast());
        let mag = _mm256_abs_epi16(raw);
        let low = _mm256_mullo_epi16(mag, scale);
        let high = _mm256_mulhi_epu16(mag, scale);
        let carry = _mm256_cmpgt_epu16_mask(low, threshold);
        let rounded = _mm256_add_epi16(high, rounding);
        let rounded = _mm256_mask_add_epi16(rounded, carry, rounded, one);
        let mag_out = _mm256_srl_epi16(rounded, shift);
        let neg = _mm256_cmplt_epi16_mask(raw, zero);
        let level = _mm256_mask_sub_epi16(mag_out, neg, zero, mag_out);
        _mm256_storeu_si256(block.as_mut_ptr().cast(), level);
        _mm256_test_epi16_mask(mag_out, mag_out).count_ones()
    }
}

/// 32-wide 16-bit H.264 8x8 quantisation (two ZMM iterations per block).
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn quantize_8x8_words(block: &mut [i16; 64], q: &H264Quantizer) -> u32 {
    let (qbits, offset) = q.forward_terms(1);
    let shift = _mm_cvtsi32_si128(qbits as i32 - 16);
    let rounding = _mm512_set1_epi16((offset >> 16) as i16);
    let threshold = _mm512_set1_epi16(u16::MAX.wrapping_sub(offset as u16) as i16);
    let one = _mm512_set1_epi16(1);
    let zero = _mm512_setzero_si512();
    let mf = q.quant_mf_8x8_words().as_ptr();
    let ptr = block.as_mut_ptr();
    // SAFETY: block and mf both have 64 words; AVX-512F/BW/VL enabled.
    unsafe {
        let s0 = _mm512_loadu_si512(mf.cast());
        let s1 = _mm512_loadu_si512(mf.add(32).cast());
        let n0 = quant32_words::<true>(ptr, ptr, s0, rounding, threshold, one, zero, shift);
        let n1 = quant32_words::<true>(
            ptr.add(32),
            ptr.add(32),
            s1,
            rounding,
            threshold,
            one,
            zero,
            shift,
        );
        n0 + n1
    }
}

#[allow(clippy::inline_always)]
#[inline(always)]
fn terms_4x4(q: &H264Quantizer) -> (&'static [u16; 16], u32, i32) {
    let (raw_qbits, raw_offset) = q.forward_terms(0);
    if raw_qbits == 15 {
        (&MF_4X4_WORDS_X2[q.rem], 16, raw_offset << 1)
    } else {
        (&MF_4X4_WORDS[q.rem], raw_qbits, raw_offset)
    }
}

/// 32-wide 16-bit H.264 4x4 quantisation in place (two blocks per ZMM).
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn quantize_luma_words(blocks: &mut [[i16; 16]], q: &H264Quantizer) -> u32 {
    let (mf16, qbits, offset) = terms_4x4(q);
    let shift = _mm_cvtsi32_si128(qbits as i32 - 16);
    // SAFETY: mf16 has 16 words; AVX-512F/BW/VL enabled.
    let scale256 = unsafe { _mm256_loadu_si256(mf16.as_ptr().cast()) };
    let scale512 = _mm512_broadcast_i64x4(scale256);
    let rounding = _mm512_set1_epi16((offset >> 16) as i16);
    let threshold = _mm512_set1_epi16(u16::MAX.wrapping_sub(offset as u16) as i16);
    let one = _mm512_set1_epi16(1);
    let zero = _mm512_setzero_si512();
    let mut nonzero = 0u32;
    let (pairs, rem) = blocks.as_chunks_mut::<2>();
    for pair in pairs {
        let ptr = pair.as_flattened_mut().as_mut_ptr();
        // SAFETY: each pair holds 32 contiguous i16 coefficients.
        nonzero += unsafe {
            quant32_words::<true>(ptr, ptr, scale512, rounding, threshold, one, zero, shift)
        };
    }
    if let [last] = rem {
        // SAFETY: last holds 16 i16 coefficients.
        nonzero += unsafe { quant16_words(last, scale256, offset, shift) };
    }
    nonzero
}

/// 32-wide 16-bit H.264 macroblock luma quantisation (8 ZMM iterations, no count).
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn quantize_luma_from_words(
    input: &[[i16; 16]; 16],
    out: &mut [[i16; 16]; 16],
    q: &H264Quantizer,
) {
    let (mf16, qbits, offset) = terms_4x4(q);
    let shift = _mm_cvtsi32_si128(qbits as i32 - 16);
    // SAFETY: mf16 has 16 words; AVX-512F/BW/VL enabled.
    let scale = _mm512_broadcast_i64x4(unsafe { _mm256_loadu_si256(mf16.as_ptr().cast()) });
    let rounding = _mm512_set1_epi16((offset >> 16) as i16);
    let threshold = _mm512_set1_epi16(u16::MAX.wrapping_sub(offset as u16) as i16);
    let one = _mm512_set1_epi16(1);
    let zero = _mm512_setzero_si512();
    let src = input.as_flattened().as_ptr();
    let dst = out.as_flattened_mut().as_mut_ptr();
    for i in 0..8 {
        let off = i * 32;
        // SAFETY: input and out each hold 256 contiguous i16 words.
        unsafe {
            quant32_words::<false>(
                src.add(off),
                dst.add(off),
                scale,
                rounding,
                threshold,
                one,
                zero,
                shift,
            );
        }
    }
}

#[allow(clippy::inline_always)]
#[inline(always)]
unsafe fn quantize_chroma_words(q: &H264Quantizer, ac: &mut [[i16; 16]; 4]) -> ([i16; 4], u32) {
    let c = [ac[0][0], ac[1][0], ac[2][0], ac[3][0]];
    let mut dc = [
        c[0] + c[1] + c[2] + c[3],
        c[0] - c[1] + c[2] - c[3],
        c[0] + c[1] - c[2] - c[3],
        c[0] - c[1] - c[2] + c[3],
    ];
    let (dc_qbits, dc_offset) = q.forward_terms(1);
    let mf = &QUANT_MF_4X4_POS[q.rem];
    // SAFETY: scalar lane type needs no ISA.
    unsafe { g::quantize::<i32, i16>(&mut dc, &mf[..1], dc_offset, dc_qbits, H264_MAX_LEVEL) };
    for block in ac.iter_mut() {
        block[0] = 0;
    }
    let (mf16, qbits, offset) = terms_4x4(q);
    let ptr = ac.as_flattened_mut().as_mut_ptr();
    // SAFETY: caller enables AVX-512F/BW/VL; mf16 has 16 words and ac has 64.
    let nonzero = unsafe {
        let shift = _mm_cvtsi32_si128(qbits as i32 - 16);
        let scale = _mm512_broadcast_i64x4(_mm256_loadu_si256(mf16.as_ptr().cast()));
        let rounding = _mm512_set1_epi16((offset >> 16) as i16);
        let threshold = _mm512_set1_epi16(u16::MAX.wrapping_sub(offset as u16) as i16);
        let one = _mm512_set1_epi16(1);
        let zero = _mm512_setzero_si512();
        let n0 = quant32_words::<true>(ptr, ptr, scale, rounding, threshold, one, zero, shift);
        let n1 = quant32_words::<true>(
            ptr.add(32),
            ptr.add(32),
            scale,
            rounding,
            threshold,
            one,
            zero,
            shift,
        );
        n0 + n1
    };
    (dc, nonzero)
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn forward_quantize_chroma(
    residual: &[i16],
    stride: usize,
    q: &H264Quantizer,
    ac: &mut [[i16; 16]; 4],
) -> ([i16; 4], u32) {
    // SAFETY: caller enables AVX-512F/BW/VL and validates residual footprint.
    unsafe {
        forward(residual, stride, 2, ac);
        quantize_chroma_words(q, ac)
    }
}

/// Transform and quantise the 8x8 pixel difference for chroma coding using
/// 32-wide 16-bit AVX-512 quantisation.
///
/// # Safety
/// AVX-512F/BW/VL (and AVX2) are enabled and both views cover 8x8 pixels.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(crate) unsafe fn h264_forward_quantize_chroma_pixels(
    src: &PlaneView<'_>,
    pred: &PlaneView<'_>,
    q: &H264Quantizer,
    ac: &mut [[i16; 16]; 4],
) -> ([i16; 4], u32) {
    // SAFETY: forwarded view and ISA contract.
    unsafe {
        super::avx2_h264::h264_forward_chroma_pixels(src, pred, ac);
        quantize_chroma_words(q, ac)
    }
}

/// Shared H.264 lines, with four blocks carried in independent sublanes.
#[inline]
fn transform<T: Line<I32x16>>(rows: [I32x16; 4], shift: u32) -> [I32x16; 4] {
    let columns = I32x16::transpose4(rows);
    let mut temp = [I32x16::splat(0); 4];
    T::apply(&columns, &mut temp);
    let rows = I32x16::transpose4(temp);
    T::apply(&rows, &mut temp);
    for row in &mut temp {
        *row = row.round_shift(shift);
    }
    I32x16::transpose_chunks(temp)
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn forward(src: &[i16], stride: usize, blocks_wide: usize, out: &mut [[i16; 16]]) {
    let full = out.len() / 4 * 4;
    for first in (0..full).step_by(4) {
        let mut rows = [I32x16::splat(0); 4];
        for (r, row) in rows.iter_mut().enumerate() {
            if first % blocks_wide + 4 <= blocks_wide {
                let origin = (first / blocks_wide * 4 + r) * stride + first % blocks_wide * 4;
                *row = I32x16::load_i16(&src[origin..]);
            } else {
                let mut values = [0i16; 16];
                for (i, block) in values.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let b = first + i;
                    let origin = (b / blocks_wide * 4 + r) * stride + b % blocks_wide * 4;
                    block.copy_from_slice(&src[origin..origin + 4]);
                }
                *row = I32x16::load_i16(&values);
            }
        }
        for (block, value) in out[first..first + 4]
            .iter_mut()
            .zip(transform::<H264Fdct4>(rows, 0))
        {
            value.store_sat16(block);
        }
    }
    for (index, block) in out[full..].iter_mut().enumerate() {
        let b = full + index;
        let origin = b / blocks_wide * 4 * stride + b % blocks_wide * 4;
        // SAFETY: exactly one validated 4x4 block; AVX2 is available.
        unsafe {
            g::h264_forward_4x4::<I32x4>(&src[origin..], stride, 1, core::slice::from_mut(block));
        }
    }
}

macro_rules! from_coefficients {
    ($name:ident,$line:ty,$shift:literal,$fallback:ident) => {
        #[target_feature(enable = "avx512f,avx512bw,avx512vl")]
        unsafe fn $name(src: &[[i32; 16]], out: &mut [[i32; 16]]) {
            let full = src.len() / 4 * 4;
            for first in (0..full).step_by(4) {
                let mut blocks = [I32x16::splat(0); 4];
                for (i, b) in blocks.iter_mut().enumerate() {
                    *b = I32x16::load(&src[first + i]);
                }
                let rows = I32x16::transpose_chunks(blocks);
                for (block, value) in out[first..first + 4]
                    .iter_mut()
                    .zip(transform::<$line>(rows, $shift))
                {
                    value.store(block);
                }
            }
            // SAFETY: validated remaining blocks; AVX2 is available.
            unsafe {
                g::$fallback::<I32x4>(&src[full..], &mut out[full..]);
            }
        }
    };
}
from_coefficients!(inverse, H264Idct4, 6, h264_inverse_4x4);

/// Run two horizontally adjacent transforms in independent eight-lane halves.
#[allow(
    clippy::inline_always,
    reason = "keep the two transform passes in vector registers"
)]
#[inline(always)]
unsafe fn forward_pair<const VNNI: bool>(residual: *const i16, stride: usize) -> [I32x16; 8] {
    let rows = core::array::from_fn(|r| {
        // SAFETY: the caller validated the eight rows of sixteen samples.
        unsafe { I32x16::load_i16_row(residual.add(r * stride)) }
    });
    let columns = I32x16::transpose8_pair(&rows);
    let mut scratch = [I32x16::splat(0); 8];
    let dot = |low: WordPairs16, high: WordPairs16, [w0, w1, w2, w3]: [i32; 4]| {
        let initial = low.dot(packed_pair(w0 as i16, w1 as i16));
        let weights = packed_pair(w2 as i16, w3 as i16);
        if VNNI {
            // SAFETY: the retained entry enables VNNI and the 8-bit dot fits i32.
            unsafe { high.add_dot_sat_vnni(initial, weights) }
        } else {
            initial.add(high.dot(weights))
        }
    };
    H264Fdct8Paired::apply_with_dot(&columns, &mut scratch, dot);
    let rows = I32x16::transpose8_pair(&scratch);
    H264Fdct8Paired::apply_with_dot(&rows, &mut scratch, dot);
    scratch
}

#[allow(
    clippy::inline_always,
    reason = "keep the transform output and the retention choice in registers"
)]
#[inline(always)]
fn quantize_pair(
    scratch: [I32x16; 8],
    mf: &[[i32; 8]; 8],
    qbits: u32,
    offset: i32,
    mut coefficients: Option<&mut [[i16; 64]; 2]>,
    out: &mut [[i16; 64]; 2],
) -> [u32; 2] {
    let offset = I32x16::splat(offset);
    let (mut left_flags, mut right_flags) = (0u64, 0u64);
    let [left, right] = out;
    for (i, ((raw, multiplier), (l, r))) in scratch
        .into_iter()
        .zip(mf)
        .zip(
            left.as_chunks_mut::<8>()
                .0
                .iter_mut()
                .zip(right.as_chunks_mut::<8>().0),
        )
        .enumerate()
    {
        // The transform matrix's row L1 norm is at most 64. With the
        // final shift by six and |residual| <= 255, the coefficients fit
        // the i16 values the separate forward pass would store. The
        // multipliers are smaller than 2^15 and qbits >= 16, so the
        // resulting levels also fit signed words without clipping.
        let raw = raw.round_shift(6);
        if let Some([left, right]) = &mut coefficients {
            raw.store_two_rows(
                &mut left.as_chunks_mut::<8>().0[i],
                &mut right.as_chunks_mut::<8>().0[i],
            );
        }
        let level = raw
            .abs()
            .mul(I32x16::repeat_eight(multiplier))
            .add(offset)
            .shr_logical(qbits)
            .with_sign_of(raw);
        let flags = level.store_two_rows(l, r);
        left_flags |= u64::from(flags as u8) << (8 * i);
        right_flags |= u64::from(flags >> 8) << (8 * i);
    }
    [left_flags.count_ones(), right_flags.count_ones()]
}

#[inline(never)]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn forward_quantize_pair(
    residual: *const i16,
    stride: usize,
    mf: &[[i32; 8]; 8],
    qbits: u32,
    offset: i32,
    out: &mut [[i16; 64]; 2],
) -> [u32; 2] {
    // SAFETY: the caller covers eight rows of sixteen residual samples.
    let scratch = unsafe { forward_pair::<false>(residual, stride) };
    quantize_pair(scratch, mf, qbits, offset, None, out)
}

#[inline(never)]
#[target_feature(enable = "avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn forward_quantize_retained_pair(
    input: &mut [[i16; 64]; 2],
    mf: &[[i32; 8]; 8],
    qbits: u32,
    offset: i32,
    out: &mut [[i16; 64]; 2],
) -> [u32; 2] {
    // SAFETY: this input holds eight rows of sixteen residual samples.
    // Both transforms finish reading before quantize_pair reuses the input.
    let scratch = unsafe { forward_pair::<true>(input.as_ptr().cast(), 16) };
    quantize_pair(scratch, mf, qbits, offset, Some(input), out)
}

/// Four active 8x8 transforms, preserving the raw coefficients for trellis.
///
/// # Safety
/// Ice Lake features are available. The raster input holds byte residuals.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(crate) unsafe fn forward_quantize_mb_retaining(
    input: &mut [[i16; 64]; 4],
    q: &H264Quantizer,
    out: &mut [[i16; 64]; 4],
) -> [u32; 4] {
    let (qbits, offset) = q.forward_terms(1);
    let mf = q.quant_mf_8x8().as_chunks::<8>().0.try_into().unwrap();
    let ([input_top, input_bottom], _) = input.as_chunks_mut::<2>() else {
        unreachable!("a macroblock holds four transforms")
    };
    let ([out_top, out_bottom], _) = out.as_chunks_mut::<2>() else {
        unreachable!("a macroblock holds four transforms")
    };
    // SAFETY: the arrays cover both pairs and this tier supports the ISA.
    let ([tl, tr], [bl, br]) = unsafe {
        (
            forward_quantize_retained_pair(input_top, mf, qbits, offset, out_top),
            forward_quantize_retained_pair(input_bottom, mf, qbits, offset, out_bottom),
        )
    };
    [tl, tr, bl, br]
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn forward_quantize_mb(
    residual: &[i16],
    stride: usize,
    zero_mask: u8,
    q: &H264Quantizer,
    out: &mut [[i16; 64]; 4],
) -> [u32; 4] {
    if zero_mask != 0 {
        // SAFETY: the tier includes AVX2; the caller covers the macroblock.
        return unsafe {
            g::h264_forward_quantize_mb::<g::LanesForward8x8<I32x8>, I32x8>(
                residual, stride, zero_mask, q, out,
            )
        };
    }
    let (qbits, offset) = q.forward_terms(1);
    let (mf, _) = q.quant_mf_8x8().as_chunks::<8>();
    let mf: &[[i32; 8]; 8] = mf
        .try_into()
        .expect("one quantiser row per coefficient row");
    let ([top, bottom], _) = out.as_chunks_mut::<2>() else {
        unreachable!("a macroblock holds four transforms")
    };
    // SAFETY: the caller covers all four transforms and this tier supports
    // AVX-512F/BW/VL.
    let ([top_left, top_right], [bottom_left, bottom_right]) = unsafe {
        (
            forward_quantize_pair(residual.as_ptr(), stride, mf, qbits, offset, top),
            forward_quantize_pair(
                residual.as_ptr().add(8 * stride),
                stride,
                mf,
                qbits,
                offset,
                bottom,
            ),
        )
    };
    [top_left, top_right, bottom_left, bottom_right]
}
