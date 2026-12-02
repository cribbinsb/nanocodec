//! The dependent-quantisation search ([`super`]) with its four paths in
//! lanes: each path's group levels and templates are bytes interleaved by
//! position (position `i`, path `p` at `4 i + p`), so the step from one
//! position to the next moves every path's state at once with byte
//! shuffles ([`Permute`], one per ISA) instead of copying each path. The
//! prices and decisions are the scalar reference's, in the same order, so
//! every ISA chooses the same levels at the same cost.
use super::scalar::{
    Candidates, Decisions, check_head, check_start, offer, pass_one, rice_parameter, stored,
};
use super::{
    Decision, NONE, SKIP, START, VVC_DQ_GROUP, VVC_DQ_MAX_GROUPS, VVC_DQ_MAX_POSITIONS, VvcDqBlock,
    VvcDqKind, VvcDqPosition, VvcDqRates, VvcDqScratch,
};

/// Paths (quantiser states).
pub(crate) const LANES: usize = 4;
/// Bytes of one per-position, per-path array.
const BYTES: usize = VVC_DQ_GROUP * LANES;
/// A shuffle index that writes zero.
pub(crate) const ZERO: u8 = 0x80;
/// Context-coded bins a position needs to be coded in regular mode.
const REGULAR_BINS: i16 = 4;
/// A path no step reaches.
const DEAD: i64 = i64::MAX >> 1;
/// Group-flag buffers follow the levels in each per-path buffer.
const FLAGS: usize = VVC_DQ_MAX_POSITIONS;
/// [`VvcDqPosition::next_group_right`] / `_below` of no group.
const NO_GROUP: u8 = u8::MAX;

/// One ISA's byte shuffle: each 16-byte chunk of `source` permuted by
/// `select` (an index into the chunk, or [`ZERO`]).
pub(crate) trait Permute {
    fn permute(source: &[u8; BYTES], select: &[u8; 16]) -> [u8; BYTES];
}

/// The portable shuffle (the reference of the ISAs').
pub(crate) struct Portable;

impl Permute for Portable {
    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute(source: &[u8; BYTES], select: &[u8; 16]) -> [u8; BYTES] {
        let mut out = [0; BYTES];
        for (chunk, from) in out
            .as_chunks_mut::<16>()
            .0
            .iter_mut()
            .zip(source.as_chunks::<16>().0)
        {
            for (byte, &index) in chunk.iter_mut().zip(select) {
                *byte = if index & ZERO != 0 {
                    0
                } else {
                    from[usize::from(index & 15)]
                };
            }
        }
        out
    }
}

/// The four paths.
#[derive(Clone, Copy)]
struct Lanes {
    cost: [i64; LANES],
    /// Group levels, templates and template sums, by position then path.
    levels: [u8; BYTES],
    template: [u8; BYTES],
    sums: [u8; BYTES],
    group_levels: [u8; LANES],
    budget: [i16; LANES],
    /// The buffer holding each path's earlier groups (`u8::MAX`: none).
    buffer: [u8; LANES],
    group_bits: [[i32; 2]; LANES],
    sig_ctx: [u8; LANES],
    level_ctx: [u8; LANES],
    rice: [u8; LANES],
    zero: [u16; LANES],
}

/// [`Lanes::buffer`] of a path with no finished group.
const NO_BUFFER: u8 = u8::MAX;

impl Lanes {
    const DEAD: Self = Self {
        cost: [DEAD; LANES],
        levels: [0; BYTES],
        template: [0; BYTES],
        sums: [0; BYTES],
        group_levels: [0; LANES],
        budget: [0; LANES],
        buffer: [NO_BUFFER; LANES],
        group_bits: [[0; 2]; LANES],
        sig_ctx: [0; LANES],
        level_ctx: [0; LANES],
        rice: [0; LANES],
        zero: [0; LANES],
    };
}

/// The search's mutable state over one block.
struct Search<'a> {
    block: &'a VvcDqBlock<'a>,
    rates: &'a VvcDqRates,
    /// The paths after the previous position, after this one and at the
    /// current group's entry, by index into `lanes` (rotated, not moved).
    lanes: [Lanes; 3],
    prev: usize,
    curr: usize,
    skip: usize,
    generation: usize,
}

