//! Shared NEON (dot-product) AV1 and HEVC/VVC eight-tap prediction, at final
//! 8-bit precision (`put`) and at compound precision (`prep`), in the
//! structure of dav1d's `put_8tap` / `prep_8tap` (`src/arm/64/mc.S` and
//! `mc_dotprod.S`, BSD-2-Clause, Copyright (c) 2018/2024, `VideoLAN`, dav1d
//! authors, Janne Grunau, Martin Storsjo and Arm Limited; see `THIRD_PARTY.md`),
//! reimplemented: the horizontal pass is
//! signed dot products of bias-flipped pixels ([`DotFilter`]); V-only uses
//! transposed bytes and SDOT, while HV accumulates horizontal i16 rows into
//! i32 vertical sums. Rounding biases are folded into H-only accumulators.
//!
//! Halved taps (module `mc` docs). With `t = (sum + 2) >> 2` the
//! horizontal-pass rounding, the outputs are:
//!
//! | Pass | put (8-bit, clipped) | prep (compound, 16-bit) |
//! |---|---|---|
//! | horizontal only | `(t + 8) >> 4` | `t` |
//! | vertical only | `(sum + 32) >> 6` | `(sum + 2) >> 2` |
//! | both | `(Σ t·tap + 512) >> 10` | `(Σ t·tap + 32) >> 6` |
//! | neither | the sample | the sample `<< 4` |
//!
//! Families whose outer taps are zero filter six vertical taps from one row
//! down; the horizontal dot products always span all eight taps (zeros
//! included), so they read the same window. Installed only after runtime
//! dot-product detection.
//!
//! HEVC/VVC use full signed-byte taps, unrounded horizontal intermediates,
//! and six/twelve-bit output shifts in these same loops.
//!
//! Kernel contract: see the `mc` module docs.

mod horizontal_dot;
use super::horizontal_i8mm;
mod vertical_dot;

use super::neon_dotprod::{DOT_PIXEL_BIAS, DotFilter, GATHER, dot_lane, unsigned_dot_lane};
use super::{
    AV1_POSITIONS, AnyTaps, Av1Family, Av1MixedFns, ConvolveFn, OuterTaps, PrepFn, SeparableTaps,
    TAP_CENTRE, TAPS, TapPair, halved, slide,
};
use core::arch::aarch64::{
    int16x8_t, int32x4_t, vcombine_s16, vdupq_n_s16, vdupq_n_s32, vget_high_s16, vget_lane_u32,
    vget_low_s16, vmlal_n_s16, vqmovun_s16, vreinterpret_u32_u8, vrshrn_n_s32, vrshrq_n_s16,
    vshrn_n_s32, vshrq_n_s16, vst1_s16, vst1_u8, vst1q_s16, vsubq_s16,
};

/// Lanes of one 16-bit vector.
const LANES: usize = 8;

/// The `put` kernels of family `F` by width class (4 to 64).
pub(crate) fn put_fns<F: Av1Family>() -> [ConvolveFn; 5] {
    [
        put_short::<F, false>,
        put::<F, 8>,
        put::<F, 16>,
        put::<F, 32>,
        put::<F, 64>,
    ]
}

/// The `prep` kernels of family `F` by width class (4 to 64).
pub(crate) fn prep_fns<F: Av1Family>() -> [PrepFn; 5] {
    [
        prep_short::<F, false>,
        prep::<F, 8>,
        prep::<F, 16>,
        prep::<F, 32>,
        prep::<F, 64>,
    ]
}

/// Six-tap families use I8MM on horizontal rows and byte-only vertical passes.
pub(super) fn i8mm_fns<F: Av1Family>() -> ([ConvolveFn; 5], [PrepFn; 5]) {
    debug_assert!(F::OUTER_ZERO);
    (
        [
            put_short::<F, true>,
            put_i8mm::<F, 8>,
            put_i8mm::<F, 16>,
            put_i8mm::<F, 32>,
            put_i8mm::<F, 64>,
        ],
        [
            prep_short::<F, true>,
            prep_i8mm::<F, 8>,
            prep_i8mm::<F, 16>,
            prep_i8mm::<F, 32>,
            prep_i8mm::<F, 64>,
        ],
    )
}

/// Where one pass's vectors of up to 8 outputs go.
trait Output {
    /// Pixel sign bias and the complete H-only rounding, as in dav1d.
    const HORIZONTAL_BIAS: i32;
    /// Validate the complete output once before pointer-based row stores.
    fn check(&self, width: usize, height: usize);
    /// The horizontal dot sum including its pixel and rounding biases.
    unsafe fn horizontal(&mut self, row: usize, col: usize, t: int16x8_t);
    /// The vertical-only rounding carried in the four-wide dot accumulators.
    const VERTICAL_PAIR_BIAS: i32;
    /// Two four-wide rows, packed after adding the rounding bias.
    unsafe fn short_pair(&mut self, row: usize, sum: int16x8_t);
    /// The unrounded sum of a vertical-only filter.
    unsafe fn vertical(&mut self, row: usize, col: usize, sum: int16x8_t);
    /// The vertical accumulators (outputs 0..4, 4..8) of a 2-D filter.
    unsafe fn both(&mut self, row: usize, col: usize, low: int32x4_t, high: int32x4_t);
    /// AV1 two-axis output with eight valid columns.
    #[inline]
    unsafe fn both_unit_ends(&mut self, row: usize, col: usize, low: int32x4_t, high: int32x4_t) {
        // SAFETY: the same complete output footprint applies.
        unsafe { self.both(row, col, low, high) };
    }
    /// Two adjacent rows of width-four two-axis accumulators.
    unsafe fn both_pair(&mut self, row: usize, first: int32x4_t, second: int32x4_t);
}

/// Final 8-bit samples.
struct Put<'a, const W: usize, const AV1: bool = true> {
    dst: &'a mut [u8],
    stride: usize,
}

