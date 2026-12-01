//! H.264 intra prediction against scalar, with availability combinations,
//! random and extreme neighbours, and guarded strided output.
use crate::{check::CheckReport, rng::Rng};
use nc_common::{BitDepth, PlaneView, PlaneViewMut, Sample};
use nc_dsp::intra_prediction::fill_left_16x16;
use nc_dsp::{
    BlockSize, Dsp, H264Intra4x4Edges, H264Intra8x8Edges, h264_intra_8x8_mode, h264_plane,
};

/// Random neighbour sets per availability combination.
const RANDOM_EDGES: usize = 8;
/// Neighbour patterns: random sets, then all 255, all 0, alternating.
const PATTERNS: usize = RANDOM_EDGES + 3;
/// Availability flags: top, top-right, left, corner.
const AVAILABILITY_COMBINATIONS: u8 = 16;

fn sample(pattern: usize, i: usize, rng: &mut Rng) -> u8 {
    match pattern {
        p if p < RANDOM_EDGES => rng.byte(),
        p if p == RANDOM_EDGES => u8::MAX,
        p if p == RANDOM_EDGES + 1 => 0,
        _ => {
            if i.is_multiple_of(2) {
                u8::MAX
            } else {
                0
            }
        }
    }
}

pub(crate) fn check(candidate: &Dsp, reference: &Dsp, rng: &mut Rng, report: &mut CheckReport) {
    for flags in 0..AVAILABILITY_COMBINATIONS {
        for pattern in 0..PATTERNS {
            let mut i = 0;
            let mut next = || {
                i += 1;
                sample(pattern, i, rng)
            };
            let edges = H264Intra8x8Edges {
                top: core::array::from_fn(|_| next()),
                left: core::array::from_fn(|_| next()),
                corner: next(),
                has_top: flags & 1 != 0,
                has_top_right: flags & 2 != 0,
                has_left: flags & 4 != 0,
                has_corner: flags & 8 != 0,
            };
            let mut top: [u8; 8] = edges.top[..8].try_into().expect("eight above samples");
            if !edges.has_top_right {
                let last = top[3];
                top[4..].fill(last);
            }
            let left = edges.left[..4].try_into().expect("four left samples");
            let edges4 =
                H264Intra4x4Edges::new(top, left, edges.corner, (edges.has_top, edges.has_left));
            let prepared = candidate.h264_intra_4x4_prepare(edges4);
            for mode in 0..h264_intra_8x8_mode::COUNT {
                let expected = reference.h264_intra_4x4_single(edges4, mode);
                report.cases += 2;
                if candidate.h264_intra_4x4(&prepared, mode) != expected
                    || candidate.h264_intra_4x4_single(edges4, mode) != expected
                {
                    report.failures.push(format!(
                        "{} h264_intra_4x4 mode={mode} flags={flags:#06b} pattern={pattern}",
                        candidate.isa()
                    ));
                }
            }
            let stride = if pattern.is_multiple_of(2) { 4 } else { 29 };
            let mut src_pixels = [0; 4 * 29];
            let mut src_rng = rng.clone();
            src_pixels.fill_with(|| src_rng.byte());
            // Extreme borders against the opposite extreme source: the
            // largest differences the cost kernels must hold.
            if pattern == RANDOM_EDGES {
                src_pixels.fill(0);
            } else if pattern == RANDOM_EDGES + 1 {
                src_pixels.fill(u8::MAX);
            }
            let src = PlaneView::new(&src_pixels, stride, 4, 4).unwrap();
            let costs = candidate.h264_intra_4x4_satd_all(&src, &prepared);
            for (mode, satd) in (0..h264_intra_8x8_mode::COUNT).zip(costs) {
                let expected = reference.h264_intra_4x4_single(edges4, mode);
                let pred = PlaneView::new(&expected, 4, 4, 4).unwrap();
                let expected_satd = reference.satd(BlockSize::new(4, 4).unwrap(), &src, &pred);
                report.cases += 1;
                if satd != expected_satd {
                    report.failures.push(format!(
                        "{} h264_intra_4x4_satd_all mode={mode} flags={flags:#06b} pattern={pattern}",
                        candidate.isa()
                    ));
                }
            }
            let refs = edges.filtered();
            check_satd_8x8(candidate, reference, &refs, (flags, pattern), rng, report);
            for mode in (0..h264_intra_8x8_mode::COUNT).filter(|&m| refs.allows(m)) {
                let run = |dsp: &Dsp| {
                    let mut out = [0u8; 64];
                    dsp.h264_intra_8x8(&refs, mode, &mut out);
                    out
                };
                report.cases += 1;
                if run(candidate) != run(reference) {
                    report.failures.push(format!(
                        "{} h264_intra_8x8 mode={mode} flags={flags:#06b} pattern={pattern}",
                        candidate.isa()
                    ));
                }
            }
        }
    }
    let rng = &mut rng.clone();
    check_plane::<u8, 8, 8>(BitDepth::EIGHT, rng, report);
    check_plane::<u8, 16, 16>(BitDepth::EIGHT, rng, report);
    check_plane::<u8, 8, 16>(BitDepth::EIGHT, rng, report);
    check_plane::<u16, 8, 8>(BitDepth::TEN, rng, report);
    check_plane::<u16, 16, 16>(BitDepth::TEN, rng, report);
    check_plane::<u16, 8, 16>(BitDepth::TEN, rng, report);
    check_plane::<u16, 8, 8>(BitDepth::new(12).unwrap(), rng, report);
    check_plane::<u16, 16, 16>(BitDepth::new(12).unwrap(), rng, report);
    check_plane::<u16, 8, 16>(BitDepth::new(14).unwrap(), rng, report);
    check_plane::<u16, 16, 16>(BitDepth::new(14).unwrap(), rng, report);
    check_horizontal_16::<u8>(BitDepth::EIGHT, rng, report);
    check_horizontal_16::<u16>(BitDepth::TEN, rng, report);
}

