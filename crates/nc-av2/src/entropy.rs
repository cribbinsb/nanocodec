//! AV2 multi-symbol range coding and bypass bits, with bounded native decoding.
//!
//! AVM v1.0.0 `avm_dsp/{entenc,entdec,entcode,prob}` is the reference (Clear
//! BSD + separate AOM patent terms). AV2 differs from AV1 in probability scaling,
//! true bypass coding and trained CDF adaptation rates. No AV1 coder is reused.
//! The output side keeps a 64-bit `low` window that is flushed, a few bytes
//! at a time and with backward carry propagation, only when it is about to
//! overflow (the libaom / SVT-AV1 v4.3.0 `od_ec_enc_normalize` scheme,
//! BSD-3-Clause-Clear; see `THIRD_PARTY.md`).
//!
//! A writer can also record its committed coding operations and replay them
//! once the tile is coded, filling in symbols that were deferred because
//! their value is only chosen after reconstruction (the CDEF strength index,
//! [`crate::cdef`]). Recorded symbols keep the probabilities they were coded
//! with, so the replay codes exactly the tile the live writer measured, plus
//! the deferred symbols, without coding any block twice.
//!
//! Rate-distortion trials price candidates without coding them: between
//! [`Writer::start_estimate`] and [`Writer::finish_estimate`] every symbol
//! adds its table rate ([`nc_encoder::symbol_cost`]) for the interval the
//! coder would narrow to, and adapts a scratch copy of the models as coding
//! would; nothing is coded and the tile's models and record are untouched.
//! Only the chosen candidate is then coded. Unlike AV1, whose CDFs carry
//! over between frames, AV2 tiles start from the defaults and adapt fast,
//! so a non-adapting estimate over-priced residual candidates by 2-4% in
//! static P frames; the scratch copy removes that bias. Scratch models
//! are copied on first use in each estimate, not as a whole set.

use crate::cdf_models::TileCdfs;
use nc_common::decode::{DecodeError, Result};
use nc_encoder::symbol_cost::{BitCounter, probability_cost_q9};

const TOP: u32 = 32768;
/// `pending` of a fresh writer: it crosses zero once a byte plus a carry
/// bit have accumulated in `low`.
const PENDING_START: i32 = -9;
/// Pending bits after which `low` is flushed: its 64 bits less a carry
/// byte and the 16 bits the next shift may add (libaom `56 - 16`).
const FLUSH_BITS: i32 = 40;
/// Bits of the 64-bit window above [`FLUSH_BITS`].
const WINDOW_SPARE: i32 = 64 - FLUSH_BITS;
/// Bypass bits shifted into `low` at a time (at most a symbol's shift).
const BYPASS_CHUNK_BITS: u32 = 16;

fn validate_cdf(cdf: &[u16]) -> Result<()> {
    if !(2..=MAX_ALPHABET).contains(&cdf.len())
        || cdf.last() != Some(&0)
        || u32::from(cdf[0]) >= TOP
        || cdf.windows(2).any(|p| p[0] < p[1])
    {
        return Err(DecodeError::Malformed("AV2 invalid inverse CDF"));
    }
    Ok(())
}

/// Low bits of a 15-bit CDF edge that the coder drops.
const EDGE_DROPPED_BITS: u32 = 7;
/// Bits of a CDF edge that survive the coder's rounding.
const EDGE_KEPT_BITS: u32 = TOP.trailing_zeros() - EDGE_DROPPED_BITS;
/// Bits of a coded edge: the kept 8 bits scaled up to 12.
const EDGE_BITS: u32 = 12;
/// The minimum-probability increments are in 1/16 of an edge step.
const INCREMENT_STEPS: usize = 16;

/// AVM models have at most this many symbols.
const MAX_ALPHABET: usize = 16;

/// AVM's minimum-probability increments by alphabet size and symbol.
const EDGE_INCREMENTS: [[u8; MAX_ALPHABET]; MAX_ALPHABET + 1] = {
    let mut table = [[0; MAX_ALPHABET]; MAX_ALPHABET + 1];
    let mut count = 2;
    while count <= MAX_ALPHABET {
        let mut symbol = 0;
        while symbol < count {
            table[count][symbol] = (INCREMENT_STEPS * (count - 1 - symbol) / count) as u8;
            symbol += 1;
        }
        count += 1;
    }
    table
};

/// The change in minimum increment between the two edges of a symbol.
/// The top edge of symbol zero has no increment.
const WIDTH_INCREMENTS: [[i8; MAX_ALPHABET]; MAX_ALPHABET + 1] = {
    let mut table = [[0; MAX_ALPHABET]; MAX_ALPHABET + 1];
    let mut count = 2;
    while count <= MAX_ALPHABET {
        let mut previous = 0;
        let mut symbol = 0;
        while symbol < count {
            let next = EDGE_INCREMENTS[count][symbol] as i8;
            table[count][symbol] = previous - next;
            previous = next;
            symbol += 1;
        }
        count += 1;
    }
    table
};

/// A priced interval has only 12 bits of precision. Tabulate the shared
/// Q9 cost at each possible width rather than normalizing it per symbol.
static EDGE_COSTS_Q9: [u16; (1 << EDGE_BITS) + 1] = {
    let mut table = [0; (1 << EDGE_BITS) + 1];
    let mut width = 0;
    while width < table.len() {
        table[width] = probability_cost_q9((width as u32) << (15 - EDGE_BITS)) as u16;
        width += 1;
    }
    table
};

/// The 12-bit edge the coder uses for inverse CDF value `probability` at
/// `symbol` of `count`: its top 8 bits plus AVM's minimum-probability
/// increment (`av2_prob_inc_tbl[n-2][s]`, `floor(16*(n-1-s)/n)`).
fn coded_edge(probability: u16, symbol: usize, count: usize) -> u32 {
    let increment = u32::from(EDGE_INCREMENTS[count][symbol]);
    ((u32::from(probability) >> EDGE_DROPPED_BITS) << (EDGE_BITS - EDGE_KEPT_BITS)) + increment
}

fn scaled(probability: u16, range: u32, symbol: usize, count: usize) -> u32 {
    (((range >> 8) * coded_edge(probability, symbol, count)) >> 7) << 3
}

/// Rate of `symbol` under inverse CDF `cdf` in 1/512 bit, from the interval
/// the coder actually narrows to ([`coded_edge`]) rather than the raw CDF:
/// the edge rounding and minimum increments make near-certain symbols cost
/// several times the raw estimate (skip flags in static content) and cap
/// rare ones at about 9 bits. Inlined, so that the alphabet size of a
/// `Cdf<N>` is a constant in its divisions.
#[inline]
fn coded_cost_q9(cdf: &[u16], symbol: usize) -> u32 {
    let upper = if symbol == 0 { 0 } else { cdf[symbol - 1] };
    interval_cost_q9(symbol, cdf.len(), upper, cdf[symbol])
}

