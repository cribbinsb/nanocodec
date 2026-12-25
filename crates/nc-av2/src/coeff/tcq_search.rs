//! The encoder's trellis-coded quantisation (TCQ) search: a Viterbi over
//! the eight states of [`super::tcq`]'s machine that chooses a luma
//! transform's levels by squared error plus λ times their rate.
//!
//! Each state quantizes with Q0 or Q1, and a level's parity picks the next
//! state, so at a position a path needs only the cheapest level of each
//! parity ([`Arrivals`]). That depends on the quantizer and the path's
//! coefficient context alone: the eight paths read one to three distinct
//! contexts at a position, and each is priced once ([`ArrivalMemo`]).

use std::ops::BitOrAssign;

use nc_encoder::CoeffRateModel;

use super::levels::{self, CONTEXT_LEVEL_CAP, MAX_LUMA_BASE_MAGNITUDE, ScanPosition};
use super::models::BaseFamily;
use super::tcq::{INITIAL_STATE, NEXT_STATE, STATES, half_steps, rebuild, upper};
use super::trellis::{
    CodedBlock, CostCache, DIAGONAL_SLOTS, RateModel, STATE_DIAGONALS, TcqSymbols,
};
use super::{MAX_LEVEL, PLANE_Y, TxSize};
use crate::entropy::Writer;
use crate::transform::{self, HalfStepDequantizer, Qindices};

/// Largest candidate levels per quantizer and coefficient: the two around
/// the coefficient and zero.
pub(super) const MAX_CANDIDATES: usize = 3;
/// Nearest levels up to this one still have zero as a candidate (as the
/// shared trellis's `ZERO_CANDIDATE_MAX_LEVEL`).
const ZERO_CANDIDATE_MAX_LEVEL: u32 = 1;

/// How one transform's TCQ search weighs and prunes its paths.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TcqSearch {
    /// Sample SSE per bit.
    pub lambda: f32,
    /// Paths whose cost trails the position's cheapest path by more than
    /// this many bits (times λ) are dropped (`av2.tcq_prune_bits`), or
    /// `None` to keep every state's.
    pub prune_bits: Option<f32>,
}

/// The reconstruction at one coefficient's quantizer.
#[derive(Debug, Clone, Copy)]
struct Steps {
    halves: HalfStepDequantizer,
    /// The reconstruction of one plain level, at least one.
    step: u32,
}

impl Steps {
    fn new(tx: TxSize, qindex: u8, qm: Option<&[u8]>, pos: usize) -> Self {
        let step = match qm {
            Some(weights) => transform::dequantized_magnitude_with_qm(tx, qindex, 1, weights[pos]),
            None => transform::dequantized_magnitude(tx, qindex, 1),
        };
        Self {
            halves: rebuild(tx, qindex, qm, pos),
            step: step.max(1).unsigned_abs(),
        }
    }
}

/// The levels one quantizer may give a coefficient, with their squared
/// error (sample SSE units).
#[derive(Debug, Clone, Copy, Default)]
struct Candidates {
    levels: [u32; MAX_CANDIDATES],
    distortion: [f64; MAX_CANDIDATES],
    count: usize,
}

impl Candidates {
    /// The levels of quantizer `upper` around `magnitude`: `below`, whose
    /// reconstruction lies at or below it, the next, and zero for small
    /// ones.
    #[inline]
    fn new(magnitude: u32, below: u32, upper: bool, steps: Steps, error_scale: f64) -> Self {
        let below = below.min(MAX_LEVEL - 1);
        // The two around the magnitude, then zero when it is not one of
        // them already.
        let levels = [below, below + 1, 0];
        let count = if (1..=ZERO_CANDIDATE_MAX_LEVEL).contains(&below) {
            3
        } else {
            2
        };
        Self {
            levels,
            distortion: levels.map(|level| {
                let rebuilt = steps.halves.magnitude(half_steps(level, upper));
                let error = f64::from(magnitude as i32 - rebuilt);
                // The search adds costs in f64, but a level's error has
                // f32 precision, as the shared trellis's.
                f64::from((error * error * error_scale) as f32)
            }),
            count,
        }
    }

