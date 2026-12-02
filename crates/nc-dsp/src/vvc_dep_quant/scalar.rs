//! The scalar reference of the dependent-quantisation search
//! ([`super`]): one path at a time.
use super::{
    Decision, NONE, SKIP, START, Step, VVC_DQ_BIT, VVC_DQ_GROUP, VVC_DQ_MAX_POSITIONS,
    VVC_DQ_RICE_VALUES, VvcDqBlock, VvcDqKind, VvcDqPosition, VvcDqRates, VvcDqScratch,
    vvc_dq_remainder_bits,
};

/// Quantiser states (§7.3.11.11 `QState`).
const STATES: usize = 4;
/// §7.3.11.11 `QStateTransTable`: the next state after an even and an odd
/// level.
const TRANSITIONS: [[usize; 2]; STATES] = [[0, 2], [2, 0], [1, 3], [3, 1]];
/// Context-coded bins a position needs to be coded in regular mode
/// (significance, greater-than-one, parity, greater-than-three).
const REGULAR_BINS: i16 = 4;
/// Magnitude the first pass's flags imply at most: a remainder follows.
const PASS_ONE_LIMIT: u16 = 4;
/// A path no step reaches.
const DEAD: i64 = i64::MAX >> 1;
/// Group-flag buffers follow the levels in each per-path buffer.
const FLAGS: usize = VVC_DQ_MAX_POSITIONS;
/// [`VvcDqPosition::next_group_right`] / `_below` of no group.
const NO_GROUP: u8 = u8::MAX;

/// One path: its cost and what its next position's prices depend on.
#[derive(Debug, Clone, Copy)]
struct Path {
    cost: i64,
    /// The current group's levels (stored as [`stored`]), by index in it.
    levels: [u8; VVC_DQ_GROUP],
    /// Per position of the current group, its template from this path's
    /// levels: first-pass sum in the low five bits, nonzero count above.
    template: [u8; VVC_DQ_GROUP],
    /// Per position, its template's whole sum (saturating).
    sums: [u8; VVC_DQ_GROUP],
    /// Nonzero levels in the current group.
    group_levels: u8,
    /// Context-coded bins left.
    budget: i16,
    /// The buffer holding this path's levels of finished groups (`None`:
    /// all zero).
    buffer: Option<u8>,
    /// `sb_coded_flag` bits of the current group, by value.
    group_bits: [i32; 2],
    /// The next position's significance and level contexts (regular mode)
    /// or Rice parameter and `ZeroPos` (bypass).
    sig_ctx: u8,
    level_ctx: u8,
    rice: u8,
    zero: u16,
}

impl Path {
    const DEAD: Self = Self {
        cost: DEAD,
        levels: [0; VVC_DQ_GROUP],
        template: [0; VVC_DQ_GROUP],
        sums: [0; VVC_DQ_GROUP],
        group_levels: 0,
        budget: 0,
        buffer: None,
        group_bits: [0; 2],
        sig_ctx: 0,
        level_ctx: 0,
        rice: 0,
        zero: 0,
    };

    fn alive(&self) -> bool {
        self.cost < DEAD
    }
}

/// A level as the templates read it, in a byte: exact below 254, its parity
/// (which the first-pass magnitude reads) kept above.
#[allow(
    clippy::inline_always,
    reason = "inline into ISA-enabled search loops"
)]
#[inline(always)]
pub(super) fn stored(level: u16) -> u8 {
    level.min(254 + (level & 1)) as u8
}

/// A neighbour's magnitude as the first pass knows it (`sumAbsPass1`).
#[allow(
    clippy::inline_always,
    reason = "inline into ISA-enabled search loops"
)]
#[inline(always)]
pub(super) fn pass_one(level: u16) -> u8 {
    level.min(PASS_ONE_LIMIT + (level & 1)) as u8
}

/// The Rice parameter of a template whose whole sum is `sum`, above a base
/// of `base` per neighbour (§9.3.3.2 `locSumAbs`).
#[allow(
    clippy::inline_always,
    reason = "inline into ISA-enabled search loops"
)]
#[inline(always)]
pub(super) fn rice_parameter(sum: u8, base: u8) -> u8 {
    match sum.saturating_sub(5 * base).min(31) {
        0..=6 => 0,
        7..=13 => 1,
        14..=27 => 2,
        _ => 3,
    }
}

/// Remainder bits from the table, or computed past it.
#[allow(
    clippy::inline_always,
    reason = "inline into ISA-enabled search loops"
)]
#[inline(always)]
pub(super) fn remainder(rates: &VvcDqRates, value: u32, rice: u8) -> i32 {
    match rates.rice[usize::from(rice)].get(value as usize) {
        Some(&bits) => bits,
        None => vvc_dq_remainder_bits(value, u32::from(rice)),
    }
}

