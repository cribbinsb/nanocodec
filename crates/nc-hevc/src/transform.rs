//! HEVC core transforms (HEVC §8.6.4).
//!
//! Every HEVC DCT is a sub-matrix of the 32-point `transMatrix` (HEVC
//! §8.6.4.2, equations 8-315..8-318): the N-point basis vector `k` is row
//! `k * 32 / N` of the 32-point matrix, truncated to N entries. The inverse
//! transform below is the normative one, computed as plain matrix products in
//! exact integer arithmetic; it gives the same results as the butterflies
//! decoders use. The forward transform is the encoder's choice; it uses the
//! same matrix with the scaling of the HM reference encoder, which keeps its
//! output in the range the quantiser expects.
//!
//! The matrix values are the specification's; they were taken from kvazaar's
//! `kvz_g_dct_32` (BSD-3-Clause, see `THIRD_PARTY.md`).

/// Smallest and largest transform: 4x4 to 32x32.
pub const MIN_LOG2: u8 = 2;
/// Largest transform size (log2).
pub const MAX_LOG2: u8 = 5;

/// Range of transform coefficients and intermediate values (HEVC §8.6.2,
/// `CoeffMinY` / `CoeffMaxY` without extended precision).
pub const COEFF_MIN: i32 = -32768;
/// See [`COEFF_MIN`].
pub const COEFF_MAX: i32 = 32767;

/// Bit depth of every sample (Main profile).
const BIT_DEPTH: u32 = 8;
/// Shift after the first (vertical) inverse stage (HEVC §8.6.4.2).
const INV_SHIFT_1: u32 = 7;
/// Shift after the second inverse stage: `20 − BitDepth`.
const INV_SHIFT_2: u32 = 20 - BIT_DEPTH;

