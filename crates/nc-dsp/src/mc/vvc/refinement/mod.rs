//! Per-instance SIMD dispatch for shared VVC decoder motion refinements.
//! Scalar references retain the BSD-Clear `VVdeC` arithmetic and captured fixtures.
#![allow(unsafe_code)]
use crate::Isa;
#[cfg(target_arch = "x86_64")]
pub(crate) mod avx2;
#[cfg(target_arch = "x86_64")]
pub(crate) mod avx512;
mod bdof;
mod generic;
#[cfg(target_arch = "aarch64")]
pub(crate) mod neon;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
pub(crate) mod simd128;

type Bilinear = unsafe fn((usize, usize), &nc_common::PlaneView<'_>, (usize, usize), &mut [i16]);
type Dmvr = unsafe fn((usize, usize), [&[i16]; 2]) -> ([i32; 2], bool);
type Bdof = unsafe fn((usize, usize), [&[i16]; 2], &mut [u8]);
type BdofPad = unsafe fn((usize, usize), &nc_common::PlaneView<'_>, &[i16], &mut [i16]);
type Prof = unsafe fn(&[i16; 36], &[[i8; 2]; 16], &mut [i16; 16]);
#[derive(Debug, Clone, Copy)]
pub(crate) struct Kernels {
    pub bilinear: Bilinear,
    pub dmvr: Dmvr,
    pub bdof: Bdof,
    pub bdof_pad: BdofPad,
    pub prof: Prof,
}
pub(crate) fn kernels(isa: Isa) -> Kernels {
    match isa {
        #[cfg(target_arch = "x86_64")]
        Isa::Avx2 => avx2::KERNELS,
        #[cfg(target_arch = "x86_64")]
        Isa::Avx512 => avx512::KERNELS,
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => neon::KERNELS,
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => simd128::KERNELS,
        _ => Kernels {
            bilinear: crate::mc::vvc::dmvr::bilinear,
            dmvr: crate::mc::vvc::dmvr::scalar,
            bdof: crate::mc::vvc::bdof::scalar,
            bdof_pad: crate::mc::vvc::bdof::pad_scalar,
            prof: crate::mc::vvc::optical_flow::scalar,
        },
    }
}
