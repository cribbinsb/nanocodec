//! Bit-exactness of the AV2 intra kernels (directional runs and smooth,
//! through `Dsp::av2_intra_predict`) against scalar, for every predictor,
//! side and angle on random edges.

use nc_dsp::Dsp;
use nc_dsp::intra_prediction::av2::{AV2_INTRA_MAX_SIDE, Av2IntraEdges, Av2Predictor};

use crate::check::CheckReport;
use crate::check_codec::record;
use crate::rng::Rng;

/// Block sides of AV2 intra transforms.
const SIDES: [usize; 5] = [4, 8, 16, 32, 64];
/// Directional angles: every nominal direction with its deltas spans
/// 36..=212 degrees in steps of three; the axis-aligned ones are copies.
const ANGLES: std::ops::RangeInclusive<u16> = 36..=212;
const ANGLE_STEP: usize = 3;
/// Samples written on each edge: the block side, its extension and the
/// padding the 4-tap filter reads beyond it.
const EDGE_SAMPLES: usize = 2 * AV2_INTRA_MAX_SIDE + 2;

pub(crate) fn check_av2_intra(
    candidate: &Dsp,
    reference: &Dsp,
    iterations: usize,
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    let mut predictors = vec![
        Av2Predictor::Smooth,
        Av2Predictor::SmoothVertical,
        Av2Predictor::SmoothHorizontal,
    ];
    for angle in ANGLES.step_by(ANGLE_STEP).filter(|a| a % 90 != 0) {
        for luma in [false, true] {
            predictors.push(Av2Predictor::Directional { angle, luma });
        }
    }
    for _ in 0..iterations {
        let mut edges = Av2IntraEdges::new();
        // Extreme edges half the time: the 4-tap filter's clipping and the
        // smooth ramps' 16-bit range.
        let extreme = rng.below(2) == 0;
        let sample = |rng: &mut Rng| match (extreme, rng.below(2)) {
            (true, 0) => 0,
            (true, _) => u8::MAX,
            (false, _) => rng.byte(),
        };
        for value in &mut edges.above_mut()[..EDGE_SAMPLES] {
            *value = sample(rng);
        }
        for value in &mut edges.left_mut()[..EDGE_SAMPLES] {
            *value = sample(rng);
        }
        edges.set_corner(sample(rng));
        for side in SIDES {
            for &predictor in &predictors {
                let predict = |dsp: &Dsp| {
                    let mut out = vec![0; side * side];
                    dsp.av2_intra_predict(&mut edges.clone(), predictor, side, &mut out);
                    out
                };
                let same = predict(candidate) == predict(reference);
                record(report, candidate.isa(), same, || {
                    format!("av2_intra {predictor:?} side={side} extreme={extreme}")
                });
            }
        }
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    check_word_directional(candidate, iterations, rng, report);
}

/// Exercise the high-depth decoder entry, including clipped inputs,
/// active edge filtering, odd output strides and padding canaries.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn check_word_directional(
    candidate: &Dsp,
    iterations: usize,
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    use nc_common::BitDepth;
    use nc_dsp::Isa;
    use nc_dsp::av2_dec::ipred::{
        self, ANGLE_HAS_LEFT_FLAG, ANGLE_HAS_TOP_FLAG, ANGLE_IS_LUMA, ANGLE_USE_EDGE_FILTER_FLAG,
        ImplMode, SampleRef,
    };

    const CORNER: usize = 128;
    const SHAPES: [(usize, usize); 9] = [
        (4, 4),
        (4, 8),
        (8, 4),
        (8, 8),
        (16, 16),
        (16, 32),
        (32, 16),
        (32, 32),
        (64, 64),
    ];
    const DIRECTIONS: &[(ImplMode, [i32; 7])] = &[
        #[cfg(target_arch = "x86_64")]
        (ImplMode::Z1, [3, 31, 39, 45, 61, 73, 87]),
        (ImplMode::Z2, [93, 104, 119, 135, 151, 166, 177]),
        #[cfg(target_arch = "x86_64")]
        (ImplMode::Z3, [183, 194, 203, 212, 225, 247, 267]),
    ];

    if candidate.isa() == Isa::Scalar {
        return;
    }

    for _ in 0..iterations {
        for bits in [10, 12] {
            let depth = BitDepth::new(bits).unwrap();
            let max = depth.max() as u16;
            let extreme = rng.below(2) == 0;
            let edge: [u16; 2 * CORNER + 1] = core::array::from_fn(|_| {
                if extreme {
                    if rng.below(2) == 0 { 0 } else { max }
                } else {
                    rng.next_u64() as u16 & max
                }
            });
            let filter = if rng.below(2) == 0 {
                ANGLE_USE_EDGE_FILTER_FLAG | ANGLE_HAS_TOP_FLAG | ANGLE_HAS_LEFT_FLAG
            } else {
                0
            };
            for (width, height) in SHAPES {
                let stride = width + 3;
                let limits = (width as i32 - 1, height as i32 - 1);
                let mut out = vec![u16::MAX; 1 + stride * height];
                let mut expected = out.clone();
                for &(mode, angles) in DIRECTIONS {
                    for angle in angles {
                        let flags = angle | ANGLE_IS_LUMA | filter;
                        ipred::predict(
                            mode,
                            &mut expected,
                            1,
                            stride,
                            &edge,
                            CORNER,
                            width,
                            height,
                            flags,
                            limits.0,
                            limits.1,
                            depth,
                        );
                        let ran = ipred::try_predict_word_directional(
                            candidate,
                            mode,
                            (&mut out, 1, stride),
                            SampleRef::new(&edge, CORNER),
                            (width, height),
                            flags,
                            limits,
                            depth,
                        );
                        record(report, candidate.isa(), ran && out == expected, || {
                            format!(
                                "av2_decode_word_{mode:?} {width}x{height} angle={angle} depth={bits} filter={filter} extreme={extreme}"
                            )
                        });
                    }
                }
            }
        }
    }
}