/// The shuffle that takes each path's bytes from path `from[path]` (or
/// zero when `from[path]` is not a path).
fn selection(from: [i8; LANES]) -> [u8; 16] {
    std::array::from_fn(|byte| {
        let (position, path) = (byte / LANES, byte % LANES);
        match from[path] {
            source @ 0..=3 => (position * LANES) as u8 + source as u8,
            _ => ZERO,
        }
    })
}

impl Search<'_> {
    #[allow(
        clippy::inline_always,
        reason = "keep path shuffles inside the ISA-enabled search"
    )]
    #[inline(always)]
    fn update<P: Permute>(
        &mut self,
        sp: usize,
        decisions: &Decisions,
        buffers: &mut [[u8; VVC_DQ_MAX_POSITIONS + VVC_DQ_MAX_GROUPS]],
    ) {
        let position = &self.block.positions[sp];
        let inside = usize::from(position.inside);
        let group_end = inside == 0;
        if group_end {
            self.generation ^= 1;
        }
        let from = decisions.map(|d| d.from);
        let select = selection(from);
        let [a, b, c] = &mut self.lanes;
        let (prev, curr, skip) = match (self.prev, self.curr) {
            (0, 1) => (&*a, b, &*c),
            (0, 2) => (&*a, c, &*b),
            (1, 0) => (&*b, a, &*c),
            (1, 2) => (&*b, c, &*a),
            (2, 0) => (&*c, a, &*b),
            _ => (&*c, b, &*a),
        };
        curr.cost = [DEAD; LANES];
        curr.levels = P::permute(&prev.levels, &select);
        if !group_end {
            curr.template = P::permute(&prev.template, &select);
            curr.sums = P::permute(&prev.sums, &select);
        }
        for (lane, decision) in decisions.iter().enumerate() {
            let level = decision.level;
            let first_pass_bins = if level < 2 { level as i16 } else { 3 };
            match decision.from {
                NONE => continue,
                START => {
                    curr.budget[lane] = self.block.budget - first_pass_bins;
                    curr.group_levels[lane] = 1;
                    curr.buffer[lane] = NO_BUFFER;
                    curr.group_bits[lane] = [0; 2];
                }
                source if source >= SKIP => {
                    let s = (source - SKIP) as usize;
                    curr.budget[lane] = skip.budget[s];
                    curr.group_levels[lane] = 0;
                    curr.buffer[lane] = skip.buffer[s];
                    curr.group_bits[lane] = skip.group_bits[s];
                }
                source => {
                    let s = source as usize;
                    let mut budget = prev.budget[s];
                    if budget >= REGULAR_BINS {
                        let inferred =
                            position.kind == VvcDqKind::GroupEnd && prev.group_levels[s] == 0;
                        budget -= i16::from(!inferred) + first_pass_bins;
                    }
                    curr.budget[lane] = budget;
                    curr.group_levels[lane] = prev.group_levels[s] + u8::from(level > 0);
                    curr.buffer[lane] = prev.buffer[s];
                    curr.group_bits[lane] = prev.group_bits[s];
                }
            }
            curr.cost[lane] = decision.cost;
            if level > 0 {
                curr.levels[inside * LANES + lane] = stored(level);
                if !group_end {
                    let contribution = 32 + pass_one(level);
                    let whole = level.min(u16::from(u8::MAX)) as u8;
                    for &dependent in &position.dependents[..usize::from(position.dependent_count)]
                    {
                        let at = usize::from(dependent) * LANES + lane;
                        curr.template[at] += contribution;
                        curr.sums[at] = curr.sums[at].saturating_add(whole);
                    }
                }
            }
        }
        for lane in 0..LANES {
            if self.lanes[self.curr].cost[lane] >= DEAD {
                continue;
            }
            if group_end {
                self.end_group(sp, lane, buffers);
            }
            self.set_next_rates(lane, position);
        }
    }

    /// As the scalar reference's `end_group`, for the path in `lane`.
    fn end_group(
        &mut self,
        sp: usize,
        lane: usize,
        buffers: &mut [[u8; VVC_DQ_MAX_POSITIONS + VVC_DQ_MAX_GROUPS]],
    ) {
        let positions = self.block.positions;
        let reach = usize::from(positions[sp - 1].reach);
        let groups = self.block.groups;
        let target = self.generation * LANES + lane;
        let curr = &mut self.lanes[self.curr];
        let source = curr.buffer[lane];
        if source == NO_BUFFER {
            let target = &mut buffers[target];
            target[sp..sp + reach].fill(0);
            target[FLAGS..FLAGS + groups].fill(0);
        } else {
            let (source, target) = super::scalar::pair(buffers, usize::from(source), target);
            target[sp..sp + reach].copy_from_slice(&source[sp..sp + reach]);
            target[FLAGS..FLAGS + groups].copy_from_slice(&source[FLAGS..FLAGS + groups]);
        }
        let buffer = &mut buffers[target];
        for i in 0..VVC_DQ_GROUP {
            buffer[sp + i] = curr.levels[i * LANES + lane];
        }
        buffer[FLAGS + usize::from(positions[sp].group)] = u8::from(curr.group_levels[lane] > 0);
        let next = &positions[sp];
        let coded = |group: u8| group != NO_GROUP && buffer[FLAGS + usize::from(group)] != 0;
        let neighbours = coded(next.next_group_right) || coded(next.next_group_below);
        let diagonal = next.next_group_right != NO_GROUP
            && next.next_group_below != NO_GROUP
            && buffer[FLAGS + usize::from(next.next_group_below) + 1] != 0;
        curr.group_bits[lane] = self.rates.group[usize::from(neighbours)];
        curr.group_levels[lane] = 0;
        curr.buffer[lane] = target as u8;
        for i in 0..VVC_DQ_GROUP {
            curr.levels[i * LANES + lane] = 0;
            curr.template[i * LANES + lane] = 0;
            curr.sums[i * LANES + lane] = 0;
        }
        if neighbours || diagonal {
            let begin = sp - VVC_DQ_GROUP;
            for (i, position) in positions[begin..sp].iter().enumerate() {
                let (mut sum, mut first_pass, mut count) = (0u16, 0u8, 0u8);
                for &offset in &position.outside[..usize::from(position.outside_count)] {
                    let level = u16::from(buffer[begin + usize::from(offset)]);
                    sum += level;
                    first_pass += pass_one(level);
                    count += u8::from(level > 0);
                }
                curr.template[i * LANES + lane] = (count << 5) | first_pass;
                curr.sums[i * LANES + lane] = sum.min(127) as u8;
            }
        }
    }

    /// As the scalar reference's `set_next_rates`, for the path in `lane`.
    fn set_next_rates(&mut self, lane: usize, position: &VvcDqPosition) {
        let curr = &mut self.lanes[self.curr];
        let at = usize::from(position.next_inside) * LANES + lane;
        let template = curr.template[at];
        if curr.budget[lane] >= REGULAR_BINS {
            let first_pass = template & 31;
            let count = template >> 5;
            curr.sig_ctx[lane] = position.next_sig_offset + ((first_pass + 1) >> 1).min(3);
            curr.level_ctx[lane] = position.next_level_offset + (first_pass - count).min(4);
        } else {
            curr.rice[lane] = rice_parameter(curr.sums[at], 0);
            curr.zero[lane] = (if lane < 2 { 1 } else { 2 }) << curr.rice[lane];
        }
    }
}