    /// Both quantizers' candidates for a coefficient of `magnitude`.
    #[inline]
    fn both(magnitude: u32, steps: Steps, error_scale: f64) -> [Self; 2] {
        // Q0 reconstructs L·step and Q1 (L − ½)·step: the level at or
        // below the magnitude is ⌊m / step⌋ and ⌊m / step + ½⌋.
        let whole = magnitude / steps.step;
        let rounds_up = 2 * (magnitude % steps.step) >= steps.step;
        [
            Self::new(magnitude, whole, false, steps, error_scale),
            Self::new(
                magnitude,
                whole + u32::from(rounds_up),
                true,
                steps,
                error_scale,
            ),
        ]
    }

    /// The candidates without zero (a block's last level is nonzero).
    fn nonzero(self) -> Self {
        let mut kept = Self::default();
        for (&level, &distortion) in self.levels[..self.count].iter().zip(&self.distortion) {
            if level != 0 {
                kept.levels[kept.count] = level;
                kept.distortion[kept.count] = distortion;
                kept.count += 1;
            }
        }
        kept
    }

    fn levels(&self) -> &[u32] {
        &self.levels[..self.count]
    }

    /// The cheapest candidate of each parity at these rates.
    #[inline]
    fn arrivals(&self, rates: [f32; MAX_CANDIDATES], lambda: f64) -> Arrivals {
        let mut best = [Arrival::NONE; 2];
        for ((&level, &distortion), rate) in self.levels().iter().zip(&self.distortion).zip(rates) {
            let cost = distortion + lambda * f64::from(rate);
            let slot = &mut best[(level & 1) as usize];
            if cost < slot.cost {
                *slot = Arrival { cost, level };
            }
        }
        best
    }
}

/// A level and what coding it adds to a path's cost.
#[derive(Debug, Clone, Copy)]
struct Arrival {
    cost: f64,
    level: u32,
}

impl Arrival {
    const NONE: Self = Self {
        cost: f64::INFINITY,
        level: 0,
    };
}

/// The cheapest even and odd level of a position in one context.
type Arrivals = [Arrival; 2];

/// The arrivals priced at the current position, by quantizer and base
/// magnitude ([`levels::packed_luma_base_magnitude`]).
#[derive(Debug)]
struct ArrivalMemo {
    /// The entries priced at this position, one bit each.
    priced: [u16; 2],
    entries: [[Arrivals; MAX_LUMA_BASE_MAGNITUDE + 1]; 2],
}

impl ArrivalMemo {
    const fn new() -> Self {
        Self {
            priced: [0; 2],
            entries: [[[Arrival::NONE; 2]; MAX_LUMA_BASE_MAGNITUDE + 1]; 2],
        }
    }

    /// Move to the next position, making every entry stale.
    #[inline]
    fn advance(&mut self) {
        self.priced = [0; 2];
    }

    /// The arrivals of `quantizer` at base magnitude `key`, priced by
    /// `price` on first use at this position.
    #[inline]
    fn get(
        &mut self,
        (quantizer, key): (usize, usize),
        price: impl FnOnce() -> Arrivals,
    ) -> &Arrivals {
        let entry = &mut self.entries[quantizer][key];
        if self.priced[quantizer] & (1 << key) == 0 {
            self.priced[quantizer] |= 1 << key;
            *entry = price();
        }
        entry
    }
}

/// The levels of one anti-diagonal on a path, saturated and packed as
/// nibbles by row.
trait PackedDiagonal: Copy + BitOrAssign {
    const EMPTY: Self;

    /// `level` (saturated) at the row whose nibble starts at bit `shift`.
    fn nibble(level: u32, shift: u32) -> Self;

    /// The low nibbles from the one at bit `shift` on.
    fn window(self, shift: u32) -> u32;
}

macro_rules! packed_diagonal {
    ($word:ty) => {
        impl PackedDiagonal for $word {
            const EMPTY: Self = 0;

            #[inline]
            fn nibble(level: u32, shift: u32) -> Self {
                Self::from(level.min(CONTEXT_LEVEL_CAP)) << shift
            }

            #[inline]
            fn window(self, shift: u32) -> u32 {
                (self >> shift) as u32
            }
        }
    };
}