/// The 32-point DCT matrix, `transMatrix` of HEVC §8.6.4.2.
#[rustfmt::skip]
const DCT32: [[i8; 32]; 32] = [
    [64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64, 64],
    [90, 90, 88, 85, 82, 78, 73, 67, 61, 54, 46, 38, 31, 22, 13, 4, -4, -13, -22, -31, -38, -46, -54, -61, -67, -73, -78, -82, -85, -88, -90, -90],
    [90, 87, 80, 70, 57, 43, 25, 9, -9, -25, -43, -57, -70, -80, -87, -90, -90, -87, -80, -70, -57, -43, -25, -9, 9, 25, 43, 57, 70, 80, 87, 90],
    [90, 82, 67, 46, 22, -4, -31, -54, -73, -85, -90, -88, -78, -61, -38, -13, 13, 38, 61, 78, 88, 90, 85, 73, 54, 31, 4, -22, -46, -67, -82, -90],
    [89, 75, 50, 18, -18, -50, -75, -89, -89, -75, -50, -18, 18, 50, 75, 89, 89, 75, 50, 18, -18, -50, -75, -89, -89, -75, -50, -18, 18, 50, 75, 89],
    [88, 67, 31, -13, -54, -82, -90, -78, -46, -4, 38, 73, 90, 85, 61, 22, -22, -61, -85, -90, -73, -38, 4, 46, 78, 90, 82, 54, 13, -31, -67, -88],
    [87, 57, 9, -43, -80, -90, -70, -25, 25, 70, 90, 80, 43, -9, -57, -87, -87, -57, -9, 43, 80, 90, 70, 25, -25, -70, -90, -80, -43, 9, 57, 87],
    [85, 46, -13, -67, -90, -73, -22, 38, 82, 88, 54, -4, -61, -90, -78, -31, 31, 78, 90, 61, 4, -54, -88, -82, -38, 22, 73, 90, 67, 13, -46, -85],
    [83, 36, -36, -83, -83, -36, 36, 83, 83, 36, -36, -83, -83, -36, 36, 83, 83, 36, -36, -83, -83, -36, 36, 83, 83, 36, -36, -83, -83, -36, 36, 83],
    [82, 22, -54, -90, -61, 13, 78, 85, 31, -46, -90, -67, 4, 73, 88, 38, -38, -88, -73, -4, 67, 90, 46, -31, -85, -78, -13, 61, 90, 54, -22, -82],
    [80, 9, -70, -87, -25, 57, 90, 43, -43, -90, -57, 25, 87, 70, -9, -80, -80, -9, 70, 87, 25, -57, -90, -43, 43, 90, 57, -25, -87, -70, 9, 80],
    [78, -4, -82, -73, 13, 85, 67, -22, -88, -61, 31, 90, 54, -38, -90, -46, 46, 90, 38, -54, -90, -31, 61, 88, 22, -67, -85, -13, 73, 82, 4, -78],
    [75, -18, -89, -50, 50, 89, 18, -75, -75, 18, 89, 50, -50, -89, -18, 75, 75, -18, -89, -50, 50, 89, 18, -75, -75, 18, 89, 50, -50, -89, -18, 75],
    [73, -31, -90, -22, 78, 67, -38, -90, -13, 82, 61, -46, -88, -4, 85, 54, -54, -85, 4, 88, 46, -61, -82, 13, 90, 38, -67, -78, 22, 90, 31, -73],
    [70, -43, -87, 9, 90, 25, -80, -57, 57, 80, -25, -90, -9, 87, 43, -70, -70, 43, 87, -9, -90, -25, 80, 57, -57, -80, 25, 90, 9, -87, -43, 70],
    [67, -54, -78, 38, 85, -22, -90, 4, 90, 13, -88, -31, 82, 46, -73, -61, 61, 73, -46, -82, 31, 88, -13, -90, -4, 90, 22, -85, -38, 78, 54, -67],
    [64, -64, -64, 64, 64, -64, -64, 64, 64, -64, -64, 64, 64, -64, -64, 64, 64, -64, -64, 64, 64, -64, -64, 64, 64, -64, -64, 64, 64, -64, -64, 64],
    [61, -73, -46, 82, 31, -88, -13, 90, -4, -90, 22, 85, -38, -78, 54, 67, -67, -54, 78, 38, -85, -22, 90, 4, -90, 13, 88, -31, -82, 46, 73, -61],
    [57, -80, -25, 90, -9, -87, 43, 70, -70, -43, 87, 9, -90, 25, 80, -57, -57, 80, 25, -90, 9, 87, -43, -70, 70, 43, -87, -9, 90, -25, -80, 57],
    [54, -85, -4, 88, -46, -61, 82, 13, -90, 38, 67, -78, -22, 90, -31, -73, 73, 31, -90, 22, 78, -67, -38, 90, -13, -82, 61, 46, -88, 4, 85, -54],
    [50, -89, 18, 75, -75, -18, 89, -50, -50, 89, -18, -75, 75, 18, -89, 50, 50, -89, 18, 75, -75, -18, 89, -50, -50, 89, -18, -75, 75, 18, -89, 50],
    [46, -90, 38, 54, -90, 31, 61, -88, 22, 67, -85, 13, 73, -82, 4, 78, -78, -4, 82, -73, -13, 85, -67, -22, 88, -61, -31, 90, -54, -38, 90, -46],
    [43, -90, 57, 25, -87, 70, 9, -80, 80, -9, -70, 87, -25, -57, 90, -43, -43, 90, -57, -25, 87, -70, -9, 80, -80, 9, 70, -87, 25, 57, -90, 43],
    [38, -88, 73, -4, -67, 90, -46, -31, 85, -78, 13, 61, -90, 54, 22, -82, 82, -22, -54, 90, -61, -13, 78, -85, 31, 46, -90, 67, 4, -73, 88, -38],
    [36, -83, 83, -36, -36, 83, -83, 36, 36, -83, 83, -36, -36, 83, -83, 36, 36, -83, 83, -36, -36, 83, -83, 36, 36, -83, 83, -36, -36, 83, -83, 36],
    [31, -78, 90, -61, 4, 54, -88, 82, -38, -22, 73, -90, 67, -13, -46, 85, -85, 46, 13, -67, 90, -73, 22, 38, -82, 88, -54, -4, 61, -90, 78, -31],
    [25, -70, 90, -80, 43, 9, -57, 87, -87, 57, -9, -43, 80, -90, 70, -25, -25, 70, -90, 80, -43, -9, 57, -87, 87, -57, 9, 43, -80, 90, -70, 25],
    [22, -61, 85, -90, 73, -38, -4, 46, -78, 90, -82, 54, -13, -31, 67, -88, 88, -67, 31, 13, -54, 82, -90, 78, -46, 4, 38, -73, 90, -85, 61, -22],
    [18, -50, 75, -89, 89, -75, 50, -18, -18, 50, -75, 89, -89, 75, -50, 18, 18, -50, 75, -89, 89, -75, 50, -18, -18, 50, -75, 89, -89, 75, -50, 18],
    [13, -38, 61, -78, 88, -90, 85, -73, 54, -31, 4, 22, -46, 67, -82, 90, -90, 82, -67, 46, -22, -4, 31, -54, 73, -85, 90, -88, 78, -61, 38, -13],
    [9, -25, 43, -57, 70, -80, 87, -90, 90, -87, 80, -70, 57, -43, 25, -9, -9, 25, -43, 57, -70, 80, -87, 90, -90, 87, -80, 70, -57, 43, -25, 9],
    [4, -13, 22, -31, 38, -46, 54, -61, 67, -73, 78, -82, 85, -88, 90, -90, 90, -90, 88, -85, 82, -78, 73, -67, 61, -54, 46, -38, 31, -22, 13, -4],
];

