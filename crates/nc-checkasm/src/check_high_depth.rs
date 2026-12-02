//! The `u16` kernels of `Dsp::at` (`nc_dsp` `high_depth`) against the
//! scalar table at 10 bits: interpolation (uni, centred, default bi) for
//! every filter family the table has and every width, weighted
//! prediction, the HEVC inverse transform add with random extents, and
//! AV1 unscaled prediction (final and compound precision) of every kernel
//! side and filter pair, AV1 CDEF of a picture (interior and edge
//! blocks), and VP9 prediction (every filter, width and phase, written and
//! averaged) and deblocking (every width and direction).
//! Samples are random and extreme (0 and 1023 runs, the filters' largest
//! overshoot).
use crate::{check::CheckReport, rng::Rng};
use av1::{
    check_av1_blends_u8, check_av1_deblock_high, check_av1_grain_high, check_av1_intra_high,
    check_av1_intra_u8_rect_and_cfl, check_av1_inverse_high, check_av1_mc,
    check_av1_restoration_high, check_cdef,
};
use nc_common::{BitDepth, PlaneView, PlaneViewMut};
use nc_dsp::{BlockSize, DepthKernels, Dsp, Filter, HevcLumaPiece, HevcTransform, HevcWeights};
use vp9::{check_vp9_deblock, check_vp9_inverse_high, check_vp9_mc};
mod av1;
mod vp9;

/// Depths checked for AV1 high-bit-depth kernels (10-bit and 12-bit).
fn av1_depths() -> [BitDepth; 2] {
    [BitDepth::TEN, BitDepth::new(12).expect("12-bit")]
}
/// The depth checked for HEVC/VVC Main 10 kernels.
const DEPTH: BitDepth = BitDepth::TEN;
/// Block sides tried.
const SIDES: [usize; 5] = [4, 8, 16, 32, 64];
/// Filters with `u16` kernels.
const FILTERS: [Filter; 5] = [
    Filter::HevcLuma,
    Filter::HevcChroma,
    Filter::VvcLuma,
    Filter::VvcAffineLuma,
    Filter::VvcChroma,
];
/// Rounds per shape.
const ROUNDS: usize = 3;

fn samples_at(depth: BitDepth, len: usize, round: usize, rng: &mut Rng) -> Vec<u16> {
    let max = depth.max() as usize;
    (0..len)
        .map(|i| match round % 4 {
            0 => rng.below(max + 1) as u16,
            1 => {
                if (i / 3).is_multiple_of(2) {
                    max as u16
                } else {
                    0
                }
            }
            2 => {
                if rng.below(2) == 0 {
                    max as u16
                } else {
                    0
                }
            }
            _ => ((i * 97 + rng.below(17)) % (max + 1)) as u16,
        })
        .collect()
}

fn samples(len: usize, round: usize, rng: &mut Rng) -> Vec<u16> {
    samples_at(DEPTH, len, round, rng)
}

pub(crate) fn check(candidate: &Dsp, reference: &Dsp, rng: &mut Rng, report: &mut CheckReport) {
    check_sao_high(candidate, reference, report);
    check_av1_blends_u8(
        (candidate.at(BitDepth::EIGHT), reference.at(BitDepth::EIGHT)),
        rng,
        report,
    );
    check_av1_intra_u8_rect_and_cfl(
        (candidate.at(BitDepth::EIGHT), reference.at(BitDepth::EIGHT)),
        rng,
        report,
    );
    for depth in av1_depths() {
        let (cand, refer) = (candidate.at(depth), reference.at(depth));
        check_av1_mc(depth, (cand, refer), rng, report);
        check_av1_inverse_high(depth, (cand, refer), rng, report);
        check_av1_restoration_high(depth, (cand, refer), rng, report);
        check_av1_deblock_high(depth, (cand, refer), rng, report);
        check_av1_intra_high(depth, (cand, refer), rng, report);
        check_av1_grain_high(depth, (cand, refer), rng, report);
        check_cdef(depth, (cand, refer), rng, report);
        check_vp9_mc(depth, (cand, refer), rng, report);
        check_vp9_deblock(depth, (cand, refer), rng, report);
        check_vp9_inverse_high(depth, (cand, refer), rng, report);
    }
    let (cand, refer) = (candidate.at(DEPTH), reference.at(DEPTH));
    check_hevc_vvc_high((cand, refer), rng, report);
    check_hevc_deblock_high(candidate, reference, rng, report);
    crate::check_vvc_high::check(candidate, reference, rng, report);
}

