//! WebAssembly SIMD128 kernels: the generic code on 4 lanes; the HEVC
//! 8/16/32-point inverses multiply 16-bit coefficient pairs and skip
//! trailing zero coefficients (`simd128_inverse`); the staged HEVC forward
//! rows run on 16-bit lanes (`txfm::simd128_forward`); `nonzero_mask` narrows
//! sixteen zero tests to bytes for one `bitmask`; the H.264 4x4 quantisers
//! keep coefficients and levels in words (`WordQuantizer`). This module only exists
//! in builds with SIMD128 enabled, so its kernels need no run-time check.

use super::{H264Quantizer, HevcForwardMode, HevcForwardStaging};
use crate::simd::simd128::I32x4;
use core::arch::wasm32::{
    i8x16_bitmask, i8x16_narrow_i16x8, i16x8_abs, i16x8_eq, i16x8_shr, i16x8_splat, i16x8_sub,
    i32x4_add, i32x4_extadd_pairwise_i16x8, i32x4_extract_lane, i32x4_splat, u16x8_narrow_i32x4,
    u32x4_extmul_high_u16x8, u32x4_extmul_low_u16x8, u32x4_shr, v128, v128_load, v128_store,
    v128_xor,
};

mod wide {
    use crate::simd::simd128::I32x4;
    super::super::generic::codec_txfm_kernels!(; I32x4, I32x4, I32x4);
}

/// The SIMD128 table.
pub(crate) fn codec_txfm_fns() -> super::CodecTxfmFns {
    let mut table = wide::codec_txfm_fns();
    table.vvc_forward_dct = super::vvc_forward_simd::simd128;
    super::simd128_inverse::install(&mut table);
    table.nonzero_mask = nonzero_mask;
    table.h264_scan_mask_4x4 = super::h264_levels::simd128_scan_mask;
    table.h264_eliminate_luma_4x4 = super::h264_levels::simd128;
    table.h264_eliminate_luma_8x8 = super::h264_levels8::simd128;
    table.h264_add_inverse_8x8 = Some(h264_add_inverse_8x8);
    table.h264_add_scaled_8x8 = h264_add_scaled_8x8;
    table.hevc_forward_bounded[2] = staged16_bounded;
    table.hevc_forward_bounded[3] = staged32_bounded;
    table.h264_quantize_luma_from = quantize_luma_from_words;
    table.h264_forward_quantize_chroma = forward_quantize_chroma;
    table
}

/// A 4x4 quantiser of `|c| · mf + offset >> qbits` on words: the products
/// widen to 32 bits (as NEON's `h264_quantize_u16`) and the levels, below
/// `2^15`, narrow back.
#[derive(Clone, Copy)]
struct WordQuantizer {
    offset: v128,
    qbits: u32,
}

impl WordQuantizer {
    fn new(q: &H264Quantizer) -> (Self, &'static [u16; 16]) {
        let (mf16, qbits, offset) = q.words_4x4();
        (
            Self {
                offset: i32x4_splat(offset),
                qbits,
            },
            mf16,
        )
    }

    /// The levels of the eight coefficients at `src` with the multipliers
    /// at `factors`.
    ///
    /// # Safety
    /// Both point at eight readable words.
    #[inline]
    #[target_feature(enable = "simd128")]
    unsafe fn levels(self, src: *const i16, factors: *const u16) -> v128 {
        // SAFETY: the caller's contract.
        let (raw, scale) = unsafe { (v128_load(src.cast()), v128_load(factors.cast())) };
        let magnitude = i16x8_abs(raw);
        let low = u32x4_shr(
            i32x4_add(u32x4_extmul_low_u16x8(magnitude, scale), self.offset),
            self.qbits,
        );
        let high = u32x4_shr(
            i32x4_add(u32x4_extmul_high_u16x8(magnitude, scale), self.offset),
            self.qbits,
        );
        let level = u16x8_narrow_i32x4(low, high);
        let sign = i16x8_shr(raw, 15);
        i16x8_sub(v128_xor(level, sign), sign)
    }
}