/// One candidate level of a position: the level and its distortion change
/// against zero, in cost units.
#[derive(Debug, Clone, Copy)]
pub(super) struct Candidate {
    pub(super) level: u16,
    pub(super) distortion: i64,
}

/// A position's candidates: per quantiser (Q0, Q1), its even- and
/// odd-level candidate (`None`: only the odd level 1, near zero).
pub(super) struct Candidates {
    pub(super) even: [Option<Candidate>; 2],
    pub(super) odd: [Candidate; 2],
}

impl Candidates {
    /// [`candidates`].
    #[allow(
        clippy::inline_always,
        reason = "inline into ISA-enabled search loops"
    )]
    #[inline(always)]
    pub(super) fn of(magnitude: f32, scale: f32, max_level: u16) -> Self {
        candidates(magnitude, scale, max_level)
    }
}

/// The candidates of a coefficient `magnitude` steps large: the two
/// reconstruction indices of each quantiser around it (§8.7.3: index `2k`
/// in Q0, `2k − 1` in Q1, each half a step), or near zero their level 1.
#[allow(
    clippy::inline_always,
    reason = "inline into ISA-enabled search loops"
)]
#[inline(always)]
fn candidates(magnitude: f32, scale: f32, max_level: u16) -> Candidates {
    // (m − r)² − m² = r (r − 2m): no cancellation of the large squares.
    let (magnitude, scale) = (f64::from(magnitude), f64::from(scale));
    let candidate = |index: u32| {
        let reconstruction = f64::from(index) * 0.5;
        Candidate {
            level: ((index + 1) >> 1) as u16,
            distortion: (reconstruction * (reconstruction - 2. * magnitude) * scale) as i64,
        }
    };
    let nearest = 2. * magnitude - 1.5;
    if nearest < 0. {
        return Candidates {
            even: [None; 2],
            odd: [candidate(2), candidate(1)],
        };
    }
    // A float-to-integer `as` saturates; the clamp caps the level.
    let first = (nearest as u32).clamp(1, 2 * u32::from(max_level) - 4);
    let mut slots = [Candidate {
        level: 0,
        distortion: 0,
    }; 4];
    for index in first..first + 4 {
        slots[(index & 3) as usize] = candidate(index);
    }
    // Index 0 mod 4: Q0, even level; 2: Q0 odd; 3: Q1 even; 1: Q1 odd.
    Candidates {
        even: [Some(slots[0]), Some(slots[3])],
        odd: [slots[2], slots[1]],
    }
}

/// The cheapest steps of one position, into each state.
pub(super) type Decisions = [Decision; STATES];

/// Offer a step of `cost` with `level` from `from` into state `to`.
#[allow(
    clippy::inline_always,
    reason = "inline into ISA-enabled search loops"
)]
#[inline(always)]
pub(super) fn offer(decisions: &mut Decisions, to: usize, cost: i64, level: u16, from: i8) {
    let slot = &mut decisions[to];
    if cost < slot.cost {
        *slot = Decision { cost, level, from };
    }
}

/// What pricing a path's steps at one position reads of it.
pub(super) struct Head {
    pub(super) cost: i64,
    pub(super) budget: i16,
    pub(super) sig_ctx: u8,
    pub(super) level_ctx: u8,
    pub(super) group_bits: [i32; 2],
    pub(super) group_levels: u8,
    /// The position's template sum (a remainder's Rice parameter).
    pub(super) sum: u8,
    pub(super) rice: u8,
    pub(super) zero: u16,
}

/// Price the steps of path `path` (in `state`) at position `inside` of a
/// position of `kind`.
fn check(
    rates: &VvcDqRates,
    (path, state): (&Path, usize),
    (kind, inside): (VvcDqKind, usize),
    candidates: &Candidates,
    decisions: &mut Decisions,
) {
    let head = Head {
        cost: path.cost,
        budget: path.budget,
        sig_ctx: path.sig_ctx,
        level_ctx: path.level_ctx,
        group_bits: path.group_bits,
        group_levels: path.group_levels,
        sum: path.sums[inside],
        rice: path.rice,
        zero: path.zero,
    };
    check_head(rates, (&head, state), kind, candidates, decisions);
}