/// [`coded_cost_q9`] of `symbol` of `count` from its inverse CDF edges
/// (`upper` is ignored for symbol 0, whose upper edge is the range), as a
/// recording writer logs them.
#[inline]
fn interval_cost_q9(symbol: usize, count: usize, upper: u16, lower: u16) -> u32 {
    let current = u32::from(lower) >> EDGE_DROPPED_BITS;
    let previous = if symbol == 0 {
        1 << EDGE_KEPT_BITS
    } else {
        u32::from(upper) >> EDGE_DROPPED_BITS
    };
    let width = ((previous - current) << (EDGE_BITS - EDGE_KEPT_BITS)) as i32
        + i32::from(WIDTH_INCREMENTS[count][symbol]);
    u32::from(EDGE_COSTS_Q9[width as usize])
}

/// Rate of `symbol` under the fixed (non-adapting) inverse CDF `cdf`, in
/// 1/512 bit, as an estimate prices it.
pub(crate) fn fixed_cost_q9(cdf: &[u16], symbol: usize) -> u32 {
    coded_cost_q9(cdf, symbol)
}

/// An inherited model keeps 3/4 of its symbol count
/// (`reset_cdf_symbol_counter`: `(count * 3) >> 2`).
const INHERITED_COUNT_NUMERATOR: u8 = 3;
const INHERITED_COUNT_SHIFT: u8 = 2;

/// An inverse CDF and its three trained adaptation-rate offsets, plus the
/// rate estimate a scratch copy of it belongs to. Equality ignores the
/// estimate.
#[derive(Debug, Clone, Copy)]
pub struct Cdf<const N: usize> {
    inverse: [u16; N],
    count: u8,
    rate_offsets: [u8; 3],
    /// In a [`Writer`]'s scratch models: the estimate that last copied this
    /// model from the live one (copy on first use). Always 0 in live models.
    estimate: u32,
}

impl<const N: usize> PartialEq for Cdf<N> {
    fn eq(&self, other: &Self) -> bool {
        (self.inverse, self.count, self.rate_offsets)
            == (other.inverse, other.count, other.rate_offsets)
    }
}

impl<const N: usize> Eq for Cdf<N> {}

impl<const N: usize> Cdf<N> {
    /// Construct a 2..16-symbol CDF with AVM's stored rate offsets (not raw PARA).
    /// # Errors
    /// Rejects malformed probabilities or rates that cannot update 15-bit CDFs.
    pub fn new(inverse: [u16; N], rate_offsets: [u8; 3]) -> Result<Self> {
        validate_cdf(&inverse)?;
        if rate_offsets.iter().any(|&r| r > 13) {
            return Err(DecodeError::Malformed("AV2 CDF adaptation rate"));
        }
        Ok(Self {
            inverse,
            count: 0,
            rate_offsets,
            estimate: 0,
        })
    }

    /// Rate of `symbol` under this model as it stands, in 1/512 bit.
    #[inline]
    pub(crate) fn cost_q9(&self, symbol: usize) -> u32 {
        coded_cost_q9(&self.inverse, symbol)
    }

    /// Move the model back along its adaptation-rate schedule, keeping its
    /// probabilities: AVM `reset_cdf_symbol_counter` scales the symbol
    /// count by 3/4, applied to a frame's final models before later frames
    /// inherit them.
    pub fn restart_adaptation(&mut self) {
        self.count = (self.count * INHERITED_COUNT_NUMERATOR) >> INHERITED_COUNT_SHIFT;
    }

    /// Weigh in `other` at one eighth: probabilities and symbol counts
    /// alike (AVM `av2_avg_cdf_symbols`, dav2d `dav2d_cdf_pri_sec_average`
    /// on the inverse values and the count).
    pub fn average_with(&mut self, other: &Self) {
        const PRIMARY_WEIGHT: u32 = 7;
        const SHIFT: u32 = 3;
        let mix = |a: u32, b: u32| (a * PRIMARY_WEIGHT + b + (1 << (SHIFT - 1))) >> SHIFT;
        for (value, &second) in self.inverse[..N - 1].iter_mut().zip(&other.inverse) {
            *value = mix(u32::from(*value), u32::from(second)) as u16;
        }
        self.count = mix(u32::from(self.count), u32::from(other.count)) as u8;
    }

    /// Divide the probabilities and the symbol count by `1 << shift`,
    /// keeping the adaptation rates: the first of the terms that average
    /// several tiles' final models (dav2d `dav2d_cdf_shift`).
    pub fn scale_down(&mut self, shift: u32) {
        for value in &mut self.inverse[..N - 1] {
            *value >>= shift;
        }
        self.count >>= shift;
    }

    /// Add `other`'s probabilities and symbol count divided by
    /// `1 << shift` (each term rounded down), keeping this model's rates: a
    /// further term of the tile average (dav2d
    /// `dav2d_cdf_shift_accumulate`). The terms of at most `1 << shift`
    /// models sum to at most the largest of them.
    pub fn add_scaled(&mut self, other: &Self, shift: u32) {
        for (value, &term) in self.inverse[..N - 1].iter_mut().zip(&other.inverse) {
            *value += term >> shift;
        }
        self.count += other.count >> shift;
    }

    /// Current inverse probabilities, including the final zero boundary.
    #[must_use]
    pub const fn inverse(&self) -> &[u16; N] {
        &self.inverse
    }

    /// The entries below the coded symbol move towards the top and the
    /// others towards 0 (SVT-AV1 `update_cdf`). One fixed-length pass with
    /// a per-entry select rather than two loops split at the symbol: the
    /// alphabet size is a constant, so the pass vectorises without a
    /// remainder loop.
    #[inline]
    fn adapt(&mut self, symbol: usize) {
        let interval = usize::from(self.count > 15) + usize::from(self.count > 31);
        let rate = 2 + self.rate_offsets[interval];
        for (index, value) in self.inverse[..N - 1].iter_mut().enumerate() {
            let v = u32::from(*value);
            // Both arms stay within 0..=TOP, a 15-bit inverse CDF value.
            *value = if index < symbol {
                v + ((TOP - v) >> rate)
            } else {
                v - (v >> rate)
            } as u16;
        }
        self.count = (self.count + 1).min(32);
    }
}

/// One committed coding operation of a recording [`Writer`].
#[derive(Debug, Clone, Copy)]
enum Operation {
    /// A symbol coded with the inverse CDF values at its two edges
    /// (`upper` is unused for symbol 0, whose upper edge is the range).
    Symbol {
        symbol: u8,
        count: u8,
        upper: u16,
        lower: u16,
    },
    /// Bypass bits.
    Literal { value: u32, bits: u8 },
    /// A symbol whose value is chosen after the tile is coded.
    Deferred,
}

/// A run of a recording writer's operations after a mark
/// ([`Writer::save_after`]), put back by [`Writer::restore_after`].
#[derive(Debug, Default, Clone)]
pub(crate) struct SymbolRun(Vec<Operation>);