packed_diagonal!(u64);
packed_diagonal!(u128);

/// Bits a level takes in a [`PackedDiagonal`].
const NIBBLE_BITS: usize = 4;
/// Rows a `u64` holds. A row is at most its diagonal, so it serves every
/// search that ends before this diagonal, most of them.
const NARROW_ROWS: usize = u64::BITS as usize / NIBBLE_BITS;

/// A path's coefficient contexts: the diagonal being coded and the two its
/// contexts read, in the slots [`DIAGONAL_SLOTS`] gives them.
type PathLevels<W> = [W; STATE_DIAGONALS];

/// The survivors of the search at one position: per TCQ state the cost of
/// the cheapest path into it (infinite for none) and its contexts.
#[derive(Debug, Clone, Copy)]
struct Survivors<W> {
    cost: [f64; STATES],
    levels: [PathLevels<W>; STATES],
}

/// The best way found so far into one state: its cost, the state it
/// leaves (or [`FROM_TAIL`]) and its level.
#[derive(Debug, Clone, Copy)]
struct Choice {
    cost: f64,
    level: u32,
    from: u8,
}

/// [`Choice::from`] of a path that starts at its own position (the block's
/// last level).
const FROM_TAIL: u8 = STATES as u8;

/// One decided level and the state the path was in before it (towards the
/// last level).
#[derive(Debug, Clone, Copy, Default)]
struct Decision {
    level: u32,
    from: u8,
}

/// The TCQ search of one transform: a Viterbi over the eight states (paths
/// into the same state are priced alike from then on, except for their
/// coefficient contexts, of which the cheaper path's are kept, as in VVC's
/// dependent-quantisation search), with a separate all-zero tail from
/// which any position may become the last coded level.
#[derive(Debug, Default)]
pub(crate) struct TcqQuantizer {
    /// By scan index, then state after it.
    decisions: Vec<[Decision; STATES]>,
    costs: CostCache,
}

impl TcqQuantizer {
    /// Choose the TCQ levels of `block` from its forward `coefficients`
    /// (coded region, raster): squared error plus `search.lambda` times
    /// their rate through `writer` as it stands, in each path's exact
    /// contexts. On entry
    /// `levels` holds the plain quantiser's levels, whose end of block
    /// `eob` bounds the search (as the plain trellis's); on return the
    /// chosen levels, and the result is their end of block. Under a
    /// quantizer matrix `qm` each coefficient's candidates and errors use
    /// its weighted step, as the decoder reconstructs them.
    pub(crate) fn quantize(
        &mut self,
        writer: &mut Writer,
        block: CodedBlock,
        search: TcqSearch,
        qm: Option<&[u8]>,
        coefficients: &[i32],
        (levels, eob): (&mut [i32], usize),
    ) -> usize {
        let tx = block.tx;
        let scan = &levels::scan_positions(tx)[..eob];
        let input = Input {
            tx,
            scan,
            coefficients,
            quantizer: block.steps,
            qm,
            search,
        };
        let model = RateModel::new(writer, &mut self.costs, block, coefficients[0] < 0);
        self.decisions.resize(eob, Default::default());
        let narrow = scan.last().is_none_or(|at| at.diagonal() < NARROW_ROWS);
        let best = if narrow {
            viterbi::<u64>(&input, model, &mut self.decisions)
        } else {
            viterbi::<u128>(&input, model, &mut self.decisions)
        };
        levels[..tx.coded_len()].fill(0);
        let Some(mut state) = best else {
            return 0;
        };
        for (index, (at, decisions)) in scan.iter().zip(&self.decisions).enumerate() {
            let Decision { level, from } = decisions[usize::from(state)];
            let magnitude = level as i32;
            levels[at.pos()] = if coefficients[at.pos()] < 0 {
                -magnitude
            } else {
                magnitude
            };
            if from == FROM_TAIL {
                return index + 1;
            }
            state = from;
        }
        unreachable!("every path starts at its last level")
    }
}

