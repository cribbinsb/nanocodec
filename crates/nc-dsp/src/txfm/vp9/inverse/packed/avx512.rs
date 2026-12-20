//! AVX-512F/BW/VL VP9 inverse transforms:
//! - 16x16 DCT and ADST on 16 parallel i16 lanes (`__m256i`) with 512-bit
//!   `i32` rotation products (`__m512i`) and single-instruction `vpmovdw`
//!   truncation;
//! - 32x32 DCT on all 32 parallel i16 lanes in one `__m512i` per row/column
//!   (two 32-wide passes instead of eight 8-wide passes in AVX2).
//!
//! Narrower transforms (`8x8`, sparse corners `<= 8`) delegate to AVX2.

#![allow(clippy::inline_always)]

use core::arch::x86_64::{
    __m256i, __m512i, _mm_loadu_si128, _mm_packus_epi16, _mm_storeu_si128, _mm256_add_epi16,
    _mm256_castsi256_si128, _mm256_cvtepu8_epi16, _mm256_extracti128_si256, _mm256_loadu_si256,
    _mm256_mulhrs_epi16, _mm256_permute4x64_epi64, _mm256_set1_epi16, _mm256_setzero_si256,
    _mm256_storeu_si256, _mm256_sub_epi16, _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
    _mm512_add_epi16, _mm512_add_epi32, _mm512_castsi256_si512, _mm512_cvtepi16_epi8,
    _mm512_cvtepi32_epi16, _mm512_cvtepu8_epi16, _mm512_inserti64x4, _mm512_loadu_si512,
    _mm512_madd_epi16, _mm512_max_epi16, _mm512_min_epi16, _mm512_mulhrs_epi16,
    _mm512_permutexvar_epi64, _mm512_set1_epi16, _mm512_set1_epi32, _mm512_setr_epi64,
    _mm512_setzero_si512, _mm512_shuffle_i64x2, _mm512_srai_epi32, _mm512_storeu_si512,
    _mm512_sub_epi16, _mm512_sub_epi32, _mm512_unpackhi_epi16, _mm512_unpackhi_epi32,
    _mm512_unpackhi_epi64, _mm512_unpacklo_epi16, _mm512_unpacklo_epi32, _mm512_unpacklo_epi64,
};

use super::{COS_BITS, COSINE, Products, WideLanes, block_rows, doubled_weight, line};
use crate::Vp9Pass;
use crate::txfm::{avx2_forward::transpose16, dct, inverse_lanes::InverseLanes};

const COS_SHIFT: u32 = COS_BITS;
const SIDE16: usize = 16;
const SIDE32: usize = 32;

/// 16 parallel wrapping `i16` lanes in one YMM register.
#[derive(Clone, Copy)]
struct Words16(__m256i);

/// 16 parallel `i32` products in one ZMM register, in `[0..4 | 8..12 | 4..8 | 12..16]`
/// unpack order; `narrow` restores linear `[0..16]` order.
#[derive(Clone, Copy)]
struct Wide16(__m512i);