impl<const W: usize, const AV1: bool> Put<'_, W, AV1> {
    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn store(&mut self, row: usize, col: usize, words: int16x8_t) {
        let bytes = vqmovun_s16(words);
        // SAFETY: Output::check validated every row and its W samples.
        unsafe {
            let out = self.dst.as_mut_ptr().add(row * self.stride + col);
            if W == 4 {
                out.cast::<u32>()
                    .write_unaligned(vget_lane_u32::<0>(vreinterpret_u32_u8(bytes)));
            } else {
                vst1_u8(out, bytes);
            }
        }
    }

    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn store_byte_pair(&mut self, row: usize, bytes: core::arch::aarch64::uint8x8_t) {
        let bytes = vreinterpret_u32_u8(bytes);
        // SAFETY: the short filter validated these two four-byte rows.
        unsafe {
            let dst = self.dst.as_mut_ptr().add(row * self.stride);
            dst.cast::<u32>().write_unaligned(vget_lane_u32::<0>(bytes));
            dst.add(self.stride)
                .cast::<u32>()
                .write_unaligned(vget_lane_u32::<1>(bytes));
        }
    }
}

impl<const W: usize, const AV1: bool> Output for Put<'_, W, AV1> {
    const HORIZONTAL_BIAS: i32 = DOT_PIXEL_BIAS + if AV1 { 34 } else { 32 };
    const VERTICAL_PAIR_BIAS: i32 = 32;
    #[inline]
    fn check(&self, width: usize, height: usize) {
        assert!(
            crate::block_copy::covers_rect(self.dst.len(), self.stride, width, height),
            "prediction output too small"
        );
    }

    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn horizontal(&mut self, row: usize, col: usize, t: int16x8_t) {
        // SAFETY: forwarded from the caller.
        unsafe { self.store(row, col, vshrq_n_s16::<6>(t)) };
    }
    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn short_pair(&mut self, row: usize, sum: int16x8_t) {
        use core::arch::aarch64::vqshrun_n_s16;
        // SAFETY: forwarded from the narrow filter.
        unsafe { self.store_byte_pair(row, vqshrun_n_s16::<6>(sum)) }
    }

    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn both_pair(&mut self, row: usize, first: int32x4_t, second: int32x4_t) {
        let words = if AV1 {
            vcombine_s16(vrshrn_n_s32::<10>(first), vrshrn_n_s32::<10>(second))
        } else {
            vcombine_s16(vrshrn_n_s32::<12>(first), vrshrn_n_s32::<12>(second))
        };
        // SAFETY: forwarded from the narrow filter.
        unsafe { self.store_byte_pair(row, vqmovun_s16(words)) }
    }

    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn vertical(&mut self, row: usize, col: usize, sum: int16x8_t) {
        // SAFETY: forwarded from the caller.
        unsafe { self.store(row, col, vrshrq_n_s16::<6>(sum)) };
    }
    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn both(&mut self, row: usize, col: usize, low: int32x4_t, high: int32x4_t) {
        let words = if AV1 {
            vcombine_s16(vrshrn_n_s32::<10>(low), vrshrn_n_s32::<10>(high))
        } else {
            vcombine_s16(vrshrn_n_s32::<12>(low), vrshrn_n_s32::<12>(high))
        };
        // SAFETY: forwarded from the caller.
        unsafe { self.store(row, col, words) };
    }

    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn both_unit_ends(&mut self, row: usize, col: usize, low: int32x4_t, high: int32x4_t) {
        use core::arch::aarch64::{
            uint8x16x2_t, vld1q_u8, vqrshrun_n_s16, vqtbl2q_u8, vreinterpretq_s16_u8,
            vreinterpretq_u8_s32,
        };

        // dav1d 1.5.4 mc_dotprod.S packs bits 8..23 before the remaining
        // two-bit rounding. The AV1 byte sum fits signed 24 bits.
        const PACK: [u8; 16] = [1, 2, 5, 6, 9, 10, 13, 14, 17, 18, 21, 22, 25, 26, 29, 30];

        debug_assert!(AV1 && W >= LANES);
        let pair = uint8x16x2_t(vreinterpretq_u8_s32(low), vreinterpretq_u8_s32(high));
        // SAFETY: the two-axis driver validated these eight output columns.
        unsafe {
            let packed = vqtbl2q_u8(pair, vld1q_u8(PACK.as_ptr()));
            let bytes = vqrshrun_n_s16::<2>(vreinterpretq_s16_u8(packed));
            vst1_u8(self.dst.as_mut_ptr().add(row * self.stride + col), bytes);
        }
    }
}

/// Compound-precision samples.
struct Prep<'a, const W: usize, const AV1: bool = true> {
    dst: &'a mut [i16],
    stride: usize,
}

impl<const W: usize, const AV1: bool> Prep<'_, W, AV1> {
    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn store(&mut self, row: usize, col: usize, words: int16x8_t) {
        // SAFETY: Output::check validated every row and its W words.
        unsafe {
            let out = self.dst.as_mut_ptr().add(row * self.stride + col);
            if W == 4 {
                vst1_s16(out, vget_low_s16(words));
            } else {
                vst1q_s16(out, words);
            }
        }
    }

    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn store_word_pair(&mut self, row: usize, words: int16x8_t) {
        // SAFETY: the short filter validated these two four-word rows.
        unsafe {
            let dst = self.dst.as_mut_ptr().add(row * self.stride);
            if self.stride == 4 {
                vst1q_s16(dst, words);
            } else {
                vst1_s16(dst, vget_low_s16(words));
                vst1_s16(dst.add(self.stride), vget_high_s16(words));
            }
        }
    }
}

