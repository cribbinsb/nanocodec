//! The dependent-quantisation search ([`super`]) with its four paths in
//! lanes: each path's group levels and templates are bytes interleaved by
//! position (position `i`, path `p` at `4 i + p`), so the step from one
//! position to the next moves every path's state at once with byte
//! shuffles ([`Permute`], one per ISA) instead of copying each path. The
//! prices and decisions are the scalar reference's, in the same order, so
//! every ISA chooses the same levels at the same cost.
use super::scalar::{
    Candidates, Decisions, check_head, check_start, offer, pass_one, remainder, rice_parameter,
    stored,
};
use super::{
    Decision, NONE, SKIP, START, Step, VVC_DQ_GROUP, VVC_DQ_MAX_GROUPS, VVC_DQ_MAX_POSITIONS,
    VvcDqBlock, VvcDqKind, VvcDqPosition, VvcDqRates, VvcDqScratch,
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

/// The largest `|distortion_scale|` whose distortions the fast candidate
/// builders convert unchecked (see their range proofs).
const MAX_FAST_SCALE: f64 = 1e8;
/// The largest magnitude [`candidates_ge075`] prices itself.
const MAX_FAST_MAGNITUDE: f64 = 1e5;

/// Constant shuffle mask when all four lanes continue with level 0 (`from = [0, 2, 1, 3]`).
const ZERO_SELECT: [u8; 16] = [0, 2, 1, 3, 4, 6, 5, 7, 8, 10, 9, 11, 12, 14, 13, 15];

/// Constant trellis row when all four lanes continue with level 0.
const ZERO_STEPS: [Step; LANES] = [
    Step::new(0, 0),
    Step::new(0, 2),
    Step::new(0, 1),
    Step::new(0, 3),
];

/// Branchless outside-neighbour template contribution: `(count << 5) | pass_one(level)`.
const OUTSIDE_CONTRIB: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut i = 1usize;
    while i < 256 {
        let p = if i < 4 { i as u8 } else { 4 + (i as u8 & 1) };
        table[i] = 32 + p;
        i += 1;
    }
    table
};

