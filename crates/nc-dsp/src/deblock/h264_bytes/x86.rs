//! x86 lanes of the byte-lane H.264 deblocking filter (`h264_bytes`):
//! [`H264ByteLanes`] for the 128-bit (SSE4.1, inside the AVX2 kernels),
//! 256-bit and 512-bit byte registers, written once over each width's
//! intrinsic names, and the sixteen-line IO of the 128-bit narrow tier.
//!
//! x86 has no unsigned byte compare below AVX-512: `a < b` is
//! `max(a, b) != a`. `delta` and the strong sums widen to words: the 128-bit
//! `delta` by byte-pair multiply-adds in one 256-bit register, the others by
//! unpacking each 128-bit half, and the Ice Lake tier's 256-bit bytes into
//! 512-bit words. Rows transpose with the unpack ladder (bytes, words,
//! doublewords, quadwords).
#![allow(clippy::inline_always)] // lane operations inline into the kernels

use super::chroma::ChromaPairBytes;
use super::{H264ByteLanes, H264Bytes};
use crate::simd::avx2::{U8x16, U8x32, tier};
use crate::simd::avx512_u8::U8x64;
use crate::simd::{U8Lanes, layout};
use core::arch::x86_64::{
    __m128i, _mm_castpd_si128, _mm_castsi128_pd, _mm_cvtsi32_si128, _mm_cvtsi128_si32,
    _mm_extract_epi32, _mm_insert_epi32, _mm_loadh_pd, _mm_loadl_epi64, _mm_set_epi64x,
    _mm_set1_epi64x, _mm_setr_epi8, _mm_setzero_si128, _mm_shuffle_epi8, _mm_storeh_pd,
    _mm_storel_epi64, _mm_unpackhi_epi8, _mm_unpackhi_epi16, _mm_unpackhi_epi32,
    _mm_unpackhi_epi64, _mm_unpacklo_epi8, _mm_unpacklo_epi16, _mm_unpacklo_epi32,
    _mm_unpacklo_epi64,
};

/// The narrow tier's sixteen byte lanes (one SSE register).
pub(crate) type B = U8x16;
/// Two edges' byte lanes (AVX2).
pub(crate) type Pair = U8x32;
/// Two edges' byte lanes whose sums widen into 512-bit words (Ice Lake).
pub(crate) type IclPair = U8x32<{ layout::FULL }, { tier::ICL }>;
/// Four edges' byte lanes (AVX-512).
pub(crate) type Quad = U8x64;

/// The 8-bit sums of `delta` (`DELTA`) and the strong filter
/// (`STRONG`) in words of a width's `Reg`, from bytes of its `Source`
/// widened by `widen::<HIGH>` (the low or high eight bytes of each 128-bit
/// lane). The signed delta numerator is within ±1279, the strong sums at
/// most 2040.
macro_rules! word_equations {
    (DELTA) => {
        #[inline(always)]
        pub(super) fn delta<const HIGH: bool>(
            p1: Source,
            p0: Source,
            q0: Source,
            q1: Source,
        ) -> Reg {
            // SAFETY: the kernel enables this width's ISA; register-only.
            unsafe {
                let d = shl::<2>(subw(widen::<HIGH>(q0), widen::<HIGH>(p0)));
                let e = subw(widen::<HIGH>(p1), widen::<HIGH>(q1));
                ashr::<3>(addw(addw(d, e), splatw(4)))
            }
        }
    };
    (STRONG) => {
        /// `[x2', x1', x0']` from `[x3, x2, x1, x0, y0, y1]` (§8.7.2.4).
        #[inline(always)]
        pub(super) fn strong<const HIGH: bool>(v: [Source; 6]) -> [Reg; 3] {
            let [x3, x2, x1, x0, y0, y1] = [
                widen::<HIGH>(v[0]),
                widen::<HIGH>(v[1]),
                widen::<HIGH>(v[2]),
                widen::<HIGH>(v[3]),
                widen::<HIGH>(v[4]),
                widen::<HIGH>(v[5]),
            ];
            // SAFETY: the kernel enables this width's ISA; register-only.
            unsafe {
                let s = addw(addw(x1, x0), y0);
                let s2 = addw(s, x2);
                let (two, four) = (splatw(2), splatw(4));
                [
                    // (2·x3 + 3·x2 + x1 + x0 + y0 + 4) >> 3
                    lshr::<3>(addw(addw(shl::<1>(addw(x3, x2)), s2), four)),
                    // (x2 + x1 + x0 + y0 + 2) >> 2
                    lshr::<2>(addw(s2, two)),
                    // (x2 + 2·x1 + 2·x0 + 2·y0 + y1 + 4) >> 3
                    lshr::<3>(addw(addw(addw(s, s2), y1), four)),
                ]
            }
        }
    };
}

