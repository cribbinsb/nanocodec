//! NEON sample kernels (`AArch64`).
//!
//! Moments: pairwise widening adds for the sum, `vmull_u8` squares (at most
//! 255^2 = 65025, exact in u16) accumulated pairwise into u32. Downscale:
//! `vpaddlq_u8` / `vpadalq_u8` sum each 2x2 box in u16, and `vrshrn_n_u16`
//! performs exactly the `(sum + 2) >> 2` rounding; 16 outputs per iteration,
//! with the scalar row function for the tail.
//!
//! Kernel contract: see the `sample` module docs.

use core::arch::aarch64::{
    vaddlvq_u16, vaddvq_u32, vcombine_u8, vdupq_n_u16, vdupq_n_u32, vget_high_u8, vget_low_u8,
    vld1_u8, vld1q_u8, vmull_u8, vpadalq_u8, vpadalq_u16, vpaddlq_u8, vrshrn_n_u16, vst1q_u8,
};

use super::{Moments, SampleFns, scalar};

/// Outputs produced per iteration of the downscale loop.
const DOWNSCALE_STEP: usize = 16;

/// The NEON kernel table. NEON is always available on `AArch64`.
pub(crate) fn sample_fns() -> SampleFns {
    SampleFns {
        moments_8x8_row,
        downscale_2x,
    }
}

/// [`moments_8x8`] for each block along a row.
#[target_feature(enable = "neon")]
unsafe fn moments_8x8_row(src: &[u8], src_stride: usize, out: &mut [Moments]) {
    for (i, m) in out.iter_mut().enumerate() {
        // SAFETY: block i lies inside the row (kernel contract).
        *m = unsafe { moments_8x8(&src[8 * i..], src_stride) };
    }
}

/// # Safety
///
/// Kernel contract (`sample` module docs).
#[target_feature(enable = "neon")]
unsafe fn moments_8x8(src: &[u8], src_stride: usize) -> Moments {
    let mut sum = vdupq_n_u16(0);
    let mut sum_sq = vdupq_n_u32(0);
    for y in (0..8).step_by(2) {
        // SAFETY: rows y and y + 1 (8 bytes each) are inside the block.
        let v = unsafe {
            vcombine_u8(
                vld1_u8(src.as_ptr().add(y * src_stride)),
                vld1_u8(src.as_ptr().add((y + 1) * src_stride)),
            )
        };
        sum = vpadalq_u8(sum, v);
        let (lo, hi) = (vget_low_u8(v), vget_high_u8(v));
        sum_sq = vpadalq_u16(sum_sq, vmull_u8(lo, lo));
        sum_sq = vpadalq_u16(sum_sq, vmull_u8(hi, hi));
    }
    Moments {
        sum: vaddlvq_u16(sum),
        sum_sq: vaddvq_u32(sum_sq),
    }
}

/// # Safety
///
/// Kernel contract (`sample` module docs).
#[target_feature(enable = "neon")]
unsafe fn downscale_2x(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    w: usize,
    h: usize,
) {
    let simd_width = w - w % DOWNSCALE_STEP;
    for y in 0..h {
        let top = &src[2 * y * src_stride..];
        let bottom = &src[(2 * y + 1) * src_stride..];
        let out = &mut dst[y * dst_stride..y * dst_stride + w];
        for x in (0..simd_width).step_by(DOWNSCALE_STEP) {
            // SAFETY: input bytes 2x .. 2x + 32 lie within the 2w-wide source
            // rows and outputs x .. x + 16 within the output row, since
            // x + 16 <= w (kernel contract).
            unsafe {
                let t = top.as_ptr().add(2 * x);
                let b = bottom.as_ptr().add(2 * x);
                let left = vpadalq_u8(vpaddlq_u8(vld1q_u8(t)), vld1q_u8(b));
                let right = vpadalq_u8(vpaddlq_u8(vld1q_u8(t.add(16))), vld1q_u8(b.add(16)));
                let means = vcombine_u8(vrshrn_n_u16::<2>(left), vrshrn_n_u16::<2>(right));
                vst1q_u8(out.as_mut_ptr().add(x), means);
            }
        }
        scalar::downscale_2x_row(
            &top[2 * simd_width..],
            &bottom[2 * simd_width..],
            &mut out[simd_width..],
        );
    }
}
