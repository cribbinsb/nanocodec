//! SIMD128 VP9 interpolation, with narrow products and saturating centre adds.
//! Follows libvpx's accumulation order (BSD-3-Clause; `THIRD_PARTY.md`).
//! Outer taps plus rounding lie in [-10136,3124]. Centre products are positive;
//! saturation there is exact because overflows necessarily clip to byte 255.

use super::driver::{ROUND, RowKernel, SHIFT};
use crate::Vp9Filter;
use core::arch::wasm32::{
    i16x8_add, i16x8_add_sat, i16x8_shr, i16x8_splat, i16x8_sub, u8x16_narrow_i16x8, u8x16_splat,
    u16x8_extmul_low_u8x16, v128, v128_load32_zero, v128_load64_zero, v128_store32_lane,
    v128_store64_lane,
};
struct Simd128;
impl RowKernel for Simd128 {
    type Filters = [v128; 8];
    const LANES: usize = 8;
    #[inline(always)]
    unsafe fn prepare(taps: &[i16; 8]) -> Self::Filters {
        taps.map(|tap| u8x16_splat(tap.unsigned_abs() as u8))
    }
    #[inline(always)]
    unsafe fn run<const N: usize, const H: bool, const B: bool>(
        src: *const u8,
        dst: *mut u8,
        step: usize,
        f: &Self::Filters,
    ) {
        // SAFETY: all tap loads and output stores cover exactly N bytes;
        // the enclosing entry point enables SIMD128.
        unsafe {
            let load = |k: usize| {
                let p = src.add(k * step);
                if N == 4 {
                    v128_load32_zero(p.cast())
                } else {
                    v128_load64_zero(p.cast())
                }
            };
            let sum = if B {
                i16x8_add(
                    i16x8_add(
                        u16x8_extmul_low_u8x16(load(3), f[3]),
                        u16x8_extmul_low_u8x16(load(4), f[4]),
                    ),
                    i16x8_splat(ROUND),
                )
            } else {
                let mut sum = i16x8_add(
                    i16x8_add(
                        u16x8_extmul_low_u8x16(load(1), f[1]),
                        u16x8_extmul_low_u8x16(load(6), f[6]),
                    ),
                    i16x8_splat(ROUND),
                );
                for k in [0, 2, 5, 7] {
                    sum = i16x8_sub(sum, u16x8_extmul_low_u8x16(load(k), f[k]));
                }
                sum = i16x8_add_sat(sum, u16x8_extmul_low_u8x16(load(3), f[3]));
                i16x8_add_sat(sum, u16x8_extmul_low_u8x16(load(4), f[4]))
            };
            let bytes = u8x16_narrow_i16x8(i16x8_shr(sum, SHIFT), i16x8_splat(0));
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
) {
    // SAFETY: dispatch validated the input and this entry enables SIMD128.
    unsafe {
        super::driver::entry::<Simd128>(kind, src, stride, phase, size, dst);
    }
}
