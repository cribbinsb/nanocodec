//! VP9 inverse-transform dispatch with the unchanged scalar fallback.

use crate::{Isa, Vp9Pass};

#[cfg(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
mod packed;

pub(crate) type Kernel = unsafe fn(u8, Vp9Pass, Vp9Pass, &[i32], &mut [i32]);

pub(crate) fn kernel(isa: Isa) -> Kernel {
    match isa {
        #[cfg(target_arch = "x86_64")]
        Isa::Avx2 | Isa::Avx512 => packed::avx2::inverse,
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => packed::neon::inverse,
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => packed::simd128::inverse,
        _ => crate::vp9_txfm::vp9_inverse_transform,
    }
}
