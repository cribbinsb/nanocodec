//! Bit-exactness of the VVC dependent-quantisation search
//! (`Dsp::vvc_dep_quant`, its paths in lanes with each ISA's byte shuffle)
//! against the scalar search, and of the portable lanes search against the
//! scalar one: square blocks from 4x4 to 32x32 under an up-right diagonal
//! scan of 4x4 groups, random magnitudes falling off from the DC (sparse to
//! dense, small to past the remainder tables), random bin prices and λ,
//! budgets that run out (bypass levels), group skips.

use nc_dsp::{
    Dsp, VVC_DQ_BIT, VVC_DQ_GROUP, VVC_DQ_LEVEL_CONTEXTS, VVC_DQ_SIG_CONTEXTS, VvcDqBlock,
    VvcDqKind, VvcDqPosition, VvcDqRates, VvcDqScratch, vvc_dep_quant_lanes, vvc_dep_quant_scalar,
    vvc_dq_remainder_bits,
};

use crate::check::CheckReport;
use crate::check_codec::record;
use crate::rng::Rng;

/// The template's neighbours (§9.3.4.2.8).
const TEMPLATE: [(usize, usize); 5] = [(1, 0), (2, 0), (1, 1), (0, 1), (0, 2)];
/// Side of a group.
const GROUP_SIDE: usize = 4;

/// The up-right diagonal order of an `n` x `n` grid: (x, y) pairs.
fn diagonal(n: usize) -> Vec<(usize, usize)> {
    let mut order = Vec::with_capacity(n * n);
    for sum in 0..2 * n - 1 {
        for x in sum.saturating_sub(n - 1)..=sum.min(n - 1) {
            order.push((x, sum - x));
        }
    }
    order
}

/// A scan description of an `n` x `n` block: groups and positions in
/// diagonal order, the search's tables built from it as a codec would.
fn positions(n: usize) -> Vec<VvcDqPosition> {
    let columns = n / GROUP_SIDE;
    let groups = diagonal(columns);
    let inner = diagonal(GROUP_SIDE);
    let scan: Vec<usize> = groups
        .iter()
        .flat_map(|&(column, row)| {
            inner
                .iter()
                .map(move |&(dx, dy)| (row * GROUP_SIDE + dy) * n + column * GROUP_SIDE + dx)
        })
        .collect();
    let mut index = vec![0; n * n];
    for (sp, &p) in scan.iter().enumerate() {
        index[p] = sp;
    }
    let samples = n * n;
    let mut out = vec![VvcDqPosition::default(); samples];
    let mut farthest = 0;
    for sp in 0..samples {
        let p = scan[sp];
        let (px, py) = (p % n, p / n);
        let inside = sp % VVC_DQ_GROUP;
        let begin = sp - inside;
        let (column, row) = groups[sp / VVC_DQ_GROUP];
        let mut position = VvcDqPosition {
            raster: p as u16,
            x: px as u8,
            y: py as u8,
            inside: inside as u8,
            kind: if inside == VVC_DQ_GROUP - 1 && sp > VVC_DQ_GROUP && sp + 1 < samples {
                VvcDqKind::GroupStart
            } else if inside == 0 && sp > 0 && sp + VVC_DQ_GROUP < samples {
                VvcDqKind::GroupEnd
            } else {
                VvcDqKind::Inside
            },
            group: (row * columns + column) as u8,
            next_group_right: u8::MAX,
            next_group_below: u8::MAX,
            dependents: out[sp].dependents,
            dependent_count: out[sp].dependent_count,
            ..VvcDqPosition::default()
        };
        if sp > 0 {
            let q = scan[sp - 1];
            let diag = (q % n + q / n).min(10);
            position.next_inside = ((sp - 1) % VVC_DQ_GROUP) as u8;
            position.next_sig_offset = if diag < 2 {
                8
            } else if diag < 5 {
                4
            } else {
                0
            };
            position.next_level_offset = [16, 11, 11, 6, 6, 6, 6, 6, 6, 6, 1][diag];
            if inside == 0 {
                let (nx, ny) = groups[(sp - 1) / VVC_DQ_GROUP];
                if nx + 1 < columns {
                    position.next_group_right = (ny * columns + nx + 1) as u8;
                }
                if ny + 1 < columns {
                    position.next_group_below = ((ny + 1) * columns + nx) as u8;
                }
            }
        }
        for (dx, dy) in TEMPLATE {
            if px + dx >= n || py + dy >= n {
                continue;
            }
            let neighbour = index[(py + dy) * n + px + dx];
            if neighbour < begin + VVC_DQ_GROUP {
                let target = &mut out[neighbour];
                target.dependents[usize::from(target.dependent_count)] = inside as u8;
                target.dependent_count += 1;
            } else {
                position.outside[usize::from(position.outside_count)] = (neighbour - begin) as u16;
                position.outside_count += 1;
                farthest = farthest.max(neighbour);
            }
        }
        position.reach = farthest.saturating_sub(sp) as u16;
        out[sp] = position;
    }
    out
}

