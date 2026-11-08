//! NEON VP9 interpolation using libvpx's narrow outer-taps-first accumulation.
//! BSD-3-Clause attribution: `THIRD_PARTY.md`. The six outer taps sum to
//! [-10200,3060]; each positive centre product is <=32640. Saturating only
//! when adding these positive products preserves the final byte-clipped value.

use super::driver::{RowKernel, SHIFT};
use crate::Vp9Filter;
use core::arch::aarch64::{
    uint8x8_t, vdup_n_u8, vdup_n_u32, vld1_lane_u32, vld1_u8, vmlal_u8, vmlsl_u8, vmull_u8,
    vqaddq_s16, vqrshrun_n_s16, vreinterpret_u8_u32, vreinterpret_u32_u8, vreinterpretq_s16_u16,
    vst1_lane_u32, vst1_u8,
};
struct Neon;

impl RowKernel for Neon {
    type Filters = [uint8x8_t; 8];
    const LANES: usize = 8;
    #[inline(always)]
    unsafe fn prepare(taps: &[i16; 8]) -> Self::Filters {
        // SAFETY: NEON is enabled by the entry point.
        unsafe { taps.map(|tap| vdup_n_u8(tap.unsigned_abs() as u8)) }
    }
    #[inline(always)]
    unsafe fn run<const N: usize, const H: bool, const B: bool>(
        src: *const u8,
        dst: *mut u8,
        step: usize,
        f: &Self::Filters,
    ) {
        // SAFETY: each tap has N readable bytes and dst N writable bytes;
        // N=4 uses a four-byte lane load rather than overreading eight bytes.
        unsafe {
            let load = |k: usize| {
                let p = src.add(k * step);
                if N == 4 {
                    vreinterpret_u8_u32(vld1_lane_u32::<0>(p.cast(), vdup_n_u32(0)))
                } else {
                    vld1_u8(p)
                }
            };
            let sum = if B {
                vreinterpretq_s16_u16(vmlal_u8(vmull_u8(load(3), f[3]), load(4), f[4]))
            } else {
                // Signs are fixed by the two reference tables (range-proof test).
                // Widening byte multiplies avoid unpacking each tap separately.
                let mut outer = vmlal_u8(vmull_u8(load(1), f[1]), load(6), f[6]);
                for k in [0, 2, 5, 7] {
                    outer = vmlsl_u8(outer, load(k), f[k]);
                }
                let sum = vqaddq_s16(
                    vreinterpretq_s16_u16(outer),
                    vreinterpretq_s16_u16(vmull_u8(load(3), f[3])),
                );
                vqaddq_s16(sum, vreinterpretq_s16_u16(vmull_u8(load(4), f[4])))
            };
            let bytes = vqrshrun_n_s16::<{ SHIFT as i32 }>(sum);
            if N == 4 {
                vst1_lane_u32::<0>(dst.cast(), vreinterpret_u32_u8(bytes));
            } else {
                vst1_u8(dst, bytes);
            }
        }
    }
}
#[target_feature(enable = "neon")]
pub(super) unsafe fn convolve(
    kind: Vp9Filter,
    src: &[u8],
    stride: usize,
    phase: (usize, usize),
    size: (usize, usize),
    dst: &mut [u8],
) {
    // SAFETY: dispatch validated the input and this entry enables NEON.
    unsafe {
        super::driver::entry::<Neon>(kind, src, stride, phase, size, dst);
    }
}
