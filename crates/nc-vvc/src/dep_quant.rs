//! Dependent quantisation (H.266 §7.3.11.11 `QState`, §8.7.3): two scalar
//! quantisers, Q0 reconstructing at even multiples of half the QP + 1 step
//! and Q1 at odd ones (and zero), chosen per coefficient by a four-state
//! machine driven by the parity of the levels coded before it. The encoder
//! picks the levels with a Viterbi search over the four states along the
//! reverse scan, as `VVenC`'s `DepQuant` (BSD-3-Clause-Clear,
//! `THIRD_PARTY.md`), reimplemented.
//!
//! Each state's survivor is priced as `coeff::walk` codes it (§7.3.11.11,
//! contexts §9.3.4.2.4–9.3.4.2.8):
//! - its own levels form the context template and Rice parameter of the
//!   positions before them: the current coefficient group's in the
//!   survivor, the groups coded before it in one of a few shared buffers
//!   (copied only when two survivors part);
//! - each group's `sb_coded_flag`, its context from the survivor's coded
//!   groups, and the inferred significance of a coded group's first
//!   position; at each group's end every state also weighs skipping the
//!   whole group (sixteen zeros leave the state unchanged);
//! - the context-coded bin budget (`remBinsPass1`): once a survivor's is
//!   spent its levels are priced as bypass `dec_abs_level`;
//! - a path may start at any position, its last, priced by its coordinates.
//!
//! The one approximation is the encoder's everywhere: contexts are priced
//! as they stand before the block, without adapting within it.
use crate::coeff::{
    MIN_REGULAR_BUDGET, TEMPLATE, context_bin_budget, last_coordinate_bits, next_state,
    pass_one_magnitude, remainder_bits, rice_parameter, template_contexts,
};
use crate::coeff_contexts::{CoeffContexts, LEVEL_CONTEXTS, SIG_CONTEXTS};
use crate::scan::GROUP_SIZE;
use nc_dsp::VvcQuantizer;

/// Quantiser states (§7.3.11.11).
const STATES: usize = 4;
/// [`Step::from`] of a path's first (last coded) position.
const UNSTARTED: u8 = STATES as u8;
/// Magnitude the first pass's flags imply at most (`abs_remainder` above).
const PASS_ONE_LIMIT: u32 = 4;
/// The QP whose quantisation step is one sample (`2^((qp − 4) / 6)`).
const QSTEP_UNIT_QP: f32 = 4.;
/// Largest coded region of a transform block, and its side.
const MAX_SAMPLES: usize = MAX_SIDE * MAX_SIDE;
const MAX_SIDE: usize = crate::transform_tree::MAX_CODED_SIDE;
/// Largest level: its reconstruction index `2k` (`2k − 1` in states 2 and 3)
/// must stay within `CoeffMax` = 32767 (§7.3.11.11, §7.4.11.11). A full-scale
/// 64x64 DC at QP 0 would otherwise reach `k` ≈ 23263, which a decoder rejects.
const MAX_LEVEL: u16 = i16::MAX as u16 / 2;
/// Level buffers of the groups coded so far: one per survivor, as many
/// again to copy into when survivors part, and the all-zero one.
const BUFFERS: usize = 2 * STATES + 1;
/// The buffer of a path that has coded no group yet: never written.
const ZERO_BUFFER: u8 = 2 * STATES as u8;

/// How the encoder uses dependent quantisation (`vvc.dep_quant_*`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Settings {
    /// Multiples of the planes' λ: every block's, chroma's further and
    /// key pictures' further.
    pub lambda_scales: [f32; 3],
    /// The survivors the decisions' trial blocks keep when they also choose
    /// their levels by the search (`recon::Quant::decide_dependent`); 0:
    /// they quantise plainly.
    pub decide_survivors: usize,
    /// The survivors the coded blocks keep: luma, chroma.
    pub survivors: [usize; 2],
}

impl Settings {
    /// The search's λ by channel (luma, chroma) from the planes' `lambdas`
    /// in a `key` picture or not.
    pub(crate) fn lambdas(&self, lambdas: [f32; 2], key: bool) -> [f32; 2] {
        let [scale, chroma, key_scale] = self.lambda_scales;
        let key = if key { key_scale } else { 1. };
        [lambdas[0] * scale * key, lambdas[1] * scale * chroma * key]
    }
}