/// What one search reads.
struct Input<'a> {
    tx: TxSize,
    /// The positions searched, from the DC on.
    scan: &'a [ScanPosition],
    coefficients: &'a [i32],
    quantizer: Qindices,
    qm: Option<&'a [u8]>,
    search: TcqSearch,
}

/// The Viterbi pass over `input.scan` from its end, pricing through
/// `model` and recording each position's `decisions`: the state the best
/// path ends in (at scan index 0), or `None` when coding no level is
/// cheapest. With `search.prune_bits`, paths far above the cheapest at a
/// position are dropped there.
fn viterbi<W: PackedDiagonal>(
    input: &Input<'_>,
    mut model: RateModel<'_>,
    decisions: &mut [[Decision; STATES]],
) -> Option<u8> {
    let lambda = f64::from(input.search.lambda);
    let prune = input.search.prune_bits.map(|bits| f64::from(bits) * lambda);
    let error_scale = transform::coefficient_error_scale(input.tx);
    // Without a matrix every AC position shares its step.
    let steps_at = |pos| Steps::new(input.tx, input.quantizer.at(pos), input.qm, pos);
    let shared_steps = input.qm.is_none().then(|| steps_at(1));
    let mut survivors = Survivors {
        cost: [f64::INFINITY; STATES],
        levels: [[W::EMPTY; STATE_DIAGONALS]; STATES],
    };
    let mut memo = ArrivalMemo::new();
    let mut tail = 0.0_f64;
    let mut diagonal_before = usize::MAX;
    for ((index, &at), decided) in input.scan.iter().enumerate().zip(decisions).rev() {
        let magnitude = input.coefficients[at.pos()].unsigned_abs();
        let steps = match shared_steps {
            Some(steps) if at.pos() != 0 => steps,
            _ => steps_at(at.pos()),
        };
        let candidates = Candidates::both(magnitude, steps, error_scale);
        let mut best = [Choice {
            cost: f64::INFINITY,
            level: 0,
            from: FROM_TAIL,
        }; STATES];
        let shift = (at.row() * NIBBLE_BITS) as u32;
        let [current, next, after] = DIAGONAL_SLOTS[at.diagonal()].map(usize::from);
        price_paths(
            &mut model,
            (index, at),
            &candidates,
            |state| {
                let levels = &survivors.levels[state];
                (levels[next].window(shift), levels[after].window(shift))
            },
            (&survivors.cost, lambda),
            &mut memo,
            &mut best,
        );
        // A new last level starts in the initial (Q0) state, if Q0's
        // nearest level is nonzero: at least half a step. The path costs
        // at least the tail, so it is priced only when that beats what
        // reaches one of its two states.
        let [even, odd] = NEXT_STATE[usize::from(INITIAL_STATE)].map(usize::from);
        if 2 * magnitude >= steps.step && tail < best[even].cost.max(best[odd].cost) {
            let first = candidates[usize::from(upper(INITIAL_STATE))].nonzero();
            let symbols = model.tcq_symbols(index, true, first.levels());
            let family = BaseFamily::plain(at.region(PLANE_Y), true);
            let context = levels::last_base_context(index, input.tx);
            // Nothing is coded after it, so its neighbours are zero.
            let low_range = levels::low_range_context(Default::default(), at, family.region);
            let rates = model.tcq_rates(family, (context, low_range), &symbols);
            let start = tail + lambda * f64::from(model.eob_rate(index));
            relax(
                &mut best,
                (start, FROM_TAIL),
                INITIAL_STATE,
                &first.arrivals(rates, lambda),
            );
        }
        let magnitude = f64::from(magnitude);
        tail += magnitude * magnitude * error_scale;
        if let Some(margin) = prune {
            prune_paths(&mut best, margin);
        }
        // Extend each surviving path's contexts by its level.
        let enters_diagonal = at.diagonal() != diagonal_before;
        diagonal_before = at.diagonal();
        let parents = survivors.levels;
        for (state, choice) in best.iter().enumerate() {
            survivors.cost[state] = choice.cost;
            decided[state] = Decision {
                level: choice.level,
                from: choice.from,
            };
            if choice.cost == f64::INFINITY {
                continue;
            }
            let mut path = match parents.get(usize::from(choice.from)) {
                Some(parent) => *parent,
                None => [W::EMPTY; STATE_DIAGONALS],
            };
            if enters_diagonal {
                path[current] = W::EMPTY;
            }
            path[current] |= W::nibble(choice.level, shift);
            survivors.levels[state] = path;
        }
    }
    let empty = tail + lambda * f64::from(model.empty_rate());
    // The first of equally cheap states, as `Iterator::min_by` picks.
    let (best, cost) = survivors.cost.iter().enumerate().fold(
        (None, f64::INFINITY),
        |(best, low), (state, &cost)| {
            if cost < low {
                (Some(state as u8), cost)
            } else {
                (best, low)
            }
        },
    );
    best.filter(|_| cost < empty)
}