/// The operations of a width whose words are its own register halves: the
/// byte unpacks widen each 128-bit lane's low or high eight bytes, the
/// strong outputs pack back unsaturated (at most 255), and `less` and `any`
/// use the AVX2 compare.
macro_rules! unpacked_width {
    () => {
        type Source = Reg;
        #[inline(always)]
        fn widen<const HIGH: bool>(v: Reg) -> Reg {
            // SAFETY: the kernel enables this width's ISA.
            unsafe {
                if HIGH {
                    widenhi(v, zero())
                } else {
                    widenlo(v, zero())
                }
            }
        }
        word_equations!(STRONG);
        #[inline(always)]
        pub(super) fn strong_side(v: [Reg; 6]) -> [Reg; 3] {
            let (low, high) = (strong::<false>(v), strong::<true>(v));
            // SAFETY: the kernel enables this width's ISA.
            unsafe {
                [
                    packu(low[0], high[0]),
                    packu(low[1], high[1]),
                    packu(low[2], high[2]),
                ]
            }
        }
    };
}

/// `less` as `max(a, b) != a` and `any` from the byte sign bits (AVX2).
macro_rules! avx2_compare {
    ($cmpeq:ident, $movemask:ident) => {
        #[inline(always)]
        pub(super) fn less(a: Reg, b: Reg) -> Reg {
            // SAFETY: the kernel enables this width's ISA.
            unsafe { xor($cmpeq(maxu(a, b), a), splat(-1)) }
        }
        #[inline(always)]
        pub(super) fn any(a: Reg) -> bool {
            // SAFETY: the kernel enables this width's ISA.
            unsafe { $movemask(a) != 0 }
        }
    };
}

/// 128-bit operations; `delta` widens both halves into one 256-bit register.
mod xmm {
    use core::arch::x86_64::{
        __m128i as Reg, _mm_add_epi16 as addw, _mm_cmpeq_epi8, _mm_max_epu8 as maxu,
        _mm_movemask_epi8, _mm_packs_epi16, _mm_packus_epi16 as packu, _mm_set1_epi8 as splat,
        _mm_set1_epi16 as splatw, _mm_setzero_si128 as zero, _mm_slli_epi16 as shl,
        _mm_srli_epi16 as lshr, _mm_unpackhi_epi8 as widenhi, _mm_unpacklo_epi8 as widenlo,
        _mm_xor_si128 as xor, _mm256_add_epi16, _mm256_castsi256_si128, _mm256_extracti128_si256,
        _mm256_maddubs_epi16, _mm256_mulhrs_epi16, _mm256_set_m128i, _mm256_set1_epi16,
    };
    avx2_compare!(_mm_cmpeq_epi8, _mm_movemask_epi8);
    unpacked_width!();
    #[inline(always)]
    pub(super) fn normal_delta(p1: Reg, p0: Reg, q0: Reg, q1: Reg) -> Reg {
        // SAFETY: the x86 H.264 entry enables AVX2. The two byte dots are
        // within signed words and rounding preserves their sum.
        unsafe {
            let pair = |a, b| _mm256_set_m128i(widenhi(a, b), widenlo(a, b));
            let inner_taps = _mm256_set1_epi16(i16::from_le_bytes([4, 252]));
            let outer_taps = _mm256_set1_epi16(i16::from_le_bytes([1, 255]));
            let inner = _mm256_maddubs_epi16(pair(q0, p0), inner_taps);
            let outer = _mm256_maddubs_epi16(pair(p1, q1), outer_taps);
            // Rounded multiplication by 1/8 gives (sum + 4) >> 3.
            let delta =
                _mm256_mulhrs_epi16(_mm256_add_epi16(inner, outer), _mm256_set1_epi16(4096));
            _mm_packs_epi16(
                _mm256_castsi256_si128(delta),
                _mm256_extracti128_si256::<1>(delta),
            )
        }
    }
}

