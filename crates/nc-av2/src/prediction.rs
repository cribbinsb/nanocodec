//! AV2 fixed-bilinear single-reference prediction of square blocks from 4×4
//! to 64×64, using the existing SIMD kernel.
//!
//! Final AVM's Q7 bilinear taps are multiples of eight. At eight-bit depth the
//! first convolution shift is three, losing no information; the second shift is
//! eleven. For quarter-pel luma / eighth-pel 4:2:0 chroma, the result is exactly
//! H.264's Q3×Q3 bilinear interpolation with one final rounding. Thus AV2 reuses
//! `nc_dsp::Filter::H264Chroma`, including its runtime SIMD dispatch. Independent
//! AVM convolution goldens verify this equivalence; no AV2 filter loop is copied.
use nc_common::decode::{DecodeError, Result};
use nc_common::{Plane, PlaneView, PlaneViewMut};
use nc_dsp::{BlockSize, Dsp, Filter};

/// Largest prediction side: 64×64 luma blocks.
const MAX_SIDE: usize = 64;
/// Bilinear interpolation reads one sample beyond the block in each direction.
const MAX_WINDOW: usize = MAX_SIDE + 1;
/// Largest vector component magnitude, in eighth samples.
const MAX_COMPONENT: i32 = 32766;
/// Interpolation positions per sample of the shared kernel.
const KERNEL_POSITIONS: i32 = 8;

