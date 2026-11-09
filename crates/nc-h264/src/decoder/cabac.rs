//! The CABAC arithmetic decoding engine (§9.3.1.2, §9.3.3.2): context
//! initialisation, regular, bypass and terminate decoding.
//!
//! Renormalisation takes all the bits it needs at once from a 64-bit cache
//! (`leading_zeros` of the range gives the shift) instead of one bit per
//! iteration. Past the end of the slice data the engine reads zero bits:
//! the macroblock count and end-of-slice checks catch truncated slices.

use super::slice::SliceType;
use super::{DecodeError, Result};
use crate::tables::{CABAC_INIT_MN, CONTEXT_COUNT, RANGE_TAB_LPS, TRANS_IDX};

/// `codIRange` after initialisation (§9.3.1.2).
const INITIAL_RANGE: u32 = 510;
/// Bits of `codIOffset` read at initialisation.
const OFFSET_BITS: u32 = 9;
/// Renormalisation keeps `codIRange` at or above this (§9.3.3.2.2).
const MIN_RANGE: u32 = 256;
/// `preCtxState` bounds and the MPS split point (eq. 9-5).
const MIN_PRE_STATE: i32 = 1;
const MAX_PRE_STATE: i32 = 126;
const MPS_SPLIT: i32 = 63;
/// Largest exp-Golomb order a bypass suffix may reach before the value
/// would overflow (coefficient levels and motion vector differences).
const MAX_BYPASS_ORDER: u32 = 24;

/// The arithmetic decoder of one slice.
pub(super) struct Cabac<'a> {
    data: &'a [u8],
    /// Next byte of `data` to load into `cache`.
    next: usize,
    /// Unread bits, MSB-aligned.
    cache: u64,
    cache_bits: u32,
    range: u32,
    offset: u32,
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
            cache: 0,
            cache_bits: 0,
            range: 0,
            offset: 0,
            contexts,
        };
        cabac.start_engine()?;
        Ok(cabac)
    }

    /// §9.3.1.2: `codIRange` = 510, `codIOffset` = 9 bits.
    fn start_engine(&mut self) -> Result<()> {
        self.range = INITIAL_RANGE;
        self.offset = self.read(OFFSET_BITS);
        if self.offset >= INITIAL_RANGE {
            return Err(DecodeError::Malformed("CABAC initial offset"));
        }
        Ok(())
    }

    /// Read `count` (<= 32) bits; zeros past the end.
    #[inline]
    fn read(&mut self, count: u32) -> u32 {
        if self.cache_bits < count {
            self.refill();
        }
        let value = (self.cache >> (64 - count)) as u32;
        self.cache <<= count;
        self.cache_bits = self.cache_bits.saturating_sub(count);
        value
    }

    #[inline]
    fn refill(&mut self) {
        while self.cache_bits <= 56 {
            let byte = self.data.get(self.next).copied().unwrap_or(0);
            self.next += 1;
            self.cache |= u64::from(byte) << (56 - self.cache_bits);
            self.cache_bits += 8;
        }
    }

    /// Bits consumed from `data` so far.
    fn position(&self) -> usize {
        self.next * 8 - self.cache_bits as usize
    }

    #[inline]
    fn renormalise(&mut self) {
        if self.range < MIN_RANGE {
            let shift = self.range.leading_zeros() - (u32::BITS - OFFSET_BITS);
            self.range <<= shift;
            self.offset = (self.offset << shift) | self.read(shift);
        }
    }

    /// `DecodeDecision` with context `ctx_idx` (§9.3.3.2.1).
    #[inline]
    pub fn decision(&mut self, ctx_idx: usize) -> bool {
        let ctx = &mut self.contexts[ctx_idx];
        let state = usize::from(*ctx >> 1);
        let mps = *ctx & 1;
        let lps = u32::from(RANGE_TAB_LPS[state][((self.range >> 6) & 3) as usize]);
        self.range -= lps;
        let (next_lps, next_mps) = TRANS_IDX[state];
        let bin = if self.offset < self.range {
            *ctx = (next_mps << 1) | mps;
            mps
        } else {
            self.offset -= self.range;
            self.range = lps;
            let flipped = if state == 0 { 1 - mps } else { mps };
            *ctx = (next_lps << 1) | flipped;
            1 - mps
        };
        self.renormalise();
        bin != 0
    }

    /// `DecodeBypass` (§9.3.3.2.3).
    #[inline]
    pub fn bypass(&mut self) -> bool {
        self.offset = (self.offset << 1) | self.read(1);
        if self.offset >= self.range {
            self.offset -= self.range;
            true
        } else {
            false
        }
    }

    /// `DecodeTerminate` (§9.3.3.2.2.3): `end_of_slice_flag` and the `I_PCM`
    /// bin of `mb_type`.
    pub fn terminate(&mut self) -> bool {
        self.range -= 2;
        if self.offset >= self.range {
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
        self.next = start + out.len();
        self.cache = 0;
        self.cache_bits = 0;
        self.start_engine()
    }
}
