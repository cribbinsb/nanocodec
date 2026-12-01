//! AVX2 lanes of the guarded 16-bit AV1 inverse DCTs (`narrow_inverse`):
//! sixteen 16-bit lanes per 256-bit register for 16x16 and larger, eight per
//! 128-bit register (VEX-encoded) for 8x8; wrapping adds,
//! `pmaddwd` on interleaved pairs for two-weight rotations and the rounding
//! Q15 multiply (`pmulhrsw`) for single and equal weights, exact inside the
//! L1 guard. The 32-bit `I32x8` graph of the AVX2 table is the fallback above
//! it.
//!
//! The lane layout and instruction choices follow dav1d's x86 inverse
//! transforms (`src/x86/itx_avx2.asm`, BSD-2-Clause; see `THIRD_PARTY.md`);
//! the code is the shared generic graph, not a transliteration.
//!
//! Kernel contract: see the `txfm` module docs. Every entry point enables
//! AVX2, and the driver and graphs inline into it (`inline(always)`).

#![allow(clippy::inline_always)]

use core::arch::x86_64::{
    __m128i, __m256i, _mm_abs_epi16, _mm_add_epi16, _mm_add_epi32, _mm_adds_epu16,
    _mm_cvtepu8_epi16, _mm_loadl_epi64, _mm_loadu_si128, _mm_madd_epi16, _mm_max_epi16,
    _mm_min_epi16, _mm_mulhrs_epi16, _mm_packs_epi32, _mm_packus_epi16, _mm_set1_epi16,
    _mm_set1_epi32, _mm_setzero_si128, _mm_srai_epi32, _mm_storel_epi64, _mm_storeu_si128,
    _mm_sub_epi16, _mm_subs_epu16, _mm_testz_si128, _mm_unpackhi_epi16, _mm_unpackhi_epi32,
    _mm_unpackhi_epi64, _mm_unpacklo_epi16, _mm_unpacklo_epi32, _mm_unpacklo_epi64,
    _mm256_abs_epi16, _mm256_add_epi16, _mm256_add_epi32, _mm256_adds_epu16,
    _mm256_castsi256_si128, _mm256_cvtepu8_epi16, _mm256_extracti128_si256, _mm256_loadu_si256,
    _mm256_madd_epi16, _mm256_max_epi16, _mm256_min_epi16, _mm256_mulhrs_epi16, _mm256_packs_epi32,
    _mm256_packus_epi16, _mm256_permute2x128_si256, _mm256_permute4x64_epi64, _mm256_set_m128i,
    _mm256_set1_epi16, _mm256_set1_epi32, _mm256_setzero_si256, _mm256_srai_epi32,
    _mm256_storeu_si256, _mm256_sub_epi16, _mm256_subs_epu16, _mm256_testz_si256,
    _mm256_unpackhi_epi16, _mm256_unpackhi_epi32, _mm256_unpackhi_epi64, _mm256_unpacklo_epi16,
    _mm256_unpacklo_epi32, _mm256_unpacklo_epi64,
};

use super::generic::INVERSE_COS_BIT;
use super::inverse_lanes::InverseLanes;
use super::narrow_inverse::{self, GROUP, Inverse, NarrowCoefficient, NarrowLanes, NarrowPixel};
use crate::av1_inverse::Kernel1d;
use crate::simd::avx2::I32x8;

/// `pmulhrsw` computes `(a * b + 2^14) >> 15`; a weight scaled by
/// `2^(15 - COS_BIT)` turns that into libaom's `round_shift(a * w, COS_BIT)`.
const Q15_WEIGHT_SHIFT: u32 = 15 - INVERSE_COS_BIT;
/// libaom's rounding offset of a `COS_BIT` shift.
const COS_ROUND: i32 = 1 << (INVERSE_COS_BIT - 1);

/// Eight 16-bit lanes of one inverse pass, valid only inside the L1 limit.
#[derive(Clone, Copy)]
pub(super) struct Narrow<const VNNI: bool = false>(pub(super) __m128i);

/// `round_shift(x, COS_BIT)` of two `i32x4` halves, narrowed (the guard
/// keeps the results in 16 bits, so the saturating pack is exact).
#[inline(always)]
fn round_narrow<const VNNI: bool>(low: __m128i, high: __m128i) -> Narrow<VNNI> {
    // SAFETY: AVX2 entry points only (module docs); register arithmetic.
    unsafe {
        let round = _mm_set1_epi32(COS_ROUND);
        Narrow(_mm_packs_epi32(
            _mm_srai_epi32::<{ INVERSE_COS_BIT as i32 }>(_mm_add_epi32(low, round)),
            _mm_srai_epi32::<{ INVERSE_COS_BIT as i32 }>(_mm_add_epi32(high, round)),
        ))
    }
}

