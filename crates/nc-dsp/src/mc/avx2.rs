//! AVX2 prediction kernels: the generic kernels on 16 lanes, 8 (SSE) for
//! 8-wide blocks and 4 for 4-wide ones.
//!
//! Kernel contract: see the `mc` module docs. Each width has its own kernels
//! so scratch buffers are sized for that width.

use super::generic::{self, INTERMEDIATE_ROWS};
use super::{HEVC_CHROMA, HEVC_LUMA, McFns};
use crate::simd::avx2::{I16x4, I16x8, I16x16};

/// The AVX2 prediction table.
///
/// # Safety
///
/// The CPU must support AVX2 (`Isa::Avx2.is_supported()`).
pub(crate) unsafe fn mc_fns() -> McFns {
    McFns {
        av1: [av1_w4, av1_w8, av1_w16, av1_w32, av1_w64],
        hevc_luma: [
            hevc_luma_w4,
            hevc_luma_w8,
            hevc_luma_w16,
            hevc_luma_w32,
            hevc_luma_w64,
        ],
        hevc_chroma: [
            hevc_chroma_w4,
            hevc_chroma_w8,
            hevc_chroma_w16,
            hevc_chroma_w32,
            hevc_chroma_w64,
        ],
        h264_luma: [
            h264_luma_w4,
            h264_luma_w8,
            h264_luma_w16,
            h264_luma_w32,
            h264_luma_w64,
        ],
        h264_chroma: [
            h264_chroma_w4,
            h264_chroma_w8,
            h264_chroma_w16,
            h264_chroma_w32,
            h264_chroma_w64,
        ],
    }
}

/// Defines the five prediction kernels of one width on one lane type.
macro_rules! width_kernels {
    ($lanes:ty, $width:literal, $av1:ident, $hevc_luma:ident, $hevc_chroma:ident,
     $h264_luma:ident, $h264_chroma:ident) => {
        #[target_feature(enable = "avx2")]
        unsafe fn $av1(
            src: &[u8],
            ss: usize,
            dst: &mut [u8],
            ds: usize,
            h: usize,
            fx: usize,
            fy: usize,
        ) {
            let mut scratch = [0i16; INTERMEDIATE_ROWS * $width];
            // SAFETY: AVX2 is enabled for this function.
            unsafe {
                generic::av1_convolve::<$lanes>(src, ss, dst, ds, $width, h, fx, fy, &mut scratch)
            }
        }

        #[target_feature(enable = "avx2")]
        unsafe fn $hevc_luma(
            src: &[u8],
            ss: usize,
            dst: &mut [u8],
            ds: usize,
            h: usize,
            fx: usize,
            fy: usize,
        ) {
            let mut scratch = [0i16; INTERMEDIATE_ROWS * $width];
            let (tx, ty) = (&HEVC_LUMA[fx], &HEVC_LUMA[fy]);
            // SAFETY: AVX2 is enabled for this function.
            unsafe {
                generic::hevc::<$lanes>(src, ss, dst, ds, $width, h, tx, ty, (fx, fy), &mut scratch)
            }
        }

        #[target_feature(enable = "avx2")]
        unsafe fn $hevc_chroma(
            src: &[u8],
            ss: usize,
            dst: &mut [u8],
            ds: usize,
            h: usize,
            fx: usize,
            fy: usize,
        ) {
            let mut scratch = [0i16; INTERMEDIATE_ROWS * $width];
            let (tx, ty) = (&HEVC_CHROMA[fx], &HEVC_CHROMA[fy]);
            // SAFETY: AVX2 is enabled for this function.
            unsafe {
                generic::hevc::<$lanes>(src, ss, dst, ds, $width, h, tx, ty, (fx, fy), &mut scratch)
            }
        }

        #[target_feature(enable = "avx2")]
        unsafe fn $h264_luma(
            src: &[u8],
            ss: usize,
            dst: &mut [u8],
            ds: usize,
            h: usize,
            fx: usize,
            fy: usize,
        ) {
            let mut scratch = [0i16; INTERMEDIATE_ROWS * $width];
            // SAFETY: AVX2 is enabled for this function.
            unsafe {
                generic::h264_luma::<$lanes>(src, ss, dst, ds, $width, h, fx, fy, &mut scratch)
            }
        }

        #[target_feature(enable = "avx2")]
        unsafe fn $h264_chroma(
            src: &[u8],
            ss: usize,
            dst: &mut [u8],
            ds: usize,
            h: usize,
            fx: usize,
            fy: usize,
        ) {
            // SAFETY: AVX2 is enabled for this function.
            unsafe { generic::h264_chroma::<$lanes>(src, ss, dst, ds, $width, h, fx, fy) }
        }
    };
}

width_kernels!(
    I16x4,
    4,
    av1_w4,
    hevc_luma_w4,
    hevc_chroma_w4,
    h264_luma_w4,
    h264_chroma_w4
);
width_kernels!(
    I16x8,
    8,
    av1_w8,
    hevc_luma_w8,
    hevc_chroma_w8,
    h264_luma_w8,
    h264_chroma_w8
);
width_kernels!(
    I16x16,
    16,
    av1_w16,
    hevc_luma_w16,
    hevc_chroma_w16,
    h264_luma_w16,
    h264_chroma_w16
);
width_kernels!(
    I16x16,
    32,
    av1_w32,
    hevc_luma_w32,
    hevc_chroma_w32,
    h264_luma_w32,
    h264_chroma_w32
);
width_kernels!(
    I16x16,
    64,
    av1_w64,
    hevc_luma_w64,
    hevc_chroma_w64,
    h264_luma_w64,
    h264_chroma_w64
);