/// Only zero and one can win for this magnitude. Each destination has
/// two predecessors. Equal costs keep the earlier scalar predecessor.
#[allow(
    clippy::inline_always,
    reason = "price the four paths in the ISA-enabled loop"
)]
#[inline(always)]
fn near_zero(p: &Lanes, rates: &VvcDqRates, candidates: &Candidates) -> Decisions {
    let sig = std::array::from_fn::<_, 4, _>(|i| {
        rates.sig[i.saturating_sub(1)][usize::from(p.sig_ctx[i])]
    });
    let zero = std::array::from_fn::<_, 4, _>(|i| p.cost[i] + i64::from(sig[i][0]));
    let one = std::array::from_fn::<_, 4, _>(|i| {
        p.cost[i]
            + candidates.odd[i >> 1].distortion
            + i64::from(sig[i][1] + rates.level[usize::from(p.level_ctx[i])][1])
    });
    std::array::from_fn(|i| {
        let z = [0, 2, 1, 3][i];
        let o = [1, 3, 0, 2][i];
        let take_one = if o < z {
            one[o] <= zero[z]
        } else {
            one[o] < zero[z]
        };
        let d = if take_one {
            Decision {
                cost: one[o],
                level: 1,
                from: o as i8,
            }
        } else {
            Decision {
                cost: zero[z],
                level: 0,
                from: z as i8,
            }
        };
        if d.cost < Decision::NONE.cost {
            d
        } else {
            Decision::NONE
        }
    })
}

