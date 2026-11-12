//! Each ISA's table of 2-D inverses: the generic driver instantiated for
//! all 19 sizes on that ISA's 32-bit lane vectors (4 lanes where a side is
//! 4, the widest otherwise), inside a function compiled for the ISA.

use super::Av1InverseFns;

/// Defines `inverse_fns()`, the table of one ISA: `$small` lanes serve sizes
/// with a 4-sample side, `$wide` lanes the rest.
macro_rules! inverse_fns {
    ($(#[$isa:meta])*; $small:ty, $wide:ty, $constant:path) => {
        $(#[$isa])*
        unsafe fn add<V: crate::simd::I32Lanes, const W: usize, const H: usize>(
            vertical: super::super::Kernel1d,
            horizontal: super::super::Kernel1d,
            coeffs: &[i32],
            nonzero_rows: usize,
            dst: &mut [u8],
            dst_stride: usize,
        ) {
            // SAFETY: the table holding this function is only installed
            // when its ISA is supported (`Dsp::with_isa`), and the lane
            // counts chosen below divide both sides.
            unsafe {
                super::super::generic::inverse_add::<V, W, H>(
                    vertical, horizontal, coeffs, nonzero_rows, dst, dst_stride,
                );
            }
        }

        $(#[$isa])*
        unsafe fn dc(tx: super::super::Av1TxSize, coefficient: i32, dst: &mut [u8], stride: usize) {
            let residual = super::super::generic::dc_residual(tx, coefficient);
            // SAFETY: the table is installed only for a supported ISA, and
            // Dsp validated the destination.
            unsafe { $constant(residual, tx.width(), tx.height(), dst, stride) }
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
    inverse_fns!(; i32, i32, constant_add);

    /// The scalar constant add, with the SIMD entry points' signature.
    unsafe fn constant_add(
        residual: i32,
        width: usize,
        height: usize,
        dst: &mut [u8],
        stride: usize,
    ) {
        crate::constant_add::scalar(residual, width, height, dst, stride);
    }
}

#[cfg(target_arch = "x86_64")]
pub(crate) mod avx2 {
    use crate::simd::avx2::{I32x4, I32x8};
    inverse_fns!(#[target_feature(enable = "avx2")]; I32x4, I32x8, crate::constant_add::avx2::add);
}

#[cfg(target_arch = "aarch64")]
pub(crate) mod neon {
    use crate::simd::neon::I32x4;
    inverse_fns!(; I32x4, I32x4, crate::constant_add::neon::add);
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
pub(crate) mod simd128 {
    use crate::simd::simd128::I32x4;
    inverse_fns!(; I32x4, I32x4, crate::constant_add::simd128::add);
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
