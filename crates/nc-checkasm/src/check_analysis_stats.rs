//! Block-parallel statistics: exact slices, every vector boundary, frames
//! without a reference and the extreme block SADs.

use crate::check::CheckReport;
use crate::check_codec::record;
use nc_dsp::{AnalysisBlock, Dsp, Moments};

const LENGTHS: [usize; 18] = [
    0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33, 159, 160, 161,
];

pub(crate) fn check(candidate: &Dsp, reference: &Dsp, report: &mut CheckReport) {
    for len in LENGTHS {
        for pattern in 0..8 {
            let moments: Vec<_> = (0..len).map(|i| moment(i, pattern)).collect();
            let luma: Vec<_> = (0..len).map(|i| block_sad(i, pattern)).collect();
            compare(candidate, reference, &moments, Some(&luma), report, pattern);
            compare(candidate, reference, &moments, None, report, pattern);
        }
    }
}

fn compare(
    candidate: &Dsp,
    reference: &Dsp,
    m: &[Moments],
    luma: Option<&[u16]>,
    report: &mut CheckReport,
    pattern: usize,
) {
    let guard = AnalysisBlock::new(127, 34567, Some(4321), true);
    let mut actual = vec![guard; m.len() + 2];
    let mut expected = actual.clone();
    candidate.analysis_stats_row(m, luma, &mut actual[1..=m.len()]);
    reference.analysis_stats_row(m, luma, &mut expected[1..=m.len()]);
    record(report, candidate.isa(), actual == expected, || {
        format!(
            "analysis stats len {} pattern {pattern} changes {}",
            m.len(),
            luma.is_some()
        )
    });
}

fn moment(block: usize, pattern: usize) -> Moments {
    let mut m = Moments::default();
    for i in 0..64 {
        let value = match pattern {
            0 => 0,
            1 => 255,
            2 => ((i + block) % 2 * 255) as u32,
            _ => ((block * 31 + i * 17 + pattern * 53) % 256) as u32,
        };
        m.sum += value;
        m.sum_sq += value * value;
    }
    m
}

/// A block SAD: zero, the 8x8 maximum (16320), alternating extremes, small
/// and boundary values, then a spread across the range.
fn block_sad(block: usize, pattern: usize) -> u16 {
    const MAX: usize = 64 * 255;
    let sad = match pattern {
        0 => 0,
        1 => MAX,
        2 => block % 2 * MAX,
        3 => 640,
        4 => [320, 0, 0, 0][block % 4],
        5 => [321, 0, 0, 0][block % 4],
        6 => [641, 640, 1, 0][block % 4],
        _ => (block * 2741 + 113) % (MAX + 1),
    };
    sad as u16
}
