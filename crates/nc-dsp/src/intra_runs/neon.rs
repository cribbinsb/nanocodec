//! NEON [`super::run2`]: byte kernels (`umull`/`umlal` by the two weights,
//! a rounding narrow), 16, 8 or 4 outputs per step (moved here from the
//! AV1 directional kernels, which it serves with HEVC and AV2).

#![allow(clippy::inline_always)]

use core::arch::aarch64::{
    uint8x8_t, vdup_n_u8, vdup_n_u32, vdupq_n_u8, vget_lane_u32, vget_low_u8, vld1_u8, vld1q_u8,
    vmlal_high_u8, vmlal_u8, vmull_high_u8, vmull_u8, vreinterpret_u8_u32, vreinterpret_u32_u8,
    vrshrn_high_n_u16, vrshrn_n_u16, vst1_u8, vst1q_u8,
};

use super::QUARTER_STEP;
use crate::intra_prediction::directional::interpolate_run;

/// Outputs per full and per half step of a run.
const STEP: usize = 16;
const HALF_STEP: usize = 8;
/// The interpolation weights sum to this.
const WEIGHT_SUM: u8 = 32;

/// [`super::run2`] for the dispatch tables.
#[target_feature(enable = "neon")]
pub(super) unsafe fn run2_entry(window: &[u8], weight: usize, out: &mut [u8]) {
    // SAFETY: NEON is enabled for this function.
    unsafe { run2(window, weight, out) }
}

/// [`super::run2`], inlined into the caller's NEON code.
///
/// # Safety
///
/// NEON must be enabled in the caller. Every load and store indexes its
/// slice, so wrong lengths panic.
#[inline(always)]
pub(crate) unsafe fn run2(window: &[u8], weight: usize, out: &mut [u8]) {
    assert_eq!(window.len(), out.len() + 1);
    let len = out.len();
    if len < QUARTER_STEP {
        interpolate_run(window, weight, out);
        return;
    }
    let far = weight as u8;
    // SAFETY: NEON is enabled (caller contract); every load and store
    // covers checked subslices.
    unsafe {
        let (near_q, far_q) = (vdupq_n_u8(WEIGHT_SUM - far), vdupq_n_u8(far));
        let mut done = 0;
        while done + STEP <= len {
            let a = vld1q_u8(window[done..][..STEP].as_ptr());
            let b = vld1q_u8(window[done + 1..][..STEP].as_ptr());
            let low = vmlal_u8(
                vmull_u8(vget_low_u8(a), vget_low_u8(near_q)),
                vget_low_u8(b),
                vget_low_u8(far_q),
            );
            let high = vmlal_high_u8(vmull_high_u8(a, near_q), b, far_q);
            let packed = vrshrn_high_n_u16::<5>(vrshrn_n_u16::<5>(low), high);
            vst1q_u8(out[done..][..STEP].as_mut_ptr(), packed);
            done += STEP;
        }
        // The rest in half (then quarter) steps, the last one ending at
        // `len` (it may recompute outputs already stored, with the same
        // values).
        let (near_d, far_d) = (vdup_n_u8(WEIGHT_SUM - far), vdup_n_u8(far));
        let step = if len < HALF_STEP {
            QUARTER_STEP
        } else {
            HALF_STEP
        };
        while done < len {
            let at = done.min(len - step);
            let (a, b) = if step == HALF_STEP {
                (
                    vld1_u8(window[at..][..HALF_STEP].as_ptr()),
                    vld1_u8(window[at + 1..][..HALF_STEP].as_ptr()),
                )
            } else {
                (quarter(&window[at..]), quarter(&window[at + 1..]))
            };
            let sum = vrshrn_n_u16::<5>(vmlal_u8(vmull_u8(a, near_d), b, far_d));
            if step == HALF_STEP {
                vst1_u8(out[at..][..HALF_STEP].as_mut_ptr(), sum);
            } else {
                let lane = vget_lane_u32::<0>(vreinterpret_u32_u8(sum));
                out[at..at + QUARTER_STEP].copy_from_slice(&lane.to_le_bytes());
            }
            done = at + step;
        }
    }
}

/// The first four bytes of `samples` in the low lanes (the rest repeat
/// them; only the low four outputs are stored).
#[inline(always)]
fn quarter(samples: &[u8]) -> uint8x8_t {
    let lane = u32::from_le_bytes([samples[0], samples[1], samples[2], samples[3]]);
    // SAFETY: NEON is enabled (callers' target feature); register only.
    unsafe { vreinterpret_u8_u32(vdup_n_u32(lane)) }
}
