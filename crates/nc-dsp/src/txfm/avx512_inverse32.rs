//! Guarded byte inverse DCT32. The wide passes follow dav1d's Ice Lake
//! `itx_avx512.asm` (BSD-2-Clause). The shared libaom graph and L1 guard
//! keep both the sparse and dense paths exact.

#![allow(clippy::inline_always)]

use super::COSPI_12;
use super::avx2_inverse::{Narrow, Narrow16, inverse_32_sparse};
use super::dct::{
    idct32_half_scheduled, idct32_low8, idct32_low8_half_scheduled, idct32_low16_half_scheduled,
};
use super::generic::{INVERSE_COLUMN_SHIFT, INVERSE_COS_BIT};
use super::inverse_lanes::{InverseLanes, NARROW_INVERSE_L1_LIMIT};
use super::narrow_inverse::{NarrowLanes, ROW_SHIFT_2};
use crate::simd::I16FilterLanes;
use crate::simd::avx512_i16::I16x32;
use core::arch::x86_64::{
    _mm256_adds_epu16, _mm256_loadu_si256, _mm256_storeu_si256, _mm512_abs_epi16, _mm512_add_epi16,
    _mm512_adds_epu16, _mm512_castsi128_si512, _mm512_castsi256_si512, _mm512_cmpgt_epu16_mask,
    _mm512_cvtepu8_epi16, _mm512_cvtusepi16_epi8, _mm512_dpwssd_epi32, _mm512_inserti32x4,
    _mm512_inserti64x4, _mm512_loadu_si512, _mm512_max_epi16, _mm512_mulhrs_epi16,
    _mm512_packs_epi32, _mm512_permutex2var_epi64, _mm512_set1_epi16, _mm512_set1_epi32,
    _mm512_setr_epi64, _mm512_setzero_si512, _mm512_shuffle_i32x4, _mm512_srai_epi32,
    _mm512_sub_epi16, _mm512_unpackhi_epi16, _mm512_unpacklo_epi16,
};

const SIDE: usize = 32;
const LIVE: usize = 8;
const BITS: u32 = INVERSE_COS_BIT;

