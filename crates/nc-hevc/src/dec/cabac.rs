//! The CABAC arithmetic decoding engine (H.265 §9.3.4.3), byte-wise.
//!
//! The 9-bit `ivlOffset` of the specification is kept scaled by 2^7 in
//! `value`, together with up to 7 look-ahead bits; `bits_needed` counts the
//! shifts left until the next byte is due (−8..−1). This reads exactly the
//! bytes HM's decoder reads, which matters at the two places the slice data
//! leaves arithmetic coding: after `pcm_flag` and after
//! `end_of_subset_one_bit` the following data starts at the next unread byte
//! (the bits consumed so far end with a 1 and alignment zeros, §9.3.2.5).
//!
//! Reads past the end of the substream return zero bytes, as a conforming
//! stream never depends on them; [`Engine::overrun`] reports how far a
//! malformed one went so the caller can reject it.

use crate::cabac::{Context, NEXT_STATE_LPS, NEXT_STATE_MPS, RANGE_TAB_LPS};
use nc_common::decode::DecodeError;

/// `ivlCurrRange` after initialisation (§9.3.2.5).
const INITIAL_RANGE: u32 = 510;
/// Look-ahead bits below the 9-bit offset.
const SCALE_BITS: u32 = 7;
/// Renormalisation is due once the range falls below this (§9.3.4.3.3).
const RENORM_THRESHOLD: u32 = 256;
/// Bits of `ivlCurrRange` (at least [`RENORM_THRESHOLD`] once renormalised).
const RANGE_BITS: u32 = 9;
/// Values a context variable's byte can hold: the tables below are indexed
/// by the whole byte, so that no index needs a bounds check (only the
/// first 128 entries are reachable).
const CONTEXT_BYTES: usize = 256;
/// The context variable after an MPS (index 0) or an LPS (index 1), by the
/// context variable.
const NEXT_STATE: [[u8; CONTEXT_BYTES]; 2] = [
    by_context_byte(&NEXT_STATE_MPS),
    by_context_byte(&NEXT_STATE_LPS),
];
/// `rangeTabLps` (Table 9-52) by context variable `(pStateIdx << 1) | valMps`
/// and `qRangeIdx`.
const LPS_RANGE: [[u8; 4]; CONTEXT_BYTES] = {
    let mut table = [[0; 4]; CONTEXT_BYTES];
    let mut ctx = 0;
    while ctx < 2 * RANGE_TAB_LPS.len() {
        table[ctx] = RANGE_TAB_LPS[ctx >> 1];
        ctx += 1;
    }
    table
};

/// A 128-entry table by context variable, padded to every byte value.
const fn by_context_byte(table: &[u8; 128]) -> [u8; CONTEXT_BYTES] {
    let mut out = [0; CONTEXT_BYTES];
    let mut i = 0;
    while i < table.len() {
        out[i] = table[i];
        i += 1;
    }
    out
}
/// Zero bytes read past the end before the substream counts as malformed.
const MAX_OVERRUN: usize = 4;
/// Longest Exp-Golomb prefix a conforming bypass value can have.
const MAX_EG_PREFIX: u32 = 32;

/// One substream's arithmetic decoder.
#[derive(Debug, Clone)]
pub(super) struct Engine<'a> {
    data: &'a [u8],
    pos: usize,
    range: u32,
    value: u32,
    bits_needed: i32,
}

impl<'a> Engine<'a> {
    /// Initialise at byte `start` of `data` (§9.3.2.5).
    pub fn new(data: &'a [u8], start: usize) -> Result<Self, DecodeError> {
        if start >= data.len() {
            return Err(DecodeError::Truncated);
        }
        let mut engine = Self {
            data,
            pos: start,
            range: INITIAL_RANGE,
            value: 0,
            bits_needed: -8,
        };
        engine.value = (engine.byte() << 8) | engine.byte();
        if engine.value >> SCALE_BITS >= INITIAL_RANGE {
            return Err(DecodeError::Malformed("CABAC initial offset"));
        }
        Ok(engine)
    }

    fn byte(&mut self) -> u32 {
        let b = self.data.get(self.pos).copied().unwrap_or(0);
        self.pos += 1;
        u32::from(b)
    }

    /// The substream's bytes.
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// The next unread byte: where PCM samples or the next substream start.
    pub fn next_byte(&self) -> usize {
        self.pos
    }

    /// Whether decoding has read well past the end of its data.
    pub fn overrun(&self) -> bool {
        self.pos > self.data.len() + MAX_OVERRUN
    }

