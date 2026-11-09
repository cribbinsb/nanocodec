//! Filter intra patches generic over [`I16Lanes`] with eight lanes: one
//! patch's eight outputs per vector, as the sum over its seven inputs of
//! the input broadcast times that input's weights for every output. Sums
//! stay within 16 bits (`|taps| · 255 ≤ 34 · 255`). And the directional
//! tile transpose generic over the loop filters' 8x8 byte transpose
//! ([`Bytes`]).
//!
//! The functions are `unsafe` only because `V`'s instructions need its ISA
//! (see the `simd` module docs).

#![allow(clippy::inline_always)]
#![allow(unsafe_code)]

use crate::intra_prediction::filter::{
    FILTER_TAP_COLUMNS, FilterGrid, FilterIntraMode, PATCH_SAMPLES, SCALE_BITS, TAPS, patch_inputs,
    store_patch,
};
use nc_common::PlaneViewMut;

use crate::intra_prediction::directional;
use crate::lpf_bytes::{self, Bytes, LANES};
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

/// `directional::store_transposed` by 8x8 byte tiles in registers (sides
/// below 8 by sample). One bounds check up front: per-tile slicing cost
/// more than the transposes.
///
/// # Safety
///
/// `B`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn store_transposed<B: Bytes>(
    columns: &[u8],
    side: usize,
    dst: &mut PlaneViewMut<'_>,
) {
    if side < LANES {
        directional::store_transposed(columns, side, dst);
        return;
    }
    assert!(side.is_multiple_of(LANES) && dst.width() >= side && dst.height() >= side);
    let stride = dst.stride();
    let out = dst.data_mut();
    // The view holds `(height − 1) · stride + width` bytes (its contract);
    // these checks make every offset below provably in bounds.
    assert!(columns.len() >= side * side && out.len() >= (side - 1) * stride + side);
    let (src, out) = (columns.as_ptr(), out.as_mut_ptr());
    for i0 in (0..side).step_by(LANES) {
        for j0 in (0..side).step_by(LANES) {
            let mut rows = [B::splat(0); LANES];
            for (k, row) in rows.iter_mut().enumerate() {
                // SAFETY: column `j0 + k`, samples `i0..i0 + 8`, inside the
                // checked `side²` bytes; the ISA is the caller's.
                *row = unsafe { B::load(src.add((j0 + k) * side + i0)) };
            }
            for (k, row) in lpf_bytes::transpose(rows).into_iter().enumerate() {
                // SAFETY: row `i0 + k`, samples `j0..j0 + 8`, inside the
                // checked view.
                unsafe { row.store(out.add((i0 + k) * stride + j0)) };
            }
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