impl<const W: usize, const AV1: bool> Output for Prep<'_, W, AV1> {
    const HORIZONTAL_BIAS: i32 = if AV1 { DOT_PIXEL_BIAS + 2 } else { 0 };
    const VERTICAL_PAIR_BIAS: i32 = 2;
    #[inline]
    fn check(&self, width: usize, height: usize) {
        assert!(
            crate::block_copy::covers_rect(self.dst.len(), self.stride, width, height),
            "prediction output too small"
        );
    }

    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn horizontal(&mut self, row: usize, col: usize, t: int16x8_t) {
        // SAFETY: forwarded from the caller.
        unsafe { self.store(row, col, if AV1 { vshrq_n_s16::<2>(t) } else { t }) };
    }
    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn short_pair(&mut self, row: usize, sum: int16x8_t) {
        let words = if AV1 { vshrq_n_s16::<2>(sum) } else { sum };
        // SAFETY: forwarded from the narrow filter.
        unsafe { self.store_word_pair(row, words) }
    }

    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn both_pair(&mut self, row: usize, first: int32x4_t, second: int32x4_t) {
        let words = if AV1 {
            vcombine_s16(vrshrn_n_s32::<6>(first), vrshrn_n_s32::<6>(second))
        } else {
            vsubq_s16(
                vcombine_s16(vshrn_n_s32::<6>(first), vshrn_n_s32::<6>(second)),
                vdupq_n_s16(super::HEVC_PREP_OFFSET),
            )
        };
        // SAFETY: forwarded from the narrow filter.
        unsafe { self.store_word_pair(row, words) }
    }

    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn vertical(&mut self, row: usize, col: usize, sum: int16x8_t) {
        // SAFETY: forwarded from the caller.
        unsafe {
            self.store(
                row,
                col,
                if AV1 {
                    vrshrq_n_s16::<2>(sum)
                } else {
                    vsubq_s16(sum, vdupq_n_s16(super::HEVC_PREP_OFFSET))
                },
            );
        };
    }
    #[inline]
    #[target_feature(enable = "neon,dotprod")]
    unsafe fn both(&mut self, row: usize, col: usize, low: int32x4_t, high: int32x4_t) {
        let words = if AV1 {
            vcombine_s16(vrshrn_n_s32::<6>(low), vrshrn_n_s32::<6>(high))
        } else {
            vsubq_s16(
                vcombine_s16(vshrn_n_s32::<6>(low), vshrn_n_s32::<6>(high)),
                vdupq_n_s16(super::HEVC_PREP_OFFSET),
            )
        };
        // SAFETY: forwarded from the caller.
        unsafe { self.store(row, col, words) };
    }
}

/// The mixed-family kernels (`mc::Av1MixedFn`) by width class (4 to 64).
pub(crate) fn mixed_fns() -> Av1MixedFns {
    Av1MixedFns {
        put: [
            put_mixed::<4>,
            put_mixed::<8>,
            put_mixed::<16>,
            put_mixed::<32>,
            put_mixed::<64>,
        ],
        prep: [
            prep_mixed::<4>,
            prep_mixed::<8>,
            prep_mixed::<16>,
            prep_mixed::<32>,
            prep_mixed::<64>,
        ],
    }
}

#[target_feature(enable = "neon,dotprod")]
unsafe fn put<F: Av1Family, const W: usize>(
    src: &[u8],
    ss: usize,
    dst: &mut [u8],
    ds: usize,
    h: usize,
    fx: usize,
    fy: usize,
) {
    if (fx, fy) == (0, 0) {
        // SAFETY: Dsp validated the tap window and output; NEON is enabled.
        unsafe {
            crate::block_copy::neon::copy::<false>(
                &src[TAP_CENTRE * (ss + 1)..],
                ss,
                dst,
                ds,
                W,
                h,
            );
        };
        return;
    }
    let mut out = Put::<W> { dst, stride: ds };
    let taps = || (F::taps(W, fx), F::taps(h, fy));
    // SAFETY: dotprod is enabled; the window contract is the caller's.
    unsafe { filter::<W, _, F, true>(src, ss, h, (fx, fy), taps, &mut out) };
}

#[target_feature(enable = "neon,dotprod")]
unsafe fn prep<F: Av1Family, const W: usize>(
    src: &[u8],
    ss: usize,
    dst: &mut [i16],
    ds: usize,
    h: usize,
    fx: usize,
    fy: usize,
) {
    if (fx, fy) == (0, 0) {
        // SAFETY: the caller checked complete source/output footprints; NEON is enabled.
        unsafe {
            crate::block_copy::neon::prep_unbiased(
                &src[TAP_CENTRE * (ss + 1)..],
                ss,
                dst,
                ds,
                (W, h),
            );
        };
        return;
    }
    let mut out = Prep::<W> { dst, stride: ds };
    let taps = || (F::taps(W, fx), F::taps(h, fy));
    // SAFETY: dotprod is enabled; the window contract is the caller's.
    unsafe { filter::<W, _, F, true>(src, ss, h, (fx, fy), taps, &mut out) };
}

#[target_feature(enable = "neon,dotprod,i8mm")]
unsafe fn put_i8mm<F: Av1Family, const W: usize>(
    src: &[u8],
    ss: usize,
    dst: &mut [u8],
    ds: usize,
    h: usize,
    fx: usize,
    fy: usize,
) {
    // SAFETY: the table requires I8MM and the caller supplies complete footprints.
    unsafe {
        if (fx, fy) == (0, 0) {
            put::<F, W>(src, ss, dst, ds, h, fx, fy);
        } else {
            let mut out = Put::<W> { dst, stride: ds };
            filter_i8mm::<F, W, _>(src, ss, h, (fx, fy), &mut out);
        }
    }
}

#[target_feature(enable = "neon,dotprod,i8mm")]
unsafe fn prep_i8mm<F: Av1Family, const W: usize>(
    src: &[u8],
    ss: usize,
    dst: &mut [i16],
    ds: usize,
    h: usize,
    fx: usize,
    fy: usize,
) {
    // SAFETY: the table requires I8MM and the caller supplies complete footprints.
    unsafe {
        if (fx, fy) == (0, 0) {
            prep::<F, W>(src, ss, dst, ds, h, fx, fy);
        } else {
            let mut out = Prep::<W> { dst, stride: ds };
            filter_i8mm::<F, W, _>(src, ss, h, (fx, fy), &mut out);
        }
    }
}