impl InverseLanes for I16x32 {
    type Range = ();
    #[inline(always)]
    fn splat(value: i32) -> Self {
        // SAFETY: this trait implementation is used only by the ICL inverse.
        unsafe { Self(_mm512_set1_epi16(value as i16)) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: the guard proves the sum stays in the word range.
        unsafe { Self(_mm512_add_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: the guard proves the difference stays in the word range.
        unsafe { Self(_mm512_sub_epi16(self.0, other.0)) }
    }

    #[inline(always)]
    fn half_btf(w0: i32, a: Self, w1: i32, b: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, BITS);
        if w0.abs() < (1 << BITS) {
            if w0 == w1 {
                return Self::mul_round(w0, a.add(b), bit);
            }
            if w0 == -w1 {
                return Self::mul_round(w0, a.sub(b), bit);
            }
        }
        // SAFETY: only the ICL inverse uses these lanes. The Q12 pair
        // products and rounding offset fit dwords before exact narrowing.
        unsafe {
            let weights = _mm512_set1_epi32((w0 & 0xffff) | (w1 << 16));
            let round = _mm512_set1_epi32(1 << (BITS - 1));
            let lo = _mm512_dpwssd_epi32(round, _mm512_unpacklo_epi16(a.0, b.0), weights);
            let hi = _mm512_dpwssd_epi32(round, _mm512_unpackhi_epi16(a.0, b.0), weights);
            Self(_mm512_packs_epi32(
                _mm512_srai_epi32::<BITS>(lo),
                _mm512_srai_epi32::<BITS>(hi),
            ))
        }
    }

    #[inline(always)]
    fn mul_round(w: i32, a: Self, bit: u32) -> Self {
        debug_assert_eq!(bit, BITS);
        // SAFETY: the inverse constants have absolute value below 4096.
        unsafe {
            Self(_mm512_mulhrs_epi16(
                a.0,
                _mm512_set1_epi16((w << (15 - BITS)) as i16),
            ))
        }
    }

    #[inline(always)]
    fn clamp_stage(self, (): ()) -> Self {
        self
    }
}

/// Checked low-eight, low-sixteen and full coefficient squares.
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
pub(crate) unsafe fn sparse32(coeffs: &[i16], dst: &mut [u8], stride: usize, limit: usize) {
    // SAFETY: dispatch validated both buffer extents. A failed guard writes
    // nothing, so fallback receives the original coefficients and pixels.
    unsafe {
        let applied = match limit {
            LIVE => low8(coeffs, dst, stride),
            16 => low16(coeffs, dst, stride),
            SIDE => full32(coeffs, dst, stride),
            _ => false,
        };
        if !applied {
            inverse_32_sparse(coeffs, dst, stride, limit);
        }
    }
}

#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
fn join_tiles<const REPEAT_LANE: i32>(a: I16x32, b: I16x32, c: I16x32, d: I16x32) -> I16x32 {
    I16x32(_mm512_shuffle_i32x4::<0x88>(
        _mm512_shuffle_i32x4::<REPEAT_LANE>(a.0, b.0),
        _mm512_shuffle_i32x4::<REPEAT_LANE>(c.0, d.0),
    ))
}

/// Both passes cover 32 lanes. Transpose each group of four 8×8 tiles
/// within its lanes, then join the corresponding lanes of the four groups.
#[inline(never)]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn full32(coeffs: &[i16], dst: &mut [u8], stride: usize) -> bool {
    let coeffs = &coeffs[..SIDE * SIDE];
    let input = core::array::from_fn(|i| {
        // SAFETY: i is a column in the checked coefficient square.
        I16x32(unsafe { _mm512_loadu_si512(coeffs.as_ptr().add(i * SIDE).cast()) })
    });
    if !column_norm_fits(input) {
        return false;
    }
    let mut rows = input;
    idct32_half_scheduled(&input, &mut rows, &COSPI_12, BITS, ());
    let transpose = |base: usize| {
        let shift = _mm512_set1_epi16(1 << (15 - ROW_SHIFT_2));
        I16x32::transpose_groups8(core::array::from_fn(|i| {
            I16x32(_mm512_mulhrs_epi16(rows[base + i].0, shift))
        }))
    };
    let [a, b, c, d] = core::array::from_fn(|group| transpose(group * LIVE));
    let columns: [I16x32; SIDE] = core::array::from_fn(|i| {
        let lane = i % LIVE;
        let args = (a[lane], b[lane], c[lane], d[lane]);
        match i / LIVE {
            0 => join_tiles::<0x00>(args.0, args.1, args.2, args.3),
            1 => join_tiles::<0x55>(args.0, args.1, args.2, args.3),
            2 => join_tiles::<0xaa>(args.0, args.1, args.2, args.3),
            _ => join_tiles::<0xff>(args.0, args.1, args.2, args.3),
        }
    });
    finish_columns(columns, dst, stride)
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn low8(coeffs: &[i16], dst: &mut [u8], stride: usize) -> bool {
    type Row = Narrow<true>;
    let coeffs = &coeffs[..SIDE * SIDE];
    let row_zero = Row::splat(0);
    let mut input = [row_zero; SIDE];
    let mut norm = Row::norm_zero();
    for (col, value) in input[..LIVE].iter_mut().enumerate() {
        *value = Row::load_i16(&coeffs[col * SIDE..]);
        norm = value.accumulate_l1(norm);
    }
    if !Row::within_limit(norm, NARROW_INVERSE_L1_LIMIT) {
        return false;
    }
    let mut row_result = [row_zero; SIDE];
    idct32_low8(&input, &mut row_result, &COSPI_12, BITS, ());
    let tiles = core::array::from_fn(|col| {
        let a = row_result[col].round_shift::<2>().0;
        let b = row_result[col + 8].round_shift::<2>().0;
        let c = row_result[col + 16].round_shift::<2>().0;
        let d = row_result[col + 24].round_shift::<2>().0;
        I16x32(_mm512_inserti32x4::<3>(
            _mm512_inserti32x4::<2>(_mm512_inserti32x4::<1>(_mm512_castsi128_si512(a), b), c),
            d,
        ))
    });
    finish_columns(I16x32::transpose_groups8(tiles), dst, stride)
}

/// A sixteen-row YMM pass feeds two tile transposes and one ZMM column pass.
#[inline(never)]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn low16(coeffs: &[i16], dst: &mut [u8], stride: usize) -> bool {
    type Row = Narrow16<true>;
    const ACTIVE: usize = 16;
    let coeffs = &coeffs[..SIDE * SIDE];
    let mut input = [Row::splat(0); SIDE];
    let mut norms = [Row::norm_zero(); 2];
    for (col, value) in input[..ACTIVE].iter_mut().enumerate() {
        *value = Row::load_i16(&coeffs[col * SIDE..]);
        let chain = col % 2;
        norms[chain] = value.accumulate_l1(norms[chain]);
    }
    if !Row::within_limit(
        _mm256_adds_epu16(norms[0], norms[1]),
        NARROW_INVERSE_L1_LIMIT,
    ) {
        return false;
    }
    let mut rows = input;
    idct32_low16_half_scheduled(&input, &mut rows, &COSPI_12, BITS, ());

    let transpose = |base: usize| {
        I16x32::transpose_groups8(core::array::from_fn(|i| {
            let left = rows[base + i].round_shift::<2>().0;
            let right = rows[base + i + ACTIVE].round_shift::<2>().0;
            I16x32(_mm512_inserti64x4::<1>(_mm512_castsi256_si512(left), right))
        }))
    };
    let left = transpose(0);
    let right = transpose(LIVE);
    let columns: [I16x32; ACTIVE] = core::array::from_fn(|i| {
        // Each 64-bit pair selects eight columns from one of the four tiles.
        let order = if i < LIVE {
            _mm512_setr_epi64(0, 1, 8, 9, 4, 5, 12, 13)
        } else {
            _mm512_setr_epi64(2, 3, 10, 11, 6, 7, 14, 15)
        };
        I16x32(_mm512_permutex2var_epi64(
            left[i % LIVE].0,
            order,
            right[i % LIVE].0,
        ))
    });
    finish_columns(columns, dst, stride)
}

#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
fn finish_columns<const ACTIVE: usize>(
    columns: [I16x32; ACTIVE],
    dst: &mut [u8],
    stride: usize,
) -> bool {
    let mut input = [<I16x32 as InverseLanes>::splat(0); SIDE];
    input[..ACTIVE].copy_from_slice(&columns);
    if !column_norm_fits(columns) {
        return false;
    }
    let mut output = [<I16x32 as InverseLanes>::splat(0); SIDE];
    if ACTIVE == SIDE {
        idct32_half_scheduled(&input, &mut output, &COSPI_12, BITS, ());
    } else if ACTIVE == LIVE {
        idct32_low8_half_scheduled(&input, &mut output, &COSPI_12, BITS, ());
    } else {
        idct32_low16_half_scheduled(&input, &mut output, &COSPI_12, BITS, ());
    }
    let destination = dst.as_mut_ptr();
    let add_row = |row: usize, value: I16x32| {
        // SAFETY: output has 32 complete 32-pixel rows.
        unsafe { add_row32(destination.add(row * stride), value) }
    };
    // Consume each final butterfly pair together.
    macro_rules! add_pairs {
        ($($row:literal),+ $(,)?) => {
            $(add_row($row, output[$row]);
              add_row(SIDE - 1 - $row, output[SIDE - 1 - $row]);)+
        };
    }
    add_pairs!(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15);
    true
}

#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
pub(super) fn column_norm_fits<const ACTIVE: usize>(columns: [I16x32; ACTIVE]) -> bool {
    let mut norm = _mm512_setzero_si512();
    for value in columns {
        norm = _mm512_adds_epu16(norm, _mm512_abs_epi16(value.0));
    }
    _mm512_cmpgt_epu16_mask(norm, _mm512_set1_epi16(NARROW_INVERSE_L1_LIMIT as i16)) == 0
}

/// Round and clip one 32-pixel row. The caller covers the writable span.
#[inline]
#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
pub(super) unsafe fn add_row32(pixels: *mut u8, value: I16x32) {
    let shift = _mm512_set1_epi16(1 << (15 - INVERSE_COLUMN_SHIFT));
    // SAFETY: the caller covers 32 writable pixels. The rounded residual
    // and zero-extended prediction sum stay in the i16 range.
    unsafe {
        let pred = _mm512_cvtepu8_epi16(_mm256_loadu_si256(pixels.cast()));
        let delta = _mm512_mulhrs_epi16(value.0, shift);
        let sum = _mm512_max_epi16(_mm512_add_epi16(pred, delta), _mm512_setzero_si512());
        _mm256_storeu_si256(pixels.cast(), _mm512_cvtusepi16_epi8(sum));
    }
}