/// 256-bit operations, each 128-bit lane an edge.
mod ymm {
    use core::arch::x86_64::{
        __m256i as Reg, _mm256_add_epi16 as addw, _mm256_cmpeq_epi8, _mm256_max_epu8 as maxu,
        _mm256_movemask_epi8, _mm256_packs_epi16 as packs, _mm256_packus_epi16 as packu,
        _mm256_set1_epi8 as splat, _mm256_set1_epi16 as splatw, _mm256_setzero_si256 as zero,
        _mm256_slli_epi16 as shl, _mm256_srai_epi16 as ashr, _mm256_srli_epi16 as lshr,
        _mm256_sub_epi16 as subw, _mm256_unpackhi_epi8 as widenhi, _mm256_unpacklo_epi8 as widenlo,
        _mm256_xor_si256 as xor,
    };
    avx2_compare!(_mm256_cmpeq_epi8, _mm256_movemask_epi8);
    unpacked_width!();
    word_equations!(DELTA);
    #[inline(always)]
    pub(super) fn normal_delta(p1: Reg, p0: Reg, q0: Reg, q1: Reg) -> Reg {
        // SAFETY: the kernel enables AVX2; widening each half and packing
        // restores the byte order.
        unsafe {
            packs(
                delta::<false>(p1, p0, q0, q1),
                delta::<true>(p1, p0, q0, q1),
            )
        }
    }
}

/// 512-bit operations, each 128-bit lane an edge; compares use masks.
mod zmm {
    use core::arch::x86_64::{
        __m512i as Reg, _mm512_add_epi16 as addw, _mm512_cmp_epu8_mask, _mm512_movepi8_mask,
        _mm512_movm_epi8, _mm512_packs_epi16 as packs, _mm512_packus_epi16 as packu,
        _mm512_set1_epi16 as splatw, _mm512_setzero_si512 as zero, _mm512_slli_epi16 as shl,
        _mm512_srai_epi16 as ashr, _mm512_srli_epi16 as lshr, _mm512_sub_epi16 as subw,
        _mm512_unpackhi_epi8 as widenhi, _mm512_unpacklo_epi8 as widenlo,
    };
    /// The `_MM_CMPINT_LT` predicate.
    const LESS: i32 = 1;
    #[inline(always)]
    pub(super) fn less(a: Reg, b: Reg) -> Reg {
        // SAFETY: the kernel enables AVX-512BW.
        unsafe { _mm512_movm_epi8(_mm512_cmp_epu8_mask::<LESS>(a, b)) }
    }
    #[inline(always)]
    pub(super) fn any(a: Reg) -> bool {
        // SAFETY: the kernel enables AVX-512BW.
        unsafe { _mm512_movepi8_mask(a) != 0 }
    }
    unpacked_width!();
    word_equations!(DELTA);
    #[inline(always)]
    pub(super) fn normal_delta(p1: Reg, p0: Reg, q0: Reg, q1: Reg) -> Reg {
        // SAFETY: the kernel enables AVX-512BW; widening each half and
        // packing restores the byte order.
        unsafe {
            packs(
                delta::<false>(p1, p0, q0, q1),
                delta::<true>(p1, p0, q0, q1),
            )
        }
    }
}

