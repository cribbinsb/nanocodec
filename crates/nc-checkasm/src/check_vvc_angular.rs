//! Every square VVC angular mode: scalar/SIMD equality, orientation symmetry,
//! constant preservation, axis aliases, the oriented (possibly transposed)
//! form and exact-sized/unaligned edge buffers.
use crate::{check::CheckReport, rng::Rng};
use nc_dsp::{Dsp, VvcIntraMode};

pub(crate) fn check(candidate: &Dsp, reference: &Dsp, rng: &mut Rng, report: &mut CheckReport) {
    for side in [4, 8, 16, 32] {
        for pattern in 0..12 {
            let mut sample = |i| edge_sample(rng, pattern, i);
            let top: Vec<_> = (0..=2 * side).map(&mut sample).collect();
            let left: Vec<_> = (0..=2 * side).map(&mut sample).collect();
            let corner = sample(3);
            let (top, left) = (&top[1..], &left[1..]);
            for direction in 2..=66 {
                for luma in [false, true] {
                    let mode = VvcIntraMode::Angular { direction, luma };
                    let mut actual = vec![91; side * side + 2];
                    let mut expected = actual.clone();
                    candidate.vvc_intra_predict(side, mode, top, left, corner, &mut actual[1..]);
                    reference.vvc_intra_predict(side, mode, top, left, corner, &mut expected[1..]);
                    record(
                        report,
                        actual == expected,
                        candidate,
                        side,
                        direction,
                        luma,
                        pattern,
                        "scalar",
                    );
                    let guard = actual[0] == 91 && actual[side * side + 1] == 91;
                    record(
                        report, guard, candidate, side, direction, luma, pattern, "guard",
                    );
                    // The oriented form is the same block, transposed exactly
                    // for the horizontal directions, as the reference says.
                    let mut oriented = vec![0; side * side];
                    let mut oriented_reference = vec![0; side * side];
                    let transposed = candidate.vvc_intra_predict_oriented(
                        side,
                        mode,
                        top,
                        left,
                        corner,
                        &mut oriented,
                    );
                    let reference_transposed = reference.vvc_intra_predict_oriented(
                        side,
                        mode,
                        top,
                        left,
                        corner,
                        &mut oriented_reference,
                    );
                    let natural = (0..side).all(|y| {
                        (0..side).all(|x| {
                            let at = if transposed {
                                x * side + y
                            } else {
                                y * side + x
                            };
                            oriented[at] == actual[1 + y * side + x]
                        })
                    });
                    record(
                        report,
                        natural
                            && transposed == (direction < 34 && direction != 18)
                            && transposed == reference_transposed
                            && oriented == oriented_reference,
                        candidate,
                        side,
                        direction,
                        luma,
                        pattern,
                        "oriented",
                    );
                    if pattern < 3 {
                        record(
                            report,
                            actual[1..=side * side]
                                .iter()
                                .all(|&v| i32::from(v) == corner),
                            candidate,
                            side,
                            direction,
                            luma,
                            pattern,
                            "constant",
                        );
                    }
                    // Negative diagonal 34 is self-transposed. All other angles
                    // exchange horizontal/vertical orientation at 68-direction.
                    let mut transposed = vec![0; side * side];
                    candidate.vvc_intra_predict(
                        side,
                        VvcIntraMode::Angular {
                            direction: 68 - direction,
                            luma,
                        },
                        left,
                        top,
                        corner,
                        &mut transposed,
                    );
                    let symmetric = (0..side).all(|y| {
                        (0..side).all(|x| actual[1 + y * side + x] == transposed[x * side + y])
                    });
                    record(
                        report,
                        symmetric,
                        candidate,
                        side,
                        direction,
                        luma,
                        pattern,
                        "transpose",
                    );
                    if direction == 18 || direction == 50 {
                        let mut axis = vec![0; side * side];
                        let mode = if direction == 18 {
                            VvcIntraMode::Horizontal
                        } else {
                            VvcIntraMode::Vertical
                        };
                        candidate.vvc_intra_predict(side, mode, top, left, corner, &mut axis);
                        record(
                            report,
                            axis == actual[1..=side * side],
                            candidate,
                            side,
                            direction,
                            luma,
                            pattern,
                            "axis",
                        );
                    }
                }
            }
        }
    }
}
fn record(
    report: &mut CheckReport,
    equal: bool,
    dsp: &Dsp,
    side: usize,
    direction: u8,
    luma: bool,
    pattern: usize,
    property: &str,
) {
    report.cases += 1;
    if !equal {
        report.failures.push(format!("{} vvc_angular side={side} direction={direction} luma={luma} pattern={pattern} {property}",dsp.isa()));
    }
}

fn edge_sample(rng: &mut Rng, pattern: usize, index: usize) -> i32 {
    match pattern {
        0 => 0,
        1 => 255,
        2 => 128,
        3 => {
            if index.is_multiple_of(2) {
                0
            } else {
                255
            }
        }
        4 => (index * 7 % 256) as i32,
        _ => i32::from(rng.byte()),
    }
}