/// What the search of one block needs besides its coefficients.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DepQuant<'a> {
    pub(crate) contexts: &'a CoeffContexts,
    /// Channel: 0 luma, 1 chroma.
    pub(crate) ch: usize,
    /// λ in sample SSE per bit.
    pub(crate) lambda: f32,
    /// Survivors kept per position: [`STATES`] is the exact search; fewer
    /// keep only the cheapest (a beam), for the decisions' cheaper levels.
    pub(crate) survivors: usize,
}

/// The search's buffers, kept between blocks.
#[derive(Debug, Default)]
pub(crate) struct Scratch {
    /// Per scan position, each state's step into it.
    steps: Vec<[Step; STATES]>,
    /// Per group, the states whose survivor skipped it (bit per state).
    skipped: Vec<u8>,
    /// Levels of the groups coded so far, raster order, as [`stored`].
    buffers: Vec<[u8; MAX_SAMPLES]>,
}

/// A survivor's step into a state: the state it came from and its level.
#[derive(Debug, Clone, Copy, Default)]
struct Step {
    from: u8,
    /// At most [`MAX_LEVEL`].
    level: u16,
}

/// The cheapest path into one state so far, and what its contexts need.
#[derive(Debug, Clone, Copy)]
struct Survivor {
    cost: f32,
    /// Buffer holding the path's levels in the groups before the current one.
    buffer: u8,
    /// The path's levels in the current group, by scan index within it.
    group: [u16; GROUP_SIZE],
    /// Nonzero levels in the current group.
    group_levels: u8,
    /// Context-coded bins left (`remBinsPass1`).
    budget: u16,
    /// Coded groups so far, one bit per group in raster order of the grid.
    coded_groups: u64,
    /// The path's last position is in the current group, whose flag is
    /// therefore inferred.
    started_here: bool,
}

impl Survivor {
    const DEAD: Self = Self {
        cost: f32::INFINITY,
        buffer: ZERO_BUFFER,
        group: [0; GROUP_SIZE],
        group_levels: 0,
        budget: 0,
        coded_groups: 0,
        started_here: false,
    };

    fn alive(&self) -> bool {
        self.cost.is_finite()
    }
}

/// A level as the context template reads it, in a byte: exact to the
/// largest sum the Rice derivation distinguishes, with its parity (which
/// [`pass_one_magnitude`] reads) kept above that.
fn stored(level: u16) -> u8 {
    const CAP: u16 = 64;
    if level < CAP {
        level as u8
    } else {
        (CAP + (level & 1)) as u8
    }
}

/// The reconstruction of level `k` in quantiser state `state`, in steps of
/// QP + 1 (§8.7.3: index 2k, or 2k − 1 in states 2 and 3, halved).
fn reconstruction(state: u8, k: u32) -> f32 {
    if k == 0 {
        0.
    } else if state < 2 {
        k as f32
    } else {
        k as f32 - 0.5
    }
}

/// The candidate levels of a coefficient `magnitude` steps (of QP + 1)
/// large in quantiser state `state`: zero and the two levels around it,
/// at most [`MAX_LEVEL`].
fn candidates(state: u8, magnitude: f32) -> [u16; 3] {
    // A float-to-integer `as` saturates; the clamp below caps it anyway.
    let below = if state < 2 {
        magnitude.floor()
    } else {
        (magnitude + 0.5).floor()
    } as u16;
    let below = below.clamp(1, MAX_LEVEL - 1);
    [0, below, below + 1]
}

/// The block's geometry as the search walks it.
struct Geometry<'a> {
    width: usize,
    height: usize,
    /// Raster positions in coding order.
    scan: &'a [usize],
    /// Scan index of each raster position.
    indices: &'a [usize],
}

/// A position's template over one survivor's levels (§9.3.4.2.8): the
/// first-pass magnitude sum, the nonzero count and the whole sum.
struct Template {
    pass_one: u32,
    count: u32,
    whole: u32,
}