/// The HEVC and VVC Main 10 kernels.
fn check_hevc_vvc_high(
    (cand, refer): (DepthKernels<'_>, DepthKernels<'_>),
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    for filter in FILTERS {
        let span_extra = filter.taps() - 1;
        for side in SIDES {
            let size = BlockSize::new(side, side).expect("square kernel size");
            let span = side + span_extra;
            for round in 0..ROUNDS {
                let source = samples(span * span, round, rng);
                let window = PlaneView::new(&source, span, span, span).expect("window");
                let frac = (rng.below(filter.positions()), rng.below(filter.positions()));
                let mut prep = [vec![0i16; side * side], vec![0i16; side * side]];
                cand.predict_compound(filter, size, &window, frac, &mut prep[0], side);
                refer.predict_compound(filter, size, &window, frac, &mut prep[1], side);
                let mut uni = [vec![0u16; side * side], vec![0u16; side * side]];
                let mut bi = uni.clone();
                for (k, kernels) in [cand, refer].into_iter().enumerate() {
                    let mut uni_view =
                        PlaneViewMut::new(&mut uni[k], side, side, side).expect("view");
                    kernels.predict(filter, size, &window, frac, &mut uni_view);
                    let mut bi_view =
                        PlaneViewMut::new(&mut bi[k], side, side, side).expect("view");
                    kernels.hevc_predict_bi(
                        filter,
                        size,
                        &window,
                        frac,
                        (&prep[1], side),
                        &mut bi_view,
                    );
                }
                report.cases += 3;
                if prep[0] != prep[1] || uni[0] != uni[1] || bi[0] != bi[1] {
                    report.failures.push(format!(
                        "u16 {filter:?} {side}x{side} frac {frac:?} round {round}: prediction differs"
                    ));
                }
                let weights = HevcWeights {
                    w0: rng.below(384) as i16 - 128,
                    w1: rng.below(384) as i16 - 128,
                    round: (rng.below(256) as i32 - 128) << 6,
                    shift: 5 + rng.below(9) as u32,
                };
                let mut weighted = [vec![0u16; side * side], vec![0u16; side * side]];
                for (k, kernels) in [cand, refer].into_iter().enumerate() {
                    let mut view =
                        PlaneViewMut::new(&mut weighted[k], side, side, side).expect("view");
                    kernels
                        .hevc_weighted_prediction_centered(weights, &prep[0], &prep[1], &mut view);
                }
                report.cases += 1;
                if weighted[0] != weighted[1] {
                    report.failures.push(format!(
                        "u16 weighted prediction {side}x{side} {weights:?} differs"
                    ));
                }
            }
        }
    }
    for transform in HevcTransform::ALL {
        let n = transform.side();
        for round in 0..ROUNDS * 5 {
            let (rows, columns) = if round < 3 {
                (1, 1)
            } else {
                (1 + rng.below(n), 1 + rng.below(n))
            };
            let coeffs: Vec<i16> = (0..n * n)
                .map(|i| {
                    let inside = i / n < rows && i % n < columns;
                    match (inside, round % 4) {
                        (false, _) => 0,
                        (true, 0) => rng.below(65_536) as i16,
                        (true, 1) => i16::MAX,
                        (true, 2) => i16::MIN,
                        _ => rng.below(512) as i16 - 256,
                    }
                })
                .collect();
            let stride = n + (round % 3) * 4;
            let base = samples(stride * n, round, rng);
            let mut out = [base.clone(), base];
            for (k, kernels) in [cand, refer].into_iter().enumerate() {
                let mut view = PlaneViewMut::new(&mut out[k], stride, n, n).expect("view");
                kernels.hevc_inverse_add(transform, &coeffs, (rows, columns), &mut view);
            }
            report.cases += 1;
            if out[0] != out[1] {
                report.failures.push(format!(
                    "u16 {transform:?} inverse add, extent {rows}x{columns} stride {stride}, differs"
                ));
            }
        }
    }
}