/// One ISA's byte shuffle and 4-lane near-zero pricing: each 16-byte chunk of
/// `source` permuted into `dst` by `select` (an index into the chunk, or
/// [`ZERO`]). `permute_lo` covers positions 0..8 (bytes 0..32) and
/// `permute_hi` covers positions 8..16 (bytes 32..64).
pub(crate) trait Permute {
    fn permute_all(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]);
    fn permute_lo(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]);
    fn permute_hi(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]);

    /// Four-lane near-zero transition: returns `(best_costs, take_one_mask)`
    /// where bit `lane` of `take_one_mask` is set iff destination `lane` chose
    /// level 1 over level 0. Equal costs keep the earlier scalar predecessor.
    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn near_zero_step(
        costs: &[i64; LANES],
        zero_bits: [i32; LANES],
        one_bits: [i32; LANES],
        odd_dist: [i64; 2],
        start_cost: i64,
    ) -> ([i64; LANES], u8, bool) {
        let z = [
            costs[0] + i64::from(zero_bits[0]),
            costs[2] + i64::from(zero_bits[2]),
            costs[1] + i64::from(zero_bits[1]),
            costs[3] + i64::from(zero_bits[3]),
        ];
        let o = [
            costs[1] + odd_dist[0] + i64::from(one_bits[1]),
            costs[3] + odd_dist[1] + i64::from(one_bits[3]),
            costs[0] + odd_dist[0] + i64::from(one_bits[0]),
            costs[2] + odd_dist[1] + i64::from(one_bits[2]),
        ];
        let t0 = o[0] < z[0];
        let t1 = o[1] < z[1];
        let t2 = o[2] <= z[2];
        let t3 = o[3] <= z[3];
        let best = [
            if t0 { o[0] } else { z[0] },
            if t1 { o[1] } else { z[1] },
            if t2 { o[2] } else { z[2] },
            if t3 { o[3] } else { z[3] },
        ];
        let mask = u8::from(t0) | (u8::from(t1) << 1) | (u8::from(t2) << 2) | (u8::from(t3) << 3);
        let all_zero_valid =
            mask == 0 && start_cost >= best[2] && best.iter().all(|&c| c < Decision::NONE.cost);
        (best, mask, all_zero_valid)
    }

    /// Four-lane regular-mode transition (zero, even, odd): returns
    /// `(best_costs, even_mask, odd_mask)` where bit `s` of `even_mask` is set
    /// iff source lane `s` preferred `even` over `zero`, and bit `d` of
    /// `odd_mask` is set iff destination lane `d` preferred `odd` over the
    /// zero/even winner. Equal costs keep the earlier scalar predecessor.
    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn regular_step(
        costs: &[i64; LANES],
        zero_bits: [i32; LANES],
        even_bits: [i32; LANES],
        odd_bits: [i32; LANES],
        even_dist: [i64; 2],
        odd_dist: [i64; 2],
    ) -> ([i64; LANES], u8, u8) {
        let z = [
            costs[0] + i64::from(zero_bits[0]),
            costs[1] + i64::from(zero_bits[1]),
            costs[2] + i64::from(zero_bits[2]),
            costs[3] + i64::from(zero_bits[3]),
        ];
        let e = [
            costs[0] + even_dist[0] + i64::from(even_bits[0]),
            costs[1] + even_dist[0] + i64::from(even_bits[1]),
            costs[2] + even_dist[1] + i64::from(even_bits[2]),
            costs[3] + even_dist[1] + i64::from(even_bits[3]),
        ];
        let mut ze = [0i64; LANES];
        let mut even_mask = 0u8;
        for s in 0..LANES {
            if e[s] < z[s] {
                ze[s] = e[s];
                even_mask |= 1 << s;
            } else {
                ze[s] = z[s];
            }
        }
        let o = [
            costs[1] + odd_dist[0] + i64::from(odd_bits[1]),
            costs[3] + odd_dist[1] + i64::from(odd_bits[3]),
            costs[0] + odd_dist[0] + i64::from(odd_bits[0]),
            costs[2] + odd_dist[1] + i64::from(odd_bits[2]),
        ];
        let zp = [ze[0], ze[2], ze[1], ze[3]];
        let t0 = o[0] < zp[0];
        let t1 = o[1] < zp[1];
        let t2 = o[2] <= zp[2];
        let t3 = o[3] <= zp[3];
        let best = [
            if t0 { o[0] } else { zp[0] },
            if t1 { o[1] } else { zp[1] },
            if t2 { o[2] } else { zp[2] },
            if t3 { o[3] } else { zp[3] },
        ];
        let odd_mask =
            u8::from(t0) | (u8::from(t1) << 1) | (u8::from(t2) << 2) | (u8::from(t3) << 3);
        (best, even_mask, odd_mask)
    }

    /// Convert a finite `f64` already proven to be strictly within `i64` range.
    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn f64_to_i64_in_range(x: f64) -> i64 {
        x as i64
    }

    /// Compute `(sig_ctx, level_ctx)` for all four lanes from their packed templates.
    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn next_ctx_4(templates: [u8; LANES], sig_off: u8, lvl_off: u8) -> ([u8; LANES], [u8; LANES]) {
        let mut sig = [0u8; LANES];
        let mut lvl = [0u8; LANES];
        for lane in 0..LANES {
            let t = templates[lane];
            let fp = t & 31;
            let cnt = t >> 5;
            sig[lane] = sig_off + ((fp + 1) >> 1).min(3);
            lvl[lane] = lvl_off + (fp - cnt).min(4);
        }
        (sig, lvl)
    }
}

/// The portable shuffle (the reference of the ISAs').
pub(crate) struct Portable;

impl Permute for Portable {
    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute_all(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]) {
        Self::permute_lo(dst, source, select);
        Self::permute_hi(dst, source, select);
    }

    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute_lo(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]) {
        for (chunk, from) in dst[..32]
            .as_chunks_mut::<16>()
            .0
            .iter_mut()
            .zip(source[..32].as_chunks::<16>().0)
        {
            for (byte, &index) in chunk.iter_mut().zip(select) {
                *byte = if index & ZERO != 0 {
                    0
                } else {
                    from[usize::from(index & 15)]
                };
            }
        }
    }

    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute_hi(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]) {
        for (chunk, from) in dst[32..]
            .as_chunks_mut::<16>()
            .0
            .iter_mut()
            .zip(source[32..].as_chunks::<16>().0)
        {
            for (byte, &index) in chunk.iter_mut().zip(select) {
                *byte = if index & ZERO != 0 {
                    0
                } else {
                    from[usize::from(index & 15)]
                };
            }
        }
    }
}

/// The four paths.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lanes {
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
    pub(crate) const DEAD: Self = Self {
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
    lanes: &'a mut [Lanes; 3],
    prev: usize,
    curr: usize,
    skip: usize,
    generation: usize,
}

/// The shuffle that takes each path's bytes from path `from[path]` (or
/// zero when `from[path]` is not a path). Setting bit 7 (`ZERO`) stays `>= 128`
/// after `| 4/8/12`, so `pshufb`, `vqtbl1q_u8`, `u8x16_swizzle` and `Portable`
/// all produce zero.
#[allow(
    clippy::inline_always,
    reason = "keep shuffle mask setup inside the ISA-enabled search"
)]
#[inline(always)]
fn selection(from: [i8; LANES]) -> [u8; 16] {
    let f = from.map(|s| if (0..=3).contains(&s) { s as u8 } else { ZERO });
    [
        f[0],
        f[1],
        f[2],
        f[3],
        f[0] | 0x04,
        f[1] | 0x04,
        f[2] | 0x04,
        f[3] | 0x04,
        f[0] | 0x08,
        f[1] | 0x08,
        f[2] | 0x08,
        f[3] | 0x08,
        f[0] | 0x0c,
        f[1] | 0x0c,
        f[2] | 0x0c,
        f[3] | 0x0c,
    ]
}