    /// `DecodeDecision` (§9.3.4.3.2) with renormalisation.
    #[inline]
    pub fn bin(&mut self, ctx: &mut Context) -> bool {
        let lps = u32::from(LPS_RANGE[usize::from(ctx.0)][((self.range >> 6) & 3) as usize]);
        let mps_range = self.range - lps;
        let scaled = mps_range << SCALE_BITS;
        // The MPS/LPS outcome is data-dependent and poorly predicted, so
        // both paths share one code sequence: the outcome selects the
        // offset subtraction and the new range by mask, and the
        // renormalisation shift comes from the new range's leading zeros
        // (one bit or none after an MPS, as the range was at least 256).
        let lps_taken = self.value >= scaled;
        let mask = u32::from(lps_taken).wrapping_neg();
        self.value -= scaled & mask;
        let range = (lps & mask) | (mps_range & !mask);
        let shift = range.leading_zeros() - (u32::BITS - RANGE_BITS);
        self.range = range << shift;
        self.value <<= shift;
        self.bits_needed += shift as i32;
        if self.bits_needed >= 0 {
            self.value |= self.byte() << self.bits_needed;
            self.bits_needed -= 8;
        }
        let mps = ctx.mps();
        ctx.0 = NEXT_STATE[usize::from(lps_taken)][usize::from(ctx.0)];
        mps ^ lps_taken
    }

    /// `DecodeBypass` (§9.3.4.3.4).
    #[inline]
    pub fn bypass(&mut self) -> bool {
        self.value <<= 1;
        self.bits_needed += 1;
        if self.bits_needed >= 0 {
            self.bits_needed = -8;
            self.value |= self.byte();
        }
        let scaled = self.range << SCALE_BITS;
        if self.value >= scaled {
            self.value -= scaled;
            true
        } else {
            false
        }
    }

    /// `count` bypass bins, most significant first.
    pub fn bypass_bits(&mut self, count: u32) -> u32 {
        (0..count).fold(0, |v, _| (v << 1) | u32::from(self.bypass()))
    }

    /// `DecodeTerminate` (§9.3.4.3.5).
    pub fn terminate(&mut self) -> bool {
        self.range -= 2;
        let scaled = self.range << SCALE_BITS;
        if self.value >= scaled {
            return true;
        }
        if scaled < RENORM_THRESHOLD << SCALE_BITS {
            self.range = scaled >> (SCALE_BITS - 1);
            self.value <<= 1;
            self.bits_needed += 1;
            if self.bits_needed == 0 {
                self.bits_needed = -8;
                self.value |= self.byte();
            }
        }
        false
    }

    /// A k-th order Exp-Golomb bypass value (`EGk`, §9.3.3.3).
    pub fn exp_golomb(&mut self, mut order: u32) -> Result<u32, DecodeError> {
        let mut value = 0u32;
        let mut prefix = 0;
        while self.bypass() {
            prefix += 1;
            if prefix > MAX_EG_PREFIX - 1 || order >= MAX_EG_PREFIX - 1 {
                return Err(DecodeError::Malformed("CABAC Exp-Golomb prefix"));
            }
            value = value
                .checked_add(1 << order)
                .ok_or(DecodeError::Malformed("CABAC Exp-Golomb value"))?;
            order += 1;
        }
        value
            .checked_add(self.bypass_bits(order))
            .ok_or(DecodeError::Malformed("CABAC Exp-Golomb value"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cabac::CabacWriter;

    #[test]
    fn bins_round_trip_through_the_encoder() {
        let mut writer = CabacWriter::new();
        let mut ctx = Context::new(154, 30);
        let pattern: Vec<bool> = (0..2000).map(|i| (i * 7 % 11) < 3).collect();
        for (i, &bin) in pattern.iter().enumerate() {
            if i % 5 == 0 {
                writer.encode_bypass(u32::from(bin), 1);
            } else {
                writer.encode_bin(&mut ctx, bin);
            }
        }
        writer.encode_terminate(true);
        let mut bits = writer.finish();
        bits.trailing_bits();
        let bytes = bits.into_bytes();
        let mut engine = Engine::new(&bytes, 0).unwrap();
        let mut ctx = Context::new(154, 30);
        for (i, &bin) in pattern.iter().enumerate() {
            let got = if i % 5 == 0 {
                engine.bypass()
            } else {
                engine.bin(&mut ctx)
            };
            assert_eq!(got, bin, "bin {i}");
        }
        assert!(engine.terminate());
    }
}
