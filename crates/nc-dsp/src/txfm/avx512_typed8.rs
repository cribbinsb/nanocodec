//! AV1 8×8, 8×16 and 16×8 typed forward transforms. The scalar/DSP
//! butterfly graph is shared with the wider AV1 path. Ice Lake VNNI
//! combines each pair of products with the Q13 rounding constant.

#![allow(clippy::inline_always)]

use super::{
    avx2_forward::Column as Words16, cospi, dct, forward_lanes::ForwardLanes,
    narrow_forward::ForwardWords,
};
use crate::av1_forward::{SQRT2, SQRT2_BITS, fadst8, fadst16};
use crate::av1_inverse::{Av1TxType, Kernel1d};
use crate::simd::{I16FilterLanes, avx2::I16x8};
use core::arch::x86_64::{
    __m128i, _mm_add_epi16, _mm_adds_epi16, _mm_loadu_si128, _mm_mulhrs_epi16, _mm_set1_epi16,
    _mm_setzero_si128, _mm_slli_epi16, _mm_storeu_si128, _mm_sub_epi16, _mm_unpackhi_epi16,
    _mm_unpacklo_epi16, _mm256_adds_epi16, _mm256_castsi256_si128, _mm256_cvtsepi32_epi16,
    _mm256_dpwssd_epi32, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_mulhrs_epi16,
    _mm256_set_m128i, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_slli_epi16, _mm256_srai_epi32,
    _mm256_storeu_si256,
};

const SIDE: usize = 8;
const BITS: u32 = 13;
const DCT: u8 = 0;
const ADST: u8 = 1;
const IDENTITY: u8 = 2;
const RECT_SCALE_FRACTION: i16 = ((SQRT2 - (1 << SQRT2_BITS)) << (15 - SQRT2_BITS)) as i16;

#[derive(Clone, Copy)]
struct Words(__m128i);

