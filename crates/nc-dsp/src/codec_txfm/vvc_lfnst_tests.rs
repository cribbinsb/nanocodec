//! LFNST impulse fixtures from pinned `VVdeC` tables and spectral rearrangement.
use super::*;
use nc_common::{FNV1A_OFFSET, fnv1a_step};
#[test]
fn lfnst_reference_impulses_cover_wide_angles_transpose_and_zero_out() {
    for (size, expected) in [
        ((4, 4), 0x5504_a004_98cd_8379),
        ((4, 16), 0xa2cf_7522_a844_1da8),
        ((8, 8), 0x4aa8_59c2_b8dc_4642),
        ((8, 16), 0xf586_b8f7_b956_3ac8),
        ((16, 4), 0x430f_5ebf_ab17_ebf0),
        ((16, 8), 0xac89_31e7_2a1a_f090),
        ((32, 32), 0xed89_4852_3c8e_4a20),
        ((64, 64), 0x3c30_0665_387f_8420),
    ] {
        let (width, height) = size;
        let mut digest = FNV1A_OFFSET;
        for direction in [0, 2, 18, 34, 50, 66] {
            for index in [1, 2] {
                let active = if width == height && [4, 8].contains(&width) {
                    8
                } else {
                    16
                };
                for impulse in 0..active {
                    let mut coefficients = vec![0; width * height];
                    let scan: Vec<_> = (0usize..7)
                        .flat_map(|d| {
                            (d.saturating_sub(3)..=d.min(3)).map(move |x| (d - x) * width + x)
                        })
                        .collect();
                    coefficients[scan[impulse]] = if impulse % 2 == 0 { -32768 } else { 32767 };
                    inverse(
                        size,
                        VvcLfnst {
                            index,
                            direction,
                            prediction_size: size,
                        },
                        &mut coefficients,
                    );
                    for value in coefficients {
                        // Hashed as i32: the digests predate 16-bit outputs.
                        for byte in i32::from(value).to_le_bytes() {
                            digest = fnv1a_step(digest, u64::from(byte));
                        }
                    }
                }
            }
        }
        assert_eq!(digest, expected, "{size:?}");
    }
}

/// The forward LFNST undoes the inverse: an impulse at any coded input
/// comes back at its place, every other input near zero (the kernels are
/// orthogonal to 7-bit precision), for every shape, set and transpose.
#[test]
fn forward_inverts_the_inverse() {
    const AMPLITUDE: i16 = 2000;
    const TOLERANCE: i16 = 40;
    for size in [(4, 4), (4, 16), (8, 8), (8, 32), (16, 4), (16, 16), (32, 8)] {
        let (width, height) = size;
        let positions: Vec<usize> = inputs(width).collect();
        for direction in [0, 1, 2, 18, 34, 35, 50, 66] {
            for index in [1, 2] {
                let transform = VvcLfnst {
                    index,
                    direction,
                    prediction_size: size,
                };
                let active = Kernel::of(size, transform).active;
                for impulse in 0..active {
                    let mut coefficients = vec![0i16; width * height];
                    coefficients[positions[impulse]] = AMPLITUDE;
                    inverse(size, transform, &mut coefficients);
                    forward(size, transform, &mut coefficients);
                    for (i, &p) in positions.iter().enumerate() {
                        let expected = if i == impulse { AMPLITUDE } else { 0 };
                        let got = coefficients[p];
                        assert!(
                            (got - expected).abs() <= TOLERANCE,
                            "{size:?} mode {direction} idx {index} impulse {impulse}: input {i} {got}"
                        );
                    }
                    assert!(
                        positions[active..].iter().all(|&p| coefficients[p] == 0),
                        "uncoded inputs are zero"
                    );
                }
            }
        }
    }
}
