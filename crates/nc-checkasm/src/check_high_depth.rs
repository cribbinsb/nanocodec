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
use nc_common::{BitDepth, Picture, PlaneIndex, PlaneView, PlaneViewMut};
use nc_dsp::av1_mc::convolve::Av1McAxis;
use nc_dsp::av1_mc::filter::{Av1Filter, Av1Filters};
use nc_dsp::{
    BlockSize, CdefLines, CdefSets, CdefStrengths, CdefUnit, DepthKernels, Dsp, Filter,
    HevcTransform, HevcWeights, VP9_TAPS, Vp9Filter, Vp9FilterLimits, Vp9FilterWidth,
};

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

/// AV1 block sides with `u16` kernels (128 tiles into 64).
const AV1_SIDES: [usize; 6] = [4, 8, 16, 32, 64, 128];
/// Taps around an AV1 block (the window is the block plus seven).
const AV1_EXTRA: usize = 7;

/// AV1 unscaled prediction at 10 bits, final and compound precision.
fn check_av1_mc(
    (cand, refer): (DepthKernels<'_>, DepthKernels<'_>),
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    for (i, &w) in AV1_SIDES.iter().enumerate() {
        let h = AV1_SIDES[(i + rng.below(3)) % AV1_SIDES.len()];
        let (span_w, span_h) = (w + AV1_EXTRA, h + AV1_EXTRA);
        for round in 0..ROUNDS {
            let source = samples(span_w * span_h, round, rng);
            let window = PlaneView::new(&source, span_w, span_w, span_h).expect("window");
            let pick = |rng: &mut Rng| Av1Filter::ALL[rng.below(Av1Filter::ALL.len())];
            let filters = Av1Filters {
                x: pick(rng),
                y: pick(rng),
            };
            let axes = (
                Av1McAxis::unscaled(rng.below(16)),
                Av1McAxis::unscaled(rng.below(16)),
            );
            let mut put = [vec![0u16; w * h], vec![0u16; w * h]];
            let mut prep = [vec![0i16; w * h], vec![0i16; w * h]];
            for (k, kernels) in [cand, refer].into_iter().enumerate() {
                let mut view = PlaneViewMut::new(&mut put[k], w, w, h).expect("view");
                kernels.av1_predict(filters, &window, (w, h), axes, &mut view);
                kernels.av1_predict_compound(filters, &window, (w, h), axes, (&mut prep[k], w));
            }
            report.cases += 2;
            if put[0] != put[1] || prep[0] != prep[1] {
                report.failures.push(format!(
                    "u16 AV1 {w}x{h} {filters:?} {axes:?} round {round}: prediction differs"
                ));
            }
        }
    }
}

/// VP9 interpolation filters.
const VP9_FILTERS: [Vp9Filter; 4] = [
    Vp9Filter::Regular,
    Vp9Filter::Smooth,
    Vp9Filter::Sharp,
    Vp9Filter::Bilinear,
];

/// VP9 prediction at 10 bits (whole-row kernels of every width; the
/// height and phases random, zero phases included).
fn check_vp9_mc(
    (cand, refer): (DepthKernels<'_>, DepthKernels<'_>),
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    for kind in VP9_FILTERS {
        for (i, &w) in SIDES.iter().enumerate() {
            let h = SIDES[(i + rng.below(3)) % SIDES.len()];
            let (span_w, span_h) = (w + VP9_TAPS - 1, h + VP9_TAPS - 1);
            for round in 0..ROUNDS {
                let source = samples(span_w * span_h, round, rng);
                let phase = (rng.below(16) * rng.below(2), rng.below(16) * rng.below(2));
                let base = samples(w * h, round, rng);
                let average = rng.below(2) == 0;
                let mut out = [base.clone(), base];
                for (k, kernels) in [cand, refer].into_iter().enumerate() {
                    kernels.vp9_convolve(
                        kind,
                        (&source, span_w),
                        phase,
                        (w, h),
                        (&mut out[k], w),
                        average,
                    );
                }
                report.cases += 1;
                if out[0] != out[1] {
                    report.failures.push(format!(
                        "u16 VP9 {kind:?} {w}x{h} {phase:?} average {average}: prediction differs"
                    ));
                }
            }
        }
    }
}

/// VP9 deblocking at 10 bits (every width, both directions, random levels
/// and line counts).
fn check_vp9_deblock(
    (cand, refer): (DepthKernels<'_>, DepthKernels<'_>),
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    const STRIDE: usize = 48;
    for width in [
        Vp9FilterWidth::Four,
        Vp9FilterWidth::Eight,
        Vp9FilterWidth::Sixteen,
    ] {
        for vertical in [false, true] {
            for round in 0..ROUNDS * 4 {
                let base = samples(STRIDE * STRIDE, round % ROUNDS, rng);
                let limits =
                    Vp9FilterLimits::with_sharpness(1 + rng.below(63) as u8, rng.below(8) as u8);
                let lines = 1 + rng.below(24);
                let (step, along) = if vertical { (1, STRIDE) } else { (STRIDE, 1) };
                let at = (8 * STRIDE + 8, step, along);
                let mut out = [base.clone(), base];
                for (k, kernels) in [cand, refer].into_iter().enumerate() {
                    kernels.vp9_filter_edge(&mut out[k], at, lines, width, limits);
                }
                report.cases += 1;
                if out[0] != out[1] {
                    report.failures.push(format!(
                        "u16 VP9 deblocking {width:?} vertical {vertical} {lines} lines: differs"
                    ));
                }
            }
        }
    }
}

