//! Each ISA's table of 2-D inverses: the generic driver instantiated for
//! all 19 sizes on that ISA's 32-bit lane vectors (4 lanes where a side is
//! 4, the widest otherwise), inside a function compiled for the ISA.

use super::Av1InverseFns;

/// Defines `inverse_fns()`, the table of one ISA: `$small` lanes serve sizes
/// with a 4-sample side, `$wide` lanes the rest.
macro_rules! inverse_fns {
    ($(#[$isa:meta])*; $small:ty, $wide:ty) => {
        $(#[$isa])*
        unsafe fn add<V: crate::simd::I32Lanes, const W: usize, const H: usize>(
            vertical: super::super::Kernel1d,
            horizontal: super::super::Kernel1d,
            coeffs: &[i32],
            nonzero_rows: usize,
            dst: &mut [u8],
            dst_stride: usize,
        ) {
            // SAFETY: supported ISA and validated buffers, as the table contract.
            unsafe {
                if H > V::LANES && nonzero_rows.div_ceil(V::LANES) * V::LANES < H.min(32) {
                    add_impl::<V, W, H, true>(vertical, horizontal, coeffs, nonzero_rows, dst, dst_stride);
                } else {
                    add_impl::<V, W, H, false>(vertical, horizontal, coeffs, nonzero_rows, dst, dst_stride);
                }
            }
        }

        // Keep the full graph separate: merging its bound with the sparse
        // branch prevents constant trip counts and worsens dense transforms.
        $(#[$isa])*
        #[inline(never)]
        unsafe fn add_impl<V: crate::simd::I32Lanes, const W: usize, const H: usize, const SPARSE: bool>(
            vertical: super::super::Kernel1d, horizontal: super::super::Kernel1d,
            coeffs: &[i32], nonzero_rows: usize, dst: &mut [u8], dst_stride: usize,
        ) {
            // SAFETY: forwarded supported ISA and buffer contract.
            unsafe {
                super::super::generic::inverse_add::<V, W, H, SPARSE>(
                    vertical, horizontal, coeffs, nonzero_rows, dst, dst_stride,
                );
            }
        }

        $(#[$isa])*
        unsafe fn dc(tx: super::super::Av1TxSize, coefficient: i32, dst: &mut [u8], stride: usize) {
            // SAFETY: the table is installed only for a supported ISA; the chosen
            // lane count divides the width, and Dsp validated the destination.
            unsafe {
                if tx.width() == 4 {
                    super::super::generic::dc_add::<$small>(tx, coefficient, dst, stride);
                } else {
                    super::super::generic::dc_add::<$wide>(tx, coefficient, dst, stride);
                }
            }
        }

        /// This ISA's inverses, indexed like `Av1TxSize::ALL`.
        pub(crate) fn inverse_fns() -> super::Av1InverseFns {
            super::Av1InverseFns {
                dc,
                add: [
                    add::<$small, 4, 4>,
                    add::<$wide, 8, 8>,
                    add::<$wide, 16, 16>,
                    add::<$wide, 32, 32>,
                    add::<$wide, 64, 64>,
                    add::<$small, 4, 8>,
                    add::<$small, 8, 4>,
                    add::<$wide, 8, 16>,
                    add::<$wide, 16, 8>,
                    add::<$wide, 16, 32>,
                    add::<$wide, 32, 16>,
                    add::<$wide, 32, 64>,
                    add::<$wide, 64, 32>,
                    add::<$small, 4, 16>,
                    add::<$small, 16, 4>,
                    add::<$wide, 8, 32>,
                    add::<$wide, 32, 8>,
                    add::<$wide, 16, 64>,
                    add::<$wide, 64, 16>,
                ],
            }
        }
    };
}

/// The scalar reference: the same driver on one `i32` lane, whose
/// `half_btf` and rounding compute in 64 bits as libaom does.
pub(crate) mod scalar {
    inverse_fns!(; i32, i32);
}

#[cfg(target_arch = "x86_64")]
pub(crate) mod avx2 {
    use crate::simd::avx2::{I32x4, I32x8};
    inverse_fns!(#[target_feature(enable = "avx2")]; I32x4, I32x8);
}

#[cfg(target_arch = "aarch64")]
pub(crate) mod neon {
    use crate::simd::neon::I32x4;
    inverse_fns!(; I32x4, I32x4);
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
pub(crate) mod simd128 {
    use crate::simd::simd128::I32x4;
    inverse_fns!(; I32x4, I32x4);
}

/// The table of `isa`, which must be compiled in.
pub(crate) fn for_isa(isa: crate::Isa) -> Av1InverseFns {
    match isa {
        crate::Isa::Scalar => scalar::inverse_fns(),
        #[cfg(target_arch = "x86_64")]
        crate::Isa::Avx2 => avx2::inverse_fns(),
        #[cfg(target_arch = "aarch64")]
        crate::Isa::Neon => neon::inverse_fns(),
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        crate::Isa::Simd128 => simd128::inverse_fns(),
        #[allow(unreachable_patterns)]
        _ => unreachable!("is_supported() is false for ISAs not compiled in"),
    }
}