/// Split `lanes` into `(&prev, &mut curr, &skip)`.
#[allow(
    clippy::inline_always,
    reason = "zero-cost borrow split inside the ISA-enabled search"
)]
#[inline(always)]
fn split_lanes(lanes: &mut [Lanes; 3], prev: usize, curr: usize) -> (&Lanes, &mut Lanes, &Lanes) {
    let [a, b, c] = lanes;
    match (prev, curr) {
        (0, 1) => (&*a, b, &*c),
        (0, 2) => (&*a, c, &*b),
        (1, 0) => (&*b, a, &*c),
        (1, 2) => (&*b, c, &*a),
        (2, 0) => (&*c, a, &*b),
        _ => (&*c, b, &*a),
    }
}

/// Permute only the live halves of `prev`'s lane arrays into `curr`.
#[allow(
    clippy::inline_always,
    reason = "keep path shuffles inside the ISA-enabled search"
)]
#[inline(always)]
fn permute_state<P: Permute>(curr: &mut Lanes, prev: &Lanes, select: &[u8; 16], inside: usize) {
    if inside < VVC_DQ_GROUP - 1 {
        if inside >= 8 {
            P::permute_hi(&mut curr.levels, &prev.levels, select);
        } else {
            P::permute_all(&mut curr.levels, &prev.levels, select);
        }
    }
    if inside > 0 {
        if inside <= 8 {
            P::permute_lo(&mut curr.template, &prev.template, select);
            P::permute_lo(&mut curr.sums, &prev.sums, select);
        } else {
            P::permute_all(&mut curr.template, &prev.template, select);
            P::permute_all(&mut curr.sums, &prev.sums, select);
        }
    }
}

/// Fast-path state update when all four lanes continue with level 0 from the
/// constant permutation `[0, 2, 1, 3]`, in regular mode, not at a group end.
#[allow(
    clippy::inline_always,
    reason = "keep the all-zero fast path inside the ISA-enabled search"
)]
#[inline(always)]
fn update_all_zero_const<P: Permute>(
    curr: &mut Lanes,
    prev: &Lanes,
    costs: [i64; LANES],
    position: &VvcDqPosition,
    inside: usize,
) {
    permute_state::<P>(curr, prev, &ZERO_SELECT, inside);
    curr.cost = costs;
    curr.budget = [
        prev.budget[0] - 1,
        prev.budget[2] - 1,
        prev.budget[1] - 1,
        prev.budget[3] - 1,
    ];
    curr.group_levels = [
        prev.group_levels[0],
        prev.group_levels[2],
        prev.group_levels[1],
        prev.group_levels[3],
    ];
    curr.buffer = [
        prev.buffer[0],
        prev.buffer[2],
        prev.buffer[1],
        prev.buffer[3],
    ];
    curr.group_bits = [
        prev.group_bits[0],
        prev.group_bits[2],
        prev.group_bits[1],
        prev.group_bits[3],
    ];
    let level_base = inside * LANES;
    curr.levels[level_base..level_base + LANES].fill(0);
    // Read `prev.template` directly (avoiding a store-to-load forwarding stall
    // against `permute_state`'s wide write to `curr.template`).
    let next_base = usize::from(position.next_inside) * LANES;
    let tmpl = [
        prev.template[next_base],
        prev.template[next_base + 2],
        prev.template[next_base + 1],
        prev.template[next_base + 3],
    ];
    let (sig, lvl) = P::next_ctx_4(tmpl, position.next_sig_offset, position.next_level_offset);
    curr.sig_ctx = sig;
    curr.level_ctx = lvl;
}

/// Build `Decisions` from the 4-lane near-zero costs and `take_one_mask`.
#[allow(
    clippy::inline_always,
    reason = "keep near-zero decision unpacking inside the ISA-enabled search"
)]
#[inline(always)]
fn unpack_near_zero(best: [i64; LANES], mask: u8) -> Decisions {
    const ZERO_FROM: [i8; LANES] = [0, 2, 1, 3];
    const ONE_FROM: [i8; LANES] = [1, 3, 0, 2];
    let mut decisions = [Decision::NONE; LANES];
    for lane in 0..LANES {
        let cost = best[lane];
        if cost < Decision::NONE.cost {
            let take_one = (mask >> lane) & 1 != 0;
            decisions[lane] = Decision {
                cost,
                level: u16::from(take_one),
                from: if take_one {
                    ONE_FROM[lane]
                } else {
                    ZERO_FROM[lane]
                },
            };
        }
    }
    decisions
}