/// Price the steps of the path whose [`Head`] is `path` (in `state`) at a
/// position of `kind`.
#[allow(
    clippy::inline_always,
    reason = "inline into ISA-enabled search loops"
)]
#[inline(always)]
pub(super) fn check_head(
    rates: &VvcDqRates,
    (path, state): (&Head, usize),
    kind: VvcDqKind,
    candidates: &Candidates,
    decisions: &mut Decisions,
) {
    let quantiser = state >> 1;
    let from = state as i8;
    let mut options = [None; 2];
    options[0] = candidates.even[quantiser];
    options[1] = Some(candidates.odd[quantiser]);
    let start = path.cost;
    if path.budget >= REGULAR_BINS {
        let sig = &rates.sig[state.saturating_sub(1)][usize::from(path.sig_ctx)];
        let level_bits = &rates.level[usize::from(path.level_ctx)];
        let (coded, zero) = match kind {
            VvcDqKind::Inside => (sig[1], Some(sig[0])),
            VvcDqKind::GroupStart => (
                path.group_bits[1] + sig[1],
                Some(path.group_bits[1] + sig[0]),
            ),
            VvcDqKind::GroupEnd if path.group_levels > 0 => (sig[1], Some(sig[0])),
            // The group's other levels are zero: this one's significance is
            // inferred, and zero would leave the coded group empty.
            VvcDqKind::GroupEnd => (0, None),
        };
        if let Some(zero) = zero {
            offer(
                decisions,
                TRANSITIONS[state][0],
                start + i64::from(zero),
                0,
                from,
            );
        }
        for (parity, option) in options.into_iter().enumerate() {
            let Some(Candidate { level, distortion }) = option else {
                continue;
            };
            let mut bits = coded;
            if level < PASS_ONE_LIMIT {
                bits += level_bits[usize::from(level)];
            } else {
                let value = u32::from(level - PASS_ONE_LIMIT) >> 1;
                let rice = rice_parameter(path.sum, PASS_ONE_LIMIT as u8);
                bits += level_bits[4 + usize::from(level & 1)] + remainder(rates, value, rice);
            }
            offer(
                decisions,
                TRANSITIONS[state][parity],
                start + distortion + i64::from(bits),
                level,
                from,
            );
        }
    } else {
        // Bypass (`dec_abs_level` around `ZeroPos`); a group's flag is
        // still context coded.
        let flag = if kind == VvcDqKind::GroupStart {
            path.group_bits[1]
        } else {
            0
        };
        let bypass = |level: u16| {
            let value = if level == 0 {
                path.zero
            } else if level <= path.zero {
                level - 1
            } else {
                level
            };
            let sign = if level > 0 { VVC_DQ_BIT } else { 0 };
            i64::from(flag + sign + remainder(rates, u32::from(value), path.rice))
        };
        offer(decisions, TRANSITIONS[state][0], start + bypass(0), 0, from);
        for (parity, option) in options.into_iter().enumerate() {
            if let Some(Candidate { level, distortion }) = option {
                let cost = start + distortion + bypass(level);
                offer(decisions, TRANSITIONS[state][parity], cost, level, from);
            }
        }
    }
}

/// Price a path that starts at this position (its last level: inferred
/// significance, the level contexts' first set, a zero template), from
/// state 0, at `last_bits` for its coordinates.
#[allow(
    clippy::inline_always,
    reason = "inline into ISA-enabled search loops"
)]
#[inline(always)]
pub(super) fn check_start(
    rates: &VvcDqRates,
    last_bits: i32,
    candidates: &Candidates,
    decisions: &mut Decisions,
) {
    let level_bits = &rates.level[0];
    let options = [candidates.even[0], Some(candidates.odd[0])];
    for (parity, option) in options.into_iter().enumerate() {
        let Some(Candidate { level, distortion }) = option else {
            continue;
        };
        let bits = if level < PASS_ONE_LIMIT {
            level_bits[usize::from(level)]
        } else {
            let value = u32::from(level - PASS_ONE_LIMIT) >> 1;
            level_bits[4 + usize::from(level & 1)] + remainder(rates, value, 0)
        };
        let cost = distortion + i64::from(last_bits + bits);
        offer(decisions, TRANSITIONS[0][parity], cost, level, START);
    }
}

/// The search's mutable state over one block.
struct Search<'a> {
    block: &'a VvcDqBlock<'a>,
    rates: &'a VvcDqRates,
    /// The paths after the previous position, after this one, and at the
    /// current group's entry (its skip alternatives).
    prev: [Path; STATES],
    curr: [Path; STATES],
    skip: [Path; STATES],
    /// The buffers' generation the current group's ends write (0 or 1).
    generation: usize,
}