/// HEVC luma (`8`-line edge + batched pieces) and chroma (`4`/`8`-line edge)
/// deblocking across `8..=12` and `15` bits (covering SIMD `<= 11`/`12` bits
/// and the scalar fallback above).
#[allow(clippy::too_many_lines)]
fn check_hevc_deblock_high(
    candidate: &Dsp,
    reference: &Dsp,
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    let guard = 0x5a5au16;
    // Also exercise the 8-bit `hevc_deblock_luma_pieces` batching path.
    for vertical in [true, false] {
        let (w, h, stride) = (48usize, 48usize, 56usize);
        let raw: Vec<u8> = (0..stride * h).map(|_| rng.byte()).collect();
        let pieces: Vec<HevcLumaPiece> = (0..6)
            .map(|i| {
                let step = 8 * i;
                HevcLumaPiece {
                    at: if vertical {
                        (8 + step % 32, 8 * (i / 2))
                    } else {
                        (8 * (i / 2), 8 + step % 32)
                    },
                    tc: [rng.below(18) as i16, rng.below(18) as i16],
                    beta: (16 + rng.below(49)) as i16,
                }
            })
            .collect();
        let (mut a, mut b) = (raw.clone(), raw);
        let mut va = PlaneViewMut::new(&mut a, stride, w, h).expect("u8 view a");
        let mut vb = PlaneViewMut::new(&mut b, stride, w, h).expect("u8 view b");
        candidate
            .at(BitDepth::EIGHT)
            .hevc_deblock_luma_pieces(&mut va, vertical, &pieces);
        for p in &pieces {
            reference
                .at(BitDepth::EIGHT)
                .hevc_deblock_luma_edge(&mut vb, p.at, vertical, p.tc, p.beta);
        }
        report.cases += 1;
        if a != b {
            report
                .failures
                .push(format!("u8 HEVC luma pieces vertical={vertical}: differs"));
        }
    }

    for bits in [9u32, 10, 11, 12, 15] {
        let depth = BitDepth::new(bits).expect("depth");
        let (cand, refer) = (candidate.at(depth), reference.at(depth));
        let scale = 1i16 << (bits.min(12) - 8);
        let mid = depth.max() / 2;
        let (w, h, stride) = (48usize, 48usize, 54usize);
        for vertical in [true, false] {
            for pattern in 0..5 + usize::from(bits == 12) {
                let mut init = vec![guard; stride * h + 8];
                for y in 0..h {
                    for x in 0..w {
                        let v = match pattern {
                            0 => rng.below(depth.max() as usize + 1) as u16,
                            1 => {
                                // Smooth step across the edge -> triggers strong filter!
                                let pos = if vertical { x } else { y };
                                let step = if pos < 16 { -6 } else { 6 };
                                (mid + step * i32::from(scale) + (rng.below(3) as i32 - 1))
                                    .clamp(0, depth.max()) as u16
                            }
                            2 => {
                                // Moderate step -> triggers normal filter!
                                let pos = if vertical { x } else { y };
                                let step = if pos < 16 { -10 } else { 10 };
                                (mid + step * i32::from(scale) + ((x + y) % 5) as i32)
                                    .clamp(0, depth.max()) as u16
                            }
                            3 => {
                                if (x + y).is_multiple_of(2) {
                                    depth.max() as u16
                                } else {
                                    0
                                }
                            }
                            4 => ((x * 37 + y * 19) % (depth.max() as usize + 1)) as u16,
                            _ => {
                                // Each side has zero curvature, but the raw
                                // normal-filter numerator exceeds signed i16.
                                let (across, along) = if vertical { (x, y) } else { (y, x) };
                                let ramp = [4095, 2800, 1400, 0, 4095, 2695, 1295, 0];
                                let value = ramp[(across + 4).saturating_sub(16).min(7)];
                                if along.is_multiple_of(2) {
                                    value
                                } else {
                                    4095 - value
                                }
                            }
                        };
                        init[4 + y * stride + x] = v;
                    }
                }
                let tc = if pattern == 5 {
                    [24 * scale; 2]
                } else {
                    [
                        (rng.below(25) as i16) * scale,
                        if pattern == 4 {
                            0
                        } else {
                            (1 + rng.below(24) as i16) * scale
                        },
                    ]
                };
                let beta = (16 + rng.below(49) as i16) * scale;
                let at = (16, 16);
                let (mut a, mut b) = (init.clone(), init.clone());
                for (k, buf) in [(cand, &mut a), (refer, &mut b)] {
                    let len = (h - 1) * stride + w;
                    let mut view = PlaneViewMut::new(&mut buf[4..4 + len], stride, w, h)
                        .expect("u16 luma view");
                    k.hevc_deblock_luma_edge(&mut view, at, vertical, tc, beta);
                }
                report.cases += 1;
                if a != b {
                    report.failures.push(format!(
                        "u16 HEVC luma edge {bits}b vertical={vertical} pattern={pattern}: differs"
                    ));
                }

                // Multi-piece batching (1..=5 pieces, including an overlapping pair).
                let pieces = [
                    HevcLumaPiece {
                        at: (8, 8),
                        tc,
                        beta,
                    },
                    HevcLumaPiece {
                        at: (16, 16),
                        tc: [tc[1], tc[0]],
                        beta,
                    },
                    HevcLumaPiece {
                        at: (24, 8),
                        tc: [scale * 4, scale * 8],
                        beta: scale * 36,
                    },
                    HevcLumaPiece {
                        at: (32, 24),
                        tc: [scale * 12, 0],
                        beta: scale * 48,
                    },
                    HevcLumaPiece {
                        at: (32, 24),
                        tc: [0, scale * 10],
                        beta: scale * 48,
                    },
                ];
                for count in 1..=pieces.len() {
                    let (mut ba, mut bb) = (init.clone(), init.clone());
                    let len = (h - 1) * stride + w;
                    {
                        let mut va = PlaneViewMut::new(&mut ba[4..4 + len], stride, w, h)
                            .expect("u16 batch view a");
                        cand.hevc_deblock_luma_pieces(&mut va, vertical, &pieces[..count]);
                    }
                    {
                        let mut vb = PlaneViewMut::new(&mut bb[4..4 + len], stride, w, h)
                            .expect("u16 batch view b");
                        for p in &pieces[..count] {
                            refer.hevc_deblock_luma_edge(&mut vb, p.at, vertical, p.tc, p.beta);
                        }
                    }
                    report.cases += 1;
                    if ba != bb {
                        report.failures.push(format!(
                            "u16 HEVC luma pieces {bits}b vertical={vertical} count={count}: differs"
                        ));
                    }
                }

                // Chroma 4-line and 8-line edges.
                for lines in [4usize, 8] {
                    let ctc = [
                        (rng.below(25) as i16) * scale,
                        (rng.below(25) as i16) * scale,
                        if lines == 8 {
                            (1 + rng.below(24) as i16) * scale
                        } else {
                            0
                        },
                        if lines == 8 && pattern != 4 {
                            (rng.below(25) as i16) * scale
                        } else {
                            0
                        },
                    ];
                    let (mut ca, mut cb) = (init.clone(), init.clone());
                    for (k, buf) in [(cand, &mut ca), (refer, &mut cb)] {
                        let len = (h - 1) * stride + w;
                        let mut view = PlaneViewMut::new(&mut buf[4..4 + len], stride, w, h)
                            .expect("u16 chroma view");
                        k.hevc_deblock_chroma_edge(&mut view, (16, 16), vertical, lines, ctc);
                    }
                    report.cases += 1;
                    if ca != cb {
                        report.failures.push(format!(
                            "u16 HEVC chroma edge {bits}b vertical={vertical} lines={lines} pattern={pattern}: differs"
                        ));
                    }
                }
            }
        }
    }
}