impl Geometry<'_> {
    /// The template of raster position `pos` over `survivor`'s levels, the
    /// current group starting at scan index `first`.
    fn template(
        &self,
        pos: usize,
        first: usize,
        survivor: &Survivor,
        buffers: &[[u8; MAX_SAMPLES]],
    ) -> Template {
        let (column, row) = (pos % self.width, pos / self.width);
        let mut sums = Template {
            pass_one: 0,
            count: 0,
            whole: 0,
        };
        let buffer = &buffers[usize::from(survivor.buffer)];
        for (dx, dy) in TEMPLATE {
            if column + dx >= self.width || row + dy >= self.height {
                continue;
            }
            let neighbour = (row + dy) * self.width + column + dx;
            let index = self.indices[neighbour];
            let level = if index < first + GROUP_SIZE {
                u32::from(survivor.group[index - first])
            } else {
                u32::from(buffer[neighbour])
            };
            sums.pass_one += pass_one_magnitude(level);
            sums.count += u32::from(level != 0);
            sums.whole += level;
        }
        sums
    }
}

/// The `sig_coeff_flag` sets: quantiser states 0 and 1, 2, 3.
const SIG_SETS: usize = 3;
/// First-pass bit classes of a nonzero level: 1, 2, 3, then four or more
/// even and odd (their greater-than-one, parity and greater-than-three
/// flags).
const PASS_ONE_CLASSES: usize = 5;

/// One block's bin prices, read once from its channel's contexts (which
/// the search does not adapt within the block): every lookup of the
/// search's inner loop is then a table read.
struct Rates {
    /// `sig_coeff_flag` bits by set, context and value.
    sig: [[[f32; 2]; SIG_CONTEXTS]; SIG_SETS],
    /// First-pass bits of a nonzero level by context and class, its sign
    /// included.
    level: [[f32; PASS_ONE_CLASSES]; LEVEL_CONTEXTS],
}

impl Rates {
    fn new(contexts: &CoeffContexts, ch: usize) -> Self {
        let mut sig = [[[0.; 2]; SIG_CONTEXTS]; SIG_SETS];
        for (set, state) in sig.iter_mut().zip([0u8, 2, 3]) {
            for (index, bits) in set.iter_mut().enumerate() {
                let context = contexts.sig_context(ch, state, index);
                *bits = [context.bits(false), context.bits(true)];
            }
        }
        let mut level = [[0.; PASS_ONE_CLASSES]; LEVEL_CONTEXTS];
        for (ctx, row) in level.iter_mut().enumerate() {
            let gt1 = contexts.gt1[ch][ctx];
            let parity = contexts.parity[ch][ctx];
            let gt2 = contexts.gt2[ch][ctx];
            let more = gt1.bits(true) + 1.; // and the sign
            *row = [
                gt1.bits(false) + 1.,
                more + parity.bits(false) + gt2.bits(false),
                more + parity.bits(true) + gt2.bits(false),
                more + parity.bits(false) + gt2.bits(true),
                more + parity.bits(true) + gt2.bits(true),
            ];
        }
        Self { sig, level }
    }

    /// The bits and context-coded bins of level `k` at a context-coded
    /// position whose significance is coded in quantiser state `state` and
    /// context `sig_ctx` (`None`: inferred), in level context `level_ctx`
    /// with Rice parameter `rice`, its sign included.
    fn level(
        &self,
        (k, state): (u32, u8),
        sig_ctx: Option<usize>,
        level_ctx: usize,
        rice: u32,
    ) -> (f32, u16) {
        let (mut bits, mut bins) = match sig_ctx {
            Some(ctx) => (
                self.sig[usize::from(state.saturating_sub(1))][ctx][usize::from(k > 0)],
                1,
            ),
            None => (0., 0),
        };
        if k == 0 {
            return (bits, bins);
        }
        let class = if k < PASS_ONE_LIMIT {
            k - 1
        } else {
            3 + (k & 1)
        } as usize;
        bits += self.level[level_ctx][class];
        bins += if k > 1 { 3 } else { 1 };
        if k >= PASS_ONE_LIMIT {
            bits += remainder_bits((k - PASS_ONE_LIMIT) >> 1, rice);
        }
        (bits, bins)
    }
}

/// The bits of level `k` coded in bypass (`dec_abs_level`, §7.3.11.11,
/// around `ZeroPos` §9.3.3.11) in quantiser state `state`, its sign
/// included.
fn bypass_level(k: u32, rice: u32, state: u8) -> f32 {
    let zero = (if state < 2 { 1 } else { 2 }) << rice;
    let value = if k == 0 {
        zero
    } else if k <= zero {
        k - 1
    } else {
        k
    };
    remainder_bits(value, rice) + if k > 0 { 1. } else { 0. }
}