/// The search with the four paths in lanes, shuffled by `P`.
#[allow(
    clippy::inline_always,
    reason = "compile each search in its ISA-enabled caller"
)]
#[inline(always)]
pub(crate) fn search<P: Permute>(
    block: &VvcDqBlock<'_>,
    rates: &VvcDqRates,
    scratch: &mut VvcDqScratch,
    levels: &mut [u16],
) -> Option<i64> {
    let VvcDqScratch { trellis, buffers } = scratch;
    let mut search = Search {
        block,
        rates,
        lanes: [Lanes::DEAD; 3],
        prev: 0,
        curr: 1,
        skip: 2,
        generation: 0,
    };
    for sp in (0..=block.first).rev() {
        let position = &block.positions[sp];
        std::mem::swap(&mut search.prev, &mut search.curr);
        let (prev, skip) = (&search.lanes[search.prev], &search.lanes[search.skip]);
        let magnitude = block.magnitudes[usize::from(position.raster)];
        let candidates = Candidates::of(magnitude, block.distortion_scale, block.max_level);
        let mut decisions = [Decision::NONE; LANES];
        let inside = usize::from(position.inside);
        if magnitude < 0.75
            && position.kind == VvcDqKind::Inside
            && prev.budget.iter().all(|&b| b >= REGULAR_BINS)
            && prev.cost.iter().all(|&c| c < DEAD)
        {
            decisions = near_zero(prev, rates, &candidates);
        } else {
            for lane in 0..LANES {
                if prev.cost[lane] < DEAD {
                    let head = super::scalar::Head {
                        cost: prev.cost[lane],
                        budget: prev.budget[lane],
                        sig_ctx: prev.sig_ctx[lane],
                        level_ctx: prev.level_ctx[lane],
                        group_bits: prev.group_bits[lane],
                        group_levels: prev.group_levels[lane],
                        sum: prev.sums[inside * LANES + lane],
                        rice: prev.rice[lane],
                        zero: prev.zero[lane],
                    };
                    check_head(
                        rates,
                        (&head, lane),
                        position.kind,
                        &candidates,
                        &mut decisions,
                    );
                }
            }
        }
        let last_bits =
            rates.last_x[usize::from(position.x)] + rates.last_y[usize::from(position.y)];
        check_start(rates, last_bits, &candidates, &mut decisions);
        if position.kind == VvcDqKind::GroupEnd {
            for lane in 0..LANES {
                if skip.cost[lane] < DEAD {
                    let cost = skip.cost[lane] + i64::from(skip.group_bits[lane][0]);
                    offer(&mut decisions, lane, cost, 0, SKIP + lane as i8);
                }
            }
        }
        trellis[sp][..LANES].copy_from_slice(&decisions);
        if sp > 0 {
            search.update::<P>(sp, &decisions, buffers);
            if inside == 0 {
                trellis[sp][LANES..].copy_from_slice(&decisions);
            }
            if position.kind == VvcDqKind::GroupStart {
                std::mem::swap(&mut search.prev, &mut search.skip);
            }
        }
    }
    super::scalar::backtrack(block, trellis, levels)
}