/// Luma sizes of the CDEF test pictures: `48x40` (interior + all edges + dual
/// 4x4 chroma pairs) and `16x16` (pure edge blocks on every side).
const CDEF_PICTURES: [(usize, usize); 2] = [(48, 40), (16, 16)];
/// CDEF luma units.
const CDEF_UNIT: usize = 8;

/// AV1 CDEF at 10 and 12 bits: interior, frame edges, multi-band streaming,
/// direction search, pri+sec / pri-only / sec-only / luma-only / chroma-only.
fn check_cdef(
    depth: BitDepth,
    (cand, refer): (DepthKernels<'_>, DepthKernels<'_>),
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    let secondary = [0, 1, 2, 4];
    for &(w, h) in &CDEF_PICTURES {
        for round in 0..8 {
            let mut source = Picture::<u16>::new(w, h, 0).expect("picture");
            for plane in PlaneIndex::ALL {
                let mut view = source.plane_mut(plane).view_mut();
                let (pw, ph) = (view.width(), view.height());
                let values = samples_at(depth, pw * ph, round, rng);
                for (y, row) in values.chunks_exact(pw).enumerate() {
                    view.row_mut(y)[..pw].copy_from_slice(row);
                }
            }
            // Cover pri+sec, pri-only, sec-only, luma-only, chroma-only, and
            // multi-set pictures in every iteration.
            let sets_raw = [
                CdefStrengths {
                    luma_primary: 1 + rng.below(15) as u8,
                    luma_secondary: secondary[1 + rng.below(3)],
                    chroma_primary: 1 + rng.below(15) as u8,
                    chroma_secondary: secondary[1 + rng.below(3)],
                },
                CdefStrengths {
                    luma_primary: 1 + rng.below(15) as u8,
                    luma_secondary: 0,
                    chroma_primary: 1 + rng.below(15) as u8,
                    chroma_secondary: 0,
                },
                CdefStrengths {
                    luma_primary: 0,
                    luma_secondary: secondary[1 + rng.below(3)],
                    chroma_primary: 0,
                    chroma_secondary: secondary[1 + rng.below(3)],
                },
                CdefStrengths {
                    luma_primary: if round % 2 == 0 {
                        1 + rng.below(15) as u8
                    } else {
                        0
                    },
                    luma_secondary: secondary[rng.below(4)],
                    chroma_primary: if round % 2 == 1 {
                        1 + rng.below(15) as u8
                    } else {
                        0
                    },
                    chroma_secondary: if round % 2 == 1 {
                        secondary[1 + rng.below(3)]
                    } else {
                        0
                    },
                },
            ];
            let damping = 3 + rng.below(4) as u8;
            let sets = CdefSets::new(&sets_raw, damping);
            let band_h = if round % 2 == 0 { 16 } else { h };
            let mut out = [source.clone(), source];
            for (k, kernels) in [cand, refer].into_iter().enumerate() {
                let mut lines = CdefLines::<u16>::new();
                lines.start(&out[k]);
                let mut top = 0;
                while top < h {
                    let end = (top + band_h).min(h);
                    let units: Vec<CdefUnit> = (top / CDEF_UNIT..end / CDEF_UNIT)
                        .flat_map(|uy| {
                            (0..w / CDEF_UNIT).map(move |ux| CdefUnit {
                                x: ux * CDEF_UNIT,
                                y: uy * CDEF_UNIT,
                                set: ((ux + uy + round) & 3) as u8,
                            })
                        })
                        .collect();
                    kernels.cdef_filter_band(&mut lines, &mut out[k], top..end, &units, &sets);
                    top = end;
                }
            }
            report.cases += 1;
            let same = PlaneIndex::ALL.into_iter().all(|plane| {
                out[0].plane(plane).view().data() == out[1].plane(plane).view().data()
            });
            if !same {
                report.failures.push(format!(
                    "u16 AV1 CDEF {depth:?} {w}x{h} damping {damping} round {round}: differs"
                ));
            }
        }
    }
}

pub(crate) fn check(candidate: &Dsp, reference: &Dsp, rng: &mut Rng, report: &mut CheckReport) {
    for depth in av1_depths() {
        let (cand, refer) = (candidate.at(depth), reference.at(depth));
        check_cdef(depth, (cand, refer), rng, report);
    }
    let (cand, refer) = (candidate.at(DEPTH), reference.at(DEPTH));
    check_av1_mc((cand, refer), rng, report);
    check_vp9_mc((cand, refer), rng, report);
    check_vp9_deblock((cand, refer), rng, report);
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
        for round in 0..ROUNDS * 4 {
            let (rows, columns) = (1 + rng.below(n), 1 + rng.below(n));
            let coeffs: Vec<i16> = (0..n * n)
                .map(|i| {
                    let inside = i / n < rows && i % n < columns;
                    match (inside, round % 3) {
                        (false, _) => 0,
                        (true, 0) => rng.below(65_536) as i16,
                        (true, 1) => i16::MAX,
                        _ => rng.below(512) as i16 - 256,
                    }
                })
                .collect();
            let base = samples(n * n, round, rng);
            let mut out = [base.clone(), base];
            for (k, kernels) in [cand, refer].into_iter().enumerate() {
                let mut view = PlaneViewMut::new(&mut out[k], n, n, n).expect("view");
                kernels.hevc_inverse_add(transform, &coeffs, (rows, columns), &mut view);
            }
            report.cases += 1;
            if out[0] != out[1] {
                report.failures.push(format!(
                    "u16 {transform:?} inverse add, extent {rows}x{columns}, differs"
                ));
            }
        }
    }
}