/// Levels of `coefficients` (raster order: the coded region of a transform
/// block of `sides`, `transform_tree::coded_samples`) chosen by the
/// four-state search into `levels`; `quantizer` is the block's at `qp`.
/// Returns whether any level is nonzero.
pub(crate) fn quantize(
    search: &DepQuant<'_>,
    coefficients: &[i16],
    quantizer: &VvcQuantizer,
    qp: u32,
    levels: &mut [i32],
    sides: (usize, usize),
    scratch: &mut Scratch,
) -> bool {
    let block = (coefficients, quantizer, qp, sides);
    search_levels(search, block, levels, scratch).is_some()
}

/// [`quantize`], returning the chosen path's cost (sample SSE plus λ times
/// its bits); `None` when the all-zero block is cheapest.
fn search_levels(
    search: &DepQuant<'_>,
    (coefficients, quantizer, qp, sides): (&[i16], &VvcQuantizer, u32, (usize, usize)),
    levels: &mut [i32],
    scratch: &mut Scratch,
) -> Option<f32> {
    let coded = crate::transform_tree::MAX_CODED_SIDE;
    let (width, height) = (sides.0.min(coded), sides.1.min(coded));
    let samples = width * height;
    let scan = crate::scan::rect_positions(width, height);
    // Magnitudes in steps of QP + 1, 2^(1/6) larger than QP's; the step
    // is linear in the coefficient, so one factor converts them all.
    let per_unit = quantizer.magnitude_in_steps(1) as f32 * 2f32.powf(-1. / 6.);
    let magnitude = |p: usize| f32::from(coefficients[p].unsigned_abs()) * per_unit;
    levels[..samples].fill(0);
    // No level reaches past the last position the nearest Q1 level would.
    let reach = scan.iter().rposition(|&p| magnitude(p) >= 0.5)?;
    let step = 2f32.powf((qp as f32 + 1. - QSTEP_UNIT_QP) / 6.);
    let (columns, rows) = crate::scan::group_grid(width, height);
    let (contexts, ch) = (search.contexts, search.ch);
    let mut last_bits = [[0.; MAX_SIDE]; 2];
    let reached = scan[..=reach]
        .iter()
        .fold((0, 0), |(x, y), &p| (x.max(p % width), y.max(p / width)));
    for (x, bits) in last_bits[0][..=reached.0].iter_mut().enumerate() {
        *bits = last_coordinate_bits(&contexts.last_x[ch], x, sides.0, ch);
    }
    for (y, bits) in last_bits[1][..=reached.1].iter_mut().enumerate() {
        *bits = last_coordinate_bits(&contexts.last_y[ch], y, sides.1, ch);
    }
    let trellis = Trellis {
        geometry: Geometry {
            width,
            height,
            scan,
            indices: crate::scan::rect_indices(width, height),
        },
        search: *search,
        weight: step * step,
        budget: context_bin_budget(samples) as u16,
        rates: Rates::new(contexts, ch),
        last_bits,
        groups: crate::scan::rect_groups(width, height),
        columns,
        last_row_start: (rows - 1) * columns,
    };
    let Scratch {
        steps,
        skipped,
        buffers,
    } = scratch;
    steps.clear();
    steps.resize(reach + 1, [Step::default(); STATES]);
    skipped.clear();
    skipped.resize(reach / GROUP_SIZE + 1, 0);
    if buffers.len() < BUFFERS {
        buffers.resize(BUFFERS, [0; MAX_SAMPLES]);
    }
    let mut survivors = [Survivor::DEAD; STATES];
    // The path that has not started (every level so far zero): it may make
    // any position the block's last.
    let mut unstarted = 0f32;
    for group in (0..=reach / GROUP_SIZE).rev() {
        let first = group * GROUP_SIZE;
        let at_start = survivors;
        let mut zero_distortion = 0f32;
        for sp in (first..=reach.min(first + GROUP_SIZE - 1)).rev() {
            let m = magnitude(scan[sp]);
            let position = Position {
                group,
                first,
                sp,
                magnitude: m,
            };
            survivors = trellis.advance(position, &survivors, unstarted, buffers, &mut steps[sp]);
            keep_cheapest(&mut survivors, search.survivors);
            let zero = m * m * trellis.weight;
            unstarted += zero;
            zero_distortion += zero;
        }
        skipped[group] = trellis.end_group(group, &at_start, zero_distortion, &mut survivors);
        store_groups(
            &mut survivors,
            (buffers, samples),
            &scan[first..],
            group == 0,
        );
    }
    backtrack(
        steps,
        skipped,
        &survivors,
        unstarted,
        scan,
        coefficients,
        levels,
    )
}