/// Fast-path state update for an interior position where all four lanes
/// continue from `0..=3` and remain in regular mode (zero branches per lane).
#[allow(
    clippy::inline_always,
    reason = "keep the regular-continue fast path inside the ISA-enabled search"
)]
#[inline(always)]
fn update_regular_continue<P: Permute>(
    curr: &mut Lanes,
    prev: &Lanes,
    decisions: &Decisions,
    from: [i8; LANES],
    position: &VvcDqPosition,
    inside: usize,
) {
    let mut contrib = [0u8; LANES];
    let mut whole = [0u8; LANES];
    let mut any_nonzero = false;
    let level_base = inside * LANES;
    for lane in 0..LANES {
        let s = from[lane] as usize;
        let level = decisions[lane].level;
        curr.cost[lane] = decisions[lane].cost;
        curr.levels[level_base + lane] = stored(level);
        let first_pass_bins = if level < 2 { level as i16 } else { 3 };
        curr.budget[lane] = prev.budget[s] - (1 + first_pass_bins);
        curr.group_levels[lane] = prev.group_levels[s] + u8::from(level > 0);
        curr.buffer[lane] = prev.buffer[s];
        curr.group_bits[lane] = prev.group_bits[s];
        if level > 0 {
            any_nonzero = true;
            contrib[lane] = 32 + pass_one(level);
            whole[lane] = level.min(u16::from(u8::MAX)) as u8;
        }
    }
    if any_nonzero {
        apply_dependents(curr, position, contrib, whole);
    }
    let next_base = usize::from(position.next_inside) * LANES;
    let tmpl = [
        curr.template[next_base],
        curr.template[next_base + 1],
        curr.template[next_base + 2],
        curr.template[next_base + 3],
    ];
    let (sig, lvl) = P::next_ctx_4(tmpl, position.next_sig_offset, position.next_level_offset);
    curr.sig_ctx = sig;
    curr.level_ctx = lvl;
}

