//! Fuse the two AV1 identity scales before transposing the coefficients.
//! Each coefficient depends on one residual. The rounded scales stay in
//! their original order, with no scratch between the two passes.

use crate::simd::{
    I16FilterLanes, I16Lanes,
    avx2::{I16x4, I16x8, I16x16},
    avx512_i16::I16x32,
};
use crate::txfm::av1_forward::{SHIFTS, SQRT2, SQRT2_BITS};
use crate::txfm::av1_inverse::Av1TxSize;

use core::arch::x86_64::{
    _mm_srli_si128, _mm_unpackhi_epi32, _mm_unpacklo_epi16, _mm_unpacklo_epi32,
    _mm256_castsi256_si128, _mm256_extracti128_si256, _mm256_set_m128i,
};

const ROWS: usize = 8;
const Q15: u32 = 15;
const ONE: i32 = 1 << SQRT2_BITS;

#[inline(always)]
#[allow(clippy::inline_always, reason = "constant identity factors per shape")]
fn scale<V: I16Lanes>(value: V, side: usize) -> V {
    match side {
        4 => value.add(value.mul_q15_round(V::splat(((SQRT2 - ONE) << (Q15 - SQRT2_BITS)) as i16))),
        8 => value.add(value),
        16 => value.add(value).add(value.mul_q15_round(V::splat(
            ((2 * SQRT2 - 2 * ONE) << (Q15 - SQRT2_BITS)) as i16,
        ))),
        _ => value.mul(V::splat(4)),
    }
}

#[inline(always)]
#[allow(
    clippy::inline_always,
    reason = "constant scale and rounding per shape"
)]
fn scale_both<V: I16Lanes, const W: usize, const H: usize>(value: V) -> V {
    let (input, middle, output) = const {
        let tx = Av1TxSize {
            width_log2: W.ilog2() as u8,
            height_log2: H.ilog2() as u8,
        };
        SHIFTS[tx.index().unwrap()]
    };
    debug_assert_eq!((input, output), (2, 0));
    if W == H && matches!(W, 8 | 32) {
        return value.mul(V::splat(if W == 8 { 8 } else { 4 }));
    }
    // The largest column scale has magnitude 4 * 4 * 255.
    // It, the mid shift and the row scale fit signed words.
    let col = scale(value.mul(V::splat(1 << input)), H);
    let col = if middle == 0 {
        col
    } else {
        col.add(V::splat(1 << (middle - 1))).sra(middle)
    };
    let value = scale(col, W);
    if W == 2 * H || H == 2 * W {
        // Whole plus fractional parts of sqrt(2) preserve the
        // original rounding, including negative ties.
        let factor = ((SQRT2 - ONE) << (Q15 - SQRT2_BITS)) as i16;
        value.add(value.mul_q15_round(V::splat(factor)))
    } else {
        value
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn fused4<const W: usize, const H: usize>(src: &[i16], stride: usize, out: &mut [i16]) {
    const SMALL: usize = 4;
    let out = &mut out[..W * H];
    for row in (0..H).step_by(SMALL) {
        for x in (0..W).step_by(SMALL) {
            let [a, b, c, d] =
                core::array::from_fn(|i| I16x4::load(&src[(row + i) * stride + x..]).0);
            let ab = _mm_unpacklo_epi16(a, b);
            let cd = _mm_unpacklo_epi16(c, d);
            let low = _mm_unpacklo_epi32(ab, cd);
            let high = _mm_unpackhi_epi32(ab, cd);
            let columns = I16x16(_mm256_set_m128i(high, low));
            let scaled = scale_both::<I16x16, W, H>(columns);
            if H == SMALL {
                scaled.store(&mut out[x * H..]);
            } else {
                let low = _mm256_castsi256_si128(scaled.0);
                let high = _mm256_extracti128_si256::<1>(scaled.0);
                let columns = [
                    low,
                    _mm_srli_si128::<8>(low),
                    high,
                    _mm_srli_si128::<8>(high),
                ];
                for (i, col) in columns.into_iter().enumerate() {
                    I16x4(col).store(&mut out[(x + i) * H + row..]);
                }
            }
        }
    }
}

#[inline(always)]
#[allow(
    clippy::inline_always,
    reason = "constant tile widths and scales per shape"
)]
fn fused<V: I16FilterLanes, const W: usize, const H: usize>(
    residual: &[i16],
    stride: usize,
    out: &mut [i16],
) {
    const {
        assert!(W.is_multiple_of(V::LANES) && H.is_multiple_of(ROWS));
        assert!(W >= 8 && W <= 32 && H >= 8 && H <= 32);
    }
    let out = &mut out[..W * H];
    for row in (0..H).step_by(ROWS) {
        for x in (0..W).step_by(V::LANES) {
            let tile = core::array::from_fn(|i| {
                let value = V::load(&residual[(row + i) * stride + x..]);
                scale_both::<V, W, H>(value)
            });
            for (i, column) in V::transpose_groups8(tile).into_iter().enumerate() {
                let offset = (x + i) * H + row;
                let target = &mut out[offset..];
                if V::LANES == ROWS {
                    column.store(target);
                } else {
                    let (a, rest) = target.split_at_mut(ROWS * H);
                    if V::LANES == 2 * ROWS {
                        column.store_halves(a, rest);
                    } else {
                        let (b, rest) = rest.split_at_mut(ROWS * H);
                        let (c, d) = rest.split_at_mut(ROWS * H);
                        column.store_quarters([a, b, c, d]);
                    }
                }
            }
        }
    }
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512dq,avx512vl")]
pub(super) unsafe fn try_icl(
    tx: Av1TxSize,
    residual: &[i16],
    stride: usize,
    out: &mut [i16],
) -> bool {
    match (tx.width(), tx.height()) {
        (4, 4) => fused4::<4, 4>(residual, stride, out),
        (4, 8) => fused4::<4, 8>(residual, stride, out),
        (4, 16) => fused4::<4, 16>(residual, stride, out),
        (8, 4) => fused4::<8, 4>(residual, stride, out),
        (16, 4) => fused4::<16, 4>(residual, stride, out),
        (8, 8) => fused::<I16x8, 8, 8>(residual, stride, out),
        (8, 16) => fused::<I16x8, 8, 16>(residual, stride, out),
        (8, 32) => fused::<I16x8, 8, 32>(residual, stride, out),
        (16, 8) => fused::<I16x16, 16, 8>(residual, stride, out),
        (16, 16) => fused::<I16x16, 16, 16>(residual, stride, out),
        (16, 32) => fused::<I16x16, 16, 32>(residual, stride, out),
        (32, 8) => fused::<I16x32, 32, 8>(residual, stride, out),
        (32, 16) => fused::<I16x32, 32, 16>(residual, stride, out),
        (32, 32) => fused::<I16x32, 32, 32>(residual, stride, out),
        _ => return false,
    }
    true
}
