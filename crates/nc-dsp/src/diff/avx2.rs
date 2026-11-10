//! AVX2 residual and variance kernels: the generic kernels on 16 lanes (8
//! for 8-wide blocks, 4 for 4-wide ones).
//!
//! Kernel contract: see the `diff` module docs.

use super::generic;
use super::{DiffFns, Variance, VarianceEnergy};
use crate::simd::avx2::{I16x4, I16x8, I16x16};

/// The residual table.
///
/// # Safety
///
/// The CPU must support AVX2 (`Isa::Avx2.is_supported()`).
pub(crate) unsafe fn diff_fns() -> DiffFns {
    DiffFns {
        residual: [
            residual_w4::<false>,
            residual_w8::<false>,
            residual_w16::<false>,
            residual_w32::<false>,
            residual_w64::<false>,
        ],
        residual_sad: [
            residual_w4::<true>,
            residual_w8::<true>,
            residual_w16::<true>,
            residual_w32::<true>,
            residual_w64::<true>,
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
        variance_energy: [
            variance_energy_w4,
            variance_energy_w8,
            variance_energy_w16,
            variance_energy_w32,
            variance_energy_w64,
        ],
        block_sums: [
            block_sums_w4,
            block_sums_w8,
            block_sums_w16,
            block_sums_w32,
            block_sums_w64,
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
    ($lanes:ty, $width:literal, $residual:ident, $add:ident, $variance:ident, $energy:ident, $subpel:ident) => {
        #[target_feature(enable = "avx2")]
        unsafe fn $residual<const SUM_ABS: bool>(
            src: &[u8],
            src_stride: usize,
            pred: &[u8],
            pred_stride: usize,
            out: &mut [i16],
            out_stride: usize,
            h: usize,
        ) -> u32 {
            // SAFETY: AVX2 is enabled for this function.
            unsafe {
                generic::residual::<$lanes, $width, SUM_ABS>(
                    src,
                    src_stride,
                    pred,
                    pred_stride,
                    out,
                    out_stride,
                    h,
                )
            }
        }

        #[target_feature(enable = "avx2")]
        unsafe fn $add(
            dst: &mut [u8],
            dst_stride: usize,
            residual: &[i16],
            residual_stride: usize,
            h: usize,
        ) {
            // SAFETY: AVX2 is enabled for this function.
            unsafe {
                generic::add_residual::<$lanes, $width>(
                    dst,
                    dst_stride,
                    residual,
                    residual_stride,
                    h,
                );
            }
        }

        #[target_feature(enable = "avx2")]
        unsafe fn $variance(
            src: &[u8],
            src_stride: usize,
            pred: &[u8],
            pred_stride: usize,
            h: usize,
        ) -> Variance {
            // SAFETY: AVX2 is enabled for this function.
            unsafe { generic::variance::<$lanes, $width>(src, src_stride, pred, pred_stride, h) }
        }

        #[target_feature(enable = "avx2")]
        unsafe fn $energy(
            src: &[u8],
            src_stride: usize,
            pred: &[u8],
            pred_stride: usize,
            h: usize,
        ) -> VarianceEnergy {
            // SAFETY: AVX2 is enabled for this function.
            unsafe {
                generic::variance_energy::<$lanes, $width>(src, src_stride, pred, pred_stride, h)
            }
        }

        #[target_feature(enable = "avx2")]
        unsafe fn $subpel(
            rf: &[u8],
            ref_stride: usize,
            x_offset: usize,
            y_offset: usize,
            src: &[u8],
            src_stride: usize,
            h: usize,
        ) -> Variance {
            // SAFETY: AVX2 is enabled for this function.
            unsafe {
                generic::sub_pixel_variance::<$lanes, $width>(
                    rf, ref_stride, x_offset, y_offset, src, src_stride, h,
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
    variance_energy_w4,
    sub_pixel_variance_w4
);
width_kernels!(
    I16x8,
    8,
    residual_w8,
    add_residual_w8,
    variance_w8,
    variance_energy_w8,
    sub_pixel_variance_w8
);
width_kernels!(
    I16x16,
    16,
    residual_w16,
    add_residual_w16,
    variance_w16,
    variance_energy_w16,
    sub_pixel_variance_w16
);
width_kernels!(
    I16x16,
    32,
    residual_w32,
    add_residual_w32,
    variance_w32,
    variance_energy_w32,
    sub_pixel_variance_w32
);
width_kernels!(
    I16x16,
    64,
    residual_w64,
    add_residual_w64,
    variance_w64,
    variance_energy_w64,
    sub_pixel_variance_w64
);

/// Defines one width's block-sums kernel on a lane type.
macro_rules! block_sums_kernel {
    ($lanes:ty, $width:literal, $name:ident) => {
        #[target_feature(enable = "avx2")]
        unsafe fn $name(src: &[u8], src_stride: usize, h: usize) -> Variance {
            // SAFETY: AVX2 is enabled for this function.
            unsafe { generic::block_sums::<$lanes, $width>(src, src_stride, h) }
        }
    };
}

block_sums_kernel!(I16x4, 4, block_sums_w4);
block_sums_kernel!(I16x8, 8, block_sums_w8);
block_sums_kernel!(I16x16, 16, block_sums_w16);
block_sums_kernel!(I16x16, 32, block_sums_w32);
block_sums_kernel!(I16x16, 64, block_sums_w64);
