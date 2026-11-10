//! Trellis-coded quantisation (TCQ) of luma levels: the decoder's state
//! machine and dequantiser, and the encoder's 8-state Viterbi search.
//!
//! In a TCQ frame every lossy luma transform (all our types are of the 2D
//! class) codes its levels with two interleaved scalar quantizers. A state
//! machine walks the coefficients in coding order (reverse scan, from the
//! last nonzero one): states 0, 1, 4 and 5 use Q0, whose reconstructions
//! are the even multiples of half a step, states 2, 3, 6 and 7 use Q1, the
//! odd ones (and zero); each level's parity picks the next state. The union
//! is a grid of half steps, while each coefficient pays for a level of the
//! full step. The current quantizer also selects the luma base models
//! (`coeff_base*_cdf[..][q_i]`), and high-range remainders count in steps
//! of two from one level earlier, so a level's parity is always coded with
//! its base and low-range part.
//!
//! Reimplemented from AVM v1.0.0 `av2/common/quant_common.c`
//! (`tcq_init_state`, `tcq_next_state`, `tcq_quant`), `quant_common.h`
//! (`tcq_enable`) and `av2/decoder/decodetxb.c` (`read_high_range`, the
//! TCQ dequantisation in `av2_read_coeffs_txb`); see `THIRD_PARTY.md`.

use nc_encoder::CoeffRateModel;

use super::TxSize;
use super::levels;
use super::trellis::{CodedBlock, ContextState, CostCache, RateModel, TcqContext};
use crate::entropy::Writer;
use crate::transform::{self, Qindices};

/// States of the 8-state machine (AVM `TCQ_MAX_STATES`).
pub(crate) const STATES: usize = 8;
/// The state a block's first coded level (its last nonzero one) starts in.
pub(crate) const INITIAL_STATE: u8 = 0;
/// AVM `next_state_lut_8st`: the state after a level of even and odd parity.
const NEXT_STATE: [[u8; 2]; STATES] = [
    [0, 4],
    [4, 0],
    [1, 5],
    [5, 1],
    [6, 2],
    [2, 6],
    [7, 3],
    [3, 7],
];

/// The state after coding a level of magnitude `level` in `state`.
#[must_use]
pub(crate) const fn next_state(state: u8, level: u32) -> u8 {
    NEXT_STATE[state as usize][(level & 1) as usize]
}

/// Whether `state` quantizes with Q1 (AVM `tcq_quant`: `state & 2`), which
/// also selects the second set of luma base models.
#[must_use]
pub(crate) const fn upper(state: u8) -> bool {
    state & 2 != 0
}

/// The reconstruction index of a level in half steps: `2 · level` under Q0,
/// `2 · level − 1` under Q1 (zero stays zero).
#[must_use]
pub(crate) const fn half_steps(level: u32, upper: bool) -> u32 {
    (2 * level).saturating_sub(upper as u32)
}

/// Dequantize the levels of a TCQ transform in place of
/// [`transform::dequantize`]: walking the coefficients in coding order, each
/// nonzero level's half-step index times the quantizer's step, masked to 24
/// bits as AVM does, rounded from Q3 and shifted one bit more than a plain
/// level. `eob` is the levels' end of block. The caller has checked the
/// 20-bit level limit.
pub(crate) fn dequantize(
    size: TxSize,
    (levels, eob): (&[i32], usize),
    qindex: Qindices,
    out: &mut [i32],
) {
    out[..size.coded_len()].fill(0);
    let mut state = INITIAL_STATE;
    for at in levels::scan_positions(size)[..eob].iter().rev() {
        let pos = at.pos();
        let level = levels[pos];
        let magnitude = level.unsigned_abs();
        if magnitude != 0 {
            let index = half_steps(magnitude, upper(state));
            let value = transform::dequantized_half_steps(size, qindex.at(pos), index);
            out[pos] = transform::clamp_coefficient(value * level.signum());
        }
        state = next_state(state, magnitude);
    }
}

/// The low part a TCQ level codes before its high-range remainder: from one
/// below `saturation` the remainder counts pairs, so the low part keeps the
/// level's parity (AVM `read_high_range` with `tcq_mode`).
#[must_use]
pub(crate) const fn low_part(level: u32, saturation: u32) -> u32 {
    let start = saturation - 1;
    if level < start {
        level
    } else {
        start + ((level - start) & 1)
    }
}

/// Whether a TCQ low part `coded` is followed by a high-range remainder.
#[must_use]
pub(crate) const fn has_remainder(coded: u32, saturation: u32) -> bool {
    coded + 1 >= saturation
}

