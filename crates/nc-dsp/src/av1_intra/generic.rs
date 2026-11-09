//! Filter intra patches generic over [`I16Lanes`] with eight lanes: one
//! patch's eight outputs per vector, as the sum over its seven inputs of
//! the input broadcast times that input's weights for every output. Sums
//! stay within 16 bits (`|taps| · 255 ≤ 34 · 255`).
//!
//! The functions are `unsafe` only because `V`'s instructions need its ISA
//! (see the `simd` module docs).

#![allow(clippy::inline_always)]
#![allow(unsafe_code)]

use crate::intra_prediction::filter::{
    FILTER_TAP_COLUMNS, FilterGrid, FilterIntraMode, PATCH_SAMPLES, SCALE_BITS, TAPS, patch_inputs,
    store_patch,
};
use crate::simd::I16Lanes;

/// Patch width and height (`filter`'s 4x2 patches).
const PATCH_W: usize = 4;
const PATCH_H: usize = 2;

/// As `filter::predict_patches`, a patch per vector.
///
/// # Safety
///
/// `V`'s ISA must be available; `V::LANES` is [`PATCH_SAMPLES`].
#[inline(always)]
pub(crate) unsafe fn filter_patches<V: I16Lanes>(
    grid: &mut FilterGrid,
    width: usize,
    height: usize,
    mode: FilterIntraMode,
) {
    assert_eq!(V::LANES, PATCH_SAMPLES);
    let weights: [V; TAPS] = FILTER_TAP_COLUMNS[mode.symbol()].map(|column| V::load(&column));
    let round = V::splat(1 << (SCALE_BITS - 1));
    for r in (1..=height).step_by(PATCH_H) {
        for c in (1..=width).step_by(PATCH_W) {
            let inputs = patch_inputs(grid, r, c);
            let mut sum = round;
            for (&input, &weight) in inputs.iter().zip(&weights) {
                sum = sum.add(V::splat(i16::from(input)).mul(weight));
            }
            // Clip1(Round2Signed(sum, 4)) as in the scalar code: the
            // saturating store clips.
            let mut values = [0; PATCH_SAMPLES];
            sum.sra(SCALE_BITS).store_u8_sat(&mut values);
            store_patch(grid, r, c, values);
        }
    }
}

/// Instantiates one ISA's kernel on its eight-lane type.
macro_rules! av1_intra_kernels {
    ($(#[$attr:meta])*; $v8:ty) => {
        use $crate::intra_prediction::filter::{FilterGrid, FilterIntraMode};

        $(#[$attr])*
        pub(crate) unsafe fn filter_patches(
            grid: &mut FilterGrid,
            width: usize,
            height: usize,
            mode: FilterIntraMode,
        ) {
            // SAFETY: see the module docs.
            unsafe { super::generic::filter_patches::<$v8>(grid, width, height, mode) }
        }
    };
}

pub(crate) use av1_intra_kernels;