impl ForwardLanes for Words {
    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: private SIMD values inside the Ice Lake entry.
        unsafe { Self(_mm_set1_epi16(value as i16)) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: the packed stage bound covers this sum.
        unsafe { Self(_mm_add_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: the packed stage bound covers this difference.
        unsafe { Self(_mm_sub_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, BITS);
        // SAFETY: only the Ice Lake entry builds these lane values.
        // Row limits cover both the pre-add and the rounded output.
        unsafe {
            if (w0 == w1 || w0 == -w1) && w0.abs() < (1 << BITS) {
                let sum = if w0 == w1 { a.add(b) } else { a.sub(b) };
                let factor = _mm_set1_epi16((w0 << (15 - BITS)) as i16);
                return Self(_mm_mulhrs_epi16(sum.0, factor));
            }
            let pair = _mm256_set_m128i(_mm_unpackhi_epi16(a.0, b.0), _mm_unpacklo_epi16(a.0, b.0));
            let weights = _mm256_set1_epi32((w0 & 0xffff) | (w1 << 16));
            let sum = _mm256_dpwssd_epi32(_mm256_set1_epi32(1 << (BITS - 1)), pair, weights);
            Self(_mm256_cvtsepi32_epi16(
                _mm256_srai_epi32::<{ BITS as i32 }>(sum),
            ))
        }
    }
}

#[inline(always)]
fn axis<const KIND: u8, V: ForwardLanes>(input: &[V; SIDE], output: &mut [V; SIDE]) {
    match KIND {
        DCT => dct::fdct8(input, output, cospi(BITS), BITS),
        ADST => fadst8(input, output, BITS),
        _ => {
            for (out, &value) in output.iter_mut().zip(input) {
                *out = value.add(value);
            }
        }
    }
}

#[inline(always)]
unsafe fn transform<const V: u8, const H: u8>(
    input: *const i16,
    stride: usize,
    out: *mut i16,
    (vertical_flip, horizontal_flip): (bool, bool),
) {
    let mut incoming = [Words::splat(0); SIDE];
    // SAFETY: checked whole 8×8 input and output, and enabled ICL features.
    unsafe {
        let top = if vertical_flip {
            input.add((SIDE - 1) * stride)
        } else {
            input
        };
        let row_step = if vertical_flip {
            -(stride as isize)
        } else {
            stride as isize
        };
        for (row, value) in incoming.iter_mut().enumerate() {
            let words = _mm_loadu_si128(top.offset(row as isize * row_step).cast());
            *value = Words(_mm_slli_epi16::<2>(words));
        }
        let mut column_result = incoming;
        axis::<V, _>(&incoming, &mut column_result);
        let mut tile = [I16x8(_mm_setzero_si128()); SIDE];
        for (col, value) in tile.iter_mut().zip(column_result) {
            *col = I16x8(_mm_mulhrs_epi16(value.0, _mm_set1_epi16(1 << 14)));
        }
        let tile = I16x8::transpose_groups8(tile);
        for (row, value) in incoming.iter_mut().zip(tile) {
            *row = Words(value.0);
        }
        if horizontal_flip {
            incoming.reverse();
        }
        axis::<H, _>(&incoming, &mut column_result);
        for (i, value) in column_result.into_iter().enumerate() {
            _mm_storeu_si128(out.add(SIDE * i).cast(), value.0);
        }
    }
}

/// Eight-point DCT and ADST share the same Q13 constants on both axes.
/// After the one-bit middle shift, the maximum input is 2,886, within
/// the DCT limit of 4,095 and the ADST limit of 6,422.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
pub(crate) unsafe fn forward(kind: Av1TxType, input: &[i16], stride: usize, out: &mut [i16]) {
    let (v, h) = kind.kernels();
    let flip = (v == Kernel1d::FlipAdst, h == Kernel1d::FlipAdst);
    let axis = |kernel| match kernel {
        Kernel1d::Dct => DCT,
        Kernel1d::Adst | Kernel1d::FlipAdst => ADST,
        Kernel1d::Identity => IDENTITY,
    };
    let input = input.as_ptr();
    let out = out.as_mut_ptr();
    // SAFETY: the caller checked the geometry and enabled the full ICL tier.
    unsafe {
        match (axis(v), axis(h)) {
            (ADST, ADST) => transform::<ADST, ADST>(input, stride, out, flip),
            (DCT, ADST) => transform::<DCT, ADST>(input, stride, out, flip),
            (ADST, DCT) => transform::<ADST, DCT>(input, stride, out, flip),
            (IDENTITY, ADST) => transform::<IDENTITY, ADST>(input, stride, out, flip),
            (ADST, IDENTITY) => transform::<ADST, IDENTITY>(input, stride, out, flip),
            (IDENTITY, DCT) => transform::<IDENTITY, DCT>(input, stride, out, flip),
            (DCT, IDENTITY) => transform::<DCT, IDENTITY>(input, stride, out, flip),
            _ => unreachable!("square DCT and IDTX dispatch before typed transforms"),
        }
    }
}

#[inline(always)]
fn axis16<const KIND: u8, V: ForwardLanes>(input: &[V; 16], output: &mut [V; 16]) {
    if KIND == DCT {
        dct::fdct16(input, output, cospi(BITS), BITS);
    } else {
        fadst16(input, output, BITS);
    }
}

#[inline(always)]
fn transpose8(values: [Words; SIDE]) -> [I16x8; SIDE] {
    I16x8::transpose_groups8(values.map(|value| I16x8(value.0)))
}

#[inline(always)]
unsafe fn transform_rect<const WIDTH: usize, const V: u8, const H: u8>(
    input: *const i16,
    stride: usize,
    out: *mut i16,
    (vf, hf): (bool, bool),
) {
    // SAFETY: the caller checks the full rectangle before entry and
    // enables the packed word ISA. Each transpose keeps all coefficients.
    unsafe {
        if WIDTH == SIDE {
            let columns = core::array::from_fn(|r| {
                let row = if vf { 15 - r } else { r };
                Words(_mm_slli_epi16::<2>(_mm_loadu_si128(
                    input.add(row * stride).cast(),
                )))
            });
            let mut v = columns;
            axis16::<V, _>(&columns, &mut v);
            let quarter = _mm_set1_epi16(1 << 13);
            let lo = transpose8(core::array::from_fn(|r| {
                Words(_mm_mulhrs_epi16(v[r].0, quarter))
            }));
            let hi = transpose8(core::array::from_fn(|r| {
                Words(_mm_mulhrs_epi16(v[r + SIDE].0, quarter))
            }));
            let rows = core::array::from_fn(|c| {
                let col = if hf { 7 - c } else { c };
                Words16(_mm256_set_m128i(hi[col].0, lo[col].0))
            });
            let mut h = rows;
            axis::<H, _>(&rows, &mut h);
            let factor = _mm256_set1_epi16(RECT_SCALE_FRACTION);
            for (c, value) in h.into_iter().enumerate() {
                let scaled = _mm256_adds_epi16(value.0, _mm256_mulhrs_epi16(value.0, factor));
                _mm256_storeu_si256(out.add(c * 16).cast(), scaled);
            }
        } else {
            let columns = core::array::from_fn(|r| {
                let row = if vf { 7 - r } else { r };
                Words16(_mm256_slli_epi16::<2>(_mm256_loadu_si256(
                    input.add(row * stride).cast(),
                )))
            });
            let mut v = columns;
            axis::<V, _>(&columns, &mut v);
            let v = v.map(|row| row.round_shift::<2>().0);
            let lo = transpose8(v.map(|row| Words(_mm256_castsi256_si128(row))));
            let hi = transpose8(v.map(|row| Words(_mm256_extracti128_si256::<1>(row))));
            let rows = core::array::from_fn(|c| {
                let col = if hf { 15 - c } else { c };
                Words(if col < SIDE {
                    lo[col].0
                } else {
                    hi[col - SIDE].0
                })
            });
            let mut h = rows;
            axis16::<H, _>(&rows, &mut h);
            let factor = _mm_set1_epi16(RECT_SCALE_FRACTION);
            for (c, value) in h.into_iter().enumerate() {
                let scaled = _mm_adds_epi16(value.0, _mm_mulhrs_epi16(value.0, factor));
                _mm_storeu_si128(out.add(c * SIDE).cast(), scaled);
            }
        }
    }
}

/// The rectangular shapes use a two-bit middle shift. The bounds in
/// `range_probe` cover both Q13 row graphs after the largest column gain.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
pub(crate) unsafe fn rect<const WIDTH: usize>(
    kind: Av1TxType,
    input: &[i16],
    stride: usize,
    out: &mut [i16],
) -> bool {
    let (v, h) = kind.kernels();
    if v == Kernel1d::Identity || h == Kernel1d::Identity {
        return false;
    }
    let input = input.as_ptr();
    let out = out.as_mut_ptr();
    let flip = (v == Kernel1d::FlipAdst, h == Kernel1d::FlipAdst);
    // SAFETY: the checked entry supplies the rectangle and enabled ISA.
    unsafe {
        match (v == Kernel1d::Dct, h == Kernel1d::Dct) {
            (true, true) => transform_rect::<WIDTH, DCT, DCT>(input, stride, out, flip),
            (true, false) => transform_rect::<WIDTH, DCT, ADST>(input, stride, out, flip),
            (false, true) => transform_rect::<WIDTH, ADST, DCT>(input, stride, out, flip),
            (false, false) => transform_rect::<WIDTH, ADST, ADST>(input, stride, out, flip),
        }
    }
    true
}
