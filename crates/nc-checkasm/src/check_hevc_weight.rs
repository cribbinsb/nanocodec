//! HEVC weighted sample prediction against the scalar reference: default
//! bi-prediction and explicit uni/bi weights, every block width the codec
//! uses (including 2, 6, 12, 24 and 48 wide chroma and AMP blocks), random
//! and extreme 14-bit predictions, guarded output rows at a wider stride.
use crate::{check::CheckReport, rng::Rng};
use nc_common::PlaneViewMut;
use nc_dsp::{Dsp, HevcWeights};

/// Guard byte around the block, to catch out-of-range writes.
const GUARD: u8 = 0xA5;
/// Extra samples right of each output row.
const PAD: usize = 3;
/// Block widths and heights tried.
const WIDTHS: [usize; 11] = [2, 4, 6, 8, 12, 16, 24, 32, 48, 64, 3];
const HEIGHTS: [usize; 4] = [2, 4, 8, 16];
/// Random weight sets per block shape.
const WEIGHT_SETS: usize = 12;
/// Range of 14-bit intermediate predictions (8-tap filters overshoot the
/// 0..=255·64 range by about a quarter on each side).
const PRED_MIN: i32 = -10_000;
const PRED_MAX: i32 = 26_000;

fn predictions(len: usize, pattern: usize, rng: &mut Rng) -> Vec<i16> {
    (0..len)
        .map(|i| match pattern {
            0 => (PRED_MIN + rng.below((PRED_MAX - PRED_MIN) as usize) as i32) as i16,
            1 => i16::MAX,
            2 => i16::MIN + 1,
            _ => {
                if i.is_multiple_of(2) {
                    PRED_MAX as i16
                } else {
                    PRED_MIN as i16
                }
            }
        })
        .collect()
}

/// Weights as the decoder forms them: default bi-prediction, and explicit
/// uni and bi with denominators 0..=7, weights −128..=255 and offsets
/// −128..=127.
fn weights(set: usize, rng: &mut Rng) -> (HevcWeights, bool) {
    if set == 0 {
        return (
            HevcWeights {
                w0: 1,
                w1: 1,
                round: 64,
                shift: 7,
            },
            true,
        );
    }
    let log2wd = 6 + rng.below(8) as u32;
    let weight = |rng: &mut Rng| rng.below(384) as i16 - 128;
    let offset = |rng: &mut Rng| rng.below(256) as i32 - 128;
    if set % 2 == 1 {
        let o = offset(rng);
        let w = HevcWeights {
            w0: weight(rng),
            w1: 0,
            round: (1 << (log2wd - 1)) + (o << log2wd),
            shift: log2wd,
        };
        (w, false)
    } else {
        let (o0, o1) = (offset(rng), offset(rng));
        let w = HevcWeights {
            w0: weight(rng),
            w1: weight(rng),
            round: (o0 + o1 + 1) << log2wd,
            shift: log2wd + 1,
        };
        (w, true)
    }
}

pub(crate) fn check(candidate: &Dsp, reference: &Dsp, rng: &mut Rng, report: &mut CheckReport) {
    for w in WIDTHS {
        for h in HEIGHTS {
            for pattern in 0..4 {
                for set in 0..WEIGHT_SETS {
                    let a = predictions(w * h, pattern, rng);
                    let b = predictions(w * h, (pattern + set) % 4, rng);
                    let (weights, bi) = weights(set, rng);
                    let second = if bi { &b } else { &a };
                    let stride = w + PAD;
                    let run = |dsp: &Dsp| {
                        let mut out = vec![GUARD; stride * h + 2];
                        let mut view =
                            PlaneViewMut::new(&mut out[1..], stride, w, h).expect("output view");
                        dsp.hevc_weighted_prediction(weights, &a, second, &mut view);
                        out
                    };
                    report.cases += 1;
                    if run(candidate) != run(reference) {
                        report.failures.push(format!(
                            "{} hevc_weighted_prediction {w}x{h} pattern={pattern} {weights:?}",
                            candidate.isa()
                        ));
                    }
                }
            }
        }
    }
}