/// Apply 4-lane level contributions to all dependent positions in the group.
#[allow(
    clippy::inline_always,
    reason = "keep 4-lane dependent updates inside the ISA-enabled search"
)]
#[inline(always)]
fn apply_dependents(
    curr: &mut Lanes,
    position: &VvcDqPosition,
    contrib: [u8; LANES],
    whole: [u8; LANES],
) {
    let tmpl_chunks = curr.template.as_chunks_mut::<LANES>().0;
    let sum_chunks = curr.sums.as_chunks_mut::<LANES>().0;
    for &dependent in &position.dependents[..usize::from(position.dependent_count)] {
        let dep = usize::from(dependent);
        let tmpl = &mut tmpl_chunks[dep];
        let sums = &mut sum_chunks[dep];
        for lane in 0..LANES {
            tmpl[lane] = tmpl[lane].wrapping_add(contrib[lane]);
            sums[lane] = sums[lane].saturating_add(whole[lane]);
        }
    }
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
        let (prev, curr, _skip) = split_lanes(self.lanes, self.prev, self.curr);
        permute_state::<P>(curr, prev, &select, inside);

        if !group_end
            && prev.budget.iter().all(|&b| b >= REGULAR_BINS + 4)
            && decisions.iter().all(|d| (0..=3).contains(&d.from))
        {
            update_regular_continue::<P>(curr, prev, decisions, from, position, inside);
            return;
        }
        self.update_general(sp, decisions, buffers);
    }

    /// General-path state update for group boundaries, start/skip transitions,
    /// dead paths, or low-budget / bypass mode.
    #[allow(
        clippy::inline_always,
        reason = "avoid AVX-to-SSE transition stalls by compiling in the ISA-enabled search"
    )]
    #[inline(always)]
    fn update_general(
        &mut self,
        sp: usize,
        decisions: &Decisions,
        buffers: &mut [[u8; VVC_DQ_MAX_POSITIONS + VVC_DQ_MAX_GROUPS]],
    ) {
        let position = &self.block.positions[sp];
        let inside = usize::from(position.inside);
        let group_end = inside == 0;
        let (prev, curr, skip) = split_lanes(self.lanes, self.prev, self.curr);

        curr.cost = [DEAD; LANES];
        let mut contrib = [0u8; LANES];
        let mut whole = [0u8; LANES];
        let mut any_nonzero = false;
        let level_base = inside * LANES;
        for (lane, decision) in decisions.iter().enumerate() {
            let level = decision.level;
            curr.levels[level_base + lane] = stored(level);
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
                any_nonzero = true;
                contrib[lane] = 32 + pass_one(level);
                whole[lane] = level.min(u16::from(u8::MAX)) as u8;
            }
        }
        if any_nonzero && !group_end {
            apply_dependents(curr, position, contrib, whole);
        }
        if group_end {
            self.end_group_all(sp, buffers);
        }
        let curr = &mut self.lanes[self.curr];
        let next_base = usize::from(position.next_inside) * LANES;
        let sig_off = position.next_sig_offset;
        let lvl_off = position.next_level_offset;
        for lane in 0..LANES {
            if curr.cost[lane] >= DEAD {
                continue;
            }
            let at = next_base + lane;
            if curr.budget[lane] >= REGULAR_BINS {
                let template = curr.template[at];
                let first_pass = template & 31;
                let count = template >> 5;
                curr.sig_ctx[lane] = sig_off + ((first_pass + 1) >> 1).min(3);
                curr.level_ctx[lane] = lvl_off + (first_pass - count).min(4);
            } else {
                curr.rice[lane] = rice_parameter(curr.sums[at], 0);
                curr.zero[lane] = (if lane < 2 { 1 } else { 2 }) << curr.rice[lane];
            }
        }
    }

    /// Close the group ending at scan index `sp` for all alive lanes at once,
    /// deduplicating identical `(source, group_levels, levels)` paths.
    #[allow(
        clippy::inline_always,
        reason = "avoid AVX-to-SSE transition stalls by compiling in the ISA-enabled search"
    )]
    #[inline(always)]
    fn end_group_all(
        &mut self,
        sp: usize,
        buffers: &mut [[u8; VVC_DQ_MAX_POSITIONS + VVC_DQ_MAX_GROUPS]],
    ) {
        let positions = self.block.positions;
        let reach = usize::from(positions[sp - 1].reach);
        let groups = self.block.groups;
        let next = &positions[sp];
        let curr = &mut self.lanes[self.curr];

        let sources = curr.buffer;
        let group_coded = curr.group_levels.map(|g| g > 0);
        let mut lane_levels = [[0u8; VVC_DQ_GROUP]; LANES];
        for (i, chunk) in curr.levels.as_chunks::<LANES>().0.iter().enumerate() {
            lane_levels[0][i] = chunk[0];
            lane_levels[1][i] = chunk[1];
            lane_levels[2][i] = chunk[2];
            lane_levels[3][i] = chunk[3];
        }
        curr.levels = [0; BYTES];
        curr.template = [0; BYTES];
        curr.sums = [0; BYTES];
        curr.group_levels = [0; LANES];

        let mut had_outside = [false; LANES];
        let mut processed = [false; LANES];
        for lane in 0..LANES {
            if curr.cost[lane] >= DEAD {
                continue;
            }
            if let Some(prev_lane) = (0..lane).find(|&k| {
                processed[k]
                    && sources[k] == sources[lane]
                    && group_coded[k] == group_coded[lane]
                    && (!group_coded[lane] || lane_levels[k] == lane_levels[lane])
            }) {
                curr.buffer[lane] = curr.buffer[prev_lane];
                curr.group_bits[lane] = curr.group_bits[prev_lane];
                had_outside[lane] = had_outside[prev_lane];
                if had_outside[prev_lane] {
                    for i in 0..VVC_DQ_GROUP {
                        let base = i * LANES;
                        curr.template[base + lane] = curr.template[base + prev_lane];
                        curr.sums[base + lane] = curr.sums[base + prev_lane];
                    }
                }
                processed[lane] = true;
                continue;
            }
            let target = self.generation * LANES + lane;
            let source = sources[lane];
            if source == NO_BUFFER {
                let dst = &mut buffers[target];
                if reach > VVC_DQ_GROUP {
                    dst[sp + VVC_DQ_GROUP..sp + reach].fill(0);
                }
                if groups <= 16 {
                    dst[FLAGS..FLAGS + 16].fill(0);
                } else {
                    dst[FLAGS..FLAGS + VVC_DQ_MAX_GROUPS].fill(0);
                }
            } else {
                let (src, dst) = super::scalar::pair(buffers, usize::from(source), target);
                if reach > VVC_DQ_GROUP {
                    dst[sp + VVC_DQ_GROUP..sp + reach]
                        .copy_from_slice(&src[sp + VVC_DQ_GROUP..sp + reach]);
                }
                if groups <= 16 {
                    dst[FLAGS..FLAGS + 16].copy_from_slice(&src[FLAGS..FLAGS + 16]);
                } else {
                    dst[FLAGS..FLAGS + VVC_DQ_MAX_GROUPS]
                        .copy_from_slice(&src[FLAGS..FLAGS + VVC_DQ_MAX_GROUPS]);
                }
            }
            let buffer = &mut buffers[target];
            buffer[sp..sp + VVC_DQ_GROUP].copy_from_slice(&lane_levels[lane]);
            buffer[FLAGS + usize::from(next.group)] = u8::from(group_coded[lane]);
            let coded = |group: u8| group != NO_GROUP && buffer[FLAGS + usize::from(group)] != 0;
            let neighbours = coded(next.next_group_right) || coded(next.next_group_below);
            let diagonal = next.next_group_right != NO_GROUP
                && next.next_group_below != NO_GROUP
                && buffer[FLAGS + usize::from(next.next_group_below) + 1] != 0;
            curr.group_bits[lane] = self.rates.group[usize::from(neighbours)];
            curr.buffer[lane] = target as u8;
            if neighbours || diagonal {
                had_outside[lane] = true;
                let begin = sp - VVC_DQ_GROUP;
                for (i, position) in positions[begin..sp].iter().enumerate() {
                    let count_out = usize::from(position.outside_count);
                    if count_out == 0 {
                        continue;
                    }
                    let (mut sum, mut tmpl) = (0u8, 0u8);
                    for &offset in &position.outside[..count_out] {
                        let level = buffer[begin + usize::from(offset)];
                        sum = sum.saturating_add(level);
                        tmpl = tmpl.wrapping_add(OUTSIDE_CONTRIB[usize::from(level)]);
                    }
                    curr.template[i * LANES + lane] = tmpl;
                    curr.sums[i * LANES + lane] = sum.min(127);
                }
            }
            processed[lane] = true;
        }
    }
}

