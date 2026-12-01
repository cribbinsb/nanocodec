//! SIMD128 `Intra_8x8` mode ranking (the `satd` module): the source widened
//! once per block, each mode's prediction from the SIMD128 predictor, and
//! the SIMD128 8x8 Hadamard graph (`pixel::simd128::rows_abs_sum`) per mode.

use core::arch::wasm32::{
    i16x8_splat, i16x8_sub, u16x8_extend_high_u8x16, u16x8_extend_low_u8x16, v128, v128_load,
};

use super::satd::MODES;
use super::{H264Intra8x8Refs, simd128};
use crate::pixel::normalise_satd_8x8;
use crate::pixel::simd128::rows_abs_sum;

/// SIMD128 kernel (`satd::SatdFn`).
///
/// # Safety
///
/// Eight rows of eight bytes must be readable at `src` with `stride`.
#[target_feature(enable = "simd128")]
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
    let source: [v128; 4] =
        core::array::from_fn(|k| unsafe { v128_load(packed.as_ptr().add(16 * k).cast()) });
    core::array::from_fn(|m| {
        let mut pred = [0u8; 64];
        // SAFETY: every mode is in range and reads only the padded border.
        unsafe { simd128::predict(refs, m as u8, &mut pred) };
        let mut rows = [i16x8_splat(0); 8];
        for (k, &s) in source.iter().enumerate() {
            // SAFETY: 16 bytes at `16 k` lie in the prediction.
            let p = unsafe { v128_load(pred.as_ptr().add(16 * k).cast()) };
            rows[2 * k] = i16x8_sub(u16x8_extend_low_u8x16(s), u16x8_extend_low_u8x16(p));
            rows[2 * k + 1] = i16x8_sub(u16x8_extend_high_u8x16(s), u16x8_extend_high_u8x16(p));
        }
        normalise_satd_8x8(rows_abs_sum::<8>(rows))
    })
}