/// Extend every surviving path by its cheapest level of each parity at
/// `at`: `neighbours(state)` are the packed levels its contexts read, on
/// the next diagonal and the one after.
#[inline]
fn price_paths(
    model: &mut RateModel<'_>,
    (index, at): (usize, ScanPosition),
    candidates: &[Candidates; 2],
    neighbours: impl Fn(usize) -> (u32, u32),
    (costs, lambda): (&[f64; STATES], f64),
    memo: &mut ArrivalMemo,
    best: &mut [Choice; STATES],
) {
    if costs.iter().all(|&cost| cost == f64::INFINITY) {
        return;
    }
    let region = at.region(PLANE_Y);
    let sums = levels::luma_pair_sums(region);
    let base_offset = levels::luma_base_offset(at);
    let symbols: [TcqSymbols; 2] =
        [0, 1].map(|q: usize| model.tcq_symbols(index, false, candidates[q].levels()));
    memo.advance();
    for (state, &cost) in costs.iter().enumerate() {
        if cost == f64::INFINITY {
            continue;
        }
        let state = state as u8;
        let quantizer = usize::from(upper(state));
        let (candidates, symbols) = (&candidates[quantizer], &symbols[quantizer]);
        let window = neighbours(usize::from(state));
        let key = levels::packed_luma_base_magnitude(window, at, sums);
        let family = BaseFamily {
            region,
            last: false,
            upper: upper(state),
        };
        if symbols.reaches_low_range {
            // Two contexts decide the price: not worth a memo, since few
            // positions have levels this large.
            let low_range = levels::low_range_context(unpack(window), at, region);
            let rates = model.tcq_rates(family, (base_offset + key, low_range), symbols);
            relax(
                best,
                (cost, state),
                state,
                &candidates.arrivals(rates, lambda),
            );
        } else {
            let arrivals = memo.get((quantizer, key), || {
                let rates = model.tcq_rates(family, (base_offset + key, 0), symbols);
                candidates.arrivals(rates, lambda)
            });
            relax(best, (cost, state), state, arrivals);
        }
    }
}

/// The template neighbours of packed windows, in the order of
/// [`levels::NEIGHBOURS`].
fn unpack((next, after): (u32, u32)) -> levels::Neighbours {
    let nibble = |word: u32, index: usize| ((word >> (index * NIBBLE_BITS)) & 15) as u8;
    [
        nibble(next, 0),
        nibble(next, 1),
        nibble(after, 1),
        nibble(after, 0),
        nibble(after, 2),
    ]
}

/// Offer the two `arrivals` of a path of `cost` in `state` to the states
/// they lead to.
#[inline]
fn relax(best: &mut [Choice; STATES], (cost, from): (f64, u8), state: u8, arrivals: &Arrivals) {
    for (arrival, next) in arrivals.iter().zip(NEXT_STATE[usize::from(state)]) {
        let total = cost + arrival.cost;
        let slot = &mut best[usize::from(next)];
        if total < slot.cost {
            *slot = Choice {
                cost: total,
                level: arrival.level,
                from,
            };
        }
    }
}