/// The change in squared coefficient error when a TCQ transform's
/// `coefficients` (forward transform, coded area) are coded as `levels`
/// (end of block `eob`) instead of all zero, as
/// [`transform::coefficient_error_change`] forms it for plain levels.
#[must_use]
pub(crate) fn error_change(
    size: TxSize,
    (levels, eob): (&[i32], usize),
    qindex: Qindices,
    coefficients: &[i32],
) -> i64 {
    let mut state = INITIAL_STATE;
    let mut total = 0;
    for at in levels::scan_positions(size)[..eob].iter().rev() {
        let pos = at.pos();
        let magnitude = levels[pos].unsigned_abs();
        if magnitude != 0 {
            let index = half_steps(magnitude, upper(state));
            let value = transform::dequantized_half_steps(size, qindex.at(pos), index);
            let dequantized = i64::from(transform::clamp_coefficient(value * levels[pos].signum()));
            total += dequantized * (dequantized - 2 * i64::from(coefficients[pos]));
        }
        state = next_state(state, magnitude);
    }
    total
}

/// Largest candidate levels per quantizer and coefficient: the two around
/// the coefficient and zero.
const MAX_CANDIDATES: usize = 3;
/// Nearest levels up to this one still have zero as a candidate (as the
/// shared trellis's `ZERO_CANDIDATE_MAX_LEVEL`).
const ZERO_CANDIDATE_MAX_LEVEL: u32 = 1;
/// Marks a path that starts at its own position (the block's last level).
const NO_PARENT: u32 = u32::MAX;

/// The levels one quantizer may give a coefficient, with their squared
/// error (sample SSE units).
#[derive(Debug, Clone, Copy, Default)]
struct Candidates {
    levels: [u32; MAX_CANDIDATES],
    distortion: [f32; MAX_CANDIDATES],
    count: usize,
}

impl Candidates {
    /// The levels of quantizer `upper` around `magnitude`: the one whose
    /// reconstruction lies at or below it, the next, and zero for small
    /// ones. `step` is the reconstruction of one plain level and
    /// `distortion(level)` prices each.
    fn new(magnitude: u32, step: i32, upper: bool, distortion: impl Fn(u32) -> f32) -> Self {
        // Q0 reconstructs L·step, Q1 (L − ½)·step: the level at or below
        // the magnitude is ⌊(2m + step·[Q1]) / 2step⌋.
        let step = u64::from(step.max(1).unsigned_abs());
        let below = ((2 * u64::from(magnitude) + step * u64::from(upper)) / (2 * step))
            .min(u64::from(super::MAX_LEVEL - 1)) as u32;
        let mut out = Self::default();
        let mut push = |level: u32| {
            if !out.levels[..out.count].contains(&level) {
                out.levels[out.count] = level;
                out.distortion[out.count] = distortion(level);
                out.count += 1;
            }
        };
        push(below);
        push(below + 1);
        if below <= ZERO_CANDIDATE_MAX_LEVEL {
            push(0);
        }
        out
    }

    /// Drop the zero candidate (a block's last level is nonzero).
    fn retain_nonzero(&mut self) {
        let mut kept = 0;
        for i in 0..self.count {
            if self.levels[i] != 0 {
                self.levels[kept] = self.levels[i];
                self.distortion[kept] = self.distortion[i];
                kept += 1;
            }
        }
        self.count = kept;
    }

    fn iter(&self) -> impl Iterator<Item = (u32, f32)> + '_ {
        self.levels[..self.count]
            .iter()
            .copied()
            .zip(self.distortion[..self.count].iter().copied())
    }
}

/// Distinct contexts one position prices at most: one per state and
/// quantizer, plus the tail's.
const PRICED_PER_POSITION: usize = STATES + 1;

/// The tile's models as they stand, in each path's exact coefficient
/// contexts ([`RateModel::tcq_level_rates`]). Paths into different states
/// often read the same neighbour levels, so each position prices each
/// distinct (context, quantizer) once.
struct ModelRate<'a> {
    model: RateModel<'a>,
    /// The scan index the cache belongs to.
    index: usize,
    priced: Vec<(TcqContext, bool, [f32; MAX_CANDIDATES])>,
}

impl<'a> ModelRate<'a> {
    fn new(model: RateModel<'a>) -> Self {
        Self {
            model,
            index: usize::MAX,
            priced: Vec::with_capacity(PRICED_PER_POSITION),
        }
    }
}

