//! The CABAC arithmetic decoding engine (§9.3.1.2, §9.3.3.2): context
//! initialisation, regular, bypass and terminate decoding.
//!
//! `codIOffset` lives in the top [`OFFSET_BITS`] bits of a 64-bit window
//! whose lower bits are the next bits of the slice data, so a decision
//! compares and subtracts against the range shifted up to the same place
//! and renormalisation is one shift of the window: bytes are loaded only
//! when the lookahead runs out (every few dozen bins), eight at a time. The
//! decision itself has no data-dependent branch: the LPS / MPS outcome
//! selects the new range and window by mask, and one table gives the next
//! context state for either outcome. Past the end of the slice data the
//! engine reads zero bits: the macroblock count and end-of-slice checks
//! catch truncated slices.

use super::slice::SliceType;
use super::{DecodeError, Result};
use crate::tables::{CABAC_INIT_MN, CONTEXT_COUNT, RANGE_TAB_LPS, TRANS_IDX};

/// `codIRange` after initialisation (§9.3.1.2).
const INITIAL_RANGE: u32 = 510;
/// Bits of `codIOffset` (and of `codIRange` after renormalisation).
const OFFSET_BITS: u32 = 9;
/// Position of the lowest `codIOffset` bit in the window.
const OFFSET_SHIFT: u32 = u64::BITS - OFFSET_BITS;
/// Bytes loaded by one refill (fewer near the end of the data).
const REFILL_BYTES: usize = 8;
/// `preCtxState` bounds and the MPS split point (eq. 9-5).
const MIN_PRE_STATE: i32 = 1;
const MAX_PRE_STATE: i32 = 126;
const MPS_SPLIT: i32 = 63;
/// Probability states (`pStateIdx` 0..=63); a context byte is
/// `pStateIdx << 1 | valMPS`.
const STATES: usize = 64;
const CONTEXT_BYTES: usize = 2 * STATES;
/// Values of a context byte.
const BYTE_VALUES: usize = 1 << u8::BITS;
/// Largest exp-Golomb order a bypass suffix may reach before the value
/// would overflow (coefficient levels and motion vector differences).
const MAX_BYPASS_ORDER: u32 = 24;

/// `rangeTabLPS` (Table 9-44) indexed by the whole context byte. It has an
/// entry for every byte value (those above the last state are never used),
/// so a lookup needs no bounds check.
const RANGE_LPS: [[u8; 4]; BYTE_VALUES] = {
    let mut table = [[0; 4]; BYTE_VALUES];
    let mut ctx = 0;
    while ctx < CONTEXT_BYTES {
        table[ctx] = RANGE_TAB_LPS[ctx >> 1];
        ctx += 1;
    }
    table
};

/// The context byte after decoding a bin, at `ctx << 1 | is_lps`
/// (Table 9-45 `transIdxMPS` / `transIdxLPS`; an LPS in state 0 swaps
/// `valMPS`, §9.3.3.2.1.1); sized for every byte value like [`RANGE_LPS`].
const NEXT_CONTEXT: [u8; 2 * BYTE_VALUES] = {
    let mut table = [0; 2 * BYTE_VALUES];
    let mut ctx = 0;
    while ctx < CONTEXT_BYTES {
        let (state, mps) = (ctx >> 1, (ctx & 1) as u8);
        let (next_lps, next_mps) = TRANS_IDX[state];
        table[ctx << 1] = (next_mps << 1) | mps;
        let flipped = if state == 0 { 1 - mps } else { mps };
        table[(ctx << 1) | 1] = (next_lps << 1) | flipped;
        ctx += 1;
    }
    table
};

/// The arithmetic decoder of one slice.
pub(super) struct Cabac<'a> {
    data: &'a [u8],
    /// First byte of `data` not yet counted in `window`.
    next: usize,
    /// `codIOffset` in the top [`OFFSET_BITS`] bits, then `lookahead` valid
    /// bits of the data. Bits below those may already hold the following
    /// data bits (a refill loads whole words; reloading them is harmless).
    window: u64,
    /// Valid data bits below the offset; briefly negative after a
    /// renormalisation, until the refill that follows it.
    lookahead: i32,
    range: u32,
    /// `pStateIdx << 1 | valMPS` of every context variable.
    contexts: [u8; CONTEXT_COUNT],
}

impl<'a> Cabac<'a> {
    /// Initialise contexts for `slice_type` / `cabac_init_idc` at `qp`
    /// (§9.3.1.1) and the engine on `data` (the byte-aligned slice data).
    pub fn new(data: &'a [u8], slice_type: SliceType, cabac_init_idc: u8, qp: i32) -> Result<Self> {
        let column = match slice_type {
            SliceType::I => 0,
            SliceType::P => 1 + usize::from(cabac_init_idc),
        };
        let mut contexts = [0u8; CONTEXT_COUNT];
        for (ctx, mn) in contexts.iter_mut().zip(CABAC_INIT_MN.iter()) {
            let (m, n) = mn[column];
            let pre = (((i32::from(m) * qp.clamp(0, 51)) >> 4) + i32::from(n))
                .clamp(MIN_PRE_STATE, MAX_PRE_STATE);
            *ctx = if pre <= MPS_SPLIT {
                ((MPS_SPLIT - pre) << 1) as u8
            } else {
                (((pre - MPS_SPLIT - 1) << 1) | 1) as u8
            };
        }
        let mut cabac = Self {
            data,
            next: 0,
            window: 0,
            lookahead: 0,
            range: 0,
            contexts,
        };
        cabac.start_engine(0)?;
        Ok(cabac)
    }

