//! NEON residual and variance kernels: the generic kernels on 8 lanes (4 for
//! 4-wide blocks).
//!
//! Kernel contract: see the `diff` module docs. Each width has its own
//! kernels so scratch buffers are sized for that width.

use super::generic::{self, FIRST_PASS_ROWS};
use super::{DiffFns, Variance};
use crate::simd::neon::{I16x4, I16x8};

/// The NEON residual table (NEON is always present on `AArch64`).
pub(crate) fn diff_fns() -> DiffFns {
    DiffFns {
        residual: [
            residual_w4,
            residual_w8,
            residual_w16,
            residual_w32,
            residual_w64,
        ],
        add_residual: [
            add_residual_w4,
            add_residual_w8,
            add_residual_w16,
            add_residual_w32,
            add_residual_w64,
        ],
        variance: [
            variance_w4,
            variance_w8,
            variance_w16,
            variance_w32,
            variance_w64,
        ],
        sub_pixel_variance: [
            sub_pixel_variance_w4,
            sub_pixel_variance_w8,
            sub_pixel_variance_w16,
            sub_pixel_variance_w32,
            sub_pixel_variance_w64,
        ],
    }
}

/// Defines the four kernels of one width on one lane type.
macro_rules! width_kernels {
    ($lanes:ty, $width:literal, $residual:ident, $add:ident, $variance:ident, $subpel:ident) => {
        #[target_feature(enable = "neon")]
        unsafe fn $residual(
            src: &[u8],
            src_stride: usize,
            pred: &[u8],
            pred_stride: usize,
            out: &mut [i16],
            out_stride: usize,
            h: usize,
        ) {
            // SAFETY: NEON is enabled for this function.
            unsafe {
                generic::residual::<$lanes>(
                    src,
                    src_stride,
                    pred,
                    pred_stride,
                    out,
                    out_stride,
                    $width,
                    h,
                );
            }
        }

        #[target_feature(enable = "neon")]
        unsafe fn $add(
            dst: &mut [u8],
            dst_stride: usize,
            residual: &[i16],
            residual_stride: usize,
            h: usize,
        ) {
            // SAFETY: NEON is enabled for this function.
            unsafe {
                generic::add_residual::<$lanes>(
                    dst,
                    dst_stride,
                    residual,
                    residual_stride,
                    $width,
                    h,
                );
            }
        }

        #[target_feature(enable = "neon")]
        unsafe fn $variance(
            src: &[u8],
            src_stride: usize,
            pred: &[u8],
            pred_stride: usize,
            h: usize,
        ) -> Variance {
            // SAFETY: NEON is enabled for this function.
            unsafe { generic::variance::<$lanes>(src, src_stride, pred, pred_stride, $width, h) }
        }

        #[target_feature(enable = "neon")]
        unsafe fn $subpel(
            rf: &[u8],
            ref_stride: usize,
            x_offset: usize,
            y_offset: usize,
            src: &[u8],
            src_stride: usize,
            h: usize,
        ) -> Variance {
            let mut first = [0i16; FIRST_PASS_ROWS * $width];
            // SAFETY: NEON is enabled for this function.
            unsafe {
                generic::sub_pixel_variance::<$lanes>(
                    rf, ref_stride, x_offset, y_offset, src, src_stride, $width, h, &mut first,
                )
            }
        }
    };
}

width_kernels!(
    I16x4,
    4,
    residual_w4,
    add_residual_w4,
    variance_w4,
    sub_pixel_variance_w4
);
width_kernels!(
    I16x8,
    8,
    residual_w8,
    add_residual_w8,
    variance_w8,
    sub_pixel_variance_w8
);
width_kernels!(
    I16x8,
    16,
    residual_w16,
    add_residual_w16,
    variance_w16,
    sub_pixel_variance_w16
);
width_kernels!(
    I16x8,
    32,
    residual_w32,
    add_residual_w32,
    variance_w32,
    sub_pixel_variance_w32
);
width_kernels!(
    I16x8,
    64,
    residual_w64,
    add_residual_w64,
    variance_w64,
    sub_pixel_variance_w64
);
