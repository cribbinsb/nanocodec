//! SIMD128 VP9 interpolation with widening byte products of tap magnitudes.
//! Positive and negative products accumulate separately in u16 (each sum plus
//! rounding fits; `positive_and_negative_sums_fit_u16`). Their saturating
//! difference is the filter sum clipped below at zero; rounding, a logical
//! shift and a saturating narrow then give the reference result exactly.

use super::driver::{ROUND, RowKernel, SHIFT, layout};
use crate::Vp9Filter;
use core::arch::wasm32::{
    i16x8_add, u8x16_narrow_i16x8, u8x16_splat, u16x8_extmul_low_u8x16, u16x8_shr, u16x8_splat,
    u16x8_sub_sat, v128, v128_load32_zero, v128_load64_zero, v128_store32_lane, v128_store64_lane,
};
struct Simd128;
impl RowKernel for Simd128 {
    type Filters = [v128; 8];
    const LANES: usize = 8;
    #[inline(always)]
    unsafe fn prepare(taps: &[i16; 8]) -> Self::Filters {
        // Magnitudes are <=127 for nonidentity phases.
        taps.map(|tap| u8x16_splat(tap.unsigned_abs() as u8))
    }
    #[inline(always)]
    unsafe fn run<const N: usize, const H: bool, const LAYOUT: u8>(
        src: *const u8,
        dst: *mut u8,
        step: usize,
        f: &Self::Filters,
    ) {
        // SAFETY: all tap loads and output stores cover exactly N bytes;
        // the enclosing entry point enables SIMD128.
        unsafe {
            let product = |k: usize| {
                let p = src.add(k * step);
                let pixels = if N == 4 {
                    v128_load32_zero(p.cast())
                } else {
                    v128_load64_zero(p.cast())
                };
                u16x8_extmul_low_u8x16(pixels, f[k])
            };
            let clipped = if LAYOUT == layout::BILINEAR {
                // Both centre taps are positive and sum to 128: no u16 overflow.
                i16x8_add(product(3), product(4))
            } else {
                let (mut positive, mut negative) = (u16x8_splat(0), u16x8_splat(0));
                for k in 0..8 {
                    if layout::negative(LAYOUT, k) {
                        negative = i16x8_add(negative, product(k));
                    } else {
                        positive = i16x8_add(positive, product(k));
                    }
                }
                u16x8_sub_sat(positive, negative)
            };
            let shifted = u16x8_shr(i16x8_add(clipped, u16x8_splat(ROUND as u16)), SHIFT);
            let bytes = u8x16_narrow_i16x8(shifted, u16x8_splat(0));
            if N == 4 {
                v128_store32_lane::<0>(bytes, dst.cast());
            } else {
                v128_store64_lane::<0>(bytes, dst.cast());
            }
        }
    }
}
#[target_feature(enable = "simd128")]
pub(super) unsafe fn convolve(
    kind: Vp9Filter,
    src: &[u8],
    stride: usize,
    phase: (usize, usize),
    size: (usize, usize),
    dst: &mut [u8],
    dst_stride: usize,
) {
    // SAFETY: dispatch validated the input and this entry enables SIMD128.
    unsafe {
        super::driver::entry::<Simd128>(kind, src, stride, phase, size, dst, dst_stride);
    }
}
