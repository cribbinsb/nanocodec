//! The CABAC arithmetic encoder and its context variables (H.264 §9.3).
//!
//! The encoder follows the flowcharts of §9.3.4.2–9.3.4.5 literally:
//! `codILow` is a 10-bit register, `codIRange` starts at 510, carries are
//! resolved through `bitsOutstanding`, and the very first output bit is
//! suppressed (`firstBitFlag`). Its output is appended to a [`BitWriter`]
//! that already holds the slice header and `cabac_alignment_one_bit`s.

use nc_common::BitWriter;

use crate::tables::{CABAC_INIT_MN, CONTEXT_COUNT, RANGE_TAB_LPS, TRANS_IDX};

/// Which `(m, n)` column of [`CABAC_INIT_MN`] initialises the contexts
/// (H.264 §9.3.1.1): I slices have their own; P slices use `cabac_init_idc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceKind {
    /// I slice.
    I,
    /// P slice with `cabac_init_idc = 0`.
    P,
}

impl SliceKind {
    const fn init_column(self) -> usize {
        match self {
            Self::I => 0,
            Self::P => 1,
        }
    }
}

/// `codIRange` below this value triggers renormalisation (§9.3.4.3).
const RENORM_THRESHOLD: u32 = 256;
/// The two halves of the 10-bit `codILow` register.
const QUARTER: u32 = 256;
const HALF: u32 = 512;

/// One context variable: probability state and most probable symbol.
#[derive(Debug, Clone, Copy, Default)]
struct Context {
    p_state_idx: u8,
    val_mps: bool,
}

impl Context {
    /// Initialisation from `(m, n)` at `SliceQPY` (H.264 §9.3.1.1, eq. 9-5).
    fn init(m: i8, n: i8, slice_qp: u8) -> Self {
        let qp = i32::from(slice_qp.min(51));
        let pre_ctx_state = (((i32::from(m) * qp) >> 4) + i32::from(n)).clamp(1, 126);
        if pre_ctx_state <= 63 {
            Self {
                p_state_idx: (63 - pre_ctx_state) as u8,
                val_mps: false,
            }
        } else {
            Self {
                p_state_idx: (pre_ctx_state - 64) as u8,
                val_mps: true,
            }
        }
    }
}

/// A CABAC encoding engine for one slice.
#[derive(Debug)]
pub struct CabacEncoder {
    contexts: [Context; CONTEXT_COUNT],
    low: u32,
    range: u32,
    first_bit: bool,
    bits_outstanding: u32,
    out: BitWriter,
}

impl CabacEncoder {
    /// Start a slice: `out` holds the slice header and must be byte aligned
    /// (after `cabac_alignment_one_bit`s, H.264 §7.3.4). Contexts are
    /// initialised for a `kind` slice at `slice_qp`.
    pub fn new(out: BitWriter, kind: SliceKind, slice_qp: u8) -> Self {
        assert!(
            out.is_byte_aligned(),
            "CABAC slice data must start byte aligned"
        );
        let mut contexts = [Context::default(); CONTEXT_COUNT];
        for (ctx, mn) in contexts.iter_mut().zip(CABAC_INIT_MN.iter()) {
            let (m, n) = mn[kind.init_column()];
            *ctx = Context::init(m, n, slice_qp);
        }
        // §9.3.1.2: initialisation of the arithmetic encoding engine.
        Self {
            contexts,
            low: 0,
            range: 510,
            first_bit: true,
            bits_outstanding: 0,
            out,
        }
    }

    /// `EncodeDecision` (§9.3.4.2) of `bin` with context `ctx_idx`.
    pub fn encode_decision(&mut self, ctx_idx: usize, bin: bool) {
        let ctx = &mut self.contexts[ctx_idx];
        let q_range_idx = ((self.range >> 6) & 3) as usize;
        let range_lps = u32::from(RANGE_TAB_LPS[usize::from(ctx.p_state_idx)][q_range_idx]);
        self.range -= range_lps;
        let (trans_lps, trans_mps) = TRANS_IDX[usize::from(ctx.p_state_idx)];
        if bin == ctx.val_mps {
            ctx.p_state_idx = trans_mps;
        } else {
            self.low += self.range;
            self.range = range_lps;
            if ctx.p_state_idx == 0 {
                ctx.val_mps = !ctx.val_mps;
            }
            ctx.p_state_idx = trans_lps;
        }
        self.renormalize();
    }

    /// `EncodeBypass` (§9.3.4.4) of `bin`.
    pub fn encode_bypass(&mut self, bin: bool) {
        self.low <<= 1;
        if bin {
            self.low += self.range;
        }
        if self.low >= 2 * HALF {
            self.put_bit(true);
            self.low -= 2 * HALF;
        } else if self.low < HALF {
            self.put_bit(false);
        } else {
            self.low -= HALF;
            self.bits_outstanding += 1;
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
        } else {
            self.renormalize();
        }
    }

    /// End the slice data: byte-align with zero bits (the stop bit was
    /// written by the final `encode_terminate(true)`) and return the RBSP.
    pub fn finish(mut self) -> Vec<u8> {
        self.out.byte_align_zero();
        self.out.into_bytes()
    }

    /// `EncodeFlush` (§9.3.4.5).
    fn flush(&mut self) {
        self.range = 2;
        self.renormalize();
        self.put_bit((self.low >> 9) & 1 != 0);
        // The last of these two bits is 1: the rbsp_stop_one_bit.
        self.out.put_bits(((self.low >> 7) & 3) | 1, 2);
    }

    /// `RenormE` (§9.3.4.3).
    fn renormalize(&mut self) {
        while self.range < RENORM_THRESHOLD {
            if self.low < QUARTER {
                self.put_bit(false);
            } else if self.low >= HALF {
                self.low -= HALF;
                self.put_bit(true);
            } else {
                self.low -= QUARTER;
                self.bits_outstanding += 1;
            }
            self.range <<= 1;
            self.low <<= 1;
        }
    }

    /// `PutBit` (§9.3.4.3): emit `bit` and any outstanding opposite bits.
    fn put_bit(&mut self, bit: bool) {
        if self.first_bit {
            self.first_bit = false;
        } else {
            self.out.put_bit(bit);
        }
        while self.bits_outstanding > 0 {
            self.out.put_bit(!bit);
            self.bits_outstanding -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_init_matches_spec_examples() {
        // ctxIdx 276 has no (m, n); mb_qp_delta ctxIdx 60 is (0, 41): at any
        // QP preCtxState = 41, i.e. pStateIdx 22 with MPS 0.
        let ctx = Context::init(0, 41, 30);
        assert_eq!((ctx.p_state_idx, ctx.val_mps), (22, false));
        // (20, -15) at QP 26: (20*26 >> 4) - 15 = 17 → pStateIdx 46, MPS 0.
        let ctx = Context::init(20, -15, 26);
        assert_eq!((ctx.p_state_idx, ctx.val_mps), (46, false));
    }

    #[test]
    fn terminated_slice_ends_with_stop_bit() {
        let mut enc = CabacEncoder::new(BitWriter::new(), SliceKind::I, 26);
        for i in 0..100 {
            enc.encode_decision(60, i % 7 == 0);
            enc.encode_bypass(i % 3 == 0);
        }
        enc.encode_terminate(true);
        let bytes = enc.finish();
        let last = *bytes.last().unwrap();
        assert_ne!(last, 0, "the final byte holds the stop bit");
    }
}