/// 256-bit bytes whose sums widen whole into 512-bit words (Ice Lake: only
/// the widening operations use all 32 AVX-512 word lanes).
mod icl {
    pub(super) use super::ymm::{any, less};
    use core::arch::x86_64::{
        __m256i as Source, __m512i as Reg, _mm512_add_epi16 as addw, _mm512_cvtepu8_epi16,
        _mm512_cvtsepi16_epi8, _mm512_cvtusepi16_epi8, _mm512_set1_epi16 as splatw,
        _mm512_slli_epi16 as shl, _mm512_srai_epi16 as ashr, _mm512_srli_epi16 as lshr,
        _mm512_sub_epi16 as subw,
    };
    #[inline(always)]
    fn widen<const HIGH: bool>(v: Source) -> Reg {
        // SAFETY: the Ice Lake entry enables AVX-512BW; all 32 bytes widen.
        unsafe { _mm512_cvtepu8_epi16(v) }
    }
    word_equations!(DELTA);
    word_equations!(STRONG);
    #[inline(always)]
    pub(super) fn normal_delta(p1: Source, p0: Source, q0: Source, q1: Source) -> Source {
        // SAFETY: as `widen`; signed saturation precedes the exact tC clamp.
        unsafe { _mm512_cvtsepi16_epi8(delta::<false>(p1, p0, q0, q1)) }
    }
    #[inline(always)]
    pub(super) fn strong_side(v: [Source; 6]) -> [Source; 3] {
        let [a, b, c] = strong::<false>(v);
        // SAFETY: as `widen`; the shifted strong sums are in 0..=255.
        unsafe {
            [
                _mm512_cvtusepi16_epi8(a),
                _mm512_cvtusepi16_epi8(b),
                _mm512_cvtusepi16_epi8(c),
            ]
        }
    }
}

/// [`H264ByteLanes`] for a register type over its width's operations.
macro_rules! h264_byte_lanes {
    ($ty:ty, $ops:ident) => {
        impl H264ByteLanes for $ty {
            #[inline(always)]
            fn less(self, b: Self) -> Self {
                Self($ops::less(self.0, b.0))
            }
            #[inline(always)]
            fn any(self) -> bool {
                $ops::any(self.0)
            }
            #[inline(always)]
            fn normal_delta(p1: Self, p0: Self, q0: Self, q1: Self) -> Self {
                Self($ops::normal_delta(p1.0, p0.0, q0.0, q1.0))
            }
            #[inline(always)]
            fn strong_side(
                x3: Self,
                x2: Self,
                x1: Self,
                x0: Self,
                y0: Self,
                y1: Self,
            ) -> [Self; 3] {
                let [a, b, c] = $ops::strong_side([x3.0, x2.0, x1.0, x0.0, y0.0, y1.0]);
                [Self(a), Self(b), Self(c)]
            }
        }
    };
}
h264_byte_lanes!(B, xmm);
h264_byte_lanes!(Pair, ymm);
h264_byte_lanes!(IclPair, icl);
h264_byte_lanes!(Quad, zmm);