/// Per-tile native AV2 entropy writer; no global probability state.
#[derive(Debug)]
pub struct Writer {
    models: Option<Box<TileCdfs>>,
    /// Finished bytes; a carry out of `low` is added into them.
    out: Vec<u8>,
    low: u64,
    range: u32,
    /// Pending bits in `low`, offset by [`PENDING_START`].
    pending: i32,
    /// Committed operations, when recording for [`Writer::replay`].
    log: Option<Vec<Operation>>,
    /// Rate of everything priced since [`Writer::start_estimate`], while
    /// estimating instead of coding.
    estimate: Option<BitCounter>,
    /// The models an estimate prices and adapts. Each model is copied from
    /// `models` when an estimate first uses it (its `Cdf::estimate` is not
    /// `estimate_id`), so an estimate copies only the few models a block
    /// touches rather than the whole set.
    scratch: Option<Box<TileCdfs>>,
    /// Price estimates with the live models, frozen for the trial, instead
    /// of adapting a scratch copy ([`Self::freeze_estimates`]).
    frozen_estimates: bool,
    /// Frozen estimates price coefficient levels with the fitted model
    /// instead of the context walk ([`Self::model_coefficient_levels`]).
    modelled_levels: bool,
    /// Number of the current (or last) estimate; scratch models carrying
    /// another number are stale.
    estimate_id: u32,
    /// [`Self::coded_bits`] of a recording writer: the log's length when it
    /// last read and the bits of the operations up to there.
    priced: (usize, f64),
}

impl Default for Writer {
    fn default() -> Self {
        Self::new()
    }
}