/// Fill a raster `side`×`side` prediction (`side` is the square root of
/// `output.len()`: 4, 8, 16, 32 or 64) without allocation.
/// `x,y` are plane coordinates; the motion vector is in luma eighth-pel units.
/// `subsample` is zero for luma and one for 4:2:0 chroma. Reference edges extend
/// their nearest visible sample, independently of any allocated border padding.
/// # Errors
/// Rejects unsupported block sizes, precision, coordinates or vector ranges.
pub fn predict(
    dsp: &Dsp,
    reference: &Plane,
    x: usize,
    y: usize,
    motion: (i32, i32),
    subsample: u8,
    output: &mut [u8],
) -> Result<()> {
    let side = output.len().isqrt();
    let Some(size) = BlockSize::new(side, side).filter(|_| side * side == output.len()) else {
        return Err(DecodeError::Unsupported("AV2 prediction block size"));
    };
    if subsample > 1
        || x > reference.width().saturating_sub(side)
        || y > reference.height().saturating_sub(side)
        || reference.width() < side
        || reference.height() < side
        || [motion.0, motion.1]
            .iter()
            .any(|&v| !(-MAX_COMPONENT..=MAX_COMPONENT).contains(&v) || v & 1 != 0)
    {
        return Err(DecodeError::Malformed("AV2 bilinear prediction parameters"));
    }
    let denominator = KERNEL_POSITIONS << subsample;
    let source_x = x as i32 + motion.1.div_euclid(denominator);
    let source_y = y as i32 + motion.0.div_euclid(denominator);
    let frac_x = (motion.1.rem_euclid(denominator) * KERNEL_POSITIONS / denominator) as usize;
    let frac_y = (motion.0.rem_euclid(denominator) * KERNEL_POSITIONS / denominator) as usize;
    let mut destination = PlaneViewMut::new(output, side, side, side).expect("square output block");
    let extra = usize::from(frac_x != 0 || frac_y != 0);
    if source_x >= 0
        && source_y >= 0
        && source_x as usize + side + extra <= reference.width()
        && source_y as usize + side + extra <= reference.height()
    {
        let window = reference
            .region(
                source_x as isize,
                source_y as isize,
                side + extra,
                side + extra,
            )
            .expect("visible reference window");
        if extra == 0 {
            destination.copy_from(&window);
        } else {
            dsp.predict(
                Filter::H264Chroma,
                size,
                &window,
                frac_x,
                frac_y,
                &mut destination,
            );
        }
        return Ok(());
    }
    // Only out-of-picture blocks need a copied window; interpolation itself
    // still uses the shared dispatched kernel.
    let mut scratch = [0_u8; MAX_WINDOW * MAX_WINDOW];
    let stride = side + 1;
    let source = reference.view();
    for row in 0..=side {
        let source_row = (source_y + row as i32).clamp(0, reference.height() as i32 - 1) as usize;
        let samples = source.row(source_row);
        for col in 0..=side {
            let source_col =
                (source_x + col as i32).clamp(0, reference.width() as i32 - 1) as usize;
            scratch[row * stride + col] = samples[source_col];
        }
    }
    let window = PlaneView::new(&scratch[..stride * stride], stride, stride, stride)
        .expect("reference window fits the scratch");
    dsp.predict(
        Filter::H264Chroma,
        size,
        &window,
        frac_x,
        frac_y,
        &mut destination,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_dsp::Isa;
    const REFERENCE_HASHES: [u64; 12] = [
        6_396_820_888_593_953_854,
        16_810_956_350_860_985_665,
        2_171_647_985_108_975_452,
        13_633_421_599_655_151_228,
        873_093_400_959_350_533,
        15_868_998_846_104_277_322,
        7_178_182_686_141_433_432,
        5_463_879_013_670_196_617,
        13_797_924_594_454_066_921,
        13_117_056_657_580_404_337,
        6_686_517_549_857_571_365,
        16_412_718_813_187_182_358,
    ];

    fn phase_trace<const N: usize>(dsp: &Dsp, subsample: u8, pattern: usize) -> u64 {
        let side = N.isqrt();
        let mut reference = Plane::new(24, 24, 0).unwrap();
        let mut state = 17_u32;
        for y in 0..24 {
            for x in 0..24 {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                reference.view_mut().row_mut(y)[x] = match pattern {
                    0 => ((x * 37 + y * 53 + x * y * 7 + 13) % 256) as u8,
                    1 => (((x + y) & 1) * 255) as u8,
                    _ => state as u8,
                };
            }
        }
        let mut hash = 14_695_981_039_346_656_037_u64;
        for position in [0, 8, 24 - side] {
            for row in (-18..=18).step_by(2) {
                for col in (-18..=18).step_by(2) {
                    let mut output = [0_u8; N];
                    predict(
                        dsp,
                        &reference,
                        position,
                        position,
                        (row, col),
                        subsample,
                        &mut output,
                    )
                    .unwrap();
                    for sample in output {
                        hash = (hash ^ u64::from(sample)).wrapping_mul(1_099_511_628_211);
                    }
                }
            }
        }
        hash
    }

    #[test]
    fn shared_scalar_and_simd_match_original_avm_all_phases() {
        for dsp in [Dsp::with_isa(Isa::Scalar).unwrap(), Dsp::new()] {
            let mut index = 0;
            for side in [4, 8] {
                for subsample in 0..2 {
                    for pattern in 0..3 {
                        let hash = if side == 4 {
                            phase_trace::<16>(&dsp, subsample, pattern)
                        } else {
                            phase_trace::<64>(&dsp, subsample, pattern)
                        };
                        assert_eq!(
                            hash, REFERENCE_HASHES[index],
                            "side{side} sub{subsample} pattern{pattern}"
                        );
                        index += 1;
                    }
                }
            }
        }
    }

    #[test]
    fn invalid_parameters_preserve_output() {
        let dsp = Dsp::new();
        let reference = Plane::new(8, 8, 0).unwrap();
        let mut output = [17_u8; 16];
        for (x, y, motion, subsample) in [
            (8, 0, (0, 0), 0),
            (0, 8, (0, 0), 0),
            (0, 0, (1, 0), 0),
            (0, 0, (i32::MIN, 0), 0),
            (0, 0, (0, 0), 2),
        ] {
            assert!(predict(&dsp, &reference, x, y, motion, subsample, &mut output).is_err());
            assert_eq!(output, [17; 16]);
        }
    }
}
