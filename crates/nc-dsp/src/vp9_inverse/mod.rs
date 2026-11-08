//! VP9 inverse-transform dispatch with the unchanged scalar fallback.

use crate::{Isa, Vp9Pass};

#[cfg(target_arch = "aarch64")]
mod packed;

pub(crate) type Kernel = unsafe fn(u8, Vp9Pass, Vp9Pass, &[i32], &mut [i32]);

pub(crate) fn kernel(isa: Isa) -> Kernel {
    match isa {
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => packed::neon::inverse,
        _ => crate::vp9_txfm::vp9_inverse_transform,
    }
}
