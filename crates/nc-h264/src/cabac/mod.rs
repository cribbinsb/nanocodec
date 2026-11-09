//! The CABAC arithmetic encoder and its context variables (H.264 §9.3).
//!
//! The engine is the byte-oriented form of §9.3.4 used by x264 and
//! openh264: `low` keeps the spec's 10-bit `codILow` in its low bits with
//! the not yet written code bits above it, renormalisation shifts by a
//! table-free leading-zero count instead of looping bit by bit, and whole
//! bytes are written once 8 code bits are final. A carry out of `low` is
//! added to the last written byte; runs of `0xff` bytes that a carry could
//! still change are held back (`outstanding`), which is what the spec's
//! `bitsOutstanding` does bit by bit. The output is bit-identical to the
//! literal flowcharts, which `reference.rs` keeps for the fuzz test below.
//! It is appended to a [`BitWriter`] that already holds the slice header and
//! `cabac_alignment_one_bit`s.

use nc_common::BitWriter;

use crate::tables::{CABAC_INIT_MN, CONTEXT_COUNT, RANGE_TAB_LPS, TRANS_IDX};

mod cost;
#[cfg(test)]
mod reference;
#[cfg(test)]
mod tests;

/// Number of `cabac_init_idc` values (§7.4.3: 0..=2), each selecting one
/// of the P-slice context initialisation tables.
pub const CABAC_INIT_IDC_COUNT: u8 = 3;

/// The slice type, as far as CABAC cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceKind {
    /// I slice.
    I,
    /// P slice.
    P,
}

impl SliceKind {
    /// Which `(m, n)` column of [`CABAC_INIT_MN`] initialises the contexts
    /// (H.264 §9.3.1.1): I slices have their own; P slices use the table
    /// `cabac_init_idc` selects (ignored for I slices, where it is absent).
    pub(crate) const fn init_column(self, cabac_init_idc: u8) -> usize {
        match self {
            Self::I => 0,
            Self::P => 1 + cabac_init_idc as usize,
        }
    }
}

pub use cost::{BinCosts, BitCounter};

/// The part of a macroblock's syntax that the following bins belong to, so
/// that a [`BitCounter`] can price the parts of a residual separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MbPart {
    /// Skip flag, type, prediction modes and motion.
    Header,
    /// Bins only present when some residual is coded (`mb_qp_delta`,
    /// `transform_size_8x8_flag`).
    ResidualShared,
    /// One luma 8x8 quadrant (raster index): its `coded_block_pattern` bin
    /// and residual blocks.
    Luma8x8(u8),
    /// Chroma `coded_block_pattern` bins and residual blocks.
    Chroma,
}

impl MbPart {
    /// Number of parts.
    pub(crate) const COUNT: usize = 7;

    /// Index of the part in `0..COUNT`.
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Header => 0,
            Self::ResidualShared => 1,
            Self::Luma8x8(b8) => 2 + b8 as usize,
            Self::Chroma => 6,
        }
    }
}

/// Where the syntax writers put their bins: the arithmetic encoder, or a
/// [`BitCounter`] that prices them without coding.
pub trait BinSink {
    /// A context-coded bin (`EncodeDecision`, §9.3.4.2).
    fn encode_decision(&mut self, ctx_idx: usize, bin: bool);
    /// A bypass bin (`EncodeBypass`, §9.3.4.4).
    fn encode_bypass(&mut self, bin: bool);
    /// The terminate bin (`EncodeTerminate`, §9.3.4.5).
    fn encode_terminate(&mut self, bin: bool);
    /// The bins that follow belong to `part` (only counters care).
    #[inline]
    fn begin_part(&mut self, _part: MbPart) {}
}

/// `codIRange` below this value triggers renormalisation (§9.3.4.3).
pub(crate) const RENORM_THRESHOLD: u32 = 256;
/// The two halves of the 10-bit `codILow` register.
#[cfg(test)]
pub(crate) const QUARTER: u32 = 256;
#[cfg(test)]
pub(crate) const HALF: u32 = 512;

/// One context variable: probability state and most probable symbol,
/// packed as `pStateIdx · 2 + valMPS` so the coder's tables are indexed by
/// one byte (no bounds checks in the per-bin path).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Context {
    state: u8,
}

/// `rangeTabLPS` by packed state (`pStateIdx · 2 + valMPS`), padded to 256
/// rows so that any `u8` index is in bounds.
const RANGE_LPS_BY_STATE: [[u8; 4]; 256] = {
    let mut table = [[0u8; 4]; 256];
    let mut packed = 0;
    while packed < 2 * RANGE_TAB_LPS.len() {
        table[packed] = RANGE_TAB_LPS[packed / 2];
        packed += 1;
    }
    table
};