/// Keep the `count` cheapest of `survivors`, the others dead.
fn keep_cheapest(survivors: &mut [Survivor; STATES], count: usize) {
    if count >= STATES {
        return;
    }
    let mut costs = survivors.map(|s| s.cost);
    costs.sort_by(f32::total_cmp);
    let limit = costs[count - 1];
    let mut kept = 0;
    for survivor in survivors.iter_mut() {
        if survivor.cost <= limit && kept < count {
            kept += 1;
        } else {
            *survivor = Survivor::DEAD;
        }
    }
}

/// One block's search: its geometry, pricing and group grid.
struct Trellis<'a> {
    geometry: Geometry<'a>,
    search: DepQuant<'a>,
    /// Sample SSE of one step (of QP + 1) of error, squared.
    weight: f32,
    /// The block's context-coded bin budget.
    budget: u16,
    /// The block's bin prices.
    rates: Rates,
    /// The bits of each last-position column and row (`last_sig_coeff_x_*`,
    /// `_y_*`) up to those the search reaches.
    last_bits: [[f32; MAX_SIDE]; 2],
    /// Raster index in the group grid of each group, in coding order.
    groups: &'a [usize],
    columns: usize,
    /// Raster index of the group grid's last row's first group.
    last_row_start: usize,
}

/// A scan position as the search visits it.
#[derive(Clone, Copy)]
struct Position {
    group: usize,
    /// Scan index of the group's first position.
    first: usize,
    /// Scan index.
    sp: usize,
    /// The coefficient in steps of QP + 1.
    magnitude: f32,
}