impl<const VNNI: bool> InverseLanes for Narrow<VNNI> {
    type Range = ();
    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: AVX2 entry points only; the graphs splat only zero.
        unsafe { Self(_mm_set1_epi16(value as i16)) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: AVX2 entry points only; the guard keeps the sum in 16 bits.
        unsafe { Self(_mm_add_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: AVX2 entry points only; the guard keeps the difference in
        // 16 bits.
        unsafe { Self(_mm_sub_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, INVERSE_COS_BIT);
        // Equal-magnitude weights (the cospi[32] rotations) add or subtract
        // first: the guard keeps that pre-add in 16 bits too.
        if w0.abs() < 1 << INVERSE_COS_BIT {
            if w0 == w1 {
                return Self::mul_round(w0, a.add(b), bit);
            }
            if w0 == -w1 {
                return Self::mul_round(w0, a.sub(b), bit);
            }
        }
        // SAFETY: AVX2 entry points only. Lanes (a_i, b_i) dotted with
        // (w0, w1): exact 32-bit sums of Q12 products (weights fit 16 bits).
        unsafe {
            if VNNI {
                // The Ice Lake entry uses one rounded dot for both halves.
                return Self(crate::simd::avx512::round_word_pairs8::<
                    { INVERSE_COS_BIT as i32 },
                >(a.0, b.0, w0, w1));
            }
            let weights = _mm_set1_epi32((w1 << 16) | (w0 & 0xffff));
            round_narrow(
                _mm_madd_epi16(_mm_unpacklo_epi16(a.0, b.0), weights),
                _mm_madd_epi16(_mm_unpackhi_epi16(a.0, b.0), weights),
            )
        }
    }

    #[inline(always)]
    fn mul_round(w: i32, a: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, INVERSE_COS_BIT);
        // SAFETY: AVX2 entry points only; register arithmetic.
        unsafe {
            if w.abs() < 1 << INVERSE_COS_BIT {
                // The scaled weight is not -2^15, so the Q15 multiply rounds
                // exactly as libaom's round_shift.
                Self(_mm_mulhrs_epi16(
                    a.0,
                    _mm_set1_epi16((w << Q15_WEIGHT_SHIFT) as i16),
                ))
            } else {
                // `cospi[0]` (4096) does not fit the Q15 form: (a, 0) pairs
                // dotted with (w, 0).
                let zero = _mm_setzero_si128();
                let weights = _mm_set1_epi32(w & 0xffff);
                round_narrow(
                    _mm_madd_epi16(_mm_unpacklo_epi16(a.0, zero), weights),
                    _mm_madd_epi16(_mm_unpackhi_epi16(a.0, zero), weights),
                )
            }
        }
    }

    /// Inside the guard every node already fits 16 bits.
    #[inline(always)]
    fn clamp_stage(self, (): ()) -> Self {
        self
    }
}

impl<const VNNI: bool> NarrowLanes for Narrow<VNNI> {
    const LANES: usize = GROUP;
    type Norm = __m128i;
    type Wide = I32x8;

    #[inline(always)]
    fn norm_zero() -> __m128i {
        // SAFETY: AVX2 entry points only.
        unsafe { _mm_setzero_si128() }
    }

    #[inline(always)]
    fn accumulate_l1(self, norm: __m128i) -> __m128i {
        // SAFETY: AVX2 entry points only. `|i16::MIN|` wraps to 0x8000,
        // which reads correctly as unsigned.
        unsafe { _mm_adds_epu16(norm, _mm_abs_epi16(self.0)) }
    }

    #[inline(always)]
    fn within_limit(norm: __m128i, limit: u16) -> bool {
        // SAFETY: AVX2 entry points only. The saturating difference is zero
        // exactly where the norm is at most the limit.
        unsafe {
            let excess = _mm_subs_epu16(norm, _mm_set1_epi16(limit as i16));
            _mm_testz_si128(excess, excess) != 0
        }
    }

    #[inline(always)]
    fn load_i32_saturating(src: &[i32]) -> Self {
        let src = &src[..GROUP];
        // SAFETY: AVX2 entry points only; two 16-byte loads of an
        // eight-element slice. The signed saturating pack is libaom's 16-bit
        // input clamp.
        unsafe {
            Self(_mm_packs_epi32(
                _mm_loadu_si128(src.as_ptr().cast()),
                _mm_loadu_si128(src.as_ptr().add(4).cast()),
            ))
        }
    }

    #[inline(always)]
    fn load_i16(src: &[i16]) -> Self {
        let src = &src[..GROUP];
        // SAFETY: AVX2 entry points only; a 16-byte load of an eight-element
        // array.
        unsafe { Self(_mm_loadu_si128(src.as_ptr().cast())) }
    }

    #[inline(always)]
    unsafe fn store_groups(self, dst: *mut i16, _group_stride: usize) {
        // SAFETY: AVX2 entry points only; a 16-byte store of the
        // caller's eight writable values.
        unsafe { _mm_storeu_si128(dst.cast(), self.0) }
    }

    #[inline(always)]
    fn round_shift<const SHIFT: u32>(self) -> Self {
        // SAFETY: AVX2 entry points only. `pmulhrsw` by `2^(15 - SHIFT)` is
        // `(x * 2^(15 - SHIFT) + 2^14) >> 15 = (x + 2^(SHIFT - 1)) >> SHIFT`,
        // computed in 32 bits, so it cannot overflow.
        unsafe { Self(_mm_mulhrs_epi16(self.0, _mm_set1_epi16(1 << (15 - SHIFT)))) }
    }

    #[inline(always)]
    fn transpose(rows: [Self; GROUP]) -> [Self; GROUP] {
        transpose8(rows.map(|row| row.0)).map(Self)
    }

    #[inline(always)]
    fn add_to_pixels(self, pixels: &mut [u8]) {
        let pixels = &mut pixels[..GROUP];
        // SAFETY: AVX2 entry points only; an eight-byte load and store of an
        // eight-byte array. The residual and pixel sum is within i16; the
        // unsigned saturating pack is the 8-bit clip.
        unsafe {
            let prediction = _mm_cvtepu8_epi16(_mm_loadl_epi64(pixels.as_ptr().cast()));
            let sum = _mm_add_epi16(self.0, prediction);
            _mm_storel_epi64(pixels.as_mut_ptr().cast(), _mm_packus_epi16(sum, sum));
        }
    }

    #[inline(always)]
    fn add_to_u16(self, pixels: &mut [u16], max_val: i32) {
        let pixels = &mut pixels[..GROUP];
        // SAFETY: AVX2 entry points only; 16-byte load/store of 8 `u16`s (`0..=max_val`).
        unsafe {
            let prediction = _mm_loadu_si128(pixels.as_ptr().cast());
            let sum = _mm_add_epi16(self.0, prediction);
            let clipped = _mm_min_epi16(
                _mm_max_epi16(sum, _mm_setzero_si128()),
                _mm_set1_epi16(max_val as i16),
            );
            _mm_storeu_si128(pixels.as_mut_ptr().cast(), clipped);
        }
    }

    #[inline(always)]
    fn wide_rows<C: NarrowCoefficient, S: NarrowPixel, const W: usize, const H: usize>(
        inverse: Inverse,
        coeffs: &[C],
        r0: usize,
    ) -> [Self; W] {
        // SAFETY: AVX2 entry points only.
        unsafe { wide_rows::<Self, C, S, W, H>(inverse, coeffs, r0) }
    }

    #[inline(always)]
    fn wide_columns<S: NarrowPixel, const W: usize, const H: usize>(
        vertical: Kernel1d,
        rows: &[i16],
        live_rows: usize,
        c0: usize,
        dst: &mut [S],
        stride: usize,
        max_val: i32,
    ) {
        // SAFETY: AVX2 entry points only.
        unsafe {
            wide_columns::<Self, S, W, H>(vertical, rows, live_rows, c0, dst, stride, max_val);
        }
    }
}

/// Transpose eight rows of eight 16-bit lanes: unpacks by 16-bit lane, then
/// by 32-bit pairs, then by 64-bit halves.
#[inline(always)]
fn transpose8(rows: [__m128i; GROUP]) -> [__m128i; GROUP] {
    // SAFETY: AVX2 entry points only; register shuffles.
    unsafe {
        let pairs: [__m128i; GROUP] = core::array::from_fn(|k| {
            let (x, y) = (rows[k & !1], rows[k | 1]);
            if k % 2 == 0 {
                _mm_unpacklo_epi16(x, y)
            } else {
                _mm_unpackhi_epi16(x, y)
            }
        });
        // `quads[4 * h + q]`: columns 2q and 2q + 1 of rows 4h..4h + 4.
        let quads: [__m128i; GROUP] = core::array::from_fn(|k| {
            let (block, pair) = (k / 4 * 4, k % 4);
            let (x, y) = (pairs[block + pair / 2], pairs[block + 2 + pair / 2]);
            if pair % 2 == 0 {
                _mm_unpacklo_epi32(x, y)
            } else {
                _mm_unpackhi_epi32(x, y)
            }
        });
        core::array::from_fn(|column| {
            let (x, y) = (quads[column / 2], quads[4 + column / 2]);
            if column % 2 == 0 {
                _mm_unpacklo_epi64(x, y)
            } else {
                _mm_unpackhi_epi64(x, y)
            }
        })
    }
}

/// Sixteen 16-bit lanes of one inverse pass (two lane groups of eight, one
/// per 128-bit half), valid only inside the L1 limit: the 16x16 and larger
/// drivers run sixteen transforms per batch, as dav1d's AVX2 inverses do.
#[derive(Clone, Copy)]
pub(super) struct Narrow16<const VNNI: bool = false>(pub(super) __m256i);

/// [`round_narrow`] on sixteen lanes: the in-lane pack restores the order
/// that the in-lane unpacks of the products took apart.
#[inline(always)]
fn round_narrow16<const VNNI: bool>(low: __m256i, high: __m256i) -> Narrow16<VNNI> {
    // SAFETY: AVX2 entry points only (module docs); register arithmetic.
    unsafe {
        let round = _mm256_set1_epi32(COS_ROUND);
        Narrow16(_mm256_packs_epi32(
            _mm256_srai_epi32::<{ INVERSE_COS_BIT as i32 }>(_mm256_add_epi32(low, round)),
            _mm256_srai_epi32::<{ INVERSE_COS_BIT as i32 }>(_mm256_add_epi32(high, round)),
        ))
    }
}

impl<const VNNI: bool> InverseLanes for Narrow16<VNNI> {
    type Range = ();
    /// Complete the independent odd/even halves separately to shorten live
    /// ranges. Existing row/column guards and wide fallbacks are unchanged.
    #[inline(always)]
    fn idct32(input: &[Self; 32], output: &mut [Self; 32], cospi: &[i32; 64], bit: u32, range: ()) {
        super::dct::idct32_half_scheduled(input, output, cospi, bit, range);
    }

    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: AVX2 entry points only; the graphs splat only zero.
        unsafe { Self(_mm256_set1_epi16(value as i16)) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: AVX2 entry points only; the guard keeps the sum in 16 bits.
        unsafe { Self(_mm256_add_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: AVX2 entry points only; the guard keeps the difference in
        // 16 bits.
        unsafe { Self(_mm256_sub_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, INVERSE_COS_BIT);
        // As `Narrow::half_btf`.
        if w0.abs() < 1 << INVERSE_COS_BIT {
            if w0 == w1 {
                return Self::mul_round(w0, a.add(b), bit);
            }
            if w0 == -w1 {
                return Self::mul_round(w0, a.sub(b), bit);
            }
        }
        // SAFETY: AVX2 entry points only; exact 32-bit sums of Q12 products.
        unsafe {
            if VNNI {
                // The Ice Lake caller enables all features for the rounded dot.
                return Self(crate::simd::avx512::round_word_pairs16(
                    a.0, b.0, w0, w1, bit,
                ));
            }
            let weights = _mm256_set1_epi32((w1 << 16) | (w0 & 0xffff));
            round_narrow16(
                _mm256_madd_epi16(_mm256_unpacklo_epi16(a.0, b.0), weights),
                _mm256_madd_epi16(_mm256_unpackhi_epi16(a.0, b.0), weights),
            )
        }
    }

    #[inline(always)]
    fn mul_round(w: i32, a: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, INVERSE_COS_BIT);
        // SAFETY: AVX2 entry points only; register arithmetic.
        unsafe {
            if w.abs() < 1 << INVERSE_COS_BIT {
                // As `Narrow::mul_round`.
                Self(_mm256_mulhrs_epi16(
                    a.0,
                    _mm256_set1_epi16((w << Q15_WEIGHT_SHIFT) as i16),
                ))
            } else {
                let zero = _mm256_setzero_si256();
                let weights = _mm256_set1_epi32(w & 0xffff);
                round_narrow16(
                    _mm256_madd_epi16(_mm256_unpacklo_epi16(a.0, zero), weights),
                    _mm256_madd_epi16(_mm256_unpackhi_epi16(a.0, zero), weights),
                )
            }
        }
    }

    /// Inside the guard every node already fits 16 bits.
    #[inline(always)]
    fn clamp_stage(self, (): ()) -> Self {
        self
    }
}

impl<const VNNI: bool> NarrowLanes for Narrow16<VNNI> {
    const LANES: usize = 2 * GROUP;
    type Norm = __m256i;
    type Wide = I32x8;

    #[inline(always)]
    fn norm_zero() -> __m256i {
        // SAFETY: AVX2 entry points only.
        unsafe { _mm256_setzero_si256() }
    }

    #[inline(always)]
    fn accumulate_l1(self, norm: __m256i) -> __m256i {
        // SAFETY: AVX2 entry points only; as `Narrow::accumulate_l1`.
        unsafe { _mm256_adds_epu16(norm, _mm256_abs_epi16(self.0)) }
    }

    #[inline(always)]
    fn within_limit(norm: __m256i, limit: u16) -> bool {
        // SAFETY: AVX2 entry points only; as `Narrow::within_limit`.
        unsafe {
            let excess = _mm256_subs_epu16(norm, _mm256_set1_epi16(limit as i16));
            _mm256_testz_si256(excess, excess) != 0
        }
    }

    #[inline(always)]
    fn load_i32_saturating(src: &[i32]) -> Self {
        let src = &src[..2 * GROUP];
        // SAFETY: AVX2 entry points only; two 32-byte loads of a sixteen-
        // element slice. The in-lane saturating pack interleaves the halves
        // by 64 bits; the permute restores their order.
        unsafe {
            let packed = _mm256_packs_epi32(
                _mm256_loadu_si256(src.as_ptr().cast()),
                _mm256_loadu_si256(src.as_ptr().add(GROUP).cast()),
            );
            Self(_mm256_permute4x64_epi64::<0b11_01_10_00>(packed))
        }
    }

    #[inline(always)]
    fn load_i16(src: &[i16]) -> Self {
        let src = &src[..2 * GROUP];
        // SAFETY: AVX2 entry points only; a 32-byte load of a sixteen-element
        // slice.
        unsafe { Self(_mm256_loadu_si256(src.as_ptr().cast())) }
    }

    #[inline(always)]
    unsafe fn store_groups(self, dst: *mut i16, group_stride: usize) {
        // SAFETY: AVX2 entry points only; the caller's two eight-value spans.
        unsafe {
            _mm_storeu_si128(dst.cast(), _mm256_castsi256_si128(self.0));
            _mm_storeu_si128(
                dst.add(group_stride).cast(),
                _mm256_extracti128_si256::<1>(self.0),
            );
        }
    }

    #[inline(always)]
    fn round_shift<const SHIFT: u32>(self) -> Self {
        // SAFETY: AVX2 entry points only; as `Narrow::round_shift`.
        unsafe {
            Self(_mm256_mulhrs_epi16(
                self.0,
                _mm256_set1_epi16(1 << (15 - SHIFT)),
            ))
        }
    }

    #[inline(always)]
    fn transpose(rows: [Self; GROUP]) -> [Self; GROUP] {
        transpose8x2(rows.map(|row| row.0)).map(Self)
    }

    #[inline(always)]
    fn join_groups(first: Self, second: Self) -> (Self, Self) {
        // SAFETY: AVX2 entry points only; register shuffles.
        unsafe {
            (
                Self(_mm256_permute2x128_si256::<0x20>(first.0, second.0)),
                Self(_mm256_permute2x128_si256::<0x31>(first.0, second.0)),
            )
        }
    }

    #[inline(always)]
    fn add_to_pixels(self, pixels: &mut [u8]) {
        let pixels = &mut pixels[..2 * GROUP];
        // SAFETY: AVX2 entry points only; a sixteen-byte load and store of a
        // sixteen-byte slice. The residual and pixel sum is within i16; the
        // unsigned saturating pack is the 8-bit clip, and the permute
        // gathers its two in-lane halves into the low 128 bits.
        unsafe {
            let prediction = _mm256_cvtepu8_epi16(_mm_loadu_si128(pixels.as_ptr().cast()));
            let sum = _mm256_add_epi16(self.0, prediction);
            let bytes = _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_packus_epi16(sum, sum));
            _mm_storeu_si128(pixels.as_mut_ptr().cast(), _mm256_castsi256_si128(bytes));
        }
    }

    #[inline(always)]
    fn add_to_u16(self, pixels: &mut [u16], max_val: i32) {
        let pixels = &mut pixels[..2 * GROUP];
        // SAFETY: AVX2 entry points only; 32-byte load/store of 16 `u16`s (`0..=max_val`).
        unsafe {
            let prediction = _mm256_loadu_si256(pixels.as_ptr().cast());
            let sum = _mm256_add_epi16(self.0, prediction);
            let clipped = _mm256_min_epi16(
                _mm256_max_epi16(sum, _mm256_setzero_si256()),
                _mm256_set1_epi16(max_val as i16),
            );
            _mm256_storeu_si256(pixels.as_mut_ptr().cast(), clipped);
        }
    }

    #[inline(always)]
    fn wide_rows<C: NarrowCoefficient, S: NarrowPixel, const W: usize, const H: usize>(
        inverse: Inverse,
        coeffs: &[C],
        r0: usize,
    ) -> [Self; W] {
        // SAFETY: AVX2 entry points only.
        unsafe { wide_rows::<Self, C, S, W, H>(inverse, coeffs, r0) }
    }

    #[inline(always)]
    fn wide_columns<S: NarrowPixel, const W: usize, const H: usize>(
        vertical: Kernel1d,
        rows: &[i16],
        live_rows: usize,
        c0: usize,
        dst: &mut [S],
        stride: usize,
        max_val: i32,
    ) {
        // SAFETY: AVX2 entry points only.
        unsafe {
            wide_columns::<Self, S, W, H>(vertical, rows, live_rows, c0, dst, stride, max_val);
        }
    }
}

/// [`transpose8`] in each 128-bit half of eight 256-bit rows.
#[inline(always)]
fn transpose8x2(rows: [__m256i; GROUP]) -> [__m256i; GROUP] {
    // SAFETY: AVX2 entry points only; register shuffles.
    unsafe {
        let pairs: [__m256i; GROUP] = core::array::from_fn(|k| {
            let (x, y) = (rows[k & !1], rows[k | 1]);
            if k % 2 == 0 {
                _mm256_unpacklo_epi16(x, y)
            } else {
                _mm256_unpackhi_epi16(x, y)
            }
        });
        let quads: [__m256i; GROUP] = core::array::from_fn(|k| {
            let (block, pair) = (k / 4 * 4, k % 4);
            let (x, y) = (pairs[block + pair / 2], pairs[block + 2 + pair / 2]);
            if pair % 2 == 0 {
                _mm256_unpacklo_epi32(x, y)
            } else {
                _mm256_unpackhi_epi32(x, y)
            }
        });
        core::array::from_fn(|column| {
            let (x, y) = (quads[column / 2], quads[4 + column / 2]);
            if column % 2 == 0 {
                _mm256_unpacklo_epi64(x, y)
            } else {
                _mm256_unpackhi_epi64(x, y)
            }
        })
    }
}

/// [`NarrowLanes::wide_rows`] compiled for AVX2, so the wide graph's
/// intrinsics inline into it.
///
/// # Safety
///
/// The CPU must support AVX2.
#[inline(never)]
#[target_feature(enable = "avx2")]
unsafe fn wide_rows<
    V: NarrowLanes,
    C: NarrowCoefficient,
    S: NarrowPixel,
    const W: usize,
    const H: usize,
>(
    inverse: Inverse,
    coeffs: &[C],
    r0: usize,
) -> [V; W] {
    narrow_inverse::wide_row_batch::<V, C, S, W, H>(inverse, coeffs, r0)
}

/// [`NarrowLanes::wide_columns`] compiled for AVX2; as [`wide_rows`].
///
/// # Safety
///
/// The CPU must support AVX2.
#[inline(never)]
#[target_feature(enable = "avx2")]
unsafe fn wide_columns<V: NarrowLanes, S: NarrowPixel, const W: usize, const H: usize>(
    vertical: Kernel1d,
    rows: &[i16],
    live_rows: usize,
    c0: usize,
    dst: &mut [S],
    stride: usize,
    max_val: i32,
) {
    narrow_inverse::wide_column_batch::<V, S, W, H>(
        vertical, rows, live_rows, c0, dst, stride, max_val,
    );
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn inverse_8(coeffs: &[i16], dst: &mut [u8], stride: usize) {
    narrow_inverse::inverse_dct::<Narrow, i16, 8>(coeffs, dst, stride, 8);
}

/// Keep the complete 8×8 tile in registers and take the old guarded
/// driver only when either pass needs a wider coefficient graph.
#[inline(always)]
fn try_inverse_8_icl<const LOW4: bool>(
    (vertical, horizontal): (Kernel1d, Kernel1d),
    coeffs: &[i16],
    dst: &mut [u8],
    stride: usize,
) -> bool {
    type Words = Narrow<true>;
    let coefficients = &coeffs[..GROUP * GROUP];
    let rows: [Words; GROUP] = core::array::from_fn(|column| {
        if LOW4 && column >= 4 {
            return Words::splat(0);
        }
        // SAFETY: the complete column-major square is checked above.
        unsafe {
            let ptr = coefficients.as_ptr().add(column * GROUP).cast();
            Narrow(if LOW4 {
                _mm_loadl_epi64(ptr)
            } else {
                _mm_loadu_si128(ptr)
            })
        }
    });
    let within_limit = |values: &[Words; GROUP], kind| {
        let norm = values
            .iter()
            .fold(Words::norm_zero(), |sum, &v| v.accumulate_l1(sum));
        Words::within_limit(norm, narrow_inverse::l1_limit(kind, GROUP))
    };
    if !within_limit(&rows, horizontal) {
        return false;
    }
    let mut first = rows;
    if LOW4 {
        super::dct::idct8_low4(&rows, &mut first, &super::COSPI_12, INVERSE_COS_BIT, ());
    } else {
        narrow_inverse::transform(horizontal, &rows, &mut first, GROUP, ());
    }
    let columns =
        Words::transpose(first.map(Words::round_shift::<{ narrow_inverse::ROW_SHIFT_1 }>));
    if !within_limit(&columns, vertical) {
        return false;
    }
    let mut second = columns;
    if LOW4 {
        super::dct::idct8_low4(&columns, &mut second, &super::COSPI_12, INVERSE_COS_BIT, ());
    } else {
        narrow_inverse::transform(vertical, &columns, &mut second, GROUP, ());
    }
    let span = (GROUP - 1)
        .checked_mul(stride)
        .and_then(|last| last.checked_add(GROUP))
        .expect("inverse destination span");
    let dst = &mut dst[..span];
    for (row, value) in second.into_iter().enumerate() {
        // SAFETY: the checked span covers every eight-byte row.
        let pixels =
            unsafe { core::slice::from_raw_parts_mut(dst.as_mut_ptr().add(row * stride), GROUP) };
        value
            .round_shift::<{ narrow_inverse::COLUMN_SHIFT }>()
            .add_to_pixels(pixels);
    }
    true
}

/// Use the same guarded 8×8 graph for typed byte reconstruction.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
pub(crate) unsafe fn av1_inverse_8_icl(
    vertical: Kernel1d,
    horizontal: Kernel1d,
    coeffs: &[i16],
    nonzero_rows: usize,
    dst: &mut [u8],
    stride: usize,
) {
    let kernels = (vertical, horizontal);
    if !try_inverse_8_icl::<false>(kernels, coeffs, dst, stride) {
        // SAFETY: the Ice Lake tier includes AVX2, with the same validated
        // coefficient layout, extent and destination.
        unsafe {
            av1_inverse_add::<i16, GROUP, GROUP>(kernels, coeffs, nonzero_rows, dst, stride);
        }
    }
}

/// Byte 8×8 `DCT_DCT` whose nonzero coefficients lie in the first four
/// rows and columns. The 8×8 buffered input and the pixel view are checked
/// by dispatch.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
pub(crate) unsafe fn av1_inverse_8_low4_icl(coeffs: &[i16], dst: &mut [u8], stride: usize) {
    let dct = (Kernel1d::Dct, Kernel1d::Dct);
    if !try_inverse_8_icl::<true>(dct, coeffs, dst, stride) {
        // SAFETY: the checked coefficient extent and view satisfy both
        // drivers. Preserve the rounded wide fallback for large inputs.
        unsafe { av1_inverse_add::<i16, GROUP, GROUP>(dct, coeffs, 4, dst, stride) };
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn inverse_16(coeffs: &[i16], dst: &mut [u8], stride: usize) {
    narrow_inverse::inverse_dct::<Narrow16, i16, 16>(coeffs, dst, stride, 16);
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn inverse_32(coeffs: &[i16], dst: &mut [u8], stride: usize) {
    narrow_inverse::inverse_dct::<Narrow16, i16, 32>(coeffs, dst, stride, 32);
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn inverse_64(coeffs: &[i16], dst: &mut [u8], stride: usize) {
    narrow_inverse::inverse_dct::<Narrow16, i16, 64>(coeffs, dst, stride, 32);
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn inverse_16_sparse(
    coeffs: &[i16],
    dst: &mut [u8],
    stride: usize,
    limit: usize,
) {
    narrow_inverse::inverse_dct_square::<Narrow16, i16, 16>(coeffs, dst, stride, limit);
}

/// The low-eight coefficient square fits one eight-row pass and one
/// sixteen-column word pass. Each exact rounded pass has its own L1 guard.
/// dav1d's Ice Lake `itx_avx512.asm` (BSD-2-Clause) similarly skips the
/// structural zero half and keeps the intermediate tiles in registers.
#[inline(never)]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn try_dct16_low8_icl<C: NarrowCoefficient>(
    coeffs: &[C],
    dst: &mut [u8],
    stride: usize,
) -> bool {
    use super::{COSPI_12, dct::idct16_low8};
    const SIDE: usize = 2 * GROUP;
    type Rows = Narrow<true>;
    type Columns = Narrow16<true>;

    #[inline(always)]
    fn within_limit<V: NarrowLanes>(lanes: &[V]) -> bool {
        let norm = lanes
            .iter()
            .fold(V::norm_zero(), |acc, &value| value.accumulate_l1(acc));
        V::within_limit(norm, narrow_inverse::DCT_L1_LIMIT)
    }

    let coefficients = &coeffs[..SIDE * SIDE];
    let mut initial = [Rows::splat(0); SIDE];
    for (col, value) in initial[..GROUP].iter_mut().enumerate() {
        *value = C::narrow::<Rows>(&coefficients[col * SIDE..]);
    }
    if !within_limit(&initial[..GROUP]) {
        return false;
    }
    let mut rows = initial;
    idct16_low8(&initial, &mut rows, &COSPI_12, INVERSE_COS_BIT, ());
    let shifted = rows.map(Rows::round_shift::<{ narrow_inverse::ROW_SHIFT_2 }>);
    let left = Rows::transpose(core::array::from_fn(|i| shifted[i]));
    let right = Rows::transpose(core::array::from_fn(|i| shifted[i + GROUP]));
    let mut columns = [Columns::splat(0); SIDE];
    for i in 0..GROUP {
        columns[i] = Narrow16(_mm256_set_m128i(right[i].0, left[i].0));
    }
    if !within_limit(&columns[..GROUP]) {
        return false;
    }
    let mut output = columns;
    idct16_low8(&columns, &mut output, &COSPI_12, INVERSE_COS_BIT, ());
    let dst = &mut dst[..(SIDE - 1) * stride + SIDE];
    for (row, value) in output.into_iter().enumerate() {
        // SAFETY: the checked destination span covers sixteen writable
        // pixels on each row, and the rounded residual is bounded by i16.
        let pixels =
            unsafe { core::slice::from_raw_parts_mut(dst.as_mut_ptr().add(row * stride), SIDE) };
        value
            .round_shift::<{ narrow_inverse::COLUMN_SHIFT }>()
            .add_to_pixels(pixels);
    }
    true
}

/// Select the inverse whose input bounds follow from the coefficient extent.
#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
pub(crate) unsafe fn try_dct16_icl<C: NarrowCoefficient>(
    coeffs: &[C],
    dst: &mut [u8],
    stride: usize,
    limit: usize,
) -> bool {
    // SAFETY: the caller supplies checked DCT buffers. The low-square
    // contract guarantees structural zeros beyond the first eight.
    unsafe {
        if limit == GROUP {
            try_dct16_low8_icl(coeffs, dst, stride)
        } else {
            try_av1_inverse16_icl::<C, true>((false, false), coeffs, dst, stride)
        }
    }
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
pub(super) unsafe fn inverse_16_sparse_icl(
    coeffs: &[i16],
    dst: &mut [u8],
    stride: usize,
    limit: usize,
) {
    // SAFETY: both functions accept the same checked coefficient and pixel
    // buffers. Both guards complete before any output changes.
    unsafe {
        if !try_dct16_icl(coeffs, dst, stride, limit) {
            inverse_16_sparse(coeffs, dst, stride, limit);
        }
    }
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn inverse_32_sparse(
    coeffs: &[i16],
    dst: &mut [u8],
    stride: usize,
    limit: usize,
) {
    narrow_inverse::inverse_dct::<Narrow16, i16, 32>(coeffs, dst, stride, limit);
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn inverse_64_sparse(
    coeffs: &[i16],
    dst: &mut [u8],
    stride: usize,
    limit: usize,
) {
    narrow_inverse::inverse_dct::<Narrow16, i16, 64>(coeffs, dst, stride, limit);
}

/// The AV1 inverse of a `W`x`H` transform with both sides at least 8 and
/// the 1-D kernels `(vertical, horizontal)`, column-major `coeffs` whose rows
/// from `nonzero_rows` on are zero, added to `dst` (the `av1_inverse` table
/// entry for those sizes), on sixteen lanes where both sides allow, else eight. A square `DCT_DCT` takes
/// `nonzero_rows` as the side of its nonzero low square and runs that
/// EOB-sparse graph.
///
/// # Safety
///
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn av1_inverse_add<C: NarrowCoefficient, const W: usize, const H: usize>(
    kernels: (Kernel1d, Kernel1d),
    coeffs: &[C],
    nonzero_rows: usize,
    dst: &mut [u8],
    stride: usize,
) {
    // Sixteen lanes need sixteen rows and columns.
    if W >= 2 * GROUP && H >= 2 * GROUP {
        narrow_inverse::inverse_lanes::<Narrow16, C, W, H>(
            kernels,
            coeffs,
            nonzero_rows,
            dst,
            stride,
        );
    } else {
        narrow_inverse::inverse_lanes::<Narrow, C, W, H>(
            kernels,
            coeffs,
            nonzero_rows,
            dst,
            stride,
        );
    }
}

/// Two dense 16-point passes on the checked coefficient tile. The guard
/// precedes each pass because the rounded row output is its own input.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
pub(crate) unsafe fn try_av1_inverse16_icl<C: NarrowCoefficient, const DCT: bool>(
    (vertical_flip, horizontal_flip): (bool, bool),
    coeffs: &[C],
    dst: &mut [u8],
    stride: usize,
) -> bool {
    const SIDE: usize = 16;
    type Words = Narrow16<true>;
    let kind = if DCT { Kernel1d::Dct } else { Kernel1d::Adst };
    let coefficients = &coeffs[..SIDE * SIDE];
    let first: [Words; SIDE] =
        core::array::from_fn(|col| C::narrow::<Words>(&coefficients[col * SIDE..]));
    let within_limit = |values: &[Words; SIDE]| {
        let norm = values
            .iter()
            .fold(Words::norm_zero(), |sum, &v| v.accumulate_l1(sum));
        Words::within_limit(norm, narrow_inverse::l1_limit(kind, SIDE))
    };
    if !within_limit(&first) {
        return false;
    }
    let mut rows = first;
    narrow_inverse::transform(kind, &first, &mut rows, SIDE, ());
    if !DCT && horizontal_flip {
        rows.reverse();
    }
    let shifted = rows.map(Words::round_shift::<{ narrow_inverse::ROW_SHIFT_2 }>);
    let left = Words::transpose(core::array::from_fn(|i| shifted[i]));
    let right = Words::transpose(core::array::from_fn(|i| shifted[i + GROUP]));
    let mut columns = shifted;
    for i in 0..GROUP {
        (columns[i], columns[i + GROUP]) = Words::join_groups(left[i], right[i]);
    }
    if !within_limit(&columns) {
        return false;
    }
    let mut result = columns;
    narrow_inverse::transform(kind, &columns, &mut result, SIDE, ());
    let span = (SIDE - 1)
        .checked_mul(stride)
        .and_then(|last| last.checked_add(SIDE))
        .expect("inverse destination span");
    let dst = &mut dst[..span];
    let (start, step) = if !DCT && vertical_flip {
        ((SIDE - 1) * stride, -(stride as isize))
    } else {
        (0, stride as isize)
    };
    for (row, value) in result.into_iter().enumerate() {
        // SAFETY: the checked span covers all the sixteen-byte rows.
        let pixels = unsafe {
            let cells = dst.as_mut_ptr().add(start).offset(row as isize * step);
            core::slice::from_raw_parts_mut(cells, SIDE)
        };
        value
            .round_shift::<{ narrow_inverse::COLUMN_SHIFT }>()
            .add_to_pixels(pixels);
    }
    true
}

/// 10-bit `u16` counterpart of [`av1_inverse_add`] (`W >= 8 && H >= 8`).
///
/// # Safety
///
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn av1_inverse_add_u16<C: NarrowCoefficient, const W: usize, const H: usize>(
    kernels: (Kernel1d, Kernel1d),
    coeffs: &[C],
    nonzero_rows: usize,
    dst: &mut [u16],
    stride: usize,
    max_val: i32,
) {
    if W >= 2 * GROUP && H >= 2 * GROUP {
        narrow_inverse::inverse_lanes_u16::<Narrow16, C, W, H>(
            kernels,
            coeffs,
            nonzero_rows,
            dst,
            stride,
            max_val,
        );
    } else {
        narrow_inverse::inverse_lanes_u16::<Narrow, C, W, H>(
            kernels,
            coeffs,
            nonzero_rows,
            dst,
            stride,
            max_val,
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn guard_boundary_matches_scalar_on_both_sides() {
        if !crate::Isa::Avx2.is_supported() {
            return;
        }
        // SAFETY: AVX2 is supported (checked above).
        unsafe {
            super::super::narrow_inverse::tests::assert_guard_boundary(
                super::inverse_32_sparse,
                super::inverse_64_sparse,
            );
        }
    }
}