impl Products for Wide16 {
    type Narrow = Words16;

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: constructed only within AVX-512 entry points.
        unsafe { Self(_mm512_add_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: constructed only within AVX-512 entry points.
        unsafe { Self(_mm512_sub_epi32(self.0, other.0)) }
    }

    #[inline(always)]
    fn narrow(self) -> Words16 {
        // SAFETY: AVX-512F/VL enabled; vpmovdw truncates low 16 bits of each
        // i32 lane without saturation, and vpermq restores [0..16] order.
        unsafe {
            Words16(_mm256_permute4x64_epi64::<0xD8>(_mm512_cvtepi32_epi16(
                self.0,
            )))
        }
    }

    #[inline(always)]
    fn round14(self) -> Words16 {
        // SAFETY: AVX-512F enabled.
        unsafe {
            Self(_mm512_srai_epi32::<COS_SHIFT>(_mm512_add_epi32(
                self.0,
                _mm512_set1_epi32(1 << (COS_BITS - 1)),
            )))
            .narrow()
        }
    }
}

impl InverseLanes for Words16 {
    type Range = ();
    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: AVX-512F/BW/VL enabled.
        unsafe { Self(_mm256_set1_epi16(value as i16)) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: AVX-512F/BW/VL enabled.
        unsafe { Self(_mm256_add_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: AVX-512F/BW/VL enabled.
        unsafe { Self(_mm256_sub_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, COS_BITS);
        Self::products(w0, a, w1, b).round14()
    }

    #[inline(always)]
    fn mul_round(w: i32, a: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, COS_BITS);
        match doubled_weight(w) {
            Some(doubled) => {
                // SAFETY: AVX-512F/BW/VL enabled.
                unsafe { Self(_mm256_mulhrs_epi16(a.0, _mm256_set1_epi16(doubled))) }
            }
            None => a.wide(w).round14(),
        }
    }

    #[inline(always)]
    fn clamp_stage(self, (): ()) -> Self {
        self
    }
}

impl WideLanes for Words16 {
    type Wide = Wide16;

    #[inline(always)]
    fn wide(self, weight: i32) -> Wide16 {
        Self::products(weight, self, 0, self)
    }

    #[inline(always)]
    fn products(w0: i32, a: Self, w1: i32, b: Self) -> Wide16 {
        // SAFETY: AVX-512F/BW/VL enabled; interleave pairs into one ZMM and
        // compute all 16 i32 dot-products with a single vpmaddwd.
        unsafe {
            let lo = _mm256_unpacklo_epi16(a.0, b.0);
            let hi = _mm256_unpackhi_epi16(a.0, b.0);
            let pairs = _mm512_inserti64x4::<1>(_mm512_castsi256_si512(lo), hi);
            let packed = i32::from(w0 as u16) | (i32::from(w1 as u16) << 16);
            Wide16(_mm512_madd_epi16(pairs, _mm512_set1_epi32(packed)))
        }
    }
}

/// 32 parallel wrapping `i16` lanes in one ZMM register (full 32x32 row/column).
#[derive(Clone, Copy)]
struct Words32(__m512i);

impl InverseLanes for Words32 {
    type Range = ();
    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: AVX-512F/BW enabled.
        unsafe { Self(_mm512_set1_epi16(value as i16)) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: AVX-512F/BW enabled.
        unsafe { Self(_mm512_add_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: AVX-512F/BW enabled.
        unsafe { Self(_mm512_sub_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, COS_BITS);
        // SAFETY: AVX-512F/BW enabled; two 512-bit vpmaddwd + vpmovdw cover
        // all 32 lanes, then vpermq restores [0..32] order in one instruction.
        unsafe {
            let lo = _mm512_unpacklo_epi16(a.0, b.0);
            let hi = _mm512_unpackhi_epi16(a.0, b.0);
            let weights = _mm512_set1_epi32(i32::from(w0 as u16) | (i32::from(w1 as u16) << 16));
            let round = _mm512_set1_epi32(1 << (COS_BITS - 1));
            let n_lo = _mm512_cvtepi32_epi16(_mm512_srai_epi32::<COS_SHIFT>(_mm512_add_epi32(
                _mm512_madd_epi16(lo, weights),
                round,
            )));
            let n_hi = _mm512_cvtepi32_epi16(_mm512_srai_epi32::<COS_SHIFT>(_mm512_add_epi32(
                _mm512_madd_epi16(hi, weights),
                round,
            )));
            let combined = _mm512_inserti64x4::<1>(_mm512_castsi256_si512(n_lo), n_hi);
            let idx = _mm512_setr_epi64(0, 4, 1, 5, 2, 6, 3, 7);
            Self(_mm512_permutexvar_epi64(idx, combined))
        }
    }

    #[inline(always)]
    fn mul_round(w: i32, a: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, COS_BITS);
        match doubled_weight(w) {
            Some(doubled) => {
                // SAFETY: AVX-512F/BW enabled.
                unsafe { Self(_mm512_mulhrs_epi16(a.0, _mm512_set1_epi16(doubled))) }
            }
            None => Self::half_btf(w, a, 0, Self::splat(0), bit),
        }
    }

    #[inline(always)]
    fn clamp_stage(self, (): ()) -> Self {
        self
    }
}

/// 32x32 `i16` in-register transpose on 32 ZMM registers.
#[inline(always)]
unsafe fn transpose32(rows: [__m512i; SIDE32]) -> [__m512i; SIDE32] {
    // SAFETY: AVX-512F/BW enabled (caller contract).
    unsafe {
        let mut words = rows;
        for k in (0..SIDE32).step_by(2) {
            words[k] = _mm512_unpacklo_epi16(rows[k], rows[k + 1]);
            words[k + 1] = _mm512_unpackhi_epi16(rows[k], rows[k + 1]);
        }
        let mut dwords = words;
        for group in (0..SIDE32).step_by(4) {
            for pair in 0..2 {
                let (a, b) = (words[group + pair], words[group + pair + 2]);
                dwords[group + 2 * pair] = _mm512_unpacklo_epi32(a, b);
                dwords[group + 2 * pair + 1] = _mm512_unpackhi_epi32(a, b);
            }
        }
        let mut qwords = dwords;
        for group in (0..SIDE32).step_by(8) {
            for pair in 0..4 {
                let (a, b) = (dwords[group + pair], dwords[group + pair + 4]);
                qwords[group + 2 * pair] = _mm512_unpacklo_epi64(a, b);
                qwords[group + 2 * pair + 1] = _mm512_unpackhi_epi64(a, b);
            }
        }
        let mut out = qwords;
        for k in 0..8 {
            let (a, b, c, d) = (qwords[k], qwords[k + 8], qwords[k + 16], qwords[k + 24]);
            let (ab0, ab1) = (
                _mm512_shuffle_i64x2::<0x88>(a, b),
                _mm512_shuffle_i64x2::<0xdd>(a, b),
            );
            let (cd0, cd1) = (
                _mm512_shuffle_i64x2::<0x88>(c, d),
                _mm512_shuffle_i64x2::<0xdd>(c, d),
            );
            out[k] = _mm512_shuffle_i64x2::<0x88>(ab0, cd0);
            out[k + 16] = _mm512_shuffle_i64x2::<0xdd>(ab0, cd0);
            out[k + 8] = _mm512_shuffle_i64x2::<0x88>(ab1, cd1);
            out[k + 24] = _mm512_shuffle_i64x2::<0xdd>(ab1, cd1);
        }
        out
    }
}

#[inline(never)]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn pass16(kind: Vp9Pass, block: &mut [__m256i; SIDE16]) {
    let mut input = [Words16(block[0]); SIDE16];
    for (w, &v) in input.iter_mut().zip(block.iter()) {
        *w = Words16(v);
    }
    let mut output = input;
    line(kind, &input, &mut output);
    for (v, w) in block.iter_mut().zip(output) {
        *v = w.0;
    }
}

#[inline(never)]
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn pass32(block: &mut [__m512i; SIDE32]) {
    let mut input = [Words32(block[0]); SIDE32];
    for (w, &v) in input.iter_mut().zip(block.iter()) {
        *w = Words32(v);
    }
    let mut output = input;
    dct::idct32(&input, &mut output, &COSINE, COS_BITS, ());
    for (v, w) in block.iter_mut().zip(output) {
        *v = w.0;
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn inverse16(columns: Vp9Pass, rows: Vp9Pass, input: &[i16], output: &mut [i16]) {
    let input = &input[..SIDE16 * SIDE16];
    let output = &mut output[..SIDE16 * SIDE16];
    // SAFETY: AVX-512F/BW/VL enabled; slices cover 16x16 i16 samples.
    unsafe {
        let mut block = [_mm256_setzero_si256(); SIDE16];
        for (r, slot) in block.iter_mut().enumerate() {
            *slot = _mm256_loadu_si256(input.as_ptr().add(r * SIDE16).cast());
        }
        block = transpose16(block);
        pass16(rows, &mut block);
        block = transpose16(block);
        pass16(columns, &mut block);
        let scale = _mm256_set1_epi16(1 << (15 - 6));
        for (r, v) in block.into_iter().enumerate() {
            _mm256_storeu_si256(
                output.as_mut_ptr().add(r * SIDE16).cast(),
                _mm256_mulhrs_epi16(v, scale),
            );
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn inverse32(input: &[i16], output: &mut [i16]) {
    let input = &input[..SIDE32 * SIDE32];
    let output = &mut output[..SIDE32 * SIDE32];
    // SAFETY: AVX-512F/BW/VL enabled; slices cover 32x32 i16 samples.
    unsafe {
        let mut block = [_mm512_setzero_si512(); SIDE32];
        for (r, slot) in block.iter_mut().enumerate() {
            *slot = _mm512_loadu_si512(input.as_ptr().add(r * SIDE32).cast());
        }
        block = transpose32(block);
        pass32(&mut block);
        block = transpose32(block);
        pass32(&mut block);
        let scale = _mm512_set1_epi16(1 << (15 - 6));
        for (r, v) in block.into_iter().enumerate() {
            _mm512_storeu_si512(
                output.as_mut_ptr().add(r * SIDE32).cast(),
                _mm512_mulhrs_epi16(v, scale),
            );
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn inverse16_add(
    columns: Vp9Pass,
    rows: Vp9Pass,
    input: &[i16],
    dst: &mut [u8],
    stride: usize,
) {
    let input = &input[..SIDE16 * SIDE16];
    let dst = block_rows::<SIDE16>(dst, stride);
    // SAFETY: AVX-512F/BW/VL enabled; input/dst bounds validated above.
    unsafe {
        let mut block = [_mm256_setzero_si256(); SIDE16];
        for (r, slot) in block.iter_mut().enumerate() {
            *slot = _mm256_loadu_si256(input.as_ptr().add(r * SIDE16).cast());
        }
        block = transpose16(block);
        pass16(rows, &mut block);
        block = transpose16(block);
        pass16(columns, &mut block);
        let scale = _mm256_set1_epi16(1 << (15 - 6));
        for (r, v) in block.into_iter().enumerate() {
            let pixel = dst.add(r * stride).cast();
            let pred = _mm256_cvtepu8_epi16(_mm_loadu_si128(pixel));
            let sum = _mm256_add_epi16(pred, _mm256_mulhrs_epi16(v, scale));
            _mm_storeu_si128(
                pixel,
                _mm_packus_epi16(
                    _mm256_castsi256_si128(sum),
                    _mm256_extracti128_si256::<1>(sum),
                ),
            );
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn inverse32_add(input: &[i16], dst: &mut [u8], stride: usize) {
    let input = &input[..SIDE32 * SIDE32];
    let dst = block_rows::<SIDE32>(dst, stride);
    // SAFETY: AVX-512F/BW/VL enabled; input/dst bounds validated above.
    unsafe {
        let mut block = [_mm512_setzero_si512(); SIDE32];
        for (r, slot) in block.iter_mut().enumerate() {
            *slot = _mm512_loadu_si512(input.as_ptr().add(r * SIDE32).cast());
        }
        block = transpose32(block);
        pass32(&mut block);
        block = transpose32(block);
        pass32(&mut block);
        let scale = _mm512_set1_epi16(1 << (15 - 6));
        let zero = _mm512_setzero_si512();
        let max = _mm512_set1_epi16(255);
        for (r, v) in block.into_iter().enumerate() {
            let pixel = dst.add(r * stride).cast();
            let pred = _mm512_cvtepu8_epi16(_mm256_loadu_si256(pixel));
            let sum = _mm512_add_epi16(pred, _mm512_mulhrs_epi16(v, scale));
            let clipped = _mm512_min_epi16(_mm512_max_epi16(sum, zero), max);
            _mm256_storeu_si256(pixel, _mm512_cvtepi16_epi8(clipped));
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(crate) unsafe fn inverse(
    log2: u8,
    columns: Vp9Pass,
    rows: Vp9Pass,
    input: &[i16],
    output: &mut [i16],
) {
    // SAFETY: AVX-512F/BW/VL (and AVX2) are enabled.
    unsafe {
        match log2 {
            4 => inverse16(columns, rows, input, output),
            5 => inverse32(input, output),
            _ => super::avx2::inverse(log2, columns, rows, input, output),
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(crate) unsafe fn inverse_add(
    log2: u8,
    columns: Vp9Pass,
    rows: Vp9Pass,
    input: &[i16],
    nonzero: (usize, usize),
    dst: &mut [u8],
    dst_stride: usize,
) {
    let corner = nonzero.0.max(nonzero.1);
    // SAFETY: AVX-512F/BW/VL (and AVX2) are enabled.
    unsafe {
        match (log2, (columns, rows), corner) {
            (4, (Vp9Pass::Dct, Vp9Pass::Dct), 9..) => {
                inverse16_add(columns, rows, input, dst, dst_stride);
            }
            (4, _, 9..) if (columns, rows) != (Vp9Pass::Dct, Vp9Pass::Dct) => {
                inverse16_add(columns, rows, input, dst, dst_stride);
            }
            (5, (Vp9Pass::Dct, Vp9Pass::Dct), 17..) => {
                inverse32_add(input, dst, dst_stride);
            }
            _ => super::avx2::inverse_add(log2, columns, rows, input, nonzero, dst, dst_stride),
        }
    }
}
