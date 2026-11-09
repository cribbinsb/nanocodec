//! The Wiener filter of loop restoration (AV1 §7.17.4): a separable,
//! symmetric 7-tap filter, horizontal pass first, whose centre tap makes
//! each direction sum to 128.
//!
//! Rounding follows libaom's `av1_wiener_convolve_add_src_c` (BSD-2-Clause,
//! see `THIRD_PARTY.md`), which the spec's intermediate clamp describes:
//! the horizontal sums are rounded by 3 bits and clamped to the 13-bit
//! intermediate range around an offset of `2^11`, the vertical sums are
//! rounded by 11 bits and clipped to 8 bits.

use nc_common::{PlaneView, PlaneViewMut};

use super::{AV1_LR_BORDER, Av1Wiener};

/// `FILTER_BITS`: the taps of each direction sum to `1 << 7`.
const FILTER_BITS: u32 = 7;
/// `InterRound0` of the horizontal pass.
const ROUND0: u32 = 3;
/// `InterRound1` of the vertical pass.
const ROUND1: u32 = 2 * FILTER_BITS - ROUND0;
/// Offset of the horizontal pass output (`1 << (8 + 7 - 3 - 1)`).
const OFFSET: i32 = 1 << (8 + FILTER_BITS - ROUND0 - 1);
/// Largest horizontal output plus the offset (`WIENER_CLAMP_LIMIT - 1`).
const LIMIT: i32 = (1 << (8 + 1 + FILTER_BITS - ROUND0)) - 1;
/// Filter taps.
const TAPS: usize = 7;

/// The 7 taps of one direction from its 3 coded coefficients.
fn taps(coefficients: [i8; 3]) -> [i32; TAPS] {
    let [c0, c1, c2] = coefficients.map(i32::from);
    let centre = (1 << FILTER_BITS) - 2 * (c0 + c1 + c2);
    [c0, c1, c2, centre, c2, c1, c0]
}

/// Wiener-filter a `w`x`h` region (AV1 §7.17.4). `window` holds the
/// region with [`AV1_LR_BORDER`] source samples on every side (§7.17.6
/// source samples); the result goes to `dst`.
pub(crate) fn wiener(
    coefficients: Av1Wiener,
    window: &PlaneView<'_>,
    (w, h): (usize, usize),
    dst: &mut PlaneViewMut<'_>,
) {
    let horizontal = taps(coefficients.horizontal);
    let vertical = taps(coefficients.vertical);
    let rows = h + 2 * AV1_LR_BORDER;
    let mut intermediate = vec![0i32; rows * w];
    for (r, line) in intermediate.chunks_exact_mut(w).enumerate() {
        let source = window.row(r);
        for (c, out) in line.iter_mut().enumerate() {
            let sum: i32 = horizontal
                .iter()
                .zip(&source[c..c + TAPS])
                .map(|(&t, &s)| t * i32::from(s))
                .sum();
            let rounded = (sum + (1 << (ROUND0 - 1))) >> ROUND0;
            *out = rounded.clamp(-OFFSET, LIMIT - OFFSET);
        }
    }
    for r in 0..h {
        let out = dst.row_mut(r);
        for (c, sample) in out[..w].iter_mut().enumerate() {
            let sum: i32 = vertical
                .iter()
                .enumerate()
                .map(|(t, &tap)| tap * intermediate[(r + t) * w + c])
                .sum();
            *sample = ((sum + (1 << (ROUND1 - 1))) >> ROUND1).clamp(0, 255) as u8;
        }
    }
}