/// [`super::generic::h264_forward_quantize_chroma`] with the AC on words.
///
/// # Safety
///
/// Kernel contract (`codec_txfm` module docs).
#[target_feature(enable = "simd128")]
unsafe fn forward_quantize_chroma(
    residual: &[i16],
    stride: usize,
    q: &H264Quantizer,
    ac: &mut [[i16; 16]; 4],
) -> ([i16; 4], u32) {
    // SAFETY: forwarded contract.
    unsafe { super::generic::h264_forward_4x4::<I32x4>(residual, stride, 2, ac) };
    let dc = super::generic::h264_quantize_chroma_dc(q, ac);
    let (quantizer, mf16) = WordQuantizer::new(q);
    let zero = i16x8_splat(0);
    let mut zeros = zero;
    for block in ac.iter_mut() {
        for half in 0..2 {
            let at = 8 * half;
            // SAFETY: eight words of the block and of the multipliers at `at`.
            let level = unsafe { quantizer.levels(block[at..].as_ptr(), mf16[at..].as_ptr()) };
            zeros = i16x8_sub(zeros, i16x8_eq(level, zero));
            // SAFETY: eight writable words of the block.
            unsafe { v128_store(block[at..].as_mut_ptr().cast(), level) };
        }
    }
    let pairs = i32x4_extadd_pairwise_i16x8(zeros);
    let zero_count = i32x4_extract_lane::<0>(pairs)
        + i32x4_extract_lane::<1>(pairs)
        + i32x4_extract_lane::<2>(pairs)
        + i32x4_extract_lane::<3>(pairs);
    (dc, 64 - zero_count as u32)
}

/// A macroblock's sixteen 4x4 blocks quantised on words, keeping `input`.
///
/// # Safety
///
/// Kernel contract (`codec_txfm` module docs).
#[target_feature(enable = "simd128")]
unsafe fn quantize_luma_from_words(
    input: &[[i16; 16]; 16],
    out: &mut [[i16; 16]; 16],
    q: &H264Quantizer,
) {
    let (quantizer, mf16) = WordQuantizer::new(q);
    for (block, levels) in input.iter().zip(out) {
        for half in 0..2 {
            let at = 8 * half;
            // SAFETY: eight words of the block and of the multipliers at `at`.
            let level = unsafe { quantizer.levels(block[at..].as_ptr(), mf16[at..].as_ptr()) };
            // SAFETY: eight writable words of the output block.
            unsafe { v128_store(levels[at..].as_mut_ptr().cast(), level) };
        }
    }
}

unsafe fn h264_add_inverse_8x8(
    levels: &[i16; 64],
    q: &super::H264Quantizer,
    dst: &mut [u8],
    stride: usize,
) {
    use core::arch::wasm32::{i16x8_replace_lane, v128_any_true, v128_or};

    let scale = (q.level_scale_8x8(), q.per as i32 - 6);
    // SAFETY: SIMD128 is enabled. All eight rows are present and the
    // dispatcher checked the strided destination.
    unsafe {
        let has_ac = (levels[1] | levels[8] | levels[9]) != 0 || {
            let levels_ptr = levels.as_ptr();
            let first = i16x8_replace_lane::<0>(v128_load(levels_ptr.cast()), 0);
            let first_pair = v128_or(first, v128_load(levels_ptr.add(8).cast()));
            let second_pair = v128_or(
                v128_load(levels_ptr.add(16).cast()),
                v128_load(levels_ptr.add(24).cast()),
            );
            let third_pair = v128_or(
                v128_load(levels_ptr.add(32).cast()),
                v128_load(levels_ptr.add(40).cast()),
            );
            let last_pair = v128_or(
                v128_load(levels_ptr.add(48).cast()),
                v128_load(levels_ptr.add(56).cast()),
            );
            v128_any_true(v128_or(
                v128_or(first_pair, second_pair),
                v128_or(third_pair, last_pair),
            ))
        };
        super::h264_inverse8::add_inverse_8x8_lanes::<crate::simd::simd128::I16x8>(
            levels, scale, has_ac, dst, stride,
        );
    }
}

