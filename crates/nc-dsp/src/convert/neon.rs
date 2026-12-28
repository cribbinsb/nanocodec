//! NEON conversion kernels (`AArch64`).
//!
//! Deinterleave: `vld2q_u8` splits 16 (Cb, Cr) pairs into two registers in
//! one load. The scalar row function handles the tail. (On the Orin, LLVM
//! auto-vectorizes the scalar loop into the same instructions: both take
//! about 205 ns per 64x32 block; this kernel makes that independent of the
//! optimizer.)
//!
//! RGBA to RGB: `vld4q_u8` splits 16 pixels into their channels and `vst3q_u8`
//! stores three of them; the scalar function takes the tail.
//!
//! Kernel contract: see the `convert` module docs.

use core::arch::aarch64::{uint8x16x3_t, vld2q_u8, vld4q_u8, vst1q_u8, vst3q_u8};

use super::{ConvertFns, scalar};

/// Pairs split per iteration of the deinterleave loop.
const DEINTERLEAVE_STEP: usize = 16;

/// The NEON kernel table. NEON is always available on `AArch64`.
pub(crate) fn convert_fns() -> ConvertFns {
    ConvertFns {
        deinterleave_uv,
        i420_to_rgba_rows: super::to_rgba_neon::i420_to_rgba_rows,
        rgba_to_i420: if std::arch::is_aarch64_feature_detected!("dotprod") {
            super::rgba_neon::rgba_to_i420_dotprod
        } else {
            super::rgba_neon::rgba_to_i420
        },
        rgba_to_rgb,
    }
}

/// Pixels converted per iteration of the RGBA to RGB loop.
const RGB_STEP: usize = 16;

/// # Safety
///
/// Kernel contract (`convert` module docs).
#[target_feature(enable = "neon")]
unsafe fn rgba_to_rgb(rgba: &[u8], rgb: &mut [u8]) {
    let pixels = rgb.len() / 3;
    let simd_width = pixels - pixels % RGB_STEP;
    for x in (0..simd_width).step_by(RGB_STEP) {
        // SAFETY: input bytes 4x .. 4x + 64 and output bytes 3x .. 3x + 48 lie
        // inside the pixels, since x + 16 <= pixels.
        unsafe {
            let split = vld4q_u8(rgba.as_ptr().add(4 * x));
            vst3q_u8(
                rgb.as_mut_ptr().add(3 * x),
                uint8x16x3_t(split.0, split.1, split.2),
            );
        }
    }
    scalar::rgba_to_rgb(&rgba[4 * simd_width..], &mut rgb[3 * simd_width..]);
}

/// # Safety
///
/// Kernel contract (`convert` module docs).
#[target_feature(enable = "neon")]
unsafe fn deinterleave_uv(
    src: &[u8],
    src_stride: usize,
    dst_u: &mut [u8],
    u_stride: usize,
    dst_v: &mut [u8],
    v_stride: usize,
    w: usize,
    h: usize,
) {
    let simd_width = w - w % DEINTERLEAVE_STEP;
    for y in 0..h {
        let pairs = &src[y * src_stride..y * src_stride + 2 * w];
        let cb_row = &mut dst_u[y * u_stride..y * u_stride + w];
        let cr_row = &mut dst_v[y * v_stride..y * v_stride + w];
        for x in (0..simd_width).step_by(DEINTERLEAVE_STEP) {
            // SAFETY: source bytes 2x .. 2x + 32 lie inside the 2w-byte row
            // and outputs x .. x + 16 inside the w-sample rows, since
            // x + 16 <= w (kernel contract).
            unsafe {
                let split = vld2q_u8(pairs.as_ptr().add(2 * x));
                vst1q_u8(cb_row.as_mut_ptr().add(x), split.0);
                vst1q_u8(cr_row.as_mut_ptr().add(x), split.1);
            }
        }
        scalar::deinterleave_uv_row(
            &pairs[2 * simd_width..],
            &mut cb_row[simd_width..],
            &mut cr_row[simd_width..],
        );
    }
}