impl Trellis<'_> {
    /// The survivors after `position`, from `survivors` and the path that
    /// has not started (cost `unstarted`); records each one's step in
    /// `steps`.
    fn advance(
        &self,
        position: Position,
        survivors: &[Survivor; STATES],
        unstarted: f32,
        buffers: &[[u8; MAX_SAMPLES]],
        steps: &mut [Step; STATES],
    ) -> [Survivor; STATES] {
        let (ch, lambda) = (self.search.ch, self.search.lambda);
        let Position {
            group,
            first,
            sp,
            magnitude: m,
        } = position;
        let width = self.geometry.width;
        let pos = self.geometry.scan[sp];
        let at = sp - first;
        // The cheapest step into each state: its cost, the survivor it
        // extends (`UNSTARTED`: a new path) and the bins it spends; the
        // survivors are copied once, after.
        let mut best = [(f32::INFINITY, Step::default(), 0u16); STATES];
        let mut offer = |to: u8, cost: f32, step: Step, bins: u16| {
            let slot = &mut best[usize::from(to)];
            if cost < slot.0 {
                *slot = (cost, step, bins);
            }
        };
        // Start here: the last position (its significance inferred, the
        // level contexts' first set and a zero template), from state 0.
        let (x, y) = (pos % width, pos / width);
        let last_bits = self.last_bits[0][x] + self.last_bits[1][y];
        for k in candidates(0, m).into_iter().filter(|&k| k > 0) {
            let k32 = u32::from(k);
            let (bits, bins) = self.rates.level((k32, 0), None, 0, 0);
            let error = m - reconstruction(0, k32);
            let cost = unstarted + error * error * self.weight + lambda * (last_bits + bits);
            let step = Step {
                from: UNSTARTED,
                level: k,
            };
            offer(next_state(0, k32), cost, step, bins);
        }
        for (state, survivor) in survivors.iter().enumerate() {
            if !survivor.alive() {
                continue;
            }
            let state = state as u8;
            let sums = self.geometry.template(pos, first, survivor, buffers);
            // A coded group's first position is significant when no other
            // of its levels is (§7.3.11.11 `inferSbDcSigCoeffFlag`).
            let inferred = at == 0 && group != 0 && survivor.group_levels == 0;
            let regular = survivor.budget >= MIN_REGULAR_BUDGET as u16;
            let (sig_ctx, level_ctx) = template_contexts(sums.pass_one, sums.count, x + y, ch);
            let sig_ctx = (!inferred).then_some(sig_ctx);
            let rice = rice_parameter(sums.whole, if regular { PASS_ONE_LIMIT } else { 0 });
            for k in candidates(state, m) {
                if inferred && k == 0 {
                    continue;
                }
                let k32 = u32::from(k);
                let (bits, bins) = if regular {
                    self.rates.level((k32, state), sig_ctx, level_ctx, rice)
                } else {
                    (bypass_level(k32, rice, state), 0)
                };
                let error = m - reconstruction(state, k32);
                let cost = survivor.cost + error * error * self.weight + lambda * bits;
                let step = Step {
                    from: state,
                    level: k,
                };
                offer(next_state(state, k32), cost, step, bins);
            }
        }
        let start = Survivor {
            cost: unstarted,
            budget: self.budget,
            started_here: true,
            ..Survivor::DEAD
        };
        let mut next = [Survivor::DEAD; STATES];
        for ((survivor, step), &(cost, chosen, bins)) in
            next.iter_mut().zip(steps.iter_mut()).zip(&best)
        {
            if cost.is_infinite() {
                continue;
            }
            *survivor = if chosen.from == UNSTARTED {
                start
            } else {
                survivors[usize::from(chosen.from)]
            };
            survivor.cost = cost;
            survivor.group[at] = chosen.level;
            survivor.group_levels += u8::from(chosen.level != 0);
            survivor.budget -= bins;
            *step = chosen;
        }
        next
    }

    /// Close coefficient group `group`: price each survivor's
    /// `sb_coded_flag` and replace it by the path that skipped the group
    /// (`at_start`'s survivor in the same state, plus the group's
    /// `zero_distortion`) where that is cheaper. Returns the states that
    /// skipped it.
    fn end_group(
        &self,
        group: usize,
        at_start: &[Survivor; STATES],
        zero_distortion: f32,
        survivors: &mut [Survivor; STATES],
    ) -> u8 {
        let DepQuant {
            contexts,
            ch,
            lambda,
            ..
        } = self.search;
        let gp = self.groups[group];
        let flag = |coded_groups: u64| {
            let column = gp & (self.columns - 1);
            let ctx = usize::from(
                (column + 1 < self.columns && coded_groups >> (gp + 1) & 1 != 0)
                    || (gp < self.last_row_start && coded_groups >> (gp + self.columns) & 1 != 0),
            );
            contexts.group[ch][ctx]
        };
        let mut skipped = 0;
        for (state, survivor) in survivors.iter_mut().enumerate() {
            if group != 0 {
                if survivor.alive() && !survivor.started_here {
                    survivor.cost += lambda * flag(survivor.coded_groups).bits(true);
                    // A coded group without a level would code its flag 0.
                    if survivor.group_levels == 0 {
                        survivor.cost = f32::INFINITY;
                    }
                }
                let before = &at_start[state];
                if before.alive() {
                    let skip = before.cost
                        + zero_distortion
                        + lambda * flag(before.coded_groups).bits(false);
                    if skip < survivor.cost {
                        *survivor = *before;
                        survivor.cost = skip;
                        skipped |= 1 << state;
                        continue;
                    }
                }
            }
            if survivor.alive() {
                survivor.coded_groups |= 1 << gp;
            }
        }
        skipped
    }
}

/// Write each survivor's current group levels (raster positions `scan`, its
/// first [`GROUP_SIZE`]) into its buffer, copying a buffer that survivors
/// share before writing; then clear the group. `last`: the block's final
/// group, whose levels no later template reads. A buffer holds the
/// block's `samples` levels.
fn store_groups(
    survivors: &mut [Survivor; STATES],
    (buffers, samples): (&mut [[u8; MAX_SAMPLES]], usize),
    scan: &[usize],
    last: bool,
) {
    if last {
        return;
    }
    let mut users = [0u8; BUFFERS];
    for s in survivors.iter().filter(|s| s.alive()) {
        users[usize::from(s.buffer)] += 1;
    }
    for s in survivors.iter_mut().filter(|s| s.alive()) {
        if s.group_levels == 0 {
            // A skipped group or one coded all zero leaves zeros, which
            // every buffer already holds there.
            s.group = [0; GROUP_SIZE];
            s.started_here = false;
            continue;
        }
        let from = usize::from(s.buffer);
        if from == usize::from(ZERO_BUFFER) || users[from] > 1 {
            let free = (0..usize::from(ZERO_BUFFER))
                .find(|&b| users[b] == 0)
                .expect("a buffer per survivor and one per parting survivor");
            users[from] -= 1;
            users[free] = 1;
            let (low, high) = buffers.split_at_mut(free.max(from));
            if free < from {
                low[free][..samples].copy_from_slice(&high[0][..samples]);
            } else {
                high[0][..samples].copy_from_slice(&low[from][..samples]);
            }
            s.buffer = free as u8;
        }
        let buffer = &mut buffers[usize::from(s.buffer)];
        for (&p, &level) in scan.iter().zip(&s.group) {
            buffer[p] = stored(level);
        }
        s.group = [0; GROUP_SIZE];
        s.group_levels = 0;
        s.started_here = false;
    }
}

