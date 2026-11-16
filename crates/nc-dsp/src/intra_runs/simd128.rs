//! SIMD128 [`super::run2`]: 16-bit widening multiply-adds (`extmul`) of the
//! two sample vectors by their weights, 16, 8 or 4 outputs per step (moved
//! here from the AV1 directional kernels, which it serves with HEVC and
//! AV2). This module only exists in builds with SIMD128 enabled.

#![allow(clippy::inline_always)]

use core::arch::wasm32::{
    u8x16_narrow_i16x8, u8x16_splat, u16x8_add, u16x8_extmul_high_u8x16, u16x8_extmul_low_u8x16,
    u16x8_shr, u16x8_splat, v128, v128_load, v128_load32_zero, v128_load64_zero, v128_store,
    v128_store32_lane, v128_store64_lane,
};

use super::QUARTER_STEP;
use crate::intra_prediction::directional::interpolate_run;

/// Outputs per full and per half step of a run.
const STEP: usize = 16;
const HALF_STEP: usize = 8;
/// The interpolation weights sum to `1 << WEIGHT_BITS`.
const WEIGHT_BITS: u32 = 5;
const WEIGHT_SUM: u8 = 1 << WEIGHT_BITS;

/// `Round2(a · near + b · far, 5)` for the low and high eight bytes.
#[inline(always)]
fn interpolate(a: v128, b: v128, near: v128, far: v128) -> v128 {
    let round = u16x8_splat(1 << (WEIGHT_BITS - 1));
    let sum = |low: bool| {
        let (x, y) = if low {
            (
                u16x8_extmul_low_u8x16(a, near),
                u16x8_extmul_low_u8x16(b, far),
            )
        } else {
            (
                u16x8_extmul_high_u8x16(a, near),
                u16x8_extmul_high_u8x16(b, far),
            )
        };
        u16x8_shr(u16x8_add(u16x8_add(x, y), round), WEIGHT_BITS)
    };
    u8x16_narrow_i16x8(sum(true), sum(false))
}

/// [`super::run2`] for the dispatch tables.
pub(super) unsafe fn run2_entry(window: &[u8], weight: usize, out: &mut [u8]) {
    // SAFETY: SIMD128 is enabled for the whole build.
    unsafe { run2(window, weight, out) }
}

/// [`super::run2`].
///
/// # Safety
///
/// None beyond the build's SIMD128 (every load and store indexes its
/// slice, so wrong lengths panic); `unsafe` to match the other ISAs.
#[inline(always)]
pub(crate) unsafe fn run2(window: &[u8], weight: usize, out: &mut [u8]) {
    assert_eq!(window.len(), out.len() + 1);
    let len = out.len();
    if len < QUARTER_STEP {
        interpolate_run(window, weight, out);
        return;
    }
    let far = weight as u8;
    let (near, far) = (u8x16_splat(WEIGHT_SUM - far), u8x16_splat(far));
    // SAFETY: SIMD128 is enabled for the whole build; every load and store
    // covers checked subslices.
    unsafe {
        let mut done = 0;
        while done + STEP <= len {
            let a = v128_load(window[done..][..STEP].as_ptr().cast());
            let b = v128_load(window[done + 1..][..STEP].as_ptr().cast());
            v128_store(
                out[done..][..STEP].as_mut_ptr().cast(),
                interpolate(a, b, near, far),
            );
            done += STEP;
        }
        // The rest in half (then quarter) steps, the last one ending at
        // `len` (it may recompute outputs already stored, with the same
        // values).
        let step = if len < HALF_STEP {
            QUARTER_STEP
        } else {
            HALF_STEP
        };
        while done < len {
            let at = done.min(len - step);
            if step == HALF_STEP {
                let a = v128_load64_zero(window[at..][..HALF_STEP].as_ptr().cast());
                let b = v128_load64_zero(window[at + 1..][..HALF_STEP].as_ptr().cast());
                v128_store64_lane::<0>(
                    interpolate(a, b, near, far),
                    out[at..][..HALF_STEP].as_mut_ptr().cast(),
                );
            } else {
                let a = v128_load32_zero(window[at..][..QUARTER_STEP].as_ptr().cast());
                let b = v128_load32_zero(window[at + 1..][..QUARTER_STEP].as_ptr().cast());
                v128_store32_lane::<0>(
                    interpolate(a, b, near, far),
                    out[at..][..QUARTER_STEP].as_mut_ptr().cast(),
                );
            }
            done = at + step;
        }
    }
}
