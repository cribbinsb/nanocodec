//! NEON end of block: 8 levels per step, the table masked by `vtst`
//! (`level != 0`), a running `umax`, then `umaxv`.

use core::arch::aarch64::{
    vandq_u16, vdupq_n_u16, vld1q_s16, vld1q_u16, vmaxq_u16, vmaxvq_u16, vtstq_s16,
};

/// Levels per step.
const LANES: usize = 8;

/// The NEON [`super::EobFn`].
///
/// # Safety
///
/// None beyond NEON, which `AArch64` always has.
#[target_feature(enable = "neon")]
pub(super) unsafe fn end_of_block(levels: &[i16], table: &[u16]) -> usize {
    let n = levels.len().min(table.len());
    let (whole, _) = levels[..n].as_chunks::<LANES>();
    let (ends, _) = table[..n].as_chunks::<LANES>();
    let mut largest = vdupq_n_u16(0);
    for (chunk, end) in whole.iter().zip(ends) {
        // SAFETY: each load is one whole 8-element chunk.
        let (level, end) = unsafe { (vld1q_s16(chunk.as_ptr()), vld1q_u16(end.as_ptr())) };
        let coded = vtstq_s16(level, level);
        largest = vmaxq_u16(largest, vandq_u16(coded, end));
    }
    let done = whole.len() * LANES;
    usize::from(vmaxvq_u16(largest)).max(super::scalar(&levels[done..n], &table[done..n]))
}