/// The H.264 8x8 decoder inverse in eight 16-bit lanes (`h264_inverse8`).
///
/// # Safety
///
/// Kernel contract (`codec_txfm` module docs).
unsafe fn h264_add_scaled_8x8(coeffs: &[i16; 64], dst: &mut [u8], stride: usize) {
    // SAFETY: SIMD128 (a build-time feature) is available here; the caller's contract is forwarded.
    unsafe {
        super::h264_inverse8::add_scaled_8x8_lanes::<crate::simd::simd128::I16x8>(
            coeffs, dst, stride,
        );
    }
}

/// The 16-point bounded forward: staged modes take the 16-bit packed rows
/// (`txfm::simd128_forward`), the exact one the generic 4-lane driver.
///
/// # Safety
///
/// Kernel contract (`codec_txfm` module docs).
unsafe fn staged16_bounded(
    residual: &[i16],
    stride: usize,
    limit: u32,
    out: &mut [i16],
    mode: HevcForwardMode,
) -> bool {
    use super::generic::{self as g, HevcFdct16};
    // SAFETY: the caller's contract is forwarded.
    unsafe {
        if mode.staging == HevcForwardStaging::Exact {
            g::hevc_forward_bounded::<I32x4, HevcFdct16, 16, 4>(residual, stride, limit, out, mode)
        } else {
            g::hevc_forward_simd128_rows::<HevcFdct16, 16, 4>(residual, stride, limit, out, mode)
        }
    }
}

/// The 32-point bounded forward, as [`staged16_bounded`].
///
/// # Safety
///
/// Kernel contract (`codec_txfm` module docs).
unsafe fn staged32_bounded(
    residual: &[i16],
    stride: usize,
    limit: u32,
    out: &mut [i16],
    mode: HevcForwardMode,
) -> bool {
    use super::generic::{self as g, HevcFdct32};
    // SAFETY: the caller's contract is forwarded.
    unsafe {
        if mode.staging == HevcForwardStaging::Exact {
            g::hevc_forward_bounded::<I32x4, HevcFdct32, 32, 5>(residual, stride, limit, out, mode)
        } else {
            g::hevc_forward_simd128_rows::<HevcFdct32, 32, 5>(residual, stride, limit, out, mode)
        }
    }
}

/// Levels tested per `bitmask`.
const MASK_GROUP: usize = 16;

/// `generic::nonzero_mask`: sixteen levels at a time (two 128-bit loads)
/// are compared with zero; the all-ones/all-zeros lane results survive the
/// saturating narrow to bytes unchanged, and `i8x16.bitmask` gathers their
/// signs (the scalar fold costs about four instructions per level).
///
/// # Safety
///
/// Kernel contract (`codec_txfm` module docs).
#[target_feature(enable = "simd128")]
unsafe fn nonzero_mask(levels: &[i16]) -> u64 {
    let (groups, rest) = levels.as_chunks::<MASK_GROUP>();
    let zero = i16x8_splat(0);
    let mut zeros = 0;
    for (g, group) in groups.iter().enumerate() {
        // SAFETY: each half of `group` holds 8 levels.
        let [low, high] = unsafe {
            [
                v128_load(group[0..].as_ptr().cast()),
                v128_load(group[8..].as_ptr().cast()),
            ]
        }
        .map(|v| i16x8_eq(v, zero));
        let bytes = i8x16_narrow_i16x8(low, high);
        zeros |= u64::from(i8x16_bitmask(bytes)) << (MASK_GROUP * g);
    }
    let whole = MASK_GROUP * groups.len();
    let mut mask = !zeros;
    if whole < u64::BITS as usize {
        mask &= (1 << whole) - 1;
        mask |= super::generic::nonzero_mask(rest) << whole;
    }
    mask
}