impl Writer {
    /// Start a new independent entropy tile.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            models: None,
            out: Vec::new(),
            low: 0,
            range: TOP,
            pending: PENDING_START,
            log: None,
            estimate: None,
            scratch: None,
            estimate_id: 0,
            frozen_estimates: false,
            modelled_levels: false,
            priced: (0, 0.),
        }
    }

    /// Price rate estimates with the tile's live models as they stand,
    /// without adapting them within a trial (`av2.estimate_adaptation` 0):
    /// cheaper, and close because the live models already carry every
    /// coded block's adaptation.
    pub(crate) fn freeze_estimates(&mut self) {
        self.frozen_estimates = true;
    }

    /// Price instead of code until [`Self::finish_estimate`]: each symbol
    /// and bypass bit adds its rate, and adaptive models adapt in a scratch
    /// copy as they would when coded, so the estimate follows the coded
    /// size within a candidate. The tile's own models, its output and its
    /// record are untouched, and deferred symbols are skipped (they are
    /// priced when they are filled in).
    pub(crate) fn start_estimate(&mut self) {
        debug_assert!(self.estimate.is_none(), "rate estimates do not nest");
        self.estimate = Some(BitCounter::default());
        // A tile prices far fewer than 2^32 candidates.
        self.estimate_id = self
            .estimate_id
            .checked_add(1)
            .expect("estimate numbers do not wrap");
        // Frozen estimates price from the live models and never read the
        // scratch copy.
        if self.frozen_estimates {
            return;
        }
        if let (None, Some(models)) = (&self.scratch, self.models.as_deref()) {
            // Live models carry estimate 0, so every copied model is stale.
            self.scratch = Some(Box::new(models.clone()));
        }
    }

    /// Price the coefficient levels of frozen estimates with the fitted
    /// model (`av2.coeff_rate_model`, `coeff::rate_model`) instead of the
    /// context walk.
    pub(crate) fn model_coefficient_levels(&mut self) {
        self.modelled_levels = true;
    }

    /// Whether a frozen estimate runs whose coefficient levels are
    /// modelled ([`Self::model_coefficient_levels`]).
    pub(crate) fn models_coefficient_levels(&self) -> bool {
        self.modelled_levels && self.estimates_frozen_now()
    }

    /// Whether a frozen estimate runs ([`Self::freeze_estimates`]): a
    /// caller may then price a whole syntax element from
    /// [`Self::live_models`] directly and add the total with
    /// [`Self::add_estimate_q9`].
    pub(crate) fn estimates_frozen_now(&self) -> bool {
        self.estimate.is_some() && self.frozen_estimates
    }

    /// The tile's live adaptive models, or `None` when it does not adapt.
    pub(crate) fn live_models(&mut self) -> Option<&mut TileCdfs> {
        self.models.as_deref_mut()
    }

    /// The running estimate so far, in 1/512 bit.
    pub(crate) fn estimate_q9(&self) -> u32 {
        self.estimate.as_ref().expect("an estimate is running").q9()
    }

    /// Add `q9` (1/512 bit) priced under the live probabilities to the
    /// running estimate.
    pub(crate) fn add_estimate_q9(&mut self, q9: u32) {
        self.estimate
            .as_mut()
            .expect("an estimate is running")
            .add_q9(q9);
    }

    /// Stop estimating and return the bits priced since
    /// [`Self::start_estimate`].
    pub(crate) fn finish_estimate(&mut self) -> f64 {
        self.estimate
            .take()
            .map_or(0.0, |counter| f64::from(counter.bits()))
    }

    /// Record every committed operation from now on, so that
    /// [`Self::replay`] can code them after the symbols already coded,
    /// with deferred symbols filled in; the recording writer itself only
    /// adapts its models and logs. Recording that has started already
    /// goes on.
    pub(crate) fn record(&mut self) {
        self.log.get_or_insert_with(Vec::new);
    }

    /// The length of the recording: a mark for [`Self::bits_since`],
    /// [`Self::save_after`] and [`Self::restore_after`].
    pub(crate) fn mark(&self) -> usize {
        self.log
            .as_ref()
            .expect("marks need a recording writer")
            .len()
    }

    /// Bits of the operations recorded since `mark`, priced as estimates
    /// price them (the coded interval's width, [`interval_cost_q9`];
    /// bypass bits one each; deferred symbols, whose value is not chosen
    /// yet, nothing).
    pub(crate) fn bits_since(&self, mark: usize) -> f32 {
        let log = self.log.as_ref().expect("marks need a recording writer");
        let mut counter = BitCounter::default();
        for operation in &log[mark..] {
            match *operation {
                Operation::Symbol {
                    symbol,
                    count,
                    upper,
                    lower,
                } => counter.add_q9(interval_cost_q9(
                    usize::from(symbol),
                    usize::from(count),
                    upper,
                    lower,
                )),
                Operation::Literal { bits, .. } => counter.add_bypass(u32::from(bits)),
                Operation::Deferred => {}
            }
        }
        counter.bits()
    }

    /// Copy the operations recorded since `mark` into `run`.
    pub(crate) fn save_after(&self, mark: usize, run: &mut SymbolRun) {
        let log = self.log.as_ref().expect("marks need a recording writer");
        run.0.clear();
        run.0.extend_from_slice(&log[mark..]);
    }

    /// Replace the operations recorded since `mark` with `run`.
    pub(crate) fn restore_after(&mut self, mark: usize, run: &SymbolRun) {
        let log = self.log.as_mut().expect("marks need a recording writer");
        log.truncate(mark);
        log.extend_from_slice(&run.0);
        // A reading that priced operations from `mark` on is stale, even
        // where the log has since grown back past it.
        if mark < self.priced.0 {
            self.priced = (0, 0.);
        }
    }

    /// Bits the tile holds so far: the bytes the coder finished and the bits
    /// pending in it, plus the recorded operations priced as
    /// [`Self::bits_since`] prices them (deferred symbols, chosen later, add
    /// nothing). In-frame rate control (`rate.in_frame`) reads this after
    /// every superblock row, so each recorded operation is priced once,
    /// unless the log changed before the last reading
    /// ([`Self::restore_after`]). As `nc_av1::range_coder`'s `coded_bits`.
    pub(crate) fn coded_bits(&mut self) -> f64 {
        let finished =
            (self.out.len() * 8) as f64 + f64::from((self.pending - PENDING_START).max(0));
        let Some(logged) = self.log.as_ref().map(Vec::len) else {
            return finished;
        };
        let (from, bits) = if self.priced.0 <= logged {
            self.priced
        } else {
            (0, 0.)
        };
        let bits = bits + f64::from(self.bits_since(from));
        self.priced = (logged, bits);
        finished + bits
    }

    /// The tile's live adaptive models in their box (`None` when it does
    /// not adapt), so a caller can exchange them whole.
    pub(crate) fn models_box(&mut self) -> &mut Option<Box<TileCdfs>> {
        &mut self.models
    }

    /// Reserve a symbol whose value is chosen after the tile is coded: the
    /// live coder codes nothing here and [`Self::replay`] asks for it.
    /// Its probability models must not be used by any other syntax, so they
    /// are still untouched when the replay codes it.
    /// Returns whether it reserved one (estimates reserve nothing).
    pub(crate) fn defer(&mut self) -> bool {
        if self.estimate.is_some() {
            return false;
        }
        self.log
            .as_mut()
            .expect("deferred symbols need a recording writer")
            .push(Operation::Deferred);
        true
    }

    /// Enable normative within-tile adaptation from fresh frame defaults.
    /// Call before coding any symbols, once for each tile.
    pub fn enable_adaptation(&mut self, qindex: u8) {
        self.models = Some(Box::new(TileCdfs::new(qindex)));
    }

    /// Adapt within the tile starting from `models` (a reference frame's
    /// final models: cross-frame context) instead of the defaults.
    pub fn adapt_from(&mut self, models: TileCdfs) {
        self.models = Some(Box::new(models));
    }

    /// Code a syntax model, retaining fixed probabilities when adaptation is off.
    /// # Errors
    /// Rejects invalid CDFs or symbols outside the alphabet.
    pub fn model<const N: usize>(
        &mut self,
        symbol: usize,
        fixed: &[u16],
        select: impl Fn(&mut TileCdfs) -> &mut Cdf<N>,
    ) -> Result<()> {
        let Some(models) = self.models.as_deref_mut() else {
            return self.fixed(symbol, fixed);
        };
        if let Some(counter) = self.estimate.as_mut() {
            if self.frozen_estimates {
                // Price with the live model as it stands; no scratch copy
                // and no adaptation inside the trial.
                if symbol >= N {
                    return Err(DecodeError::Malformed("AV2 symbol outside CDF"));
                }
                counter.add_q9(coded_cost_q9(&select(models).inverse, symbol));
                return Ok(());
            }
            let scratch = self
                .scratch
                .as_deref_mut()
                .expect("an adaptive estimate has its scratch models");
            let cdf = select(scratch);
            if cdf.estimate != self.estimate_id {
                *cdf = *select(models);
                cdf.estimate = self.estimate_id;
            }
            // Adaptive CDFs are valid by construction (`Cdf::new`).
            if symbol >= N {
                return Err(DecodeError::Malformed("AV2 symbol outside CDF"));
            }
            counter.add_q9(coded_cost_q9(&cdf.inverse, symbol));
            cdf.adapt(symbol);
            return Ok(());
        }
        let cdf = select(models);
        let Some(&lower) = cdf.inverse.get(symbol) else {
            return Err(DecodeError::Malformed("AV2 symbol outside CDF"));
        };
        let upper = if symbol == 0 {
            0
        } else {
            cdf.inverse[symbol - 1]
        };
        // The interval uses the old probabilities. With its bounds copied,
        // the model can adapt in place before the writer emits the symbol.
        cdf.adapt(symbol);
        self.write_interval(symbol, N, upper, lower);
        Ok(())
    }

    /// The inverse CDF the next [`Self::model`] call with `fixed` and
    /// `select` would code with outside an estimate: the live adaptive model,
    /// or `fixed` when the tile does not adapt.
    pub(crate) fn current<const N: usize>(
        &self,
        fixed: &[u16; N],
        select: impl Fn(&TileCdfs) -> &Cdf<N>,
    ) -> [u16; N] {
        self.models
            .as_deref()
            .map_or(*fixed, |models| *select(models).inverse())
    }

    /// Rate in 1/512 bit of coding `symbol` with the model the next
    /// [`Self::model`] call with `fixed` and `select` would use outside an
    /// estimate (the live adaptive model, or `fixed`), without coding or
    /// adapting anything: the trellis prices many candidate levels against
    /// the tile's probabilities as they stand.
    pub(crate) fn price_q9<const N: usize>(
        &mut self,
        symbol: usize,
        fixed: &[u16],
        select: impl Fn(&mut TileCdfs) -> &mut Cdf<N>,
    ) -> u32 {
        match self.models.as_deref_mut() {
            Some(models) => coded_cost_q9(&select(models).inverse, symbol),
            None => coded_cost_q9(fixed, symbol),
        }
    }

    /// Write a symbol without updating the CDF (`disable_cdf_update = 1`).
    /// # Errors
    /// Rejects an invalid CDF or a symbol outside its alphabet.
    #[inline]
    pub fn fixed(&mut self, symbol: usize, cdf: &[u16]) -> Result<()> {
        validate_cdf(cdf)?;
        self.code_valid(symbol, cdf)
    }

    /// [`Self::fixed`] for a CDF known to be valid: an adaptive [`Cdf`]
    /// is validated when built and adaptation keeps it valid, so its
    /// symbols skip the per-symbol check of every entry.
    #[inline]
    fn code_valid(&mut self, symbol: usize, cdf: &[u16]) -> Result<()> {
        debug_assert!(validate_cdf(cdf).is_ok());
        if symbol >= cdf.len() {
            return Err(DecodeError::Malformed("AV2 symbol outside CDF"));
        }
        if let Some(counter) = self.estimate.as_mut() {
            counter.add_q9(coded_cost_q9(cdf, symbol));
            return Ok(());
        }
        let upper = if symbol == 0 { 0 } else { cdf[symbol - 1] };
        self.write_interval(symbol, cdf.len(), upper, cdf[symbol]);
        Ok(())
    }

    /// Emit the interval already read from the CDF.
    #[inline]
    fn write_interval(&mut self, symbol: usize, count: usize, upper: u16, lower: u16) {
        if self.log.is_some() {
            // A recording writer's own interval is never output: the replay
            // codes the tile again from the log (coding it live as well was
            // ~1.2% of the encoder's Jetson cycles).
            // Alphabets have at most 16 symbols (`validate_cdf`).
            self.log_operation(Operation::Symbol {
                symbol: symbol as u8,
                count: count as u8,
                upper,
                lower,
            });
        } else {
            self.code_interval(symbol, count, upper, lower);
        }
    }

    /// Append to the recording. Kept out of line so that symbol coding,
    /// inlined at every call site, stays small when not recording.
    #[inline(never)]
    fn log_operation(&mut self, operation: Operation) {
        if let Some(log) = self.log.as_mut() {
            log.push(operation);
        }
    }

    /// Narrow the interval to `symbol` of `count`, whose inverse CDF edges
    /// are `upper` (ignored for symbol 0) and `lower`.
    #[inline]
    fn code_interval(&mut self, symbol: usize, count: usize, upper: u16, lower: u16) {
        let upper = if symbol == 0 {
            self.range
        } else {
            scaled(upper, self.range, symbol - 1, count)
        };
        let lower = scaled(lower, self.range, symbol, count);
        self.low += u64::from(self.range - upper);
        self.range = upper - lower;
        self.normalize();
    }

    /// Write a symbol and apply final AV2's trained-rate adaptation.
    /// # Errors
    /// Rejects symbols outside the alphabet.
    pub fn symbol<const N: usize>(&mut self, symbol: usize, cdf: &mut Cdf<N>) -> Result<()> {
        if let Some(counter) = self.estimate.as_mut() {
            // A caller's own model is priced but left as it is.
            if symbol >= N {
                return Err(DecodeError::Malformed("AV2 symbol outside CDF"));
            }
            counter.add_q9(coded_cost_q9(&cdf.inverse, symbol));
            return Ok(());
        }
        self.code_valid(symbol, &cdf.inverse)?;
        cdf.adapt(symbol);
        Ok(())
    }

    /// Write true bypass bits, most significant first, without changing range.
    /// # Errors
    /// Rejects widths above 32 and values that exceed their declared width.
    pub fn literal(&mut self, value: u32, bits: u32) -> Result<()> {
        if bits > 32 || (bits < 32 && value >= (1 << bits)) {
            return Err(DecodeError::Malformed("AV2 bypass literal exceeds width"));
        }
        if let Some(counter) = self.estimate.as_mut() {
            counter.add_bypass(bits);
            return Ok(());
        }
        if self.log.is_some() {
            // Coded by the replay only (as symbols).
            self.log_operation(Operation::Literal {
                value,
                bits: bits as u8,
            });
            return Ok(());
        }
        // Range is constant across bypass bits: shift `low` by up to 16 at a
        // time and add the chunk's share of the range, flushing first when
        // the shift would overflow the window.
        let mut remaining = bits;
        while remaining != 0 {
            let count = remaining.min(BYPASS_CHUNK_BITS);
            let chunk = (value >> (remaining - count)) & ((1 << count) - 1);
            if self.pending + count as i32 >= FLUSH_BITS {
                self.flush(0);
            }
            self.low = (self.low << count) + u64::from(self.range) * u64::from(chunk);
            self.pending += count as i32;
            remaining -= count;
        }
        Ok(())
    }

    /// Renormalise after an interval: shift `range` back into [32768,
    /// 65536) and `low` with it, flushing first when `low` would overflow
    /// its window.
    #[inline]
    fn normalize(&mut self) {
        let shift = self.range.leading_zeros() - 16;
        if self.pending + shift as i32 >= FLUSH_BITS {
            self.flush(shift as i32);
        } else {
            self.low <<= shift;
            self.pending += shift as i32;
        }
        self.range <<= shift;
    }

    /// Move the whole bytes of `low` that are final to the output, carrying
    /// into the bytes already there, then shift it by `bits` (any number of
    /// bits is final once `pending` is not negative; the 64-bit
    /// window of libaom / SVT-AV1 `od_ec_enc_normalize`; see
    /// `nc_av1::range_coder`).
    #[cold]
    #[inline(never)]
    fn flush(&mut self, bits: i32) {
        let s = self.pending + bits;
        // Whole bytes ready, plus the byte the counter's offset holds back.
        let ready_bits = (s & !7) + 8;
        let kept_bits = (self.pending + WINDOW_SPARE - ready_bits) as u32;
        let output = self.low >> kept_bits;
        if output & (1 << ready_bits) != 0 {
            nc_common::propagate_carry(&mut self.out);
        }
        // The carry bit falls off the top of the shifted window.
        let window = (output << (64 - ready_bits)).to_be_bytes();
        let len = self.out.len();
        self.out.extend_from_slice(&window);
        self.out.truncate(len + (ready_bits >> 3) as usize);
        self.low = (self.low & ((1 << kept_bits) - 1)) << bits;
        self.pending = (s & 7) - 8;
    }

    /// Finish a recording writer's tile: code its operations after the
    /// symbols it coded before recording, calling `fill` at each deferred
    /// symbol (in coding order) to code it there. `fill` sees this writer's final models, in
    /// which the deferred symbols' models are still at their initial
    /// values. A writer that did not record just finishes. Returns the
    /// tile's bytes and its final models (`None` when it did not adapt).
    /// # Errors
    /// Propagates errors from `fill`.
    pub(crate) fn replay(
        mut self,
        mut fill: impl FnMut(&mut Self) -> Result<()>,
    ) -> Result<(Vec<u8>, Option<Box<TileCdfs>>)> {
        let Some(log) = self.log.take() else {
            return Ok(self.finish_with_models());
        };
        let mut replay = Self {
            models: self.models.take(),
            out: std::mem::take(&mut self.out),
            low: self.low,
            range: self.range,
            pending: self.pending,
            ..Self::new()
        };
        for operation in log {
            match operation {
                Operation::Symbol {
                    symbol,
                    count,
                    upper,
                    lower,
                } => replay.code_interval(usize::from(symbol), usize::from(count), upper, lower),
                Operation::Literal { value, bits } => replay.literal(value, u32::from(bits))?,
                Operation::Deferred => fill(&mut replay)?,
            }
        }
        Ok(replay.finish_with_models())
    }

    /// [`Self::finish`], also returning the tile's final models (`None`
    /// when it did not adapt).
    #[must_use]
    pub fn finish_with_models(mut self) -> (Vec<u8>, Option<Box<TileCdfs>>) {
        let models = self.models.take();
        (self.finish(), models)
    }

    /// Finish the tile with AV2's minimal interval termination and carry handling.
    #[must_use]
    pub fn finish(mut self) -> Vec<u8> {
        debug_assert!(
            self.log.is_none(),
            "a recording writer codes nothing live: finish it by replay"
        );
        let mut c = self.pending;
        let mut end = ((self.low + 0x3fff) & !0x3fff_u64) | 0x4000;
        // `pending >= PENDING_START`, so at least one byte is emitted.
        while 10 + c > 0 {
            let shift = (c + 16) as u32;
            let value = end >> shift;
            if value & 0x100 != 0 {
                nc_common::propagate_carry(&mut self.out);
            }
            self.out.push(value as u8);
            end &= (1 << shift) - 1;
            c -= 8;
        }
        self.out
    }
}