/// # Safety
/// The dispatch table checked the ISA. Prediction views or sample-buffer
/// validation cover the source window, output and fractional positions.
#[target_feature(enable = "neon,dotprod")]
pub(super) unsafe fn put_short<F: Av1Family, const I8MM: bool>(
    src: &[u8],
    ss: usize,
    dst: &mut [u8],
    ds: usize,
    h: usize,
    fx: usize,
    fy: usize,
) {
    let mut output = Put::<4> {
        dst: &mut *dst,
        stride: ds,
    };
    // SAFETY: both routes receive the same checked table inputs.
    unsafe {
        if !filter_short::<F, _, I8MM>((src, ss), h, (fx, fy), &mut output) {
            put::<F, 4>(src, ss, dst, ds, h, fx, fy);
        }
    }
}

/// # Safety
/// As for `put_short`, with an i16 destination.
#[target_feature(enable = "neon,dotprod")]
pub(super) unsafe fn prep_short<F: Av1Family, const I8MM: bool>(
    src: &[u8],
    ss: usize,
    dst: &mut [i16],
    ds: usize,
    h: usize,
    fx: usize,
    fy: usize,
) {
    let mut output = Prep::<4> {
        dst: &mut *dst,
        stride: ds,
    };
    // SAFETY: both routes receive the same checked table inputs.
    unsafe {
        if !filter_short::<F, _, I8MM>((src, ss), h, (fx, fy), &mut output) {
            prep::<F, 4>(src, ss, dst, ds, h, fx, fy);
        }
    }
}

#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn filter_short<F: Av1Family, O: Output, const I8MM: bool>(
    (src, ss): (&[u8], usize),
    h: usize,
    (fx, fy): (usize, usize),
    out: &mut O,
) -> bool {
    // SAFETY: the dispatch caller checked the complete width-four footprints.
    unsafe {
        if fy == 0 && (1..AV1_POSITIONS).contains(&fx) && h != 0 && h.is_multiple_of(2) {
            horizontal_short_dot::<O, I8MM>(src, ss, h, F::taps(4, fx), out);
        } else if fx == 0 && (1..AV1_POSITIONS).contains(&fy) && h >= 4 && h.is_multiple_of(2) {
            vertical_short_dot::<O, I8MM>(src, ss, h, F::taps(h, fy), out);
        } else if (h == 4 || h >= 8 && h.is_multiple_of(2))
            && (1..AV1_POSITIONS).contains(&fx)
            && (1..AV1_POSITIONS).contains(&fy)
        {
            let taps = (F::taps(4, fx), F::taps(h, fy));
            if h == 4 {
                both_short_4x4::<O, I8MM>(src, ss, taps, out);
            } else if F::OUTER_ZERO {
                both_short_tall::<O, I8MM, 6>(src, ss, h, taps, out);
            } else {
                both_short_tall::<O, I8MM, 8>(src, ss, h, taps, out);
            }
        } else {
            return false;
        }
    }
    true
}

#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn vertical_short_dot<O: Output, const I8MM: bool>(
    src: &[u8],
    ss: usize,
    h: usize,
    taps: &[i16; 8],
    out: &mut O,
) {
    #[cfg(debug_assertions)]
    {
        check_window::<4>(src, ss, h);
        out.check(4, h);
    }
    // SAFETY: the checked source and destination cover all rows. Height is
    // even and at least four; four-row filters use the short coefficient set.
    unsafe {
        if h == 4 {
            vertical_dot::short_4x4::<O, I8MM>(src.as_ptr(), ss, taps, out);
        } else {
            vertical_dot::paired_4x_n::<O, I8MM>(src.as_ptr(), ss, h, taps, out);
        }
    }
}

/// dav1d's packed four-wide horizontal dot schedule. I8MM consumes the
/// unsigned source directly. SDOT restores the 128×64 pixel bias.
#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn horizontal_short_dot<O: Output, const I8MM: bool>(
    src: &[u8],
    ss: usize,
    h: usize,
    taps: &[i16; 8],
    out: &mut O,
) {
    use core::arch::aarch64::{vld1q_u8, vreinterpretq_s16_s32, vuzp1q_s16};
    #[cfg(debug_assertions)]
    {
        check_window::<4>(src, ss, h);
        out.check(4, h);
    }
    // SAFETY: the eight-byte inputs and both output rows were checked.
    // The caller supplies dotprod and, when selected, I8MM.
    unsafe {
        let taps = short_dot_taps(taps);
        let gather = vld1q_u8(GATHER[0].as_ptr());
        let bias = if I8MM {
            O::HORIZONTAL_BIAS - DOT_PIXEL_BIAS
        } else {
            O::HORIZONTAL_BIAS
        };
        let sum = vdupq_n_s32(bias);
        let first = src.as_ptr().add(TAP_CENTRE * ss + 2);
        for row in (0..h).step_by(2) {
            let source = first.add(row * ss);
            let a = short_dot4::<I8MM>(source, gather, sum, taps);
            let b = short_dot4::<I8MM>(source.add(ss), gather, sum, taps);
            let both = vuzp1q_s16(vreinterpretq_s16_s32(a), vreinterpretq_s16_s32(b));
            out.short_pair(row, both);
        }
    }
}

