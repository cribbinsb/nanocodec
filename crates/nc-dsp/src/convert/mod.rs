//! Input-format conversion kernels: camera layouts into the encoder's planar
//! 4:2:0 source buffer.
//!
//! - **Deinterleave:** split a semi-planar (NV12) chroma plane of Cb, Cr
//!   byte pairs into separate Cb and Cr planes. Planar layouts (I420, YV12)
//!   need only row copies, which `copy_from_slice` already does at memory
//!   speed, so they have no kernel here.
//!
//! # Kernel contract
//!
//! Every kernel is an `unsafe fn`, called only from [`crate::Dsp`], which
//! guarantees
//!
//! 1. `deinterleave_uv`: `src` covers `h` rows of `2 * w` bytes at
//!    `src_stride`; `dst_u` and `dst_v` cover `h` rows of `w` samples at
//!    their strides, with `w, h >= 1`;
//! 2. the CPU supports the kernel's ISA.

pub(crate) mod scalar;

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
pub(crate) mod avx2;

#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
pub(crate) mod neon;

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[allow(unsafe_code)]
pub(crate) mod simd128;

/// Split `h` rows of `w` interleaved (Cb, Cr) pairs into a Cb and a Cr plane.
pub(crate) type DeinterleaveUvFn = unsafe fn(
    src: &[u8],
    src_stride: usize,
    dst_u: &mut [u8],
    u_stride: usize,
    dst_v: &mut [u8],
    v_stride: usize,
    w: usize,
    h: usize,
);

/// One ISA's implementations of every conversion kernel.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ConvertFns {
    pub deinterleave_uv: DeinterleaveUvFn,
}