/// Coefficient `n` of basis vector `k` of the `2^log2`-point DCT.
fn basis(log2: u8, k: usize, n: usize) -> i32 {
    i32::from(DCT32[k << (MAX_LOG2 - log2)][n])
}

/// Forward 2-D DCT of a `2^log2`-square residual block (row-major), as in
/// the HM encoder: rows first with shift `log2 + BitDepth − 9`, then
/// columns with shift `log2 + 6`.
pub fn forward(log2: u8, residual: &[i16], coeffs: &mut [i32]) {
    let n = 1usize << log2;
    let shift1 = u32::from(log2) + BIT_DEPTH - 9;
    let shift2 = u32::from(log2) + 6;
    let mut tmp = vec![0i32; n * n];
    for y in 0..n {
        let row = &residual[y * n..(y + 1) * n];
        for k in 0..n {
            let sum: i32 = row
                .iter()
                .enumerate()
                .map(|(x, &r)| basis(log2, k, x) * i32::from(r))
                .sum();
            tmp[y * n + k] = round_shift(sum, shift1);
        }
    }
    for x in 0..n {
        for k in 0..n {
            let sum: i32 = (0..n).map(|y| basis(log2, k, y) * tmp[y * n + x]).sum();
            coeffs[k * n + x] = round_shift(sum, shift2).clamp(COEFF_MIN, COEFF_MAX);
        }
    }
}

/// Normative inverse 2-D DCT (HEVC §8.6.4.2) of scaled coefficients `d`
/// (row-major, `d[y * n + x]`), producing the residual.
pub fn inverse(log2: u8, d: &[i32], residual: &mut [i32]) {
    let n = 1usize << log2;
    // Stage 1: each column (fixed x) is inverse transformed, then clipped.
    let mut g = vec![0i32; n * n];
    for x in 0..n {
        for y in 0..n {
            let sum: i64 = (0..n)
                .map(|k| i64::from(basis(log2, k, y)) * i64::from(d[k * n + x]))
                .sum();
            g[y * n + x] = round_shift_i64(sum, INV_SHIFT_1).clamp(COEFF_MIN, COEFF_MAX);
        }
    }
    // Stage 2: each row (fixed y).
    for y in 0..n {
        for x in 0..n {
            let sum: i64 = (0..n)
                .map(|k| i64::from(basis(log2, k, x)) * i64::from(g[y * n + k]))
                .sum();
            residual[y * n + x] = round_shift_i64(sum, INV_SHIFT_2);
        }
    }
}

fn round_shift(value: i32, shift: u32) -> i32 {
    (value + (1 << (shift - 1))) >> shift
}

fn round_shift_i64(value: i64, shift: u32) -> i32 {
    ((value + (1 << (shift - 1))) >> shift) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eight_point_basis_matches_the_specification() {
        // HEVC §8.6.4.2: second row of the 8-point matrix.
        let row: Vec<i32> = (0..8).map(|n| basis(3, 1, n)).collect();
        assert_eq!(row, [89, 75, 50, 18, -18, -50, -75, -89]);
    }

    #[test]
    fn dc_coefficient_round_trips_to_a_flat_residual() {
        for log2 in MIN_LOG2..=MAX_LOG2 {
            let n = 1usize << log2;
            let residual = vec![20i16; n * n];
            let mut coeffs = vec![0; n * n];
            forward(log2, &residual, &mut coeffs);
            assert!(coeffs[1..].iter().all(|&c| c == 0), "log2 {log2}");
            // The forward and inverse transforms are scaled to cancel.
            let mut out = vec![0; n * n];
            inverse(log2, &coeffs, &mut out);
            assert!(
                out.iter().all(|&r| (r - 20).abs() <= 1),
                "log2 {log2}: {:?}",
                &out[..4]
            );
        }
    }
}