/// Four-wide two-axis filter from dav1d 1.5.4's `mc_dotprod.S`
/// (BSD-2-Clause). Keep the seven short horizontal rows in registers
/// for the vertical widening multiplies.
#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn both_short_4x4<O: Output, const I8MM: bool>(
    src: &[u8],
    ss: usize,
    (fx, fy): TapPair<'_>,
    out: &mut O,
) {
    use core::arch::aarch64::{
        int16x4_t, vld1_s16, vld1q_u8, vmlal_lane_s16, vmull_lane_s16, vshr_n_s16,
    };
    #[cfg(debug_assertions)]
    {
        check_window::<4>(src, ss, 4);
        out.check(4, 4);
    }
    // SAFETY: the table caller checked the source/output and enables the ISA.
    // The short horizontal and vertical kernels use only the middle four taps.
    unsafe {
        let origin = src.as_ptr().add(2 * ss + 2);
        let taps = short_dot_taps(fx);
        let gather = vld1q_u8(GATHER[0].as_ptr());
        let rounding = vdupq_n_s32(if I8MM { 2 } else { DOT_PIXEL_BIAS + 2 });
        let horizontal: [int16x4_t; 7] = std::array::from_fn(|r| {
            let sum = short_dot4::<I8MM>(origin.add(r * ss), gather, rounding, taps);
            vshrn_n_s32::<2>(sum)
        });
        let coeff = vshr_n_s16::<1>(vld1_s16(fy.as_ptr().add(2)));
        for r in 0..4 {
            let sum = vmull_lane_s16::<0>(horizontal[r], coeff);
            let sum = vmlal_lane_s16::<1>(sum, horizontal[r + 1], coeff);
            let sum = vmlal_lane_s16::<2>(sum, horizontal[r + 2], coeff);
            let sum = vmlal_lane_s16::<3>(sum, horizontal[r + 3], coeff);
            out.both(r, 0, sum, vdupq_n_s32(0));
        }
    }
}

#[inline(always)]
unsafe fn tall_vertical_sum<const N: usize>(
    rows: &[core::arch::aarch64::int16x4_t; N],
    low: core::arch::aarch64::int16x4_t,
    high: core::arch::aarch64::int16x4_t,
) -> int32x4_t {
    use core::arch::aarch64::{vmlal_lane_s16, vmull_lane_s16};
    // SAFETY: the caller enables NEON and supplies six or eight rows.
    unsafe {
        let sum = vmull_lane_s16::<0>(rows[0], low);
        let sum = vmlal_lane_s16::<1>(sum, rows[1], low);
        let sum = vmlal_lane_s16::<2>(sum, rows[2], low);
        let sum = vmlal_lane_s16::<3>(sum, rows[3], low);
        let sum = vmlal_lane_s16::<0>(sum, rows[4], high);
        let sum = vmlal_lane_s16::<1>(sum, rows[5], high);
        if N == 8 {
            let sum = vmlal_lane_s16::<2>(sum, rows[6], high);
            vmlal_lane_s16::<3>(sum, rows[7], high)
        } else {
            sum
        }
    }
}

/// dav1d's width-four horizontal dots with six or eight live vertical
/// rows. The last call leaves the unused bottom padding unread.
#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn both_short_tall<O: Output, const I8MM: bool, const N: usize>(
    src: &[u8],
    ss: usize,
    h: usize,
    (fx, fy): TapPair<'_>,
    out: &mut O,
) {
    use core::arch::aarch64::{int16x4_t, vextq_s16, vld1q_s16, vld1q_u8, vshrq_n_s16};
    const { assert!(N == 6 || N == 8) };
    #[cfg(debug_assertions)]
    {
        check_window::<4>(src, ss, h);
        out.check(4, h);
    }
    // SAFETY: the table caller validated all source/output rows and the ISA.
    // Each dot reads eight bytes from an eleven-byte source row.
    unsafe {
        let origin = src.as_ptr().add(((TAPS - N) / 2) * ss + 2);
        let taps = short_dot_taps(fx);
        let gather = vld1q_u8(GATHER[0].as_ptr());
        let rounding = vdupq_n_s32(if I8MM { 2 } else { DOT_PIXEL_BIAS + 2 });
        let load_row = |r| {
            let sum = short_dot4::<I8MM>(origin.add(r * ss), gather, rounding, taps);
            vshrn_n_s32::<2>(sum)
        };
        let mut horizontal: [int16x4_t; N] = std::array::from_fn(load_row);
        let coeff = vshrq_n_s16::<1>(vld1q_s16(fy.as_ptr()));
        let coeff = if N == 6 {
            vextq_s16::<1>(coeff, coeff)
        } else {
            coeff
        };
        let low = vget_low_s16(coeff);
        let high = vget_high_s16(coeff);
        for row in (0..h).step_by(2) {
            let first = tall_vertical_sum(&horizontal, low, high);
            slide(&mut horizontal, 1, N - 1);
            horizontal[N - 1] = load_row(row + N);
            let second = tall_vertical_sum(&horizontal, low, high);
            out.both_pair(row, first, second);
            if row + 2 < h {
                slide(&mut horizontal, 1, N - 1);
                horizontal[N - 1] = load_row(row + N + 1);
            }
        }
    }
}

#[inline(always)]
unsafe fn short_dot_taps(taps: &[i16; 8]) -> core::arch::aarch64::int8x8_t {
    use core::arch::aarch64::{vext_s8, vld1q_s16, vshrn_n_s16};
    // SAFETY: the tap array contains eight signed words and the caller has NEON.
    unsafe {
        let bytes = vshrn_n_s16::<1>(vld1q_s16(taps.as_ptr()));
        vext_s8::<2>(bytes, bytes)
    }
}

#[inline(always)]
unsafe fn short_dot4<const I8MM: bool>(
    source: *const u8,
    gather: core::arch::aarch64::uint8x16_t,
    sum: int32x4_t,
    taps: core::arch::aarch64::int8x8_t,
) -> int32x4_t {
    use core::arch::aarch64::{
        vcombine_u8, vdup_n_u8, vdupq_n_u8, veorq_u8, vld1_u8, vqtbl1q_u8, vreinterpretq_s8_u8,
    };
    // SAFETY: four outputs use seven of the eight checked bytes. The selected
    // dot-product ISA is enabled by the caller.
    unsafe {
        let bytes = vcombine_u8(vld1_u8(source), vdup_n_u8(0));
        let rows = vqtbl1q_u8(bytes, gather);
        if I8MM {
            unsigned_dot_lane::<0>(sum, rows, taps)
        } else {
            dot_lane::<0>(
                sum,
                vreinterpretq_s8_u8(veorq_u8(rows, vdupq_n_u8(128))),
                taps,
            )
        }
    }
}