impl H264Bytes for B {
    #[inline(always)]
    fn from_halves(lo: u64, hi: u64) -> Self {
        // SAFETY: register-only.
        unsafe { Self(_mm_set_epi64x(hi as i64, lo as i64)) }
    }
    #[inline(always)]
    unsafe fn store_halves(self, lo: *mut u8, hi: *mut u8) {
        // SAFETY: the caller provides 8 writable bytes at each pointer.
        unsafe {
            _mm_storel_epi64(lo.cast(), self.0);
            _mm_storeh_pd(hi.cast(), _mm_castsi128_pd(self.0));
        }
    }
    #[inline(always)]
    unsafe fn load_rows_8(rows: [*const u8; 16]) -> [Self; 8] {
        // Interleave row pairs' bytes, then words, doublewords and
        // quadwords: after each stage a vector holds twice as many rows of
        // half as many columns.
        let mut bytes = [zero(); 8];
        for (k, v) in bytes.iter_mut().enumerate() {
            // SAFETY: the caller provides 8 readable bytes at each row.
            *v = unsafe {
                _mm_unpacklo_epi8(
                    _mm_loadl_epi64(rows[2 * k].cast()),
                    _mm_loadl_epi64(rows[2 * k + 1].cast()),
                )
            };
        }
        // SAFETY: register-only.
        unsafe {
            // Rows 4j..4j + 4, columns 0..4 (even k) or 4..8 (odd k).
            let mut words = [zero(); 8];
            for j in 0..4 {
                words[2 * j] = _mm_unpacklo_epi16(bytes[2 * j], bytes[2 * j + 1]);
                words[2 * j + 1] = _mm_unpackhi_epi16(bytes[2 * j], bytes[2 * j + 1]);
            }
            // Rows 8h..8h + 8, two columns each: {0, 1}, {2, 3}, {4, 5},
            // {6, 7} for h = 0 (vectors 0..4) and h = 1 (4..8).
            let mut dwords = [zero(); 8];
            for h in 0..2 {
                for c in 0..2 {
                    let (top, bottom) = (words[4 * h + c], words[4 * h + 2 + c]);
                    dwords[4 * h + 2 * c] = _mm_unpacklo_epi32(top, bottom);
                    dwords[4 * h + 2 * c + 1] = _mm_unpackhi_epi32(top, bottom);
                }
            }
            let mut out = [Self::splat(0); 8];
            for pair in 0..4 {
                let (low, high) = (dwords[pair], dwords[4 + pair]);
                out[2 * pair] = Self(_mm_unpacklo_epi64(low, high));
                out[2 * pair + 1] = Self(_mm_unpackhi_epi64(low, high));
            }
            out
        }
    }
    #[inline(always)]
    unsafe fn store_rows_8(columns: [Self; 8], rows: [*mut u8; 16]) {
        // The ladder backwards: interleave column pairs' bytes (lines 0..8
        // in the low unpack, 8..16 in the high), then words, then
        // doublewords, which leaves two whole rows per vector.
        // SAFETY: register-only.
        let rows_pairs = unsafe {
            let mut bytes = [zero(); 8];
            for k in 0..4 {
                let (a, b) = (columns[2 * k].0, columns[2 * k + 1].0);
                bytes[k] = _mm_unpacklo_epi8(a, b);
                bytes[4 + k] = _mm_unpackhi_epi8(a, b);
            }
            // Lines 4j..4j + 4 of columns 0..4 (`words[j]`) and 4..8
            // (`words[4 + j]`), j over lines 0..16 in fours.
            let mut words = [zero(); 8];
            for half in 0..2 {
                let base = 4 * half;
                words[2 * half] = _mm_unpacklo_epi16(bytes[base], bytes[base + 1]);
                words[2 * half + 1] = _mm_unpackhi_epi16(bytes[base], bytes[base + 1]);
                words[4 + 2 * half] = _mm_unpacklo_epi16(bytes[base + 2], bytes[base + 3]);
                words[4 + 2 * half + 1] = _mm_unpackhi_epi16(bytes[base + 2], bytes[base + 3]);
            }
            let mut pairs = [zero(); 8];
            for j in 0..4 {
                pairs[2 * j] = _mm_unpacklo_epi32(words[j], words[4 + j]);
                pairs[2 * j + 1] = _mm_unpackhi_epi32(words[j], words[4 + j]);
            }
            pairs
        };
        for (k, pair) in rows_pairs.into_iter().enumerate() {
            // SAFETY: the caller provides 8 writable bytes at each row.
            unsafe { Self(pair).store_halves(rows[2 * k], rows[2 * k + 1]) };
        }
    }
}