/// Level bits in regular mode for a nonzero `level` at `(lane, inside)`.
#[allow(
    clippy::inline_always,
    reason = "keep level pricing inside the ISA-enabled search"
)]
#[inline(always)]
fn regular_level_bits(
    rates: &VvcDqRates,
    prev: &Lanes,
    lane: usize,
    inside: usize,
    level: u16,
) -> i32 {
    let level_bits = &rates.level[usize::from(prev.level_ctx[lane])];
    if level < 4 {
        level_bits[usize::from(level)]
    } else {
        let value = u32::from(level - 4) >> 1;
        let rice = rice_parameter(prev.sums[inside * LANES + lane], 4);
        level_bits[4 + usize::from(level & 1)] + remainder(rates, value, rice)
    }
}

/// Fast candidate builder for `magnitude >= 0.75` using `P::f64_to_i64_in_range`.
/// Range proof: with `0.75 <= m < MAX_FAST_MAGNITUDE` (NaN fails it) each
/// reconstruction `r <= m + 0.75`, so `|r (r - 2m)| < (m + 1)^2 < 1.1e10`, and
/// `safe_scale` (`|scale| < MAX_FAST_SCALE`) keeps the product below 1.1e18,
/// inside `i64` (9.2e18). Outside that range it falls back to the scalar
/// reference's saturating conversion.
#[allow(
    clippy::inline_always,
    reason = "keep candidate computation inside the ISA-enabled search"
)]
#[inline(always)]
fn candidates_ge075<P: Permute>(
    magnitude: f32,
    scale: f64,
    max_level: u16,
    safe_scale: bool,
) -> Candidates {
    let m = f64::from(magnitude);
    if !safe_scale || !(0.75..MAX_FAST_MAGNITUDE).contains(&m) {
        return Candidates::of(magnitude, scale as f32, max_level);
    }
    let nearest = 2.0 * m - 1.5;
    let first = (nearest as u32).clamp(1, 2 * u32::from(max_level) - 4);
    let mut slots = [super::scalar::Candidate {
        level: 0,
        distortion: 0,
    }; 4];
    for index in first..first + 4 {
        let r = f64::from(index) * 0.5;
        slots[(index & 3) as usize] = super::scalar::Candidate {
            level: ((index + 1) >> 1) as u16,
            distortion: P::f64_to_i64_in_range(r * (r - 2.0 * m) * scale),
        };
    }
    Candidates {
        even: [Some(slots[0]), Some(slots[3])],
        odd: [slots[2], slots[1]],
    }
}

