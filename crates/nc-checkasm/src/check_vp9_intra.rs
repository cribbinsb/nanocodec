//! VP9 intra prediction against the scalar reference: every mode and side,
//! all edge-availability combinations, random, extreme and alternating
//! edges, guarded outputs.
use crate::{check::CheckReport, rng::Rng};
use nc_common::BitDepth;
use nc_dsp::{Dsp, Vp9IntraEdges, Vp9IntraMode, Vp9Pixel};
/// Random edge sets per (mode, side, availability).
const RANDOM_EDGES: usize = 8;

pub(crate) fn check(candidate: &Dsp, reference: &Dsp, rng: &mut Rng, report: &mut CheckReport) {
    check_depth::<u8>(candidate, reference, rng, report, BitDepth::EIGHT);
    for bits in [10, 12, 16] {
        check_depth::<u16>(
            candidate,
            reference,
            rng,
            report,
            BitDepth::new(bits).unwrap(),
        );
    }
}

fn check_depth<T: Vp9Pixel>(
    candidate: &Dsp,
    reference: &Dsp,
    rng: &mut Rng,
    report: &mut CheckReport,
    depth: BitDepth,
) {
    let maximum = depth.max();
    let guard = T::from_i32(0xA5);
    for side in [4, 8, 16, 32] {
        for mode in Vp9IntraMode::ALL {
            for availability in 0..4 {
                for pattern in 0..RANDOM_EDGES + 3 {
                    let mut edges = Vp9IntraEdges {
                        above: [T::default(); 65],
                        left: [T::default(); 32],
                        has_above: availability & 1 != 0,
                        has_left: availability & 2 != 0,
                    };
                    let mut sample = |i: usize| {
                        let value = match pattern {
                            p if p < RANDOM_EDGES && T::BYTES == 1 => i32::from(rng.byte()),
                            p if p < RANDOM_EDGES => rng.below(maximum as usize + 1) as i32,
                            p if p == RANDOM_EDGES => maximum,
                            p if p == RANDOM_EDGES + 1 => 0,
                            _ if i.is_multiple_of(2) => maximum,
                            _ => 0,
                        };
                        T::from_i32(value)
                    };
                    for (i, s) in edges.above.iter_mut().enumerate() {
                        *s = sample(i);
                    }
                    for (i, s) in edges.left.iter_mut().enumerate() {
                        *s = sample(i + 1);
                    }
                    // VP9's above-right rule (the kernel contract): real
                    // samples only at 4x4, else the last above repeated.
                    if side > 4 {
                        let last = edges.above[side];
                        edges.above[side + 1..=2 * side].fill(last);
                        if T::BYTES == 2 && pattern == RANDOM_EDGES - 1 {
                            // Also exercise the above-right samples the word API permits.
                            edges.above[side + 1] = T::from_i32(i32::from(last == T::default()));
                            edges.above[side + 2] = T::from_i32(i32::from(last != T::default()));
                        }
                    }
                    let run = |dsp: &Dsp| {
                        let mut out = vec![guard; side * side + 2];
                        dsp.at(depth).vp9_intra_predict(
                            mode,
                            side,
                            &edges,
                            &mut out[1..=side * side],
                        );
                        out
                    };
                    report.cases += 1;
                    if run(candidate) != run(reference) {
                        report.failures.push(format!(
                            "{} vp9_intra_predict {mode:?} {side}x{side} depth={} availability={availability} pattern={pattern}",
                            candidate.isa(), depth.bits()
                        ));
                    }
                }
            }
        }
    }
}