impl ModelRate<'_> {
    fn initial(&self) -> ContextState {
        self.model.initial_state()
    }

    fn end_bits(&mut self, index: usize) -> f32 {
        self.model.eob_rate(index)
    }

    fn level_bits(
        &mut self,
        state: &ContextState,
        (index, upper): (usize, bool),
        levels: &[u32],
        bits: &mut [f32],
    ) {
        // The candidates of a quantizer are the same for every path at a
        // position, so the context and quantizer identify the prices.
        if self.index != index {
            self.index = index;
            self.priced.clear();
        }
        let context = self.model.tcq_context(state, index);
        let count = levels.len();
        if let Some((_, _, cached)) = self
            .priced
            .iter()
            .find(|(c, u, _)| *c == context && *u == upper)
        {
            bits[..count].copy_from_slice(&cached[..count]);
            return;
        }
        let mut priced = [0.0; MAX_CANDIDATES];
        self.model
            .tcq_level_rates(context, (index, upper), levels, &mut priced[..count]);
        bits[..count].copy_from_slice(&priced[..count]);
        self.priced.push((context, upper, priced));
    }

    fn advance(&self, context: &mut ContextState, index: usize, level: u32) {
        self.model.advance(context, index, level);
    }

    fn empty_bits(&mut self) -> f32 {
        self.model.empty_rate()
    }
}

/// One survivor of the search: the cheapest path into a TCQ state, its
/// coefficient contexts and its latest decision.
#[derive(Debug, Clone, Copy)]
struct Node {
    cost: f64,
    context: ContextState,
    step: u32,
}

/// One decided level and the decision before it (towards the last level).
#[derive(Debug, Clone, Copy)]
struct Step {
    parent: u32,
    level: u32,
}

/// One coefficient of the search: each quantizer's candidates and the
/// coefficient's magnitude.
#[derive(Debug, Clone, Copy)]
struct Position {
    candidates: [Candidates; 2],
    magnitude: u32,
    /// Whether the coefficient may be the block's last level: at least
    /// half a step (Q0's nearest level is nonzero).
    may_end: bool,
}

/// The TCQ search of one transform: a Viterbi over the eight states (paths
/// into the same state are priced alike from then on, except for their
/// coefficient contexts, of which the cheaper path's are kept, as in VVC's
/// dependent-quantisation search), with a separate all-zero tail from
/// which any position may become the last coded level.
#[derive(Debug, Default)]
pub(crate) struct TcqQuantizer {
    steps: Vec<Step>,
    costs: CostCache,
    positions: Vec<Position>,
}

impl TcqQuantizer {
    /// Choose the TCQ levels of `block` from its forward `coefficients`
    /// (coded region, raster): squared error plus `lambda` (sample SSE per
    /// bit) times their rate through `writer` as it stands, in each path's
    /// exact contexts. On entry
    /// `levels` holds the plain quantiser's levels, whose end of block
    /// `eob` bounds the search (as the plain trellis's); on return the
    /// chosen levels, and the result is their end of block.
    pub(crate) fn quantize(
        &mut self,
        writer: &mut Writer,
        block: CodedBlock,
        lambda: f32,
        coefficients: &[i32],
        (levels, eob): (&mut [i32], usize),
    ) -> usize {
        let (tx, steps) = (block.tx, block.steps);
        let scan = &levels::scan_positions(tx)[..eob];
        let error_scale = transform::coefficient_error_scale(tx);
        self.positions.clear();
        self.positions.extend(scan.iter().map(|at| {
            let pos = at.pos();
            let magnitude = coefficients[pos].unsigned_abs();
            let qindex = steps.at(pos);
            let distortion = |upper: bool| {
                move |level: u32| {
                    let rebuilt =
                        transform::dequantized_half_steps(tx, qindex, half_steps(level, upper));
                    let error = f64::from(magnitude) - f64::from(rebuilt);
                    (error * error * error_scale) as f32
                }
            };
            let step = transform::dequantized_magnitude(tx, qindex, 1);
            Position {
                candidates: [false, true]
                    .map(|upper| Candidates::new(magnitude, step, upper, distortion(upper))),
                magnitude,
                may_end: 2 * magnitude >= step.unsigned_abs(),
            }
        }));
        levels[..tx.coded_len()].fill(0);
        let model = RateModel::new(writer, &mut self.costs, block, coefficients[0] < 0);
        let best = search(
            &self.positions,
            &mut self.steps,
            ModelRate::new(model),
            (f64::from(lambda), error_scale),
        );
        let Some(mut step) = best else {
            return 0;
        };
        let mut index = 0;
        loop {
            let Step { parent, level } = self.steps[step as usize];
            let pos = scan[index].pos();
            let magnitude = level as i32;
            levels[pos] = if coefficients[pos] < 0 {
                -magnitude
            } else {
                magnitude
            };
            if parent == NO_PARENT {
                return index + 1;
            }
            step = parent;
            index += 1;
        }
    }
}