/// 4-lane SIMD regular-mode pricing for `magnitude >= 0.75` (`Inside` or
/// `GroupStart`, all lanes alive and in regular mode).
#[allow(
    clippy::inline_always,
    reason = "keep 4-lane regular pricing inside the ISA-enabled search"
)]
#[inline(always)]
fn price_regular_simd<P: Permute>(
    block: &VvcDqBlock<'_>,
    rates: &VvcDqRates,
    prev: &Lanes,
    position: &VvcDqPosition,
    magnitude: f32,
    last_bits: i32,
    safe_scale: bool,
) -> Decisions {
    const ZERO_FROM: [i8; LANES] = [0, 2, 1, 3];
    const ONE_FROM: [i8; LANES] = [1, 3, 0, 2];
    let inside = usize::from(position.inside);
    let candidates = candidates_ge075::<P>(
        magnitude,
        f64::from(block.distortion_scale),
        block.max_level,
        safe_scale,
    );
    let (Some(e0), Some(e1)) = (candidates.even[0], candidates.even[1]) else {
        unreachable!("magnitude >= 0.75 always has both even candidates");
    };
    let (o0, o1) = (candidates.odd[0], candidates.odd[1]);
    let flag = if position.kind == VvcDqKind::GroupStart {
        [
            prev.group_bits[0][1],
            prev.group_bits[1][1],
            prev.group_bits[2][1],
            prev.group_bits[3][1],
        ]
    } else {
        [0; LANES]
    };
    let s = [
        rates.sig[0][usize::from(prev.sig_ctx[0])],
        rates.sig[0][usize::from(prev.sig_ctx[1])],
        rates.sig[1][usize::from(prev.sig_ctx[2])],
        rates.sig[2][usize::from(prev.sig_ctx[3])],
    ];
    let zero_bits = [
        flag[0] + s[0][0],
        flag[1] + s[1][0],
        flag[2] + s[2][0],
        flag[3] + s[3][0],
    ];
    let even_lvls = [e0.level, e0.level, e1.level, e1.level];
    let odd_lvls = [o0.level, o0.level, o1.level, o1.level];
    let even_bits = [
        flag[0] + s[0][1] + regular_level_bits(rates, prev, 0, inside, e0.level),
        flag[1] + s[1][1] + regular_level_bits(rates, prev, 1, inside, e0.level),
        flag[2] + s[2][1] + regular_level_bits(rates, prev, 2, inside, e1.level),
        flag[3] + s[3][1] + regular_level_bits(rates, prev, 3, inside, e1.level),
    ];
    let odd_bits = [
        flag[0] + s[0][1] + regular_level_bits(rates, prev, 0, inside, o0.level),
        flag[1] + s[1][1] + regular_level_bits(rates, prev, 1, inside, o0.level),
        flag[2] + s[2][1] + regular_level_bits(rates, prev, 2, inside, o1.level),
        flag[3] + s[3][1] + regular_level_bits(rates, prev, 3, inside, o1.level),
    ];
    let (best, even_mask, odd_mask) = P::regular_step(
        &prev.cost,
        zero_bits,
        even_bits,
        odd_bits,
        [e0.distortion, e1.distortion],
        [o0.distortion, o1.distortion],
    );
    let mut decisions = [Decision::NONE; LANES];
    for lane in 0..LANES {
        let cost = best[lane];
        if cost < Decision::NONE.cost {
            if (odd_mask >> lane) & 1 != 0 {
                let src = ONE_FROM[lane];
                decisions[lane] = Decision {
                    cost,
                    level: odd_lvls[src as usize],
                    from: src,
                };
            } else {
                let src = ZERO_FROM[lane];
                let took_even = (even_mask >> (src as usize)) & 1 != 0;
                decisions[lane] = Decision {
                    cost,
                    level: if took_even {
                        even_lvls[src as usize]
                    } else {
                        0
                    },
                    from: src,
                };
            }
        }
    }
    check_start(rates, last_bits, &candidates, &mut decisions);
    decisions
}

/// General-case pricing for one scan position (bypass, group boundaries,
/// dead paths, or magnitudes `>= 0.75`).
#[allow(
    clippy::inline_always,
    reason = "avoid AVX-to-SSE transition stalls by compiling in the ISA-enabled search"
)]
#[inline(always)]
fn price_general(
    block: &VvcDqBlock<'_>,
    rates: &VvcDqRates,
    prev: &Lanes,
    skip: &Lanes,
    position: &VvcDqPosition,
    magnitude: f32,
    last_bits: i32,
) -> Decisions {
    let inside = usize::from(position.inside);
    let candidates = Candidates::of(magnitude, block.distortion_scale, block.max_level);
    let mut decisions = [Decision::NONE; LANES];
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
    check_start(rates, last_bits, &candidates, &mut decisions);
    if position.kind == VvcDqKind::GroupEnd {
        for lane in 0..LANES {
            if skip.cost[lane] < DEAD {
                let cost = skip.cost[lane] + i64::from(skip.group_bits[lane][0]);
                offer(&mut decisions, lane, cost, 0, SKIP + lane as i8);
            }
        }
    }
    decisions
}