#[inline]
#[target_feature(enable = "neon,dotprod,i8mm")]
unsafe fn filter_i8mm<F: Av1Family, const W: usize, O: Output>(
    src: &[u8],
    ss: usize,
    h: usize,
    (fx, fy): (usize, usize),
    out: &mut O,
) {
    if h == 0 {
        return;
    }
    check_window::<W>(src, ss, h);
    out.check(W, h);
    // SAFETY: the source has seven extra rows. Both passes leave a trailing
    // row, so unused lanes in each 16-byte load stay inside the source slice.
    unsafe {
        if fx == 0 {
            let vertical = halved(F::taps(h, fy));
            vertical_dot::filter::<W, O, true>(src.as_ptr(), ss, h, &vertical, out);
            return;
        }
        let h_taps = halved(F::taps(W, fx));
        if fy == 0 {
            let horizontal = horizontal_i8mm::SixTap::new(&h_taps);
            let bias = vdupq_n_s32(O::HORIZONTAL_BIAS - DOT_PIXEL_BIAS);
            for row in 0..h {
                let source = src.as_ptr().add((row + TAP_CENTRE) * ss + 1);
                for col in (0..W).step_by(LANES) {
                    out.horizontal(row, col, horizontal.sum(source.add(col), bias));
                }
            }
        } else {
            let vertical = halved(F::taps(h, fy));
            if let Some(vertical) = four_taps(&vertical) {
                both_rows_i8mm::<W, 4, O, false>(
                    src.as_ptr().add(2 * ss + 1),
                    ss,
                    h,
                    &h_taps,
                    vertical,
                    out,
                );
            } else {
                let vertical = six_taps(&vertical);
                let src = src.as_ptr().add(ss + 1);
                if vertical[0] == 1 && vertical[5] == 1 {
                    both_rows_i8mm::<W, 6, O, true>(src, ss, h, &h_taps, vertical, out);
                } else {
                    let horizontal = horizontal_i8mm::SixTap::new(&h_taps);
                    let bias = vdupq_n_s32(2);
                    both_rows_with::<W, 6, _, false>(
                        src,
                        ss,
                        h,
                        |row| vshrq_n_s16::<2>(horizontal.sum(row, bias)),
                        vertical,
                        out,
                    );
                }
            }
        }
    }
}

/// Keep specialized vertical passes independent of the ordinary six-tap loop.
#[inline(never)]
#[target_feature(enable = "neon,dotprod,i8mm")]
unsafe fn both_rows_i8mm<const W: usize, const N: usize, O: Output, const UNIT_ENDS: bool>(
    src: *const u8,
    ss: usize,
    h: usize,
    h_taps: &[i16; TAPS],
    v_taps: &[i16; N],
    out: &mut O,
) {
    let horizontal = horizontal_i8mm::SixTap::new(h_taps);
    let bias = vdupq_n_s32(2);
    // SAFETY: the caller supplies the full source and output footprint.
    unsafe {
        both_rows_with::<W, N, O, UNIT_ENDS>(
            src,
            ss,
            h,
            |row| vshrq_n_s16::<2>(horizontal.sum(row, bias)),
            v_taps,
            out,
        );
    }
}

/// [`put`] with the caller's taps per direction.
#[target_feature(enable = "neon,dotprod")]
unsafe fn put_mixed<const W: usize>(
    src: &[u8],
    ss: usize,
    dst: &mut [u8],
    ds: usize,
    h: usize,
    fracs: (usize, usize),
    taps: TapPair<'_>,
) {
    if fracs == (0, 0) {
        // SAFETY: Dsp validated the tap window and output; NEON is enabled.
        unsafe {
            crate::block_copy::neon::copy::<false>(
                &src[TAP_CENTRE * (ss + 1)..],
                ss,
                dst,
                ds,
                W,
                h,
            );
        };
        return;
    }
    let mut out = Put::<W> { dst, stride: ds };
    // SAFETY: dotprod is enabled; the window contract is the caller's.
    unsafe { filter::<W, _, AnyTaps, true>(src, ss, h, fracs, || taps, &mut out) };
}

/// [`prep`] with the caller's taps per direction.
#[target_feature(enable = "neon,dotprod")]
unsafe fn prep_mixed<const W: usize>(
    src: &[u8],
    ss: usize,
    dst: &mut [i16],
    ds: usize,
    h: usize,
    fracs: (usize, usize),
    taps: TapPair<'_>,
) {
    if fracs == (0, 0) {
        // SAFETY: the caller checked complete source/output footprints; NEON is enabled.
        unsafe {
            crate::block_copy::neon::prep_unbiased(
                &src[TAP_CENTRE * (ss + 1)..],
                ss,
                dst,
                ds,
                (W, h),
            );
        };
        return;
    }
    let mut out = Prep::<W> { dst, stride: ds };
    // SAFETY: dotprod is enabled; the window contract is the caller's.
    unsafe { filter::<W, _, AnyTaps, true>(src, ss, h, fracs, || taps, &mut out) };
}

