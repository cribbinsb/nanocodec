//! VP9 inverse-transform dispatch; scalar fallback is the unchanged oracle.

use crate::{Isa, Vp9Pass};

pub(crate) type Kernel = unsafe fn(u8, Vp9Pass, Vp9Pass, &[i32], &mut [i32]);

pub(crate) fn kernel(_isa: Isa) -> Kernel {
    crate::vp9_txfm::vp9_inverse_transform
}
