//! WebAssembly SIMD128 conversion kernels.
//!
//! Deinterleave: one `i8x16_shuffle` of two 16-byte loads gathers the even
//! (Cb) bytes, another the odd (Cr) bytes; 16 pairs per iteration, with the
//! scalar row function for the tail.
//!
//! Kernel contract: see the `convert` module docs.

use core::arch::wasm32::{i8x16_shuffle, v128_load, v128_store};

use super::{ConvertFns, scalar};

/// Pairs split per iteration of the deinterleave loop.
const DEINTERLEAVE_STEP: usize = 16;

/// The SIMD128 kernel table (SIMD128 is a compile-time feature).
pub(crate) fn convert_fns() -> ConvertFns {
    ConvertFns { deinterleave_uv }
}

/// # Safety
///
/// Kernel contract (`convert` module docs).
#[allow(clippy::too_many_arguments, reason = "matches DeinterleaveUvFn")]
#[target_feature(enable = "simd128")]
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
                let start = pairs.as_ptr().add(2 * x);
                let (low, high) = (v128_load(start.cast()), v128_load(start.add(16).cast()));
                let cb = i8x16_shuffle::<0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30>(
                    low, high,
                );
                let cr = i8x16_shuffle::<1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31>(
                    low, high,
                );
                v128_store(cb_row.as_mut_ptr().add(x).cast(), cb);
                v128_store(cr_row.as_mut_ptr().add(x).cast(), cr);
            }
        }
        scalar::deinterleave_uv_row(
            &pairs[2 * simd_width..],
            &mut cb_row[simd_width..],
            &mut cr_row[simd_width..],
        );
    }
}