/// Eight-tap HEVC/VVC luma on the same passes as AV1.
#[target_feature(enable = "neon,dotprod")]
pub(super) unsafe fn separable<T: SeparableTaps<8>, const W: usize>(
    src: &[u8],
    ss: usize,
    dst: &mut [u8],
    ds: usize,
    h: usize,
    fx: usize,
    fy: usize,
) {
    if (fx, fy) == (0, 0) {
        // SAFETY: the caller validated both complete footprints; NEON is enabled.
        unsafe {
            crate::block_copy::neon::copy::<false>(
                &src[TAP_CENTRE * (ss + 1)..],
                ss,
                dst,
                ds,
                W,
                h,
            );
        }
        return;
    }
    let mut out = Put::<W, false> { dst, stride: ds };
    // SAFETY: dotprod is enabled and the caller supplies complete windows.
    unsafe {
        filter::<W, _, AnyTaps, false>(
            src,
            ss,
            h,
            (fx, fy),
            || (&T::TABLE[fx], &T::TABLE[fy]),
            &mut out,
        );
    };
}

/// HEVC luma compound preparation on the shared eight-tap passes.
pub(crate) fn separable_prep_fns<T: SeparableTaps<8>>() -> [PrepFn; 5] {
    [
        separable_prep::<T, 4>,
        separable_prep::<T, 8>,
        separable_prep::<T, 16>,
        separable_prep::<T, 32>,
        separable_prep::<T, 64>,
    ]
}

#[target_feature(enable = "neon,dotprod")]
unsafe fn separable_prep<T: SeparableTaps<8>, const W: usize>(
    src: &[u8],
    ss: usize,
    dst: &mut [i16],
    ds: usize,
    h: usize,
    fx: usize,
    fy: usize,
) {
    if (fx, fy) == (0, 0) {
        // SAFETY: the caller validated both footprints; NEON is enabled.
        unsafe {
            crate::block_copy::neon::prep(
                &src[TAP_CENTRE * (ss + 1)..],
                ss,
                dst,
                ds,
                (W, h),
                (6, super::HEVC_PREP_OFFSET),
            );
        }
        return;
    }
    let mut out = Prep::<W, false> { dst, stride: ds };
    // SAFETY: dotprod is enabled and complete source/output windows are supplied.
    unsafe {
        filter::<W, _, AnyTaps, false>(
            src,
            ss,
            h,
            (fx, fy),
            || (&T::TABLE[fx], &T::TABLE[fy]),
            &mut out,
        );
    }
}

/// AV1 halves even coefficients; HEVC/VVC retain full signed-byte taps.
#[inline]
fn coefficients<const AV1: bool>(taps: &[i16; TAPS]) -> [i16; TAPS] {
    if AV1 { halved(taps) } else { *taps }
}

#[inline]
fn check_window<const W: usize>(src: &[u8], ss: usize, h: usize) {
    assert!(
        crate::block_copy::covers_rect(src.len(), ss, W + TAPS - 1, h + TAPS - 1),
        "AV1 prediction window too small"
    );
}

/// The four passes of a `W`x`h` block (module table) with the taps `taps`
/// gives (asked only when the block is filtered), into `out`; `Z` says whether the vertical taps'
/// outer ones are zero.
#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn filter<'t, const W: usize, O: Output, Z: OuterTaps, const AV1: bool>(
    src: &[u8],
    ss: usize,
    h: usize,
    (fx, fy): (usize, usize),
    taps: impl FnOnce() -> TapPair<'t>,
    out: &mut O,
) {
    if h == 0 {
        return;
    }
    check_window::<W>(src, ss, h);
    out.check(W, h);
    // SAFETY: every row and column read lies inside the
    // window checked above; the outputs' slices are bounds-checked.
    unsafe {
        match (fx, fy) {
            (0, 0) => unreachable!("whole-pel predictions use block_copy"),
            (_, 0) => {
                horizontal_dot::filter::<W, O>(
                    src.as_ptr(),
                    ss,
                    h,
                    &coefficients::<AV1>(taps().0),
                    out,
                );
            }
            (0, _) => {
                let taps = coefficients::<AV1>(taps().1);
                vertical_dot::filter::<W, O, false>(src.as_ptr(), ss, h, &taps, out);
            }
            _ => {
                let (h_taps, v_taps) = taps();
                let h_taps = DotFilter::new(&coefficients::<AV1>(h_taps));
                let v_taps = coefficients::<AV1>(v_taps);
                if Z::OUTER_ZERO {
                    if let Some(vertical) = (W >= LANES).then(|| four_taps(&v_taps)).flatten() {
                        both_rows::<W, 4, O, AV1, false>(
                            src.as_ptr().add(2 * ss),
                            ss,
                            h,
                            h_taps,
                            vertical,
                            out,
                        );
                    } else {
                        let vertical = six_taps(&v_taps);
                        let src = src.as_ptr().add(ss);
                        if AV1 && W >= LANES && vertical[0] == 1 && vertical[5] == 1 {
                            both_rows::<W, 6, O, AV1, true>(src, ss, h, h_taps, vertical, out);
                        } else {
                            both_rows::<W, 6, O, AV1, false>(src, ss, h, h_taps, vertical, out);
                        }
                    }
                } else if W >= 16 {
                    both::<W, TAPS, O, AV1, 2>(src.as_ptr(), ss, h, h_taps, &v_taps, out);
                } else {
                    both::<W, TAPS, O, AV1, 1>(src.as_ptr(), ss, h, h_taps, &v_taps, out);
                }
            }
        }
    }
}

/// Both directions: `N` vertical taps of rounded horizontal rows.
#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn both<const W: usize, const N: usize, O: Output, const AV1: bool, const G: usize>(
    src: *const u8,
    ss: usize,
    h: usize,
    h_taps: DotFilter,
    v_taps: &[i16; N],
    out: &mut O,
) {
    for c in (0..W).step_by(W.min(LANES * G)) {
        let row = |k: usize| {
            // SAFETY: row k of the window from column c, inside it.
            unsafe {
                if k + 1 < h + N - 1 {
                    h_taps.rows::<W, G, AV1, true>(src.add(k * ss + c))
                } else {
                    h_taps.rows::<W, G, AV1, false>(src.add(k * ss + c))
                }
            }
        };
        let mut rows = [row(0); N];
        for (k, slot) in rows.iter_mut().enumerate().take(N - 1).skip(1) {
            *slot = row(k);
        }
        for r in 0..h {
            rows[N - 1] = row(r + N - 1);
            for g in 0..G {
                let (mut low, mut high) = (vdupq_n_s32(0), vdupq_n_s32(0));
                for (row, &tap) in rows.iter().zip(v_taps) {
                    low = vmlal_n_s16(low, vget_low_s16(row[g]), tap);
                    if W != 4 {
                        high = vmlal_n_s16(high, vget_high_s16(row[g]), tap);
                    }
                }
                // SAFETY: this group's four/eight outputs fit the footprint.
                unsafe { out.both(r, c + g * LANES, low, high) };
            }
            slide(&mut rows, 1, N - 1);
        }
    }
}