/// The packed state after coding a bin: indexed by `state · 2 + bin` (as a
/// byte: packed states are below 128), the transitions of §9.3.4.2 (MPS:
/// `transIdxMPS`; LPS: `transIdxLPS`, swapping `valMPS` at `pStateIdx` 0).
const NEXT_STATE: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut packed = 0;
    while packed < 2 * TRANS_IDX.len() {
        let (p_state, mps) = (packed / 2, packed % 2);
        let (trans_lps, trans_mps) = TRANS_IDX[p_state];
        // bin == mps
        table[packed * 2 + mps] = trans_mps * 2 + mps as u8;
        // bin != mps
        let next_mps = if p_state == 0 { 1 - mps } else { mps };
        table[packed * 2 + (1 - mps)] = trans_lps * 2 + next_mps as u8;
        packed += 1;
    }
    table
};

impl Context {
    /// A context in probability state `p_state_idx` with MPS `val_mps`.
    const fn new(p_state_idx: u8, val_mps: bool) -> Self {
        Self {
            state: p_state_idx * 2 + val_mps as u8,
        }
    }

    /// `pStateIdx`.
    pub(crate) const fn p_state_idx(self) -> u8 {
        self.state / 2
    }

    /// `valMPS`.
    pub(crate) const fn val_mps(self) -> bool {
        self.state % 2 == 1
    }

    /// `rangeTabLPS` of this state at quarter `q_range_idx` (0..=3).
    #[allow(
        clippy::inline_always,
        reason = "once per bin: the hot path of the entropy coder"
    )]
    #[inline(always)]
    pub(crate) fn range_lps(self, q_range_idx: usize) -> u32 {
        u32::from(RANGE_LPS_BY_STATE[usize::from(self.state)][q_range_idx & 3])
    }

    /// This context after coding `bin` (§9.3.4.2).
    #[allow(
        clippy::inline_always,
        reason = "once per bin: the hot path of the entropy coder"
    )]
    #[inline(always)]
    pub(crate) fn next(self, bin: bool) -> Self {
        Self {
            state: NEXT_STATE[usize::from(self.state.wrapping_shl(1) | u8::from(bin))],
        }
    }

    /// Initialisation from `(m, n)` at `SliceQPY` (H.264 §9.3.1.1, eq. 9-5).
    pub(crate) fn init(m: i8, n: i8, slice_qp: u8) -> Self {
        let qp = i32::from(slice_qp.min(51));
        let pre_ctx_state = (((i32::from(m) * qp) >> 4) + i32::from(n)).clamp(1, 126);
        if pre_ctx_state <= 63 {
            Self::new((63 - pre_ctx_state) as u8, false)
        } else {
            Self::new((pre_ctx_state - 64) as u8, true)
        }
    }
}

impl BinSink for CabacEncoder {
    #[allow(
        clippy::inline_always,
        reason = "once per bin: the hot path of the entropy coder"
    )]
    #[inline(always)]
    fn encode_decision(&mut self, ctx_idx: usize, bin: bool) {
        Self::encode_decision(self, ctx_idx, bin);
    }

    #[allow(
        clippy::inline_always,
        reason = "once per bin: the hot path of the entropy coder"
    )]
    #[inline(always)]
    fn encode_bypass(&mut self, bin: bool) {
        Self::encode_bypass(self, bin);
    }

    fn encode_terminate(&mut self, bin: bool) {
        Self::encode_terminate(self, bin);
    }
}

/// Bits of `low` below the code bits: the spec's 10-bit `codILow`.
const LOW_BITS: i32 = 10;

/// A CABAC encoding engine for one slice.
#[derive(Debug)]
pub struct CabacEncoder {
    contexts: [Context; CONTEXT_COUNT],
    /// The spec's `codILow` in bits 9..0, preceded by `queue + 8` code
    /// bits that are not written yet (plus a possible carry above them).
    low: u32,
    range: u32,
    /// Code bits waiting in `low`, minus 8: a byte is written when it
    /// reaches 0. Starts at -9, which drops the spec's suppressed first bit.
    queue: i32,
    /// `0xff` bytes held back until it is known whether a carry turns them
    /// into `0x00`s (and increments the byte before them).
    outstanding: u32,
    /// Slice data bytes written so far.
    bytes: Vec<u8>,
    out: BitWriter,
}

impl CabacEncoder {
    /// Start a slice: `out` holds the slice header and must be byte aligned
    /// (after `cabac_alignment_one_bit`s, H.264 §7.3.4). Contexts are
    /// initialised for a `kind` slice with `cabac_init_idc` at `slice_qp`.
    pub fn new(out: BitWriter, kind: SliceKind, cabac_init_idc: u8, slice_qp: u8) -> Self {
        assert!(
            out.is_byte_aligned(),
            "CABAC slice data must start byte aligned"
        );
        let mut contexts = [Context::default(); CONTEXT_COUNT];
        for (ctx, mn) in contexts.iter_mut().zip(CABAC_INIT_MN.iter()) {
            let (m, n) = mn[kind.init_column(cabac_init_idc)];
            *ctx = Context::init(m, n, slice_qp);
        }
        // §9.3.1.2: initialisation of the arithmetic encoding engine.
        Self {
            contexts,
            low: 0,
            range: 510,
            queue: -9,
            outstanding: 0,
            bytes: Vec::with_capacity(4096),
            out,
        }
    }