impl Search<'_> {
    /// Each path's state after `decisions` at `position` (scan index `sp`,
    /// not the last position visited).
    fn update(
        &mut self,
        sp: usize,
        decisions: &Decisions,
        buffers: &mut [[u8; VVC_DQ_MAX_POSITIONS + super::VVC_DQ_MAX_GROUPS]],
    ) {
        let position = &self.block.positions[sp];
        let inside = usize::from(position.inside);
        let group_end = inside == 0;
        if group_end {
            self.generation ^= 1;
        }
        for (state, decision) in decisions.iter().enumerate() {
            let path = match decision.from {
                NONE => Path::DEAD,
                from => self.next_path(position, decision, from),
            };
            self.curr[state] = path;
            if group_end && path.alive() {
                self.end_group(sp, state, buffers);
            }
            if self.curr[state].alive() {
                self.set_next_rates(state, position);
            }
        }
    }

    /// The path into `state` taking `decision` (from `from`) at `position`.
    fn next_path(&self, position: &VvcDqPosition, decision: &Decision, from: i8) -> Path {
        let inside = usize::from(position.inside);
        let level = decision.level;
        let first_pass_bins = if level < 2 { level as i16 } else { 3 };
        let mut path = if from == START {
            let mut path = Path::DEAD;
            path.budget = self.block.budget - first_pass_bins;
            path.group_levels = 1;
            path
        } else if from >= SKIP {
            let mut path = self.skip[(from - SKIP) as usize];
            path.levels = [0; VVC_DQ_GROUP];
            path.group_levels = 0;
            path
        } else {
            let previous = &self.prev[from as usize];
            let mut path = *previous;
            if previous.budget >= REGULAR_BINS {
                let inferred = position.kind == VvcDqKind::GroupEnd && previous.group_levels == 0;
                path.budget -= i16::from(!inferred) + first_pass_bins;
            }
            path.group_levels += u8::from(level > 0);
            path
        };
        path.cost = decision.cost;
        if level > 0 {
            path.levels[inside] = stored(level);
            let contribution = 32 + pass_one(level);
            let whole = level.min(u16::from(u8::MAX)) as u8;
            for &dependent in &position.dependents[..usize::from(position.dependent_count)] {
                let dependent = usize::from(dependent);
                path.template[dependent] += contribution;
                path.sums[dependent] = path.sums[dependent].saturating_add(whole);
            }
        }
        path
    }

    /// Close the group ending at scan index `sp` for the path in `state`:
    /// its levels into the generation's buffer for `state` (with the span
    /// of earlier groups' levels later templates read), the group's coded
    /// flag, and the next group's flag prices and templates.
    fn end_group(
        &mut self,
        sp: usize,
        state: usize,
        buffers: &mut [[u8; VVC_DQ_MAX_POSITIONS + super::VVC_DQ_MAX_GROUPS]],
    ) {
        let positions = self.block.positions;
        let reach = usize::from(positions[sp - 1].reach);
        let groups = self.block.groups;
        let target = self.generation * STATES + state;
        let path = &mut self.curr[state];
        if let Some(source) = path.buffer {
            let (source, target) = pair(buffers, usize::from(source), target);
            target[sp..sp + reach].copy_from_slice(&source[sp..sp + reach]);
            target[FLAGS..FLAGS + groups].copy_from_slice(&source[FLAGS..FLAGS + groups]);
        } else {
            let target = &mut buffers[target];
            target[sp..sp + reach].fill(0);
            target[FLAGS..FLAGS + groups].fill(0);
        }
        let buffer = &mut buffers[target];
        buffer[sp..sp + VVC_DQ_GROUP].copy_from_slice(&path.levels);
        buffer[FLAGS + usize::from(positions[sp].group)] = u8::from(path.group_levels > 0);
        // The next group's `sb_coded_flag` context: its right or lower
        // neighbour coded.
        let next = &positions[sp];
        let coded = |group: u8| group != NO_GROUP && buffer[FLAGS + usize::from(group)] != 0;
        let neighbours = coded(next.next_group_right) || coded(next.next_group_below);
        let diagonal = next.next_group_right != NO_GROUP
            && next.next_group_below != NO_GROUP
            && buffer[FLAGS + usize::from(next.next_group_below) + 1] != 0;
        path.group_bits = self.rates.group[usize::from(neighbours)];
        path.levels = [0; VVC_DQ_GROUP];
        path.template = [0; VVC_DQ_GROUP];
        path.sums = [0; VVC_DQ_GROUP];
        path.group_levels = 0;
        path.buffer = Some(target as u8);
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
                path.template[i] = (count << 5) | first_pass;
                path.sums[i] = sum.min(127) as u8;
            }
        }
    }

    /// The prices of the position after `position` for the path in `state`,
    /// from its template.
    fn set_next_rates(&mut self, state: usize, position: &VvcDqPosition) {
        let path = &mut self.curr[state];
        let inside = usize::from(position.next_inside);
        let template = path.template[inside];
        if path.budget >= REGULAR_BINS {
            let first_pass = template & 31;
            let count = template >> 5;
            path.sig_ctx = position.next_sig_offset + ((first_pass + 1) >> 1).min(3);
            path.level_ctx = position.next_level_offset + (first_pass - count).min(4);
        } else {
            path.rice = rice_parameter(path.sums[inside], 0);
            path.zero = (if state < 2 { 1 } else { 2 }) << path.rice;
        }
    }
}