/// Six-tap 2-D filtering, two output rows per iteration. Only N-1 row
/// vectors move after the pair, rather than after each output. Wider
/// eight-tap passes use the measured paired-column schedule.
/// Keep a shared NEON entry point for both filter families and I8MM fallback.
#[inline(never)]
#[target_feature(enable = "neon,dotprod")]
unsafe fn both_rows<
    const W: usize,
    const N: usize,
    O: Output,
    const AV1: bool,
    const UNIT_ENDS: bool,
>(
    src: *const u8,
    ss: usize,
    h: usize,
    h_taps: DotFilter,
    v_taps: &[i16; N],
    out: &mut O,
) {
    // SAFETY: the caller supplies the full source and destination windows.
    unsafe {
        both_rows_with::<W, N, O, UNIT_ENDS>(
            src,
            ss,
            h,
            |row| h_taps.row::<W, AV1, true>(row),
            v_taps,
            out,
        );
    }
}

#[inline(always)]
#[allow(
    clippy::inline_always,
    reason = "keep horizontal rows in the caller's SIMD context"
)]
unsafe fn both_rows_with<const W: usize, const N: usize, O: Output, const UNIT_ENDS: bool>(
    src: *const u8,
    ss: usize,
    h: usize,
    horizontal: impl Fn(*const u8) -> int16x8_t,
    v_taps: &[i16; N],
    out: &mut O,
) {
    for c in (0..W).step_by(W.min(LANES)) {
        let row = |r: usize| {
            // SAFETY: the complete source footprint covers this filter row.
            horizontal(unsafe { src.add(r * ss + c) })
        };
        let mut rows = [row(0); TAPS + 1];
        for (r, value) in rows.iter_mut().enumerate().take(N - 1).skip(1) {
            *value = row(r);
        }
        for r in (0..h.saturating_sub(1)).step_by(2) {
            rows[N - 1] = row(r + N - 1);
            rows[N] = row(r + N);
            // SAFETY: both accumulations use N initialized vectors, within
            // the nine-vector array; the output rows are inside the footprint.
            unsafe {
                let (lo0, hi0) = row_sum::<W, N, 0, UNIT_ENDS>(&rows, v_taps);
                let (lo1, hi1) = row_sum::<W, N, 1, UNIT_ENDS>(&rows, v_taps);
                if UNIT_ENDS {
                    out.both_unit_ends(r, c, lo0, hi0);
                    out.both_unit_ends(r + 1, c, lo1, hi1);
                } else {
                    out.both(r, c, lo0, hi0);
                    out.both(r + 1, c, lo1, hi1);
                }
            }
            slide(&mut rows, 2, N - 1);
        }
        if !h.is_multiple_of(2) {
            rows[N - 1] = row(h + N - 2);
            // SAFETY: the remaining row and its N taps fit the same footprint.
            unsafe {
                let (lo, hi) = row_sum::<W, N, 0, UNIT_ENDS>(&rows, v_taps);
                if UNIT_ENDS {
                    out.both_unit_ends(h - 1, c, lo, hi);
                } else {
                    out.both(h - 1, c, lo, hi);
                }
            }
        }
    }
}

/// One vertical accumulator of a paired-row window, without runtime slices.
#[inline]
#[target_feature(enable = "neon,dotprod")]
unsafe fn row_sum<const W: usize, const N: usize, const START: usize, const UNIT_ENDS: bool>(
    rows: &[int16x8_t; TAPS + 1],
    taps: &[i16; N],
) -> (int32x4_t, int32x4_t) {
    use core::arch::aarch64::{vaddq_s16, vmovl_high_s16, vmovl_s16};

    let (mut low, mut high, active) = if UNIT_ENDS {
        // These two coefficients are both one. Each horizontal row is
        // a signed halfword shifted down by two, so the pair fits i16.
        let ends = vaddq_s16(rows[START], rows[START + N - 1]);
        (
            vmovl_s16(vget_low_s16(ends)),
            vmovl_high_s16(ends),
            1..N - 1,
        )
    } else {
        (vdupq_n_s32(0), vdupq_n_s32(0), 0..N)
    };
    for k in active {
        let t = rows[k + START];
        let tap = taps[k];
        low = vmlal_n_s16(low, vget_low_s16(t), tap);
        if W != 4 {
            high = vmlal_n_s16(high, vget_high_s16(t), tap);
        }
    }
    (low, high)
}

/// Shorten a six-tap span when the filter has zero coefficients at both ends.
#[inline]
fn four_taps(taps: &[i16; TAPS]) -> Option<&[i16; 4]> {
    let [_, first, .., last, _] = *taps;
    if first == 0 && last == 0 {
        Some(taps[2..6].try_into().expect("four middle taps"))
    } else {
        None
    }
}

/// The six inner taps of a family whose outer taps are zero, as an array.
/// Taken as a slice, the vertical tap loops had a dynamic trip count (a
/// length check and loop per output row): -2.6% decode instructions and
/// -1.4% cycles on the Jetson, 1080p.
fn six_taps(taps: &[i16; TAPS]) -> &[i16; 6] {
    taps[1..7].try_into().expect("six inner taps")
}