/// Odd level-1 distortions for `magnitude < 0.75`. Range proof for the
/// unchecked conversion: with `0 <= m < 0.75` (NaN fails it) both factors
/// are at most 1 in size, so with `|scale| < MAX_FAST_SCALE` each product is
/// below 1e8.
#[allow(
    clippy::inline_always,
    reason = "keep near-zero distortion math inside the ISA-enabled search"
)]
#[inline(always)]
fn near_zero_dists<P: Permute>(magnitude: f32, scale: f64, safe_scale: bool) -> [i64; 2] {
    let m = f64::from(magnitude);
    if safe_scale && (0.0..0.75).contains(&m) {
        [
            P::f64_to_i64_in_range((1.0 - 2.0 * m) * scale),
            P::f64_to_i64_in_range(0.5 * (0.5 - 2.0 * m) * scale),
        ]
    } else {
        [
            ((1.0 - 2.0 * m) * scale) as i64,
            (0.5 * (0.5 - 2.0 * m) * scale) as i64,
        ]
    }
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
    let VvcDqScratch {
        trellis,
        buffers,
        lanes,
    } = scratch;
    lanes[0].cost = [DEAD; LANES];
    lanes[1].cost = [DEAD; LANES];
    lanes[2].cost = [DEAD; LANES];
    lanes[0].levels = [0; BYTES];
    lanes[0].template = [0; BYTES];
    lanes[0].sums = [0; BYTES];
    let mut search = Search {
        block,
        rates,
        lanes,
        prev: 0,
        curr: 1,
        skip: 2,
        generation: 0,
    };
    let scale = f64::from(block.distortion_scale);
    let safe_scale = scale.abs() < MAX_FAST_SCALE;
    let start_level1 = i64::from(rates.level[0][1]);
    let mut final_costs = [Decision::NONE.cost; LANES];
    for sp in (0..=block.first).rev() {
        let position = &block.positions[sp];
        std::mem::swap(&mut search.prev, &mut search.curr);
        let (prev, curr, skip) = split_lanes(search.lanes, search.prev, search.curr);
        let magnitude = block.magnitudes[usize::from(position.raster)];
        let inside = usize::from(position.inside);
        let last_bits =
            rates.last_x[usize::from(position.x & 31)] + rates.last_y[usize::from(position.y & 31)];

        let decisions = if magnitude < 0.75
            && position.kind == VvcDqKind::Inside
            && prev.budget.iter().all(|&b| b >= REGULAR_BINS)
            && prev.cost.iter().all(|&c| c < DEAD)
        {
            let [d0, d1] = near_zero_dists::<P>(magnitude, scale, safe_scale);
            let s0 = rates.sig[0][usize::from(prev.sig_ctx[0])];
            let s1 = rates.sig[0][usize::from(prev.sig_ctx[1])];
            let s2 = rates.sig[1][usize::from(prev.sig_ctx[2])];
            let s3 = rates.sig[2][usize::from(prev.sig_ctx[3])];
            let zero_bits = [s0[0], s1[0], s2[0], s3[0]];
            let one_bits = [
                s0[1] + rates.level[usize::from(prev.level_ctx[0])][1],
                s1[1] + rates.level[usize::from(prev.level_ctx[1])][1],
                s2[1] + rates.level[usize::from(prev.level_ctx[2])][1],
                s3[1] + rates.level[usize::from(prev.level_ctx[3])][1],
            ];
            let start_cost = d0 + i64::from(last_bits) + start_level1;
            let (best, mask, all_zero_valid) =
                P::near_zero_step(&prev.cost, zero_bits, one_bits, [d0, d1], start_cost);
            if all_zero_valid {
                trellis[sp][..LANES].copy_from_slice(&ZERO_STEPS);
                if sp > 0 {
                    if inside > 0 && prev.budget.iter().all(|&b| b > REGULAR_BINS) {
                        update_all_zero_const::<P>(curr, prev, best, position, inside);
                        continue;
                    }
                    let decisions = unpack_near_zero(best, 0);
                    search.update::<P>(sp, &decisions, buffers);
                    if inside == 0 {
                        trellis[sp][LANES..].copy_from_slice(&ZERO_STEPS);
                    }
                } else {
                    final_costs = best;
                }
                continue;
            }
            let mut decisions = unpack_near_zero(best, mask);
            offer(&mut decisions, 2, start_cost, 1, START);
            decisions
        } else if magnitude >= 0.75
            && position.kind != VvcDqKind::GroupEnd
            && prev.budget.iter().all(|&b| b >= REGULAR_BINS)
            && prev.cost.iter().all(|&c| c < DEAD)
        {
            price_regular_simd::<P>(
                block, rates, prev, position, magnitude, last_bits, safe_scale,
            )
        } else {
            price_general(block, rates, prev, skip, position, magnitude, last_bits)
        };

        let steps = decisions.map(Decision::step);
        trellis[sp][..LANES].copy_from_slice(&steps);
        if sp > 0 {
            search.update::<P>(sp, &decisions, buffers);
            if inside == 0 {
                trellis[sp][LANES..].copy_from_slice(&steps);
            }
            if position.kind == VvcDqKind::GroupStart {
                std::mem::swap(&mut search.prev, &mut search.skip);
            }
        } else {
            final_costs = decisions.map(|d| d.cost);
        }
    }
    super::scalar::backtrack(block, trellis, final_costs, levels)
}