impl ChromaPairBytes for B {
    #[inline(always)]
    fn strengths(packed: u32) -> Self {
        // SAFETY: register-only.
        unsafe {
            let bytes = _mm_cvtsi32_si128(packed as i32);
            let lanes = _mm_setr_epi8(0, 0, 1, 1, 2, 2, 3, 3, 0, 0, 1, 1, 2, 2, 3, 3);
            Self(_mm_shuffle_epi8(bytes, lanes))
        }
    }
    #[inline(always)]
    fn clip_limits(values: &[i16; 4]) -> Self {
        // SAFETY: the array provides eight readable bytes. The load is unaligned.
        unsafe {
            // Read just the clip limits so the load can forward from their
            // store when the caller has just built the Edge.
            let words = _mm_set1_epi64x(values.as_ptr().cast::<i64>().read_unaligned());
            let lanes = _mm_setr_epi8(0, 0, 2, 2, 4, 4, 6, 6, 8, 8, 10, 10, 12, 12, 14, 14);
            Self(_mm_shuffle_epi8(words, lanes))
        }
    }
    #[inline(always)]
    unsafe fn load_halves(lo: *const u8, hi: *const u8) -> Self {
        // SAFETY: the caller provides 8 readable bytes at each pointer.
        unsafe {
            let low = _mm_castsi128_pd(_mm_loadl_epi64(lo.cast()));
            Self(_mm_castpd_si128(_mm_loadh_pd(low, hi.cast())))
        }
    }
    #[inline(always)]
    unsafe fn load_rows_4(rows: [*const u8; 16]) -> [Self; 4] {
        let mut quads = [zero(); 4];
        for (k, quad) in quads.iter_mut().enumerate() {
            // SAFETY: the caller provides 4 readable bytes at each row.
            *quad = unsafe {
                let mut v = _mm_cvtsi32_si128(rows[4 * k].cast::<i32>().read_unaligned());
                v = _mm_insert_epi32::<1>(v, rows[4 * k + 1].cast::<i32>().read_unaligned());
                v = _mm_insert_epi32::<2>(v, rows[4 * k + 2].cast::<i32>().read_unaligned());
                _mm_insert_epi32::<3>(v, rows[4 * k + 3].cast::<i32>().read_unaligned())
            };
        }
        let [a, b, c, d] = transpose_4x4_dwords([
            transpose_4x4_bytes(quads[0]),
            transpose_4x4_bytes(quads[1]),
            transpose_4x4_bytes(quads[2]),
            transpose_4x4_bytes(quads[3]),
        ]);
        [Self(a), Self(b), Self(c), Self(d)]
    }
    #[inline(always)]
    unsafe fn store_rows_4(columns: [Self; 4], rows: [*mut u8; 16]) {
        // Both 4x4 transposes are their own inverses.
        let dwords = transpose_4x4_dwords([columns[0].0, columns[1].0, columns[2].0, columns[3].0]);
        let quads = [
            transpose_4x4_bytes(dwords[0]),
            transpose_4x4_bytes(dwords[1]),
            transpose_4x4_bytes(dwords[2]),
            transpose_4x4_bytes(dwords[3]),
        ];
        for (k, quad) in quads.into_iter().enumerate() {
            // SAFETY: the caller provides 4 writable bytes at each row.
            unsafe {
                rows[4 * k]
                    .cast::<i32>()
                    .write_unaligned(_mm_cvtsi128_si32(quad));
                rows[4 * k + 1]
                    .cast::<i32>()
                    .write_unaligned(_mm_extract_epi32::<1>(quad));
                rows[4 * k + 2]
                    .cast::<i32>()
                    .write_unaligned(_mm_extract_epi32::<2>(quad));
                rows[4 * k + 3]
                    .cast::<i32>()
                    .write_unaligned(_mm_extract_epi32::<3>(quad));
            }
        }
    }
}

/// An all-zero register.
#[inline(always)]
fn zero() -> __m128i {
    // SAFETY: register-only.
    unsafe { _mm_setzero_si128() }
}

/// Transpose of each 4x4 byte matrix (four rows of four bytes) in place.
#[inline(always)]
fn transpose_4x4_bytes(v: __m128i) -> __m128i {
    // SAFETY: register-only (SSSE3).
    unsafe {
        _mm_shuffle_epi8(
            v,
            _mm_setr_epi8(0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15),
        )
    }
}

/// Transpose of the 4x4 matrix of 32-bit elements (vector `i`, element `j`).
#[inline(always)]
fn transpose_4x4_dwords(v: [__m128i; 4]) -> [__m128i; 4] {
    // SAFETY: register-only.
    unsafe {
        let (lo01, hi01) = (
            _mm_unpacklo_epi32(v[0], v[1]),
            _mm_unpackhi_epi32(v[0], v[1]),
        );
        let (lo23, hi23) = (
            _mm_unpacklo_epi32(v[2], v[3]),
            _mm_unpackhi_epi32(v[2], v[3]),
        );
        [
            _mm_unpacklo_epi64(lo01, lo23),
            _mm_unpackhi_epi64(lo01, lo23),
            _mm_unpacklo_epi64(hi01, hi23),
            _mm_unpackhi_epi64(hi01, hi23),
        ]
    }
}
