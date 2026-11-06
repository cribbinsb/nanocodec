//! AV1 inter prediction for one unscaled, single-reference block
//! (AV1 §7.11.3.3 motion vector scaling with scale factor 1, and §7.11.3.4
//! block inter prediction).
//!
//! The frame header fixes `interpolation_filter = EIGHTTAP` (regular), so
//! the filter is libaom's `av1_sub_pel_filters_8`, or its 4-tap variant in a
//! dimension of 4 samples or fewer (the spec's `filterIdx` 4). Reference
//! samples outside the picture are clamped to the nearest edge sample.
//! Rounding is the 8-bit, non-compound case: `InterRound0 = 3`,
//! `InterRound1 = 11`, `InterPostRound = 0`.
//!
//! Filter taps: libaom `av1/common/filter.h` (BSD-2-Clause, Alliance for Open
//! Media).

use nc_common::Plane;

use crate::modeinfo::Av1Mv;

/// Sub-sample positions per sample (`1 << SUBPEL_BITS`).
const SUBPEL_SHIFTS: i32 = 16;
/// Taps per filter.
const TAPS: usize = 8;
/// Taps before the centre sample.
const TAP_CENTRE: i32 = 3;
/// First-stage (horizontal) rounding shift (`InterRound0`).
const ROUND0: u32 = 3;
/// Second-stage (vertical) rounding shift (`InterRound1`, non-compound).
const ROUND1: u32 = 11;

/// `EIGHTTAP` (regular) filter, by 1/16-sample position.
const REGULAR_8: [[i32; TAPS]; 16] = [
    [0, 0, 0, 128, 0, 0, 0, 0],
    [0, 2, -6, 126, 8, -2, 0, 0],
    [0, 2, -10, 122, 18, -4, 0, 0],
    [0, 2, -12, 116, 28, -8, 2, 0],
    [0, 2, -14, 110, 38, -10, 2, 0],
    [0, 2, -14, 102, 48, -12, 2, 0],
    [0, 2, -16, 94, 58, -12, 2, 0],
    [0, 2, -14, 84, 66, -12, 2, 0],
    [0, 2, -14, 76, 76, -14, 2, 0],
    [0, 2, -12, 66, 84, -14, 2, 0],
    [0, 2, -12, 58, 94, -16, 2, 0],
    [0, 2, -12, 48, 102, -14, 2, 0],
    [0, 2, -10, 38, 110, -14, 2, 0],
    [0, 2, -8, 28, 116, -12, 2, 0],
    [0, 0, -4, 18, 122, -10, 2, 0],
    [0, 0, -2, 8, 126, -6, 2, 0],
];

/// The 4-tap regular filter used for dimensions of at most 4 samples.
const REGULAR_4: [[i32; TAPS]; 16] = [
    [0, 0, 0, 128, 0, 0, 0, 0],
    [0, 0, -4, 126, 8, -2, 0, 0],
    [0, 0, -8, 122, 18, -4, 0, 0],
    [0, 0, -10, 116, 28, -6, 0, 0],
    [0, 0, -12, 110, 38, -8, 0, 0],
    [0, 0, -12, 102, 48, -10, 0, 0],
    [0, 0, -14, 94, 58, -10, 0, 0],
    [0, 0, -12, 84, 66, -10, 0, 0],
    [0, 0, -12, 76, 76, -12, 0, 0],
    [0, 0, -10, 66, 84, -12, 0, 0],
    [0, 0, -10, 58, 94, -14, 0, 0],
    [0, 0, -10, 48, 102, -12, 0, 0],
    [0, 0, -8, 38, 110, -12, 0, 0],
    [0, 0, -6, 28, 116, -10, 0, 0],
    [0, 0, -4, 18, 122, -8, 0, 0],
    [0, 0, -2, 8, 126, -4, 0, 0],
];

fn filter(length: usize) -> &'static [[i32; TAPS]; 16] {
    if length <= 4 { &REGULAR_4 } else { &REGULAR_8 }
}

/// `Round2` for signed values (arithmetic shift).
fn round2(value: i32, bits: u32) -> i32 {
    (value + (1 << (bits - 1))) >> bits
}