/// The levels of the cheapest path (`survivors` per final state, `steps`
/// per position, `skipped` groups per state) into `levels`, signed as
/// `coefficients`, and its cost; `None` when the all-zero block
/// (`unstarted`) is cheaper.
fn backtrack(
    steps: &[[Step; STATES]],
    skipped: &[u8],
    survivors: &[Survivor; STATES],
    unstarted: f32,
    scan: &[usize],
    coefficients: &[i16],
    levels: &mut [i32],
) -> Option<f32> {
    let mut state = (0..STATES)
        .filter(|&s| survivors[s].cost < unstarted)
        .min_by(|&a, &b| survivors[a].cost.total_cmp(&survivors[b].cost))
        .map(|s| s as u8)?;
    let cost = survivors[usize::from(state)].cost;
    let mut sp = 0;
    while sp < steps.len() {
        if sp.is_multiple_of(GROUP_SIZE) && skipped[sp / GROUP_SIZE] >> state & 1 != 0 {
            // Sixteen zeros: the state at the group's end is its state at
            // the start.
            sp += GROUP_SIZE;
            continue;
        }
        let Step { from, level } = steps[sp][usize::from(state)];
        let pos = scan[sp];
        let sign = if coefficients[pos] < 0 { -1 } else { 1 };
        levels[pos] = i32::from(level) * sign;
        if from == UNSTARTED {
            return Some(cost);
        }
        state = from;
        sp += 1;
    }
    unreachable!("every path starts at a last position")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search(contexts: &CoeffContexts, lambda: f32) -> DepQuant<'_> {
        DepQuant {
            contexts,
            ch: 0,
            lambda,
            survivors: STATES,
        }
    }

    /// A full-scale DC (the forward transform's 8-bit peak, 32640) of a
    /// 64x64 block at QP 0 must still code an index `2k − (QState > 1)`
    /// within `CoeffMax` (§7.4.11.11), which the decoder enforces.
    #[test]
    fn full_scale_dc_at_qp_zero_stays_within_coeff_max() {
        let mut contexts = CoeffContexts::new(0, false);
        contexts.dependent = true;
        let sides = (64, 64);
        let quantizer = VvcQuantizer::rect(0, 6, 6);
        let mut coefficients = [0i16; MAX_SAMPLES];
        coefficients[0] = 32640;
        let mut levels = [0i32; MAX_SAMPLES];
        let mut scratch = Scratch::default();
        assert!(quantize(
            &search(&contexts, 0.),
            &coefficients,
            &quantizer,
            0,
            &mut levels,
            sides,
            &mut scratch,
        ));
        assert!(
            i16::try_from(2 * levels[0].unsigned_abs()).is_ok(),
            "level {}",
            levels[0]
        );
    }

    fn random(state: &mut u64) -> u32 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state as u32
    }

    /// Bins priced at the contexts the block started with, as the search
    /// prices them (it does not adapt them within a block).
    #[derive(Default)]
    struct FrozenCost(f32);
    impl crate::coeff::Bins for FrozenCost {
        fn bin(
            &mut self,
            c: &mut crate::contexts::Context,
            value: bool,
        ) -> nc_common::decode::Result<bool> {
            self.0 += c.bits(value);
            Ok(value)
        }
        fn bypass(&mut self, value: u32, bits: u32) -> nc_common::decode::Result<u32> {
            self.0 += bits as f32;
            Ok(value)
        }
    }

    /// The SSE of `levels` against `magnitudes` (both in scan order from
    /// the last level, steps of QP + 1, times `weight`), replaying the
    /// state machine from the last level.
    fn distortion(magnitudes: &[f32], levels: &[u32], weight: f32) -> f32 {
        let mut state = 0;
        let mut sse = 0.;
        for (&m, &k) in magnitudes.iter().zip(levels) {
            let error = m - reconstruction(state, k);
            sse += error * error * weight;
            state = next_state(state, k);
        }
        sse
    }

    /// The search's cost of the path it chooses is the block's distortion
    /// plus λ times exactly the bits `coeff::emit_rect` codes its levels
    /// in, with the contexts as they stood before the block: the model
    /// prices what is coded (templates, group flags, inferred
    /// significance, the bypass levels past the bin budget).
    #[test]
    fn chosen_levels_cost_what_the_coder_prices() {
        let mut rng = 0x9e37_79b9_7f4a_7c15;
        let dsp = nc_dsp::Dsp::new();
        for (width, height) in [
            (4, 4),
            (8, 8),
            (16, 16),
            (32, 32),
            (16, 4),
            (4, 32),
            (32, 8),
        ] {
            for qp in [12, 27, 42] {
                for density in [1, 3, 9] {
                    for lambda_steps in [0.1f32, 0.4, 1.] {
                        let mut contexts = CoeffContexts::new(qp, false);
                        contexts.dependent = true;
                        let samples = width * height;
                        let mut coefficients = vec![0i16; samples];
                        for (p, c) in coefficients.iter_mut().enumerate() {
                            let falloff = 1 + (p % width + p / width) as u32;
                            if random(&mut rng).is_multiple_of(density) {
                                let scale = 6000 / falloff;
                                *c = (random(&mut rng) % (2 * scale + 1)) as i16 - scale as i16;
                            }
                        }
                        let quantizer =
                            VvcQuantizer::rect(qp as u8, width.ilog2() as u8, height.ilog2() as u8);
                        let step = 2f32.powf((qp as f32 + 1. - QSTEP_UNIT_QP) / 6.);
                        let weight = step * step;
                        let lambda = lambda_steps * weight;
                        let mut levels = vec![0i32; samples];
                        let mut scratch = Scratch::default();
                        let block = (&coefficients[..], &quantizer, qp, (width, height));
                        let search = DepQuant {
                            contexts: &contexts,
                            ch: 0,
                            lambda,
                            survivors: STATES,
                        };
                        let Some(cost) = search_levels(&search, block, &mut levels, &mut scratch)
                        else {
                            continue;
                        };
                        let mut priced = FrozenCost::default();
                        crate::coeff::emit_rect(
                            &mut priced,
                            &mut contexts.clone(),
                            &dsp,
                            &levels,
                            (width, height),
                            0,
                        );
                        let scan = crate::scan::rect_positions(width, height);
                        let last = scan.iter().rposition(|&p| levels[p] != 0).unwrap();
                        let shrink = 2f32.powf(-1. / 6.);
                        let magnitude = |p: usize| {
                            quantizer.magnitude_in_steps(coefficients[p]) as f32 * shrink
                        };
                        let path: Vec<usize> = scan[..=last].iter().rev().copied().collect();
                        let magnitudes: Vec<f32> = path.iter().map(|&p| magnitude(p)).collect();
                        let chosen: Vec<u32> =
                            path.iter().map(|&p| levels[p].unsigned_abs()).collect();
                        // The search leaves out positions past the last one
                        // any level could reach (the same for every path).
                        let reach = scan.iter().rposition(|&p| magnitude(p) >= 0.5).unwrap();
                        let beyond: f32 = scan[last + 1..=reach]
                            .iter()
                            .map(|&p| magnitude(p).powi(2) * weight)
                            .sum();
                        let sse = distortion(&magnitudes, &chosen, weight) + beyond;
                        let modelled = (cost - sse) / lambda;
                        assert!(
                            // f32 sums of the distortion (about 1e-6 of the
                            // cost) limit the precision of the difference.
                            (modelled - priced.0).abs() < 1e-3 * priced.0 + 1e-5 * cost / lambda,
                            "{width}x{height} qp {qp} density {density} λ {lambda_steps}: \
                             model {modelled} coder {}",
                            priced.0
                        );
                    }
                }
            }
        }
    }
}