/// Bits of the reader's window.
const WINDOW_BITS: i32 = u64::BITS as i32;
/// Bits of the arithmetic value at the top of the window: 16 for the
/// value below the range, one more for a bypass bit shifted in before it
/// is compared with the range.
const VALUE_BITS: i32 = 17;
/// Where the value starts in the window.
const VALUE_SHIFT: i32 = WINDOW_BITS - VALUE_BITS;
/// Bits `Reader::new` reads into the value (AVM `od_ec_dec_init`).
const INIT_BITS: i32 = 15;
/// Implicit zero bits that may follow a tile's final byte.
const PADDING_BITS: usize = 15;

/// Bounded AV2 entropy reader using a direct 15-bit arithmetic interval.
///
/// The value sits at the top of a 64-bit window whose lower bits hold the
/// next stream bits, so renormalisation is one shift and a refill of whole
/// bytes every few symbols, not a loop over single bits (the design of the
/// AV1 reader, after dav1d's `msac`). Reading the 16th implicit zero bit
/// past the data is an error, exactly as a bit-at-a-time reader finds it.
#[derive(Debug)]
pub struct Reader<'a> {
    models: Option<Box<TileCdfs>>,
    state: SymbolReader<'a>,
}

/// The range state and input window. Keep these separate from the model
/// storage so decoding can borrow one CDF in place.
#[derive(Debug)]
struct SymbolReader<'a> {
    /// The tile's data not yet in the window.
    data: &'a [u8],
    /// The whole tile, for the trailing bits `exit_symbol` checks.
    tile: &'a [u8],
    /// The value in the top [`VALUE_BITS`], then the next stream bits.
    window: u64,
    /// Stream bits in the window below the value; negative when a shift
    /// took more than were there.
    bits: i32,
    /// Stream bits shifted into the value so far, and the most that may be.
    consumed: usize,
    limit: usize,
    range: u32,
}