/// Two distinct buffers, one to read and one to write.
pub(super) fn pair<T>(buffers: &mut [T], source: usize, target: usize) -> (&T, &mut T) {
    assert_ne!(source, target, "a group end writes the other generation");
    if source < target {
        let (low, high) = buffers.split_at_mut(target);
        (&low[source], &mut high[0])
    } else {
        let (low, high) = buffers.split_at_mut(source);
        (&high[0], &mut low[target])
    }
}

/// [`crate::Dsp::vvc_dep_quant`] in scalar code.
///
/// # Panics
/// As [`crate::Dsp::vvc_dep_quant`].
pub fn vvc_dep_quant_scalar(
    block: &VvcDqBlock<'_>,
    rates: &VvcDqRates,
    scratch: &mut VvcDqScratch,
    levels: &mut [u16],
) -> Option<i64> {
    let VvcDqScratch {
        trellis, buffers, ..
    } = scratch;
    let mut search = Search {
        block,
        rates,
        prev: [Path::DEAD; STATES],
        curr: [Path::DEAD; STATES],
        skip: [Path::DEAD; STATES],
        generation: 0,
    };
    let mut final_costs = [Decision::NONE.cost; STATES];
    for sp in (0..=block.first).rev() {
        let position = &block.positions[sp];
        std::mem::swap(&mut search.prev, &mut search.curr);
        let magnitude = block.magnitudes[usize::from(position.raster)];
        let candidates = candidates(magnitude, block.distortion_scale, block.max_level);
        let mut decisions = [Decision::NONE; STATES];
        let inside = usize::from(position.inside);
        for (state, path) in search.prev.iter().enumerate() {
            if path.alive() {
                check(
                    rates,
                    (path, state),
                    (position.kind, inside),
                    &candidates,
                    &mut decisions,
                );
            }
        }
        let last_bits =
            rates.last_x[usize::from(position.x)] + rates.last_y[usize::from(position.y)];
        check_start(rates, last_bits, &candidates, &mut decisions);
        if position.kind == VvcDqKind::GroupEnd {
            for (state, skipped) in search.skip.iter().enumerate() {
                if skipped.alive() {
                    let cost = skipped.cost + i64::from(skipped.group_bits[0]);
                    offer(&mut decisions, state, cost, 0, SKIP + state as i8);
                }
            }
        }
        let steps = decisions.map(Decision::step);
        trellis[sp][..STATES].copy_from_slice(&steps);
        if sp > 0 {
            search.update(sp, &decisions, buffers);
            if inside == 0 {
                trellis[sp][STATES..].copy_from_slice(&steps);
            }
            if position.kind == VvcDqKind::GroupStart {
                std::mem::swap(&mut search.prev, &mut search.skip);
            }
        } else {
            final_costs = decisions.map(|d| d.cost);
        }
    }
    backtrack(block, trellis, final_costs, levels)
}

/// The levels of the cheapest final path into `levels`; its cost, or
/// `None` when the all-zero block is cheaper.
pub(super) fn backtrack(
    block: &VvcDqBlock<'_>,
    trellis: &[[Step; 8]],
    final_costs: [i64; STATES],
    levels: &mut [u16],
) -> Option<i64> {
    levels[..block.positions.len()].fill(0);
    let (mut from, cost) = final_costs
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, c)| c < 0)
        .min_by_key(|&(_, c)| c)
        .map(|(state, c)| (state as i8, c))?;
    for (sp, row) in trellis.iter().enumerate() {
        let decision = row[from as usize];
        levels[usize::from(block.positions[sp].raster)] = decision.level;
        if decision.from == START {
            return Some(cost);
        }
        debug_assert_ne!(decision.from, NONE, "a chosen path reaches its start");
        from = decision.from;
    }
    unreachable!("every path starts at a last position")
}

const _: () = assert!(VVC_DQ_RICE_VALUES == 32);
