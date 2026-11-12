//! NEON VP9 interpolation with widening byte products of tap magnitudes.
//! Positive and negative products accumulate separately in u16 (each sum fits;
//! `positive_and_negative_sums_fit_u16`). Their saturating difference is the
//! filter sum clipped below at zero, so a rounding saturating narrow gives the
//! reference's round-shift-clip exactly, for every table.

use super::driver::{RowKernel, SHIFT, layout};
use crate::Vp9Filter;
use core::arch::aarch64::{
    uint8x8_t, vdup_n_u8, vdup_n_u32, vdupq_n_u16, vld1_lane_u32, vld1_u8, vmlal_u8, vmull_u8,
    vqrshrn_n_u16, vqsubq_u16, vreinterpret_u8_u32, vreinterpret_u32_u8, vst1_lane_u32, vst1_u8,
};
struct Neon;

impl RowKernel for Neon {
    type Filters = [uint8x8_t; 8];
    const LANES: usize = 8;
    #[inline(always)]
    unsafe fn prepare(taps: &[i16; 8]) -> Self::Filters {
        // SAFETY: NEON is enabled by the entry point; magnitudes are <=127.
        unsafe { taps.map(|tap| vdup_n_u8(tap.unsigned_abs() as u8)) }
    }
    #[inline(always)]
    unsafe fn run<const N: usize, const H: bool, const LAYOUT: u8>(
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
            let bytes = if LAYOUT == layout::BILINEAR {
                // Both centre taps are positive and sum to 128: no u16 overflow.
                vqrshrn_n_u16::<{ SHIFT as i32 }>(vmlal_u8(vmull_u8(load(3), f[3]), load(4), f[4]))
            } else {
                // Two independent chains; the zero starts fold into multiplies.
                let (mut positive, mut negative) = (vdupq_n_u16(0), vdupq_n_u16(0));
                for (k, &magnitude) in f.iter().enumerate() {
                    if layout::negative(LAYOUT, k) {
                        negative = vmlal_u8(negative, load(k), magnitude);
                    } else {
                        positive = vmlal_u8(positive, load(k), magnitude);
                    }
                }
                vqrshrn_n_u16::<{ SHIFT as i32 }>(vqsubq_u16(positive, negative))
            };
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
    dst_stride: usize,
) {
    // SAFETY: dispatch validated the input and this entry enables NEON.
    unsafe {
        super::driver::entry::<Neon>(kind, src, stride, phase, size, dst, dst_stride);
    }
}