impl<'a> Reader<'a> {
    /// Stream bits shifted into the value so far (analysis: differences
    /// give what a block cost).
    #[cfg(feature = "analysis")]
    #[must_use]
    pub(crate) fn bits_consumed(&self) -> usize {
        self.state.consumed
    }

    /// The arithmetic decoder's range (block traces print it, as dav2d's
    /// `DEBUG_BLOCK_INFO` prints `rng`).
    #[must_use]
    pub(crate) fn range(&self) -> u32 {
        self.state.range
    }

    /// Start one tile. At most 15 implicit zero bits may follow its final byte.
    /// # Errors
    /// Rejects empty input.
    pub fn new(data: &'a [u8]) -> Result<Self> {
        if data.is_empty() {
            return Err(DecodeError::Truncated);
        }
        let mut state = SymbolReader {
            data,
            tile: data,
            window: 0,
            bits: -INIT_BITS,
            consumed: INIT_BITS as usize,
            limit: data.len() * 8 + PADDING_BITS,
            range: TOP,
        };
        state.refill();
        Ok(Self {
            models: None,
            state,
        })
    }

    /// Enable normative within-tile adaptation before reading syntax symbols.
    pub fn enable_adaptation(&mut self, qindex: u8) {
        self.models = Some(Box::new(TileCdfs::new(qindex)));
    }

    /// Adapt within the tile starting from `models` (cross-frame context).
    pub fn adapt_from(&mut self, models: TileCdfs) {
        self.models = Some(Box::new(models));
    }

    /// The tile's models after its last symbol; `None` when it did not
    /// adapt.
    #[must_use]
    pub fn into_models(self) -> Option<Box<TileCdfs>> {
        self.models
    }

    /// Decode a syntax model with the tile's signalled adaptation policy.
    /// # Errors
    /// Rejects malformed CDFs, truncated streams and invalid intervals.
    pub fn model<const N: usize>(
        &mut self,
        fixed: &[u16],
        select: impl FnOnce(&mut TileCdfs) -> &mut Cdf<N>,
    ) -> Result<usize> {
        if let Some(models) = self.models.as_deref_mut() {
            self.state.symbol(select(models))
        } else {
            self.state.fixed(fixed)
        }
    }

    /// Read one symbol with fixed probabilities.
    /// # Errors
    /// Rejects malformed CDFs, invalid intervals and exhausted input.
    pub fn fixed(&mut self, cdf: &[u16]) -> Result<usize> {
        self.state.fixed(cdf)
    }

    /// Read a symbol and apply final AV2's trained-rate adaptation.
    /// # Errors
    /// Rejects invalid intervals and exhausted input.
    pub fn symbol<const N: usize>(&mut self, cdf: &mut Cdf<N>) -> Result<usize> {
        self.state.symbol(cdf)
    }

    /// `exit_symbol()` after the tile's last symbol (AV1 §8.2.4, which
    /// AV2 keeps): the bit at `trailingBitPosition`, the count of bits
    /// renormalisation shifted in, is 1 and every later bit of the tile is
    /// 0. A tile cut short reads implicit zeros past its end and is
    /// rejected here, as is one that ended away from its trailing bit.
    /// # Errors
    /// `Truncated` when the symbols read past the tile's data, `Malformed`
    /// when the trailing and padding bits do not follow them.
    pub fn exit(&self) -> Result<()> {
        let tile = self.state.tile;
        let trailing = self.state.consumed - INIT_BITS as usize;
        let byte = trailing / 8;
        let Some(&last) = tile.get(byte) else {
            return Err(DecodeError::Truncated);
        };
        let tail_bits = 8 - trailing % 8;
        let tail = u32::from(last) & ((1 << tail_bits) - 1);
        if tail != 1 << (tail_bits - 1) || tile[byte + 1..].iter().any(|&b| b != 0) {
            return Err(DecodeError::Malformed("AV2 tile trailing bits"));
        }
        Ok(())
    }

    /// Read true bypass bits with no probability scaling or adaptation.
    /// # Errors
    /// Rejects widths above 32 and exhausted input.
    pub fn literal(&mut self, bits: u32) -> Result<u32> {
        self.state.literal(bits)
    }
}