/// The Viterbi pass over `positions`, recording decisions in `steps`: the
/// best path's final step (at scan index 0), or `None` when coding no level
/// is cheapest.
fn search(
    positions: &[Position],
    steps: &mut Vec<Step>,
    mut pricing: ModelRate<'_>,
    (lambda, error_scale): (f64, f64),
) -> Option<u32> {
    let initial = pricing.initial();
    steps.clear();
    let mut nodes: [Option<Node>; STATES] = [None; STATES];
    let mut next_nodes: [Option<Node>; STATES] = [None; STATES];
    let mut tail = 0.0_f64;
    let mut rates = [0.0_f32; MAX_CANDIDATES];
    for (index, position) in positions.iter().enumerate().rev() {
        // (cost, parent state or the tail, level) into each next state.
        let mut best: [Option<(f64, Option<usize>, u32)>; STATES] = [None; STATES];
        let mut relax = |next: u8, cost: f64, from: Option<usize>, level: u32| {
            let slot = &mut best[usize::from(next)];
            if slot.is_none_or(|(c, _, _)| cost < c) {
                *slot = Some((cost, from, level));
            }
        };
        for (state, node) in nodes.iter().enumerate() {
            let Some(node) = node else { continue };
            let quantizer = upper(state as u8);
            let candidates = &position.candidates[usize::from(quantizer)];
            let count = candidates.count;
            pricing.level_bits(
                &node.context,
                (index, quantizer),
                &candidates.levels[..count],
                &mut rates[..count],
            );
            for ((level, distortion), &rate) in candidates.iter().zip(&rates) {
                let cost = node.cost + f64::from(distortion) + lambda * f64::from(rate);
                relax(next_state(state as u8, level), cost, Some(state), level);
            }
        }
        // A new last level starts in the initial (Q0) state.
        let mut first = position.candidates[usize::from(upper(INITIAL_STATE))];
        first.retain_nonzero();
        if position.may_end && first.count > 0 {
            let end = f64::from(pricing.end_bits(index));
            let count = first.count;
            pricing.level_bits(
                &initial,
                (index, false),
                &first.levels[..count],
                &mut rates[..count],
            );
            for ((level, distortion), &rate) in first.iter().zip(&rates) {
                let cost = tail + f64::from(distortion) + lambda * (end + f64::from(rate));
                relax(next_state(INITIAL_STATE, level), cost, None, level);
            }
        }
        let magnitude = f64::from(position.magnitude);
        tail += magnitude * magnitude * error_scale;
        for (next, choice) in best.iter().enumerate() {
            next_nodes[next] = choice.map(|(cost, from, level)| {
                let (mut context, parent) = match from {
                    Some(state) => {
                        let node = nodes[state].as_ref().expect("relaxed from a live node");
                        (node.context, node.step)
                    }
                    None => (initial, NO_PARENT),
                };
                pricing.advance(&mut context, index, level);
                steps.push(Step { parent, level });
                Node {
                    cost,
                    context,
                    step: steps.len() as u32 - 1,
                }
            });
        }
        std::mem::swap(&mut nodes, &mut next_nodes);
    }
    let empty = tail + lambda * f64::from(pricing.empty_bits());
    let best = nodes
        .iter()
        .flatten()
        .min_by(|a, b| a.cost.total_cmp(&b.cost))?;
    (best.cost < empty).then_some(best.step)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_follow_avm_and_split_into_two_quantizers() {
        // Both successors of a state use the same quantizer; four states
        // use each.
        for state in 0..STATES as u8 {
            assert_eq!(upper(next_state(state, 0)), upper(next_state(state, 1)));
        }
        assert_eq!((0..STATES as u8).filter(|&s| upper(s)).count(), STATES / 2);
        assert_eq!(next_state(0, 3), 4);
        assert_eq!(next_state(6, 2), 7);
        assert!(!upper(INITIAL_STATE));
    }

    #[test]
    fn low_parts_keep_parity_from_one_below_saturation() {
        let saturation = 6;
        for level in 0..40 {
            let low = low_part(level, saturation);
            assert!(low <= saturation);
            assert_eq!(low & 1, level & 1);
            if has_remainder(low, saturation) {
                assert_eq!((level - low) % 2, 0);
            } else {
                assert_eq!(low, level);
            }
        }
    }

    #[test]
    fn upper_quantizer_reconstructs_odd_half_steps() {
        assert_eq!(half_steps(0, true), 0);
        assert_eq!(half_steps(1, true), 1);
        assert_eq!(half_steps(3, false), 6);
    }
}