    /// §9.3.1.2: `codIRange` = 510, `codIOffset` = the 9 bits at byte
    /// `start`.
    fn start_engine(&mut self, start: usize) -> Result<()> {
        self.range = INITIAL_RANGE;
        self.next = start;
        self.window = 0;
        self.lookahead = -(OFFSET_BITS as i32);
        self.refill();
        if self.offset() >= INITIAL_RANGE {
            return Err(DecodeError::Malformed("CABAC initial offset"));
        }
        Ok(())
    }

    fn offset(&self) -> u32 {
        (self.window >> OFFSET_SHIFT) as u32
    }

    /// Load the next whole bytes below the valid bits (`lookahead` must be
    /// at least `-OFFSET_BITS`).
    #[inline]
    fn refill(&mut self) {
        let mut word = [0u8; REFILL_BYTES];
        if let Some(bytes) = self.data.get(self.next..self.next + REFILL_BYTES) {
            word.copy_from_slice(bytes);
        } else {
            let rest = self.data.get(self.next..).unwrap_or(&[]);
            word[..rest.len()].copy_from_slice(rest);
        }
        // The first new bit goes just below the valid ones, at bit
        // `OFFSET_SHIFT - lookahead - 1`.
        let shift = (OFFSET_BITS as i32 + self.lookahead) as u32;
        self.window |= u64::from_be_bytes(word) >> shift;
        let bytes = (OFFSET_SHIFT as i32 - self.lookahead) as usize / 8;
        self.next += bytes;
        self.lookahead += 8 * bytes as i32;
    }

    /// Bits consumed from `data` so far.
    fn position(&self) -> usize {
        // The offset's 9 bits count as read, its lookahead does not.
        self.next * 8 - self.lookahead as usize
    }

    /// Shift `range` back to 9 bits and the window with it (§9.3.3.2.2).
    #[inline]
    fn renormalise(&mut self) {
        let shift = self.range.leading_zeros() - (u32::BITS - OFFSET_BITS);
        self.range <<= shift;
        self.window <<= shift;
        self.lookahead -= shift as i32;
        if self.lookahead < 0 {
            self.refill();
        }
    }

    /// `DecodeDecision` with context `ctx_idx` (§9.3.3.2.1).
    // Always inlined: it is about 20 instructions and the hottest call of
    // CABAC slices (tens of millions per 1080p second); out of line, the
    // call and its spills cost 3.6 % of all instructions on CABAC streams.
    #[allow(clippy::inline_always, reason = "per-bin work of CABAC parsing")]
    #[inline(always)]
    pub fn decision(&mut self, ctx_idx: usize) -> bool {
        let ctx = self.contexts[ctx_idx];
        let lps = u32::from(RANGE_LPS[usize::from(ctx)][((self.range >> 6) & 3) as usize]);
        let mps_range = self.range - lps;
        let scaled = u64::from(mps_range) << OFFSET_SHIFT;
        let is_lps = self.window >= scaled;
        // Selected by mask and conditional move: the outcome is a coin
        // toss for the branch predictor.
        self.window -= scaled & 0u64.wrapping_sub(u64::from(is_lps));
        self.range = if is_lps { lps } else { mps_range };
        self.contexts[ctx_idx] = NEXT_CONTEXT[(usize::from(ctx) << 1) | usize::from(is_lps)];
        self.renormalise();
        (ctx & 1 != 0) != is_lps
    }

    /// `DecodeBypass` (§9.3.3.2.3): `codIOffset` doubled with the next bit
    /// is compared with `codIRange`, i.e. the window against the range one
    /// bit lower.
    #[inline]
    pub fn bypass(&mut self) -> bool {
        if self.lookahead <= 0 {
            self.refill();
        }
        let scaled = u64::from(self.range) << (OFFSET_SHIFT - 1);
        let bin = self.window >= scaled;
        self.window -= scaled & 0u64.wrapping_sub(u64::from(bin));
        self.window <<= 1;
        self.lookahead -= 1;
        bin
    }

    /// `DecodeTerminate` (§9.3.3.2.2.3): `end_of_slice_flag` and the `I_PCM`
    /// bin of `mb_type`.
    pub fn terminate(&mut self) -> bool {
        self.range -= 2;
        if self.window >= u64::from(self.range) << OFFSET_SHIFT {
            true
        } else {
            self.renormalise();
            false
        }
    }

    /// The `k`-th order exp-Golomb bypass suffix of `UEGk` binarisations
    /// (§9.3.2.3).
    pub fn exp_golomb(&mut self, mut order: u32) -> Result<u32> {
        let mut value = 0u32;
        while self.bypass() {
            if order >= MAX_BYPASS_ORDER {
                return Err(DecodeError::Malformed("CABAC bypass magnitude"));
            }
            value += 1 << order;
            order += 1;
        }
        let mut suffix = 0;
        for _ in 0..order {
            suffix = (suffix << 1) | u32::from(self.bypass());
        }
        Ok(value + suffix)
    }

    /// The `pcm_sample_luma` / `pcm_sample_chroma` bytes after an `I_PCM`
    /// `mb_type`: they start at the byte boundary following the bits the
    /// engine consumed, and the engine restarts after them (§9.3.1.2).
    pub fn pcm_samples(&mut self, out: &mut [u8]) -> Result<()> {
        let start = self.position().div_ceil(8);
        let samples = self
            .data
            .get(start..start + out.len())
            .ok_or(DecodeError::Truncated)?;
        out.copy_from_slice(samples);
        self.start_engine(start + out.len())
    }
}
