//! NEON `Intra_8x8` mode ranking (the `satd` module): the source widened
//! once per block, each mode's prediction from the NEON predictor, and the
//! NEON 8x8 Hadamard graph (`pixel::neon::hadamard_8x8_rows_abs_sum`) per
//! mode, whose reduction is one `vaddlvq` (no pairing to amortise).

use core::arch::aarch64::{
    uint8x16_t, vdupq_n_s16, vget_low_u8, vld1q_u8, vreinterpretq_s16_u16, vsubl_high_u8, vsubl_u8,
};

use super::satd::MODES;
use super::{H264Intra8x8Refs, neon};
use crate::pixel::neon::hadamard_8x8_rows_abs_sum;
use crate::pixel::normalise_satd_8x8;

/// NEON kernel (`satd::SatdFn`).
///
/// # Safety
///
/// Eight rows of eight bytes must be readable at `src` with `stride`.
#[target_feature(enable = "neon")]
pub(super) unsafe fn satd_all(
    refs: &H264Intra8x8Refs,
    src: *const u8,
    stride: usize,
) -> [u32; MODES] {
    let mut packed = [0u8; 64];
    for (y, row) in packed.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        // SAFETY: row `y` of the block is readable (caller contract).
        *row = unsafe { src.add(y * stride).cast::<[u8; 8]>().read_unaligned() };
    }
    // SAFETY: each 16-byte load lies in the 64-byte packed block.
    let source: [uint8x16_t; 4] =
        core::array::from_fn(|k| unsafe { vld1q_u8(packed.as_ptr().add(16 * k)) });
    core::array::from_fn(|m| {
        let mut pred = [0u8; 64];
        // SAFETY: every mode is in range and reads only the padded border.
        unsafe { neon::predict(refs, m as u8, &mut pred) };
        let mut rows = [vdupq_n_s16(0); 8];
        for (k, &s) in source.iter().enumerate() {
            // SAFETY: 16 bytes at `16 k` lie in the prediction.
            let p = unsafe { vld1q_u8(pred.as_ptr().add(16 * k)) };
            rows[2 * k] = vreinterpretq_s16_u16(vsubl_u8(vget_low_u8(s), vget_low_u8(p)));
            rows[2 * k + 1] = vreinterpretq_s16_u16(vsubl_high_u8(s, p));
        }
        normalise_satd_8x8(hadamard_8x8_rows_abs_sum(rows))
    })
}