impl SymbolReader<'_> {
    /// Load whole bytes below the current value. At the end of the tile
    /// the zero-filled window is valid only through the permitted padding.
    #[cold]
    #[inline(never)]
    fn refill(&mut self) {
        let mut shift = VALUE_SHIFT - 8 - self.bits;
        if let Some(word) = self.data.first_chunk::<8>() {
            let bytes = (shift / 8 + 1) as usize;
            let bits = 8 * bytes as i32;
            self.window |= (u64::from_be_bytes(*word) >> (WINDOW_BITS - bits)) << (shift & 7);
            self.data = &self.data[bytes..];
            shift -= bits;
        } else {
            while shift >= 0 {
                let Some((&byte, rest)) = self.data.split_first() else {
                    shift = -8;
                    break;
                };
                self.data = rest;
                self.window |= u64::from(byte) << shift;
                shift -= 8;
            }
        }
        let buffered = VALUE_SHIFT - 8 - shift;
        let remaining = self
            .limit
            .saturating_sub(self.consumed)
            .min(VALUE_SHIFT as usize);
        self.bits = buffered.min(remaining as i32);
    }

    /// Shift `count` stream bits into the value. A nonnegative window
    /// counter guarantees this stays within the tile plus its padding.
    #[inline]
    fn shift_in(&mut self, count: u32) -> Result<()> {
        self.window <<= count;
        self.bits -= count as i32;
        self.consumed += count as usize;
        if self.bits < 0 {
            if self.consumed > self.limit {
                return Err(DecodeError::Truncated);
            }
            self.refill();
        }
        Ok(())
    }

    /// The arithmetic value.
    #[inline]
    fn value(&self) -> u32 {
        (self.window >> VALUE_SHIFT) as u32
    }

    /// Renormalise until the range is at least [`TOP`] again.
    #[inline]
    fn normalize(&mut self) -> Result<()> {
        let shift = self.range.leading_zeros() - TOP.leading_zeros();
        self.range <<= shift;
        self.shift_in(shift)
    }

    fn fixed(&mut self, cdf: &[u16]) -> Result<usize> {
        validate_cdf(cdf)?;
        self.read_valid(cdf)
    }

    /// [`Self::fixed`] for a CDF known to be valid (see `Writer::code_valid`).
    #[inline]
    fn read_valid(&mut self, cdf: &[u16]) -> Result<usize> {
        debug_assert!(validate_cdf(cdf).is_ok());
        let value = self.value();
        let mut lower = 0;
        for (symbol, &probability) in cdf.iter().enumerate() {
            let upper = self.range - scaled(probability, self.range, symbol, cdf.len());
            if value < upper {
                self.window -= u64::from(lower) << VALUE_SHIFT;
                self.range = upper - lower;
                self.normalize()?;
                return Ok(symbol);
            }
            lower = upper;
        }
        Err(DecodeError::Malformed("AV2 entropy symbol"))
    }

    /// [`Self::read_valid`] of a two-symbol CDF, unrolled (decoding our
    /// 1080p and 600k streams: -0.08 % and -0.11 % instructions).
    #[inline]
    fn read_two<const N: usize>(&mut self, cdf: &mut Cdf<N>) -> Result<usize> {
        let range = self.range;
        let value = self.value();
        let first = range - scaled(cdf.inverse[0], range, 0, 2);
        let second = range - scaled(cdf.inverse[1], range, 1, 2);
        let symbol = if value < first {
            self.range = first;
            0
        } else if value < second {
            self.window -= u64::from(first) << VALUE_SHIFT;
            self.range = second - first;
            1
        } else {
            return Err(DecodeError::Malformed("AV2 entropy symbol"));
        };
        self.normalize()?;
        cdf.adapt(symbol);
        Ok(symbol)
    }

    /// Four-level coefficient models often land in the first interval.
    /// Keep that comparison and its fixed three-entry update inline; the
    /// other symbols are read out of line, so this path saves no
    /// callee-saved registers (inside it, the seven pushes and pops the
    /// other symbols' registers needed were a quarter of the instructions
    /// of every four-symbol read).
    #[inline]
    fn read_four<const N: usize>(&mut self, cdf: &mut Cdf<N>) -> Result<usize> {
        let range = self.range;
        let first = range - scaled(cdf.inverse[0], range, 0, 4);
        if self.value() < first {
            self.range = first;
            self.normalize()?;
            cdf.adapt(0);
            return Ok(0);
        }
        self.read_four_above(cdf, first)
    }

    /// [`Self::read_four`] of a value at or above the first interval's
    /// upper end `first`.
    #[inline(never)]
    fn read_four_above<const N: usize>(&mut self, cdf: &mut Cdf<N>, first: u32) -> Result<usize> {
        let range = self.range;
        let value = self.value();
        let second = range - scaled(cdf.inverse[1], range, 1, 4);
        let (symbol, lower, upper) = if value < second {
            (1, first, second)
        } else {
            let third = range - scaled(cdf.inverse[2], range, 2, 4);
            if value < third {
                (2, second, third)
            } else if value < range {
                (3, third, range)
            } else {
                return Err(DecodeError::Malformed("AV2 entropy symbol"));
            }
        };
        self.window -= u64::from(lower) << VALUE_SHIFT;
        self.range = upper - lower;
        self.normalize()?;
        cdf.adapt(symbol);
        Ok(symbol)
    }

    fn symbol<const N: usize>(&mut self, cdf: &mut Cdf<N>) -> Result<usize> {
        if N == 2 {
            return self.read_two(cdf);
        }
        if N == 4 {
            return self.read_four(cdf);
        }
        let symbol = self.read_valid(&cdf.inverse)?;
        cdf.adapt(symbol);
        Ok(symbol)
    }

    fn literal(&mut self, bits: u32) -> Result<u32> {
        if bits > 32 {
            return Err(DecodeError::Malformed("AV2 bypass width exceeds 32"));
        }
        // A longer bypass literal is long division by the unchanged
        // range. As in the CABAC bypass engine, divide the current value
        // followed by all the requested bits, then retain the remainder.
        // Short literals use the inlined comparisons. The serial path
        // also preserves how far a failed read consumes at tile end.
        if bits >= 5 && self.consumed + bits as usize <= self.limit {
            if self.bits < bits as i32 {
                self.refill();
            }
            let dividend = self.window >> (VALUE_SHIFT - bits as i32);
            let (value, remainder) = if bits <= u32::BITS - VALUE_BITS as u32 {
                let dividend = dividend as u32;
                let quotient = dividend / self.range;
                (quotient, u64::from(dividend - quotient * self.range))
            } else {
                let range = u64::from(self.range);
                let quotient = dividend / range;
                (quotient as u32, dividend - quotient * range)
            };
            let lower = (1_u64 << VALUE_SHIFT) - 1;
            self.window = (remainder << VALUE_SHIFT) | ((self.window << bits) & lower);
            self.bits -= bits as i32;
            self.consumed += bits as usize;
            return Ok(value);
        }
        let mut result = 0;
        for _ in 0..bits {
            self.shift_in(1)?;
            let bit = self.value() >= self.range;
            let bound = u64::from(self.range) << VALUE_SHIFT;
            self.window -= if bit { bound } else { 0 };
            result = (result << 1) | u32::from(bit);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_encoder::symbol_cost::COST_UNITS_PER_BIT;

    #[test]
    fn grouped_literals_match_single_bits_at_carry_boundaries() {
        for bits in 0..=32 {
            let maximum = if bits == 32 {
                u32::MAX
            } else {
                (1 << bits) - 1
            };
            for value in [0, maximum, maximum / 2] {
                for prefix in 0..16 {
                    let mut grouped = Writer::new();
                    let mut scalar = Writer::new();
                    grouped.literal(0, prefix).unwrap();
                    for _ in 0..prefix {
                        scalar.literal(0, 1).unwrap();
                    }
                    assert!(grouped.literal(0, 33).is_err());
                    if bits < 32 {
                        assert!(grouped.literal(maximum + 1, bits).is_err());
                    }
                    grouped.literal(value, bits).unwrap();
                    for bit in (0..bits).rev() {
                        scalar.literal((value >> bit) & 1, 1).unwrap();
                    }
                    assert_eq!(grouped.finish(), scalar.finish());
                }
            }
        }
    }

    #[test]
    fn estimates_leave_models_and_bytes_unchanged() {
        let fixed = [22_725, 21_668, 0];
        let mut baseline = Writer::new();
        let mut trial = Writer::new();
        baseline.enable_adaptation(120);
        trial.enable_adaptation(120);
        for index in 0..80 {
            let symbol = index % 3;
            baseline
                .model(symbol, &fixed, |m| &mut m.inter_mode[0])
                .unwrap();
            trial
                .model(symbol, &fixed, |m| &mut m.inter_mode[0])
                .unwrap();
            let models = trial.models.as_deref().cloned();
            trial.start_estimate();
            for step in 0..40 {
                trial
                    .model(step % 3, &fixed, |m| &mut m.inter_mode[0])
                    .unwrap();
                trial.literal(step as u32, 6).unwrap();
            }
            assert!(trial.finish_estimate() > 40.0 * 6.0);
            assert_eq!(trial.models.as_deref().cloned(), models);
        }
        assert_eq!(trial.models, baseline.models);
        assert_eq!(trial.finish(), baseline.finish());
    }

    #[test]
    fn estimates_copy_models_from_the_live_state() {
        let fixed = [22_725, 21_668, 0];
        let mut writer = Writer::new();
        writer.enable_adaptation(120);
        for index in 0..20 {
            let live = *writer.models.as_deref().unwrap().inter_mode[0].inverse();
            writer.start_estimate();
            for _ in 0..3 {
                writer
                    .model(index % 3, &fixed, |m| &mut m.inter_mode[0])
                    .unwrap();
            }
            let estimate = writer.finish_estimate();
            // The first symbol is priced from the live model; the scratch
            // copy then adapts, so repeats cost less than the first.
            let first = f64::from(coded_cost_q9(&live, index % 3)) / f64::from(COST_UNITS_PER_BIT);
            assert!(estimate > first && estimate < 3.0 * first);
            writer
                .model((index + 1) % 3, &fixed, |m| &mut m.inter_mode[0])
                .unwrap();
        }
    }

    #[test]
    fn estimates_price_from_cost_tables() {
        let fixed = [29000, 11000, 0];
        let mut writer = Writer::new();
        writer.enable_adaptation(120);
        for index in 0..64 {
            writer
                .model(index % 3, &fixed, |m| &mut m.inter_mode[0])
                .unwrap();
        }
        let adapted = *writer.models.as_deref().unwrap().inter_mode[0].inverse();
        writer.start_estimate();
        writer.literal(0x1234_5678, 32).unwrap();
        assert!((writer.finish_estimate() - 32.0).abs() < 1e-10);
        for symbol in 0..3 {
            writer.start_estimate();
            writer
                .model(symbol, &fixed, |m| &mut m.inter_mode[0])
                .unwrap();
            writer.fixed(symbol, &fixed).unwrap();
            let expected = coded_cost_q9(&adapted, symbol) + coded_cost_q9(&fixed, symbol);
            let expected = f64::from(expected) / f64::from(COST_UNITS_PER_BIT);
            assert!((writer.finish_estimate() - expected).abs() < 1e-6);
        }
        writer.start_estimate();
        assert!(writer.model(3, &fixed, |m| &mut m.inter_mode[0]).is_err());
        writer.finish_estimate();
    }

    #[test]
    fn coded_bits_counts_the_coder_and_reprices_a_replaced_log() {
        // Symbol 2 is likelier than symbol 3: it costs fewer bits.
        let cdf = [30000, 20000, 1000, 0];
        let mut direct = Writer::new();
        for _ in 0..400 {
            direct.fixed(3, &cdf).unwrap();
        }
        let coded = direct.coded_bits();
        let packet = direct.finish_with_models().0;
        assert!((coded - (packet.len() * 8) as f64).abs() <= 16.0);

        let mut recorded = Writer::new();
        recorded.record();
        let mark = recorded.mark();
        let mut cheap = SymbolRun::default();
        for _ in 0..8 {
            recorded.fixed(2, &cdf).unwrap();
        }
        recorded.save_after(mark, &mut cheap);
        let mut costly = SymbolRun::default();
        recorded.restore_after(mark, &costly);
        for _ in 0..8 {
            recorded.fixed(3, &cdf).unwrap();
        }
        recorded.save_after(mark, &mut costly);
        let costly_bits = recorded.coded_bits();
        assert!((costly_bits - f64::from(recorded.bits_since(mark))).abs() < 1e-3);
        // The same length of log, now holding the cheap symbols.
        recorded.restore_after(mark, &cheap);
        let cheap_bits = recorded.coded_bits();
        assert!((cheap_bits - f64::from(recorded.bits_since(mark))).abs() < 1e-3);
        assert!(cheap_bits < costly_bits);
    }

    #[test]
    fn replay_fills_deferred_symbols_and_skips_estimates() {
        let cdf = [29000, 11000, 0];
        let mut direct = Writer::new();
        direct.enable_adaptation(120);
        let mut recorded = Writer::new();
        recorded.enable_adaptation(120);
        recorded.record();
        for index in 0..300 {
            let symbol = index % 3;
            direct.fixed(symbol, &cdf).unwrap();
            recorded.fixed(symbol, &cdf).unwrap();
            if index % 7 == 0 {
                recorded.start_estimate();
                recorded.defer();
                recorded.literal(5, 3).unwrap();
                recorded.finish_estimate();
                direct
                    .model(index % 2, &[16_384, 0], |m| &mut m.cdef_index0[1])
                    .unwrap();
                recorded.defer();
            }
            direct.literal(index as u32 & 0xff, 8).unwrap();
            recorded.literal(index as u32 & 0xff, 8).unwrap();
        }
        let mut filled = 0;
        let (packet, _) = recorded
            .replay(|writer| {
                let symbol = filled % 2;
                filled += 1;
                writer.model(symbol, &[16_384, 0], |m| &mut m.cdef_index0[1])
            })
            .unwrap();
        assert_eq!(filled, 300_usize.div_ceil(7));
        assert_eq!(packet, direct.finish());
    }

    #[test]
    fn mixed_symbols_and_bypass_roundtrip() {
        let mut writer = Writer::new();
        let mut cdf = Cdf::new([30000, 16000, 5000, 0], [2, 3, 4]).unwrap();
        let mut state = 12345_u32;
        let mut values = Vec::new();
        for _ in 0..20000 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let symbol = (state >> 30) as usize;
            let bits = state % 17;
            let literal = (state >> 8) & ((1 << bits) - 1);
            writer.symbol(symbol, &mut cdf).unwrap();
            writer.literal(literal, bits).unwrap();
            values.push((symbol, literal, bits));
        }
        let packet = writer.finish();
        assert_eq!(
            packet,
            include_bytes!("../tests/data/avm-entropy.bin").as_slice()
        );
        let mut reader = Reader::new(&packet).unwrap();
        let mut decoded_cdf = Cdf::new([30000, 16000, 5000, 0], [2, 3, 4]).unwrap();
        for (symbol, literal, bits) in values {
            assert_eq!(reader.symbol(&mut decoded_cdf).unwrap(), symbol);
            assert_eq!(reader.literal(bits).unwrap(), literal);
        }
        assert_eq!(cdf, decoded_cdf);
    }

    #[test]
    fn all_alphabets_and_full_width_bypass() {
        for size in 2..=16 {
            let cdf: Vec<u16> = (0..size)
                .map(|i| (TOP as usize * (size - 1 - i) / size) as u16)
                .collect();
            let mut writer = Writer::new();
            for symbol in 0..size {
                writer.fixed(symbol, &cdf).unwrap();
                writer.literal(u32::MAX, 32).unwrap();
                writer.literal(0, 32).unwrap();
            }
            let packet = writer.finish();
            let mut reader = Reader::new(&packet).unwrap();
            for symbol in 0..size {
                assert_eq!(reader.fixed(&cdf).unwrap(), symbol);
                assert_eq!(reader.literal(32).unwrap(), u32::MAX);
                assert_eq!(reader.literal(32).unwrap(), 0);
            }
        }
    }

    #[test]
    fn rejects_bad_cdfs_and_exhausted_packets() {
        let mut writer = Writer::new();
        for cdf in [&[][..], &[0], &[32768, 0], &[1, 2, 0], &[100, 1]] {
            assert!(writer.fixed(0, cdf).is_err());
        }
        assert!(writer.fixed(2, &[16000, 0]).is_err());
        assert!(writer.literal(4, 2).is_err());
        assert!(Reader::new(&[]).is_err());
        let mut reader = Reader::new(&[0]).unwrap();
        assert!(reader.literal(32).is_err());
    }
}