/// The fused `Intra_8x8` mode ranking against the reference's prediction
/// and 8x8 SATD of each allowed mode, on random, flat and extreme sources
/// at a packed and a wide stride.
fn check_satd_8x8(
    candidate: &Dsp,
    reference: &Dsp,
    refs: &nc_dsp::H264Intra8x8Refs,
    (flags, pattern): (u8, usize),
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    const WIDE: usize = 37;
    for (source, stride) in [(0, 8), (1, WIDE), (2, WIDE), (3, 8)] {
        let mut pixels = [0u8; 8 * WIDE];
        match source {
            0 | 1 => pixels.fill_with(|| rng.byte()),
            2 => pixels.fill(u8::MAX),
            _ => pixels.fill(0),
        }
        let src = PlaneView::new(&pixels, stride, 8, 8).unwrap();
        let costs = candidate.h264_intra_8x8_satd(refs, &src);
        for mode in (0..h264_intra_8x8_mode::COUNT).filter(|&m| refs.allows(m)) {
            let mut pred = [0u8; 64];
            reference.h264_intra_8x8(refs, mode, &mut pred);
            let pred = PlaneView::new(&pred, 8, 8, 8).unwrap();
            let expected = reference.satd(BlockSize::new(8, 8).unwrap(), &src, &pred);
            report.cases += 1;
            if costs[usize::from(mode)] != expected {
                report.failures.push(format!(
                    "{} h264_intra_8x8_satd mode={mode} flags={flags:#06b} pattern={pattern} source={source}: {} != {expected}",
                    candidate.isa(),
                    costs[usize::from(mode)]
                ));
            }
        }
    }
}

/// Both edge orders must produce the same 16×16 block without touching
/// the surrounding plane, including the padding after each output row.
fn check_horizontal_16<T: Sample>(depth: BitDepth, rng: &mut Rng, report: &mut CheckReport) {
    const SIDE: usize = 16;
    for stride in [SIDE, 29] {
        for _ in 0..RANDOM_EDGES {
            let left: [T; SIDE] =
                core::array::from_fn(|_| T::from_i32(rng.below(depth.max() as usize + 1) as i32));
            let guard = vec![T::from_i32(123); stride * SIDE + 2];
            let mut expected = guard.clone();
            for (row, sample) in left.iter().enumerate() {
                let at = row * stride + 1;
                expected[at..at + SIDE].fill(*sample);
            }
            for reversed in [false, true] {
                let mut actual = guard.clone();
                let mut view =
                    PlaneViewMut::new(&mut actual[1..], stride, SIDE, SIDE).expect("test block");
                if reversed {
                    let mut reversed_edge = left;
                    reversed_edge.reverse();
                    fill_left_16x16::<T, true>(&mut view, &reversed_edge);
                } else {
                    fill_left_16x16::<T, false>(&mut view, &left);
                }
                report.cases += 1;
                if actual != expected {
                    report.failures.push(format!(
                        "h264_intra_16x16_horizontal depth={depth:?} stride={stride} reversed={reversed}"
                    ));
                }
            }
        }
    }
}

/// The `W`x`H` plane kernel (16x16 luma, 8x8 4:2:0 and 8x16 4:2:2 chroma)
/// against H.264 §8.3.3.4 / §8.3.4.4 written out: each side's slope from
/// its own length (`xCF`, `yCF` and the scales 5 and 34).
fn check_plane<T: Sample, const W: usize, const H: usize>(
    depth: BitDepth,
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    let stride = W + 5;
    for pattern in 0..16 {
        let mut edge = |index: usize, n: usize| {
            T::from_i32(match pattern {
                0 => {
                    if index < n / 2 {
                        0
                    } else {
                        depth.max()
                    }
                }
                1 => {
                    if index < n / 2 {
                        depth.max()
                    } else {
                        0
                    }
                }
                2 => {
                    if index.is_multiple_of(2) {
                        0
                    } else {
                        depth.max()
                    }
                }
                _ => rng.below(depth.max() as usize + 1) as i32,
            })
        };
        let above: [T; W] = core::array::from_fn(|i| edge(i, W));
        let left: [T; H] = core::array::from_fn(|i| edge(H - i, H));
        let corner = edge(W, W);
        let slope = |values: &[T]| {
            let n = values.len();
            let half = n / 2;
            let k = if n == 16 { 5 } else { 34 };
            let at = |i| if i == 0 { corner } else { values[i - 1] };
            let sum: i32 = (1..=half)
                .map(|i| i as i32 * (at(half + i).to_i32() - at(half - i).to_i32()))
                .sum();
            (k * sum + 32) >> 6
        };
        let (dx, dy) = (slope(&above), slope(&left));
        let base = 16 * (above[W - 1].to_i32() + left[H - 1].to_i32());
        let (x_centre, y_centre) = (W as i32 / 2 - 1, H as i32 / 2 - 1);
        let mut expected = vec![T::from_i32(123); stride * (H + 1)];
        let mut actual = expected.clone();
        for y in 0..H {
            for x in 0..W {
                let value = base + dx * (x as i32 - x_centre) + dy * (y as i32 - y_centre);
                expected[y * stride + x + 1] = depth.clip_to((value + 16) >> 5);
            }
        }
        h264_plane(&mut actual[1..], stride, (&above, &left, corner), depth);
        report.cases += 1;
        if actual != expected {
            report.failures.push(format!(
                "H.264 plane {W}x{H} depth {} pattern {pattern}",
                depth.bits()
            ));
        }
    }
}
