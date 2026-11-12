//! Sparse ordered loop-filter runs: mixed filters, adjacency, gaps, overlapping
//! edges, short tails and exact final-row storage against scalar traversal.

use crate::{check::CheckReport, check_codec::record, rng::Rng};
use nc_common::PlaneViewMut;
use nc_dsp::{Av1EdgeFilter, Av1FilterLength, Dsp, EdgeRun, HevcChromaFilter, HevcLumaFilter};

#[allow(clippy::too_many_lines)]
pub(crate) fn check(candidate: &Dsp, reference: &Dsp, rng: &mut Rng, report: &mut CheckReport) {
    const SIDE: usize = 64;
    for vertical in [false, true] {
        for padding in [0, 5] {
            let stride = SIDE + padding;
            for pattern in 0..32 {
                let mut input = vec![0; stride * (SIDE - 1) + SIDE];
                for sample in &mut input {
                    *sample = match pattern % 4 {
                        0 => rng.byte(),
                        1 => 120 + rng.byte() % 8,
                        2 => 128,
                        _ => {
                            if rng.below(2) == 0 {
                                0
                            } else {
                                255
                            }
                        }
                    };
                }
                let mut runs = Vec::new();
                for index in 0..24 {
                    let length = [
                        Av1FilterLength::Four,
                        Av1FilterLength::Six,
                        Av1FilterLength::Eight,
                        Av1FilterLength::Fourteen,
                    ][rng.below(4)];
                    let filter = Av1EdgeFilter {
                        length,
                        limit: 32,
                        blimit: 64,
                        thresh: (index % 4) as u8,
                    };
                    let across = 8 + rng.below(48);
                    let along = rng.below(48);
                    let (x, y) = if vertical {
                        (across, along)
                    } else {
                        (along, across)
                    };
                    runs.push(EdgeRun {
                        x,
                        y,
                        lines: 1 + rng.below(16),
                        filter,
                    });
                }
                // Equal contiguous entries must merge without changing order.
                let filter = runs[0].filter;
                for along in [0, 3, 8, 16] {
                    let (x, y) = if vertical { (8, along) } else { (along, 8) };
                    runs.push(EdgeRun {
                        x,
                        y,
                        lines: if along == 0 {
                            3
                        } else if along == 3 {
                            5
                        } else {
                            8
                        },
                        filter,
                    });
                }
                runs.push(EdgeRun {
                    x: usize::MAX,
                    y: usize::MAX,
                    lines: 0,
                    filter,
                });
                let mut output = [input.clone(), input.clone()];
                for (dsp, samples) in [candidate, reference].into_iter().zip(&mut output) {
                    let mut view = PlaneViewMut::new(samples, stride, SIDE, SIDE).expect("plane");
                    dsp.av1_loop_filter_runs(&mut view, vertical, &runs);
                }
                record(report, candidate.isa(), output[0] == output[1], || {
                    format!(
                        "av1 sparse runs vertical {vertical} padding {padding} pattern {pattern}"
                    )
                });

                for chroma in [false, true] {
                    let mut luma = Vec::new();
                    let mut chroma_runs = Vec::new();
                    for index in 0..32 {
                        let across = 4 + rng.below(57);
                        let along = rng.below(48);
                        let (x, y) = if vertical {
                            (across, along)
                        } else {
                            (along, across)
                        };
                        let tc = if index % 7 == 0 { 0 } else { rng.byte() };
                        luma.push(EdgeRun {
                            x,
                            y,
                            lines: 4 * (1 + rng.below(4)),
                            filter: HevcLumaFilter {
                                beta: rng.byte(),
                                tc,
                            },
                        });
                        chroma_runs.push(EdgeRun {
                            x,
                            y,
                            lines: 2 * (1 + rng.below(8)),
                            filter: HevcChromaFilter { tc },
                        });
                    }
                    for along in [0, 4, 8, 12] {
                        let (x, y) = if vertical { (4, along) } else { (along, 4) };
                        luma.push(EdgeRun {
                            x,
                            y,
                            lines: 4,
                            filter: HevcLumaFilter { beta: 64, tc: 8 },
                        });
                        chroma_runs.push(EdgeRun {
                            x,
                            y,
                            lines: 4,
                            filter: HevcChromaFilter { tc: 8 },
                        });
                    }
                    let mut output = [input.clone(), input.clone()];
                    for (dsp, samples) in [candidate, reference].into_iter().zip(&mut output) {
                        let mut view =
                            PlaneViewMut::new(samples, stride, SIDE, SIDE).expect("plane");
                        if chroma {
                            dsp.hevc_deblock_chroma_runs(&mut view, vertical, &chroma_runs);
                        } else {
                            dsp.hevc_deblock_luma_runs(&mut view, vertical, &luma);
                        }
                    }
                    record(report, candidate.isa(), output[0] == output[1], || {
                        format!(
                            "hevc sparse runs chroma {chroma} vertical {vertical} padding {padding} pattern {pattern}"
                        )
                    });
                }
            }
        }
    }
}