/// Predict the `size`x`size` block at (`x`, `y`) of `reference` (a plane of
/// the previous reconstruction), displaced by `mv`. `subsampled` is true for
/// the 4:2:0 chroma planes, whose vector is the luma vector at half the
/// sample density. Writes `size * size` samples row-major into `out`.
pub fn predict(
    reference: &Plane,
    x: usize,
    y: usize,
    size: usize,
    mv: Av1Mv,
    subsampled: bool,
    out: &mut [u8],
) {
    let view = reference.view();
    let last_x = view.width() as i32 - 1;
    let last_y = view.height() as i32 - 1;
    // Position in 1/16 samples of this plane (`(2 * mv) >> subX`).
    let shift = u32::from(subsampled);
    let pos_x = ((x as i32) << 4) + ((2 * mv.col) >> shift);
    let pos_y = ((y as i32) << 4) + ((2 * mv.row) >> shift);
    let (int_x, frac_x) = (pos_x >> 4, (pos_x & (SUBPEL_SHIFTS - 1)) as usize);
    let (int_y, frac_y) = (pos_y >> 4, (pos_y & (SUBPEL_SHIFTS - 1)) as usize);
    // The reference window the filters read: the block plus the taps on
    // either side. Rows and columns outside the picture repeat its edge
    // (the spec's Clip3 of reference coordinates); gathering the window once
    // keeps the filter loops free of per-sample clamping.
    let span = size + TAPS - 1;
    let x0 = int_x - TAP_CENTRE;
    let y0 = int_y - TAP_CENTRE;
    let mut window = vec![0u8; span * span];
    for (r, window_row) in window.chunks_exact_mut(span).enumerate() {
        let row = view.row((y0 + r as i32).clamp(0, last_y) as usize);
        if x0 >= 0 && x0 + span as i32 - 1 <= last_x {
            window_row.copy_from_slice(&row[x0 as usize..x0 as usize + span]);
        } else {
            for (c, v) in window_row.iter_mut().enumerate() {
                *v = row[(x0 + c as i32).clamp(0, last_x) as usize];
            }
        }
    }
    let centre = TAP_CENTRE as usize;

    if frac_x == 0 && frac_y == 0 {
        // Both filters are the identity; the two rounding stages cancel.
        for (r, out_row) in out.chunks_exact_mut(size).take(size).enumerate() {
            let start = (r + centre) * span + centre;
            out_row.copy_from_slice(&window[start..start + size]);
        }
        return;
    }

    let fx = &filter(size)[frac_x];
    let fy = &filter(size)[frac_y];
    let mut intermediate = vec![0i32; span * size];
    for (r, row) in window.chunks_exact(span).enumerate() {
        for c in 0..size {
            let sum: i32 = row[c..c + TAPS]
                .iter()
                .zip(fx)
                .map(|(&s, &f)| f * i32::from(s))
                .sum();
            intermediate[r * size + c] = round2(sum, ROUND0);
        }
    }
    for r in 0..size {
        for c in 0..size {
            let sum: i32 = fy
                .iter()
                .enumerate()
                .map(|(t, &f)| f * intermediate[(r + t) * size + c])
                .sum();
            out[r * size + c] = round2(sum, ROUND1).clamp(0, 255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::Plane;

    fn ramp(width: usize, height: usize) -> Plane {
        let mut p = Plane::new(width, height, 0).unwrap();
        let mut v = p.view_mut();
        for r in 0..height {
            for (c, s) in v.row_mut(r).iter_mut().enumerate() {
                *s = (c * 4 + r) as u8;
            }
        }
        p
    }

    #[test]
    fn whole_sample_vector_copies() {
        let p = ramp(32, 32);
        let mut out = [0u8; 16];
        predict(&p, 8, 8, 4, Av1Mv { row: 8, col: -16 }, false, &mut out);
        assert_eq!(out[0], (6 * 4 + 9) as u8);
    }

    #[test]
    fn half_sample_on_a_linear_ramp_interpolates_exactly() {
        let p = ramp(32, 32);
        let mut out = [0u8; 64];
        // Chroma-style half-sample horizontal shift (luma vector 1 sample).
        predict(&p, 8, 8, 8, Av1Mv { row: 0, col: 8 }, true, &mut out);
        // Half way between columns 8 and 9 of row 8: 8*4+8+2.
        assert_eq!(out[0], 42);
    }
}