/// Random bin prices: half a bit to six bits per bin.
fn rates(rng: &mut Rng) -> VvcDqRates {
    let bits = |rng: &mut Rng| (VVC_DQ_BIT / 2) + rng.below(6 * VVC_DQ_BIT as usize) as i32;
    let mut sig = [[[0; 2]; VVC_DQ_SIG_CONTEXTS]; 3];
    for set in &mut sig {
        for pair in set.iter_mut() {
            *pair = [bits(rng), bits(rng)];
        }
    }
    let mut level = [[0; 6]; VVC_DQ_LEVEL_CONTEXTS];
    for row in &mut level {
        for value in row.iter_mut().skip(1) {
            *value = bits(rng) + bits(rng);
        }
    }
    VvcDqRates {
        sig,
        level,
        group: [[bits(rng), bits(rng)], [bits(rng), bits(rng)]],
        last_x: std::array::from_fn(|_| bits(rng) * 2),
        last_y: std::array::from_fn(|_| bits(rng) * 2),
        rice: std::array::from_fn(|rice| {
            std::array::from_fn(|value| vvc_dq_remainder_bits(value as u32, rice as u32))
        }),
    }
}

/// See the module docs.
pub(crate) fn check_vvc_dep_quant(
    candidate: &Dsp,
    reference: &Dsp,
    iterations: usize,
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    let mut scratch = [
        VvcDqScratch::default(),
        VvcDqScratch::default(),
        VvcDqScratch::default(),
    ];
    for _ in 0..iterations {
        for n in [4, 8, 16, 32] {
            let positions = positions(n);
            let samples = n * n;
            let density = 1 + rng.below(8);
            let peak = [2., 8., 40., 400.][rng.below(4)];
            let magnitudes: Vec<f32> = (0..samples)
                .map(|p| {
                    if rng.below(density) != 0 {
                        return 0.;
                    }
                    let falloff = 1. + (p % n + p / n) as f32;
                    rng.below(1000) as f32 / 1000. * peak / falloff
                })
                .collect();
            let Some(first) = positions
                .iter()
                .rposition(|p| magnitudes[usize::from(p.raster)] >= 0.5)
            else {
                continue;
            };
            let block = VvcDqBlock {
                positions: &positions,
                magnitudes: &magnitudes,
                first,
                distortion_scale: VVC_DQ_BIT as f32 * [0.5, 2., 10., 50.][rng.below(4)],
                // Sometimes too few context-coded bins for the block.
                budget: [(samples * 28 / 16) as i16, 12, 30][rng.below(3)],
                groups: samples / VVC_DQ_GROUP,
                max_level: i16::MAX as u16 / 2,
            };
            let rates = rates(rng);
            let mut want = vec![0u16; samples];
            let mut got = vec![0u16; samples];
            let mut lanes = vec![0u16; samples];
            let want_cost = vvc_dep_quant_scalar(&block, &rates, &mut scratch[0], &mut want);
            let got_cost = candidate.vvc_dep_quant(&block, &rates, &mut scratch[1], &mut got);
            let reference_cost =
                reference.vvc_dep_quant(&block, &rates, &mut scratch[2], &mut lanes);
            record(
                report,
                candidate.isa(),
                (got_cost, &got) == (want_cost, &want),
                || format!("vvc_dep_quant {n}x{n}: {got_cost:?} != scalar {want_cost:?}"),
            );
            record(
                report,
                reference.isa(),
                (reference_cost, &lanes) == (want_cost, &want),
                || {
                    format!(
                        "vvc_dep_quant {n}x{n} (reference ISA): {reference_cost:?} != {want_cost:?}"
                    )
                },
            );
            let portable = vvc_dep_quant_lanes(&block, &rates, &mut scratch[1], &mut lanes);
            record(
                report,
                candidate.isa(),
                (portable, &lanes) == (want_cost, &want),
                || format!("vvc_dep_quant lanes {n}x{n}: {portable:?} != scalar {want_cost:?}"),
            );
        }
    }
}