/// Shared HEVC/VVC SAO: exact windows, every vector tail, saturated offsets
/// and the 16-bit scalar fallback where samples no longer fit signed words.
fn check_sao_high(candidate: &Dsp, reference: &Dsp, report: &mut CheckReport) {
    for bits in [10, 12, 15, 16] {
        let depth = BitDepth::new(bits).expect("sample depth");
        for width in [9, 10, 15, 16, 17, 18, 31, 32, 33] {
            for height in [4, 9, 16] {
                let ss = width + 3;
                let ds = width + 7;
                for pattern in 0..4 {
                    let source: Vec<u16> = (0usize..1 + (height - 1) * ss + width)
                        .map(|i| match pattern {
                            0 => 0,
                            1 => depth.max() as u16,
                            2 => {
                                if i.is_multiple_of(2) {
                                    0
                                } else {
                                    depth.max() as u16
                                }
                            }
                            _ => ((i * 191 + 73) as u32 & depth.max() as u32) as u16,
                        })
                        .collect();
                    let input =
                        PlaneView::new(&source[1..], ss, width, height).expect("exact source");
                    for class in 0..4 {
                        for offsets in [[0; 4], [-31, 15, -7, 23], [i16::MIN, -1, 1, i16::MAX]] {
                            let guard = 0xa5a5;
                            let mut a = vec![guard; 3 + (height - 1) * ds + width + 5];
                            let mut b = a.clone();
                            for (dsp, out) in [(candidate, &mut a), (reference, &mut b)] {
                                let len = (height - 1) * ds + width;
                                let mut view =
                                    PlaneViewMut::new(&mut out[3..3 + len], ds, width, height)
                                        .expect("exact destination");
                                dsp.at(depth).sao_edge_apply(
                                    class,
                                    offsets,
                                    &input,
                                    &mut view,
                                    (1, 1, width - 1, height - 1),
                                );
                            }
                            report.cases += 1;
                            if a != b {
                                report.failures.push(format!("u16 SAO {bits}bit {width}x{height} class{class} pattern{pattern} offsets{offsets:?}"));
                            }
                        }
                    }
                }
            }
        }
    }
}