    /// A [`BitCounter`] pricing bins with the current context states.
    pub fn bit_counter<'a>(&'a self, costs: &'a BinCosts) -> BitCounter<'a> {
        BitCounter::new(&self.contexts, costs)
    }

    /// `EncodeDecision` (§9.3.4.2) of `bin` with context `ctx_idx`.
    #[allow(
        clippy::inline_always,
        reason = "once per bin: the hot path of the entropy coder"
    )]
    #[inline(always)]
    pub fn encode_decision(&mut self, ctx_idx: usize, bin: bool) {
        let ctx = &mut self.contexts[ctx_idx];
        let range_lps = ctx.range_lps((self.range >> 6) as usize);
        self.range -= range_lps;
        if bin != ctx.val_mps() {
            self.low += self.range;
            self.range = range_lps;
        }
        *ctx = ctx.next(bin);
        // Most MPS bins leave the range at 256 or above: no renormalisation.
        if self.range < RENORM_THRESHOLD {
            self.renormalize();
        }
    }

    /// `EncodeBypass` (§9.3.4.4) of `bin`.
    #[allow(
        clippy::inline_always,
        reason = "once per bin: the hot path of the entropy coder"
    )]
    #[inline(always)]
    pub fn encode_bypass(&mut self, bin: bool) {
        self.low <<= 1;
        if bin {
            self.low += self.range;
        }
        self.queue += 1;
        if self.queue >= 0 {
            self.put_byte();
        }
    }

    /// `EncodeTerminate` (§9.3.4.5) of `bin` (ctxIdx 276). A `true` bin ends
    /// the slice and flushes the engine; the flush writes the
    /// `rbsp_stop_one_bit` itself.
    pub fn encode_terminate(&mut self, bin: bool) {
        self.range -= 2;
        if bin {
            self.low += self.range;
            self.flush();
        } else if self.range < RENORM_THRESHOLD {
            // As for decisions: a range of 256 or more needs no
            // renormalisation (one end_of_slice_flag per macroblock).
            self.renormalize();
        }
    }

    /// End the slice data: byte-align with zero bits (the stop bit was
    /// written by the final `encode_terminate(true)`) and return the RBSP.
    pub fn finish(mut self) -> Vec<u8> {
        self.out.put_bytes(&self.bytes);
        self.out.byte_align_zero();
        self.out.into_bytes()
    }

    /// `EncodeFlush` (§9.3.4.5): `codIRange = 2`, `RenormE` (a shift by 7),
    /// then `PutBit(codILow >> 9 & 1)` and `WriteBits(((codILow >> 7) & 3) |
    /// 1, 2)`. In this layout that writes every code bit down to bit 7 of
    /// `low`, with bit 7 forced to 1 (the `rbsp_stop_one_bit`); the bits
    /// below are dropped and the last byte is padded with zeros.
    fn flush(&mut self) {
        self.range = 2;
        self.renormalize();
        let low = (self.low | 0x80) >> 7;
        // `low` now holds the remaining code bits (`queue + 11` of them)
        // with a possible carry above.
        let count = (self.queue + LOW_BITS + 1) as u32;
        self.resolve(low >> count);
        let pad = (8 - count % 8) % 8;
        let mut bits = u64::from(low & ((1 << count) - 1)) << pad;
        let mut remaining = count + pad;
        while remaining > 0 {
            remaining -= 8;
            self.bytes.push((bits >> remaining) as u8);
            bits &= (1 << remaining) - 1;
        }
    }

    /// `RenormE` (§9.3.4.3) in one step: `codIRange` is doubled until it is
    /// at least 256, i.e. shifted by the number of leading zeros it has
    /// beyond the 9-bit range.
    #[allow(
        clippy::inline_always,
        reason = "once per bin: the hot path of the entropy coder"
    )]
    #[inline(always)]
    fn renormalize(&mut self) {
        let shift = self.range.leading_zeros().saturating_sub(23);
        self.range <<= shift;
        self.low <<= shift;
        self.queue += shift as i32;
        if self.queue >= 0 {
            self.put_byte();
        }
    }

    /// Write the top 8 code bits of `low` (resolving a carry into what was
    /// written before) once there are at least 8 of them. Out of line: it
    /// runs about once per 8 code bits.
    #[inline(never)]
    fn put_byte(&mut self) {
        let shift = self.queue + LOW_BITS;
        let out = self.low >> shift;
        self.low &= (1 << shift) - 1;
        self.queue -= 8;
        if out & 0xff == 0xff {
            self.outstanding += 1;
        } else {
            self.resolve(out >> 8);
            self.bytes.push(out as u8);
        }
    }

    /// Settle held-back bytes: add `carry` (0 or 1) to the last written byte
    /// and write the `0xff`s (which a carry turns into `0x00`s).
    fn resolve(&mut self, carry: u32) {
        if carry != 0
            && let Some(last) = self.bytes.last_mut()
        {
            *last = last.wrapping_add(1);
        }
        let held = if carry != 0 { 0x00 } else { 0xff };
        for _ in 0..self.outstanding {
            self.bytes.push(held);
        }
        self.outstanding = 0;
    }
}