/// Drop the paths of `best` whose cost exceeds the cheapest one's by more
/// than `margin` (sample SSE).
///
/// Speed heuristic (`av2.tcq_prune_bits`): a pruned state is not priced
/// or extended at the following positions. Not exact: a dropped path
/// could still have won through cheap later levels, which is rare when it
/// trails by several bits. Measured (`crowd_mot17_09` / `pan_jaad_0101` /
/// `lowlight_pp22_049` 60 f CBR, luma at equal rate vs TCQ off; exact
/// search +0.15 / +0.23 / +0.18 dB): 8 bits +0.13 / +0.23 / +0.17 dB,
/// 5 bits +0.12 / +0.20 / +0.16 dB, 3 bits +0.12 / +0.13 / +0.10 dB,
/// 0 (one survivor) none of the gain; crowd 11 f P-frame instructions
/// (vs TCQ off) +39% / +32% / +25% against +44% exact.
fn prune_paths(best: &mut [Choice; STATES], margin: f64) {
    let low = best.iter().map(|c| c.cost).fold(f64::INFINITY, f64::min);
    for choice in best {
        if choice.cost > low + margin {
            choice.cost = f64::INFINITY;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Context, Kind, LevelCoding, TxSetMode, TxType};
    use super::*;

    /// A luma transform's coefficients, falling off with the diagonal.
    fn coefficients(tx: TxSize, seed: u32) -> Vec<i32> {
        let mut state = seed;
        let mut out = vec![0; tx.coded_len()];
        for at in levels::scan_positions(tx) {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let range = 6000 / (1 + at.diagonal() as i32);
            out[at.pos()] = (state >> 8) as i32 % (2 * range + 1) - range;
        }
        out
    }

    /// The final state and decisions of one search with `W` diagonals.
    fn decide<W: PackedDiagonal>(
        tx: TxSize,
        eob: usize,
        coefficients: &[i32],
        prune_bits: Option<f32>,
    ) -> (Option<u8>, Vec<u32>) {
        let quantizer = Qindices::uniform(150);
        let mut writer = Writer::new();
        let mut costs = CostCache::default();
        let block = CodedBlock {
            tx,
            context: Context {
                is_inter: true,
                ..Context::default()
            },
            qindex: 150,
            steps: quantizer,
            kind: Kind {
                tx_type: TxType::DctDct,
                set: TxSetMode::IntraDct,
                levels: LevelCoding::Tcq,
            },
        };
        let model = RateModel::new(&mut writer, &mut costs, block, coefficients[0] < 0);
        let input = Input {
            tx,
            scan: &levels::scan_positions(tx)[..eob],
            coefficients,
            quantizer,
            qm: None,
            search: TcqSearch {
                lambda: 60.0,
                prune_bits,
            },
        };
        let mut decisions = vec![<[Decision; STATES]>::default(); eob];
        let best = viterbi::<W>(&input, model, &mut decisions);
        let mut levels = Vec::new();
        let mut state = best;
        for decided in &decisions {
            let Some(at) = state else { break };
            let Decision { level, from } = decided[usize::from(at)];
            levels.push(level);
            state = (from != FROM_TAIL).then_some(from);
        }
        (best, levels)
    }

    #[test]
    fn narrow_and_wide_diagonals_choose_alike() {
        let mut coded = 0;
        for tx in [TxSize::Tx4, TxSize::Tx8, TxSize::Tx16, TxSize::Tx32] {
            // The longest scan prefix whose rows fit the narrow word.
            let eob = levels::scan_positions(tx)
                .iter()
                .take_while(|at| at.diagonal() < NARROW_ROWS)
                .count();
            for seed in 0..20 {
                let coefficients = coefficients(tx, seed);
                for prune in [None, Some(5.0)] {
                    let narrow = decide::<u64>(tx, eob, &coefficients, prune);
                    assert_eq!(narrow, decide::<u128>(tx, eob, &coefficients, prune));
                    if let Some(last) = narrow.1.last() {
                        assert_ne!(*last, 0, "the last coded level is nonzero");
                        coded += narrow.1.len();
                    }
                }
            }
        }
        assert!(coded > 1000, "the blocks code levels ({coded})");
    }
}
