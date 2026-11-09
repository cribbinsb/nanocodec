//! H.266 rectangular forward DCT-II for the encoder: the `width` x `height`
//! separable transform with HEVC's integer basis, rows first.
//!
//! Pass shifts follow `VVenC` `TrQuant::xT` (BSD-3-Clause-Clear,
//! `THIRD_PARTY.md`): `log2(width) - 1` after the rows and
//! `log2(height) + 6` after the columns at 8-bit, so a square block gives
//! exactly HEVC's forward transform. The DCT-II bases nest: row `k` of the
//! `N`-point basis is row `k * 32 / N` of the 32-point one, restricted to
//! its first `N` samples. A plain matrix product (no butterflies): only
//! rectangular blocks use it; squares keep the shared HEVC kernels.
use super::DCT32;

/// Largest transform side.
const MAX_SIDE: usize = 32;

/// Forward DCT-II of a `width` x `height` residual (row-major, `width` per
/// row) into `out` (row-major coefficients).
///
/// # Panics
///
/// If a side is not 4, 8, 16 or 32, or a slice is shorter than the block.
pub(crate) fn forward(width: usize, height: usize, residual: &[i16], out: &mut [i32]) {
    assert!([4, 8, 16, 32].contains(&width) && [4, 8, 16, 32].contains(&height));
    let area = width * height;
    assert!(residual.len() >= area && out.len() >= area);
    let row_shift = width.ilog2() - 1;
    let column_shift = height.ilog2() + 6;
    let mut rows = [0i32; MAX_SIDE * MAX_SIDE];
    for (y, samples) in residual[..area].chunks_exact(width).enumerate() {
        for k in 0..width {
            let basis = &DCT32[k * MAX_SIDE / width][..width];
            let sum: i32 = basis
                .iter()
                .zip(samples)
                .map(|(&b, &r)| i32::from(b) * i32::from(r))
                .sum();
            rows[k * height + y] = round_shift(sum, row_shift);
        }
    }
    for k in 0..height {
        let basis = &DCT32[k * MAX_SIDE / height][..height];
        for x in 0..width {
            let column = &rows[x * height..(x + 1) * height];
            let sum: i32 = basis
                .iter()
                .zip(column)
                .map(|(&b, &c)| i32::from(b) * c)
                .sum();
            out[k * width + x] = round_shift(sum, column_shift);
        }
    }
}

fn round_shift(value: i32, shift: u32) -> i32 {
    (value + (1 << (shift - 1))) >> shift
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Dsp, HevcTransform};

    fn residual(width: usize, height: usize) -> Vec<i16> {
        (0..width * height)
            .map(|i| ((i * 37 + i / width * 11) % 511) as i16 - 255)
            .collect()
    }

    #[test]
    fn square_blocks_match_the_hevc_forward() {
        let dsp = Dsp::new();
        for side in [4, 8, 16, 32] {
            let input = residual(side, side);
            let mut expected = vec![0; side * side];
            let tx = HevcTransform::dct(side.ilog2() as u8).unwrap();
            dsp.hevc_forward(tx, &input, side, &mut expected);
            let mut got = vec![0; side * side];
            forward(side, side, &input, &mut got);
            assert_eq!(got, expected, "{side}");
        }
    }

    #[test]
    fn rectangular_round_trip_is_close() {
        // Forward then the normative inverse at QP 4 (unit step) gives the
        // residual back to within the rounding a square block of the same
        // span shows (32x32: 4, 8x8: 1).
        let dsp = Dsp::new();
        for (width, height) in [(32, 16), (16, 32), (32, 8), (8, 32), (16, 4), (4, 16)] {
            let input = residual(width, height);
            let mut coefficients = vec![0; width * height];
            forward(width, height, &input, &mut coefficients);
            let quantizer = crate::VvcQuantizer::rect(4, width.ilog2() as u8, height.ilog2() as u8);
            let mut levels = vec![0; width * height];
            dsp.vvc_quantize_from(&coefficients, &quantizer, &mut levels);
            let mut back = vec![0; width * height];
            dsp.vvc_inverse_dct(width, height, &levels, 4, false, &mut back);
            for (a, b) in input.iter().zip(&back) {
                assert!(
                    (i32::from(*a) - b).abs() <= 3,
                    "{width}x{height}: {a} vs {b}"
                );
            }
        }
    }
}
