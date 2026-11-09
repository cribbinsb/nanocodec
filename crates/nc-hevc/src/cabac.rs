//! The CABAC arithmetic encoder (HEVC §9.3.4.3) and its context models.
//!
//! The engine follows kvazaar's `cabac.c` (BSD-3-Clause, see
//! `THIRD_PARTY.md`), which is HM's: `low` keeps `bits_left` free bits below
//! a 32-bit window, completed bytes are held back while they are `0xff`
//! (a later carry could still change them) and released once a carry can no
//! longer reach them.

use nc_common::BitWriter;

/// A context variable: `(pStateIdx << 1) | valMps` (HEVC §9.3.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Context(pub(crate) u8);

impl Context {
    /// Initialise from an 8-bit `initValue` at slice QP `qp` (HEVC §9.3.2.2,
    /// equations 9-6 and 9-7).
    #[must_use]
    pub fn new(init_value: u8, qp: i32) -> Self {
        let slope = i32::from(init_value >> 4) * 5 - 45;
        let offset = (i32::from(init_value & 15) << 3) - 16;
        let state = (((slope * qp.clamp(0, 51)) >> 4) + offset).clamp(1, 126);
        if state >= 64 {
            Self((((state - 64) << 1) | 1) as u8)
        } else {
            Self(((63 - state) << 1) as u8)
        }
    }

    /// Estimated cost in bits of coding `bin` in this context, from the
    /// state's LPS probability `0.5 · (0.01875 / 0.5)^(pStateIdx / 63)`
    /// (the model behind HEVC Table 9-46). For rate estimation only.
    #[must_use]
    pub fn bits(self, bin: bool) -> f32 {
        const P_LPS_0: f32 = 0.5;
        const P_LPS_62: f32 = 0.01875;
        let p_lps = P_LPS_0 * (P_LPS_62 / P_LPS_0).powf(self.state() as f32 / 63.0);
        let p = if bin == self.mps() {
            1.0 - p_lps
        } else {
            p_lps
        };
        -p.log2()
    }

    pub(crate) fn state(self) -> usize {
        usize::from(self.0 >> 1)
    }

    pub(crate) fn mps(self) -> bool {
        self.0 & 1 == 1
    }
}

/// Where binarised syntax goes: the arithmetic coder, or a rate estimate
/// for rate-distortion trials ([`crate::rate::BitEstimator`]). Syntax
/// writers are generic over it, so a trial prices exactly the bins the
/// coder would code.
pub trait BinSink {
    /// One context-coded bin (`EncodeDecision`, HEVC §9.3.4.3.2); the
    /// context adapts.
    fn encode_bin(&mut self, ctx: &mut Context, bin: bool);
    /// Equiprobable bins (`EncodeBypass`, HEVC §9.3.4.3.4): the `count` low
    /// bits of `value`, most significant first.
    fn encode_bypass(&mut self, value: u32, count: u32);
}

impl BinSink for CabacWriter {
    fn encode_bin(&mut self, ctx: &mut Context, bin: bool) {
        CabacWriter::encode_bin(self, ctx, bin);
    }

    fn encode_bypass(&mut self, value: u32, count: u32) {
        CabacWriter::encode_bypass(self, value, count);
    }
}

/// Bits kept free below the output window when the encoder starts.
const INITIAL_BITS_LEFT: i32 = 23;
/// Output a byte once fewer than this many free bits remain.
const BITS_LEFT_REFILL: i32 = 12;
/// Initial `ivlCurrRange` (HEVC §9.3.2.5).
const INITIAL_RANGE: u32 = 510;
/// Renormalisation is needed while the range is below this.
const RANGE_RENORM: u32 = 256;

/// Encodes bins into one slice segment's `slice_segment_data()`.
#[derive(Debug)]
pub struct CabacWriter {
    /// Completed bytes. `slice_segment_data()` starts byte-aligned and the
    /// arithmetic coder emits whole bytes, so they are pushed directly
    /// rather than bit by bit through a [`BitWriter`].
    bytes: Vec<u8>,
    low: u32,
    range: u32,
    bits_left: i32,
    /// Completed bytes not yet written: the first is `buffered_byte`, the
    /// rest are `0xff` (only their count is kept).
    num_buffered_bytes: u32,
    buffered_byte: u32,
}

impl Default for CabacWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl CabacWriter {
    /// A fresh encoder (HEVC §9.3.2.5, encoder side).
    #[must_use]
    pub fn new() -> Self {
        Self {
            bytes: Vec::new(),
            low: 0,
            range: INITIAL_RANGE,
            bits_left: INITIAL_BITS_LEFT,
            num_buffered_bytes: 0,
            buffered_byte: 0xff,
        }
    }

    /// Encode one context-coded bin (`EncodeDecision`, HEVC §9.3.4.3.2).
    pub fn encode_bin(&mut self, ctx: &mut Context, bin: bool) {
        let lps = u32::from(RANGE_TAB_LPS[ctx.state()][((self.range >> 6) & 3) as usize]);
        self.range -= lps;
        if bin == ctx.mps() {
            ctx.0 = NEXT_STATE_MPS[usize::from(ctx.0)];
            if self.range >= RANGE_RENORM {
                return;
            }
            self.low <<= 1;
            self.range <<= 1;
            self.bits_left -= 1;
        } else {
            let shift = RENORM_SHIFT[(lps >> 3) as usize];
            self.low = (self.low + self.range) << shift;
            self.range = lps << shift;
            ctx.0 = NEXT_STATE_LPS[usize::from(ctx.0)];
            self.bits_left -= i32::from(shift);
        }
        self.flush_if_needed();
    }

    /// Encode equiprobable bins (`EncodeBypass`, HEVC §9.3.4.3.4): the
    /// `count` low bits of `value`, most significant first.
    pub fn encode_bypass(&mut self, value: u32, count: u32) {
        let mut remaining = count;
        while remaining > 0 {
            let chunk = remaining.min(8);
            remaining -= chunk;
            let bits = (value >> remaining) & ((1 << chunk) - 1);
            self.low = (self.low << chunk) + self.range * bits;
            self.bits_left -= chunk as i32;
            self.flush_if_needed();
        }
    }

    /// Encode a terminating bin (`EncodeTerminate`, HEVC §9.3.4.3.5), e.g.
    /// `end_of_slice_segment_flag`.
    pub fn encode_terminate(&mut self, bin: bool) {
        self.range -= 2;
        if bin {
            self.low += self.range;
            self.low <<= 7;
            self.range = 2 << 7;
            self.bits_left -= 7;
        } else if self.range >= RANGE_RENORM {
            return;
        } else {
            self.low <<= 1;
            self.range <<= 1;
            self.bits_left -= 1;
        }
        self.flush_if_needed();
    }

    /// Flush the encoder after the terminating bin of the slice segment
    /// (`EncodeFlush`, HEVC §9.3.4.3.5) and return the bits written. The
    /// caller appends `rbsp_slice_segment_trailing_bits()`.
    #[must_use]
    pub fn finish(mut self) -> BitWriter {
        if self.low >> (32 - self.bits_left) != 0 {
            self.put_byte(self.buffered_byte + 1);
            while self.num_buffered_bytes > 1 {
                self.put_byte(0);
                self.num_buffered_bytes -= 1;
            }
            self.low -= 1 << (32 - self.bits_left);
        } else {
            if self.num_buffered_bytes > 0 {
                self.put_byte(self.buffered_byte);
            }
            while self.num_buffered_bytes > 1 {
                self.put_byte(0xff);
                self.num_buffered_bytes -= 1;
            }
        }
        let bits = (24 - self.bits_left) as u32;
        let mut out = BitWriter::new();
        out.put_bytes(&self.bytes);
        out.put_bits(self.low >> 8, bits);
        out
    }

    fn flush_if_needed(&mut self) {
        if self.bits_left < BITS_LEFT_REFILL {
            self.write_byte();
        }
    }

    /// Move the top completed byte out of `low`, resolving carries.
    fn write_byte(&mut self) {
        let lead = self.low >> (24 - self.bits_left);
        self.bits_left += 8;
        self.low &= u32::MAX >> self.bits_left;
        if lead == 0xff {
            self.num_buffered_bytes += 1;
        } else if self.num_buffered_bytes > 0 {
            let carry = lead >> 8;
            let byte = self.buffered_byte + carry;
            self.buffered_byte = lead & 0xff;
            self.put_byte(byte);
            let filler = (0xff + carry) & 0xff;
            while self.num_buffered_bytes > 1 {
                self.put_byte(filler);
                self.num_buffered_bytes -= 1;
            }
        } else {
            self.num_buffered_bytes = 1;
            self.buffered_byte = lead;
        }
    }

    fn put_byte(&mut self, byte: u32) {
        self.bytes.push((byte & 0xff) as u8);
    }
}

/// Renormalisation shift after an LPS, indexed by `rangeLps >> 3`.
const RENORM_SHIFT: [u8; 32] = [
    6, 5, 4, 4, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
];

/// Next state after an MPS, indexed by `(pStateIdx << 1) | valMps`.
#[rustfmt::skip]
pub(crate) const NEXT_STATE_MPS: [u8; 128] = [
    2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17,
    18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33,
    34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49,
    50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65,
    66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81,
    82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97,
    98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113,
    114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 124, 125, 126, 127,
];

/// Next state after an LPS, indexed by `(pStateIdx << 1) | valMps`.
#[rustfmt::skip]
pub(crate) const NEXT_STATE_LPS: [u8; 128] = [
    1, 0, 0, 1, 2, 3, 4, 5, 4, 5, 8, 9, 8, 9, 10, 11,
    12, 13, 14, 15, 16, 17, 18, 19, 18, 19, 22, 23, 22, 23, 24, 25,
    26, 27, 26, 27, 30, 31, 30, 31, 32, 33, 32, 33, 36, 37, 36, 37,
    38, 39, 38, 39, 42, 43, 42, 43, 44, 45, 44, 45, 46, 47, 48, 49,
    48, 49, 50, 51, 52, 53, 52, 53, 54, 55, 54, 55, 56, 57, 58, 59,
    58, 59, 60, 61, 60, 61, 60, 61, 62, 63, 64, 65, 64, 65, 66, 67,
    66, 67, 66, 67, 68, 69, 68, 69, 70, 71, 70, 71, 70, 71, 72, 73,
    72, 73, 72, 73, 74, 75, 74, 75, 74, 75, 76, 77, 76, 77, 126, 127,
];

/// `rangeTabLps[pStateIdx][qRangeIdx]` (HEVC Table 9-46).
#[rustfmt::skip]
pub(crate) const RANGE_TAB_LPS: [[u8; 4]; 64] = [
    [128, 176, 208, 240],
    [128, 167, 197, 227],
    [128, 158, 187, 216],
    [123, 150, 178, 205],
    [116, 142, 169, 195],
    [111, 135, 160, 185],
    [105, 128, 152, 175],
    [100, 122, 144, 166],
    [95, 116, 137, 158],
    [90, 110, 130, 150],
    [85, 104, 123, 142],
    [81, 99, 117, 135],
    [77, 94, 111, 128],
    [73, 89, 105, 122],
    [69, 85, 100, 116],
    [66, 80, 95, 110],
    [62, 76, 90, 104],
    [59, 72, 86, 99],
    [56, 69, 81, 94],
    [53, 65, 77, 89],
    [51, 62, 73, 85],
    [48, 59, 69, 80],
    [46, 56, 66, 76],
    [43, 53, 63, 72],
    [41, 50, 59, 69],
    [39, 48, 56, 65],
    [37, 45, 54, 62],
    [35, 43, 51, 59],
    [33, 41, 48, 56],
    [32, 39, 46, 53],
    [30, 37, 43, 50],
    [29, 35, 41, 48],
    [27, 33, 39, 45],
    [26, 31, 37, 43],
    [24, 30, 35, 41],
    [23, 28, 33, 39],
    [22, 27, 32, 37],
    [21, 26, 30, 35],
    [20, 24, 29, 33],
    [19, 23, 27, 31],
    [18, 22, 26, 30],
    [17, 21, 25, 28],
    [16, 20, 23, 27],
    [15, 19, 22, 25],
    [14, 18, 21, 24],
    [14, 17, 20, 23],
    [13, 16, 19, 22],
    [12, 15, 18, 21],
    [12, 14, 17, 20],
    [11, 14, 16, 19],
    [11, 13, 15, 18],
    [10, 12, 15, 17],
    [10, 12, 14, 16],
    [9, 11, 13, 15],
    [9, 11, 12, 14],
    [8, 10, 12, 14],
    [8, 9, 11, 13],
    [7, 9, 11, 12],
    [7, 9, 10, 12],
    [7, 8, 10, 11],
    [6, 8, 9, 11],
    [6, 7, 9, 10],
    [6, 7, 8, 9],
    [2, 2, 2, 2],
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_init_matches_the_specification() {
        // initValue 154 is "equiprobable": pStateIdx 0 or 1 near QP 26.
        let c = Context::new(154, 26);
        assert!(c.state() <= 1);
        // initValue 139 at QP 30: slope -5, offset 72, preCtxState
        // ((-5 * 30) >> 4) + 72 = 62 < 64, so valMps 0 and pStateIdx 1.
        assert_eq!(Context::new(139, 30), Context(1 << 1));
    }

    /// A minimal CABAC decoder (HEVC §9.3.4.3), for round-trip tests only.
    struct Decoder<'a> {
        data: &'a [u8],
        pos: usize,
        range: u32,
        offset: u32,
    }

    impl<'a> Decoder<'a> {
        fn new(data: &'a [u8]) -> Self {
            let mut d = Self {
                data,
                pos: 0,
                range: INITIAL_RANGE,
                offset: 0,
            };
            d.offset = (0..9).fold(0, |v, _| (v << 1) | d.bit());
            d
        }

        fn bit(&mut self) -> u32 {
            let byte = self.data.get(self.pos / 8).copied().unwrap_or(0);
            let b = u32::from(byte >> (7 - self.pos % 8)) & 1;
            self.pos += 1;
            b
        }

        fn decision(&mut self, ctx: &mut Context) -> bool {
            let lps = u32::from(RANGE_TAB_LPS[ctx.state()][((self.range >> 6) & 3) as usize]);
            self.range -= lps;
            let bin = if self.offset >= self.range {
                self.offset -= self.range;
                self.range = lps;
                let bin = !ctx.mps();
                ctx.0 = NEXT_STATE_LPS[usize::from(ctx.0)];
                bin
            } else {
                ctx.0 = NEXT_STATE_MPS[usize::from(ctx.0)];
                ctx.mps()
            };
            while self.range < RANGE_RENORM {
                self.range <<= 1;
                self.offset = (self.offset << 1) | self.bit();
            }
            bin
        }

        fn bypass(&mut self) -> bool {
            self.offset = (self.offset << 1) | self.bit();
            if self.offset >= self.range {
                self.offset -= self.range;
                true
            } else {
                false
            }
        }

        fn terminate(&mut self) -> bool {
            self.range -= 2;
            if self.offset >= self.range {
                true
            } else {
                while self.range < RANGE_RENORM {
                    self.range <<= 1;
                    self.offset = (self.offset << 1) | self.bit();
                }
                false
            }
        }
    }

    #[test]
    fn decisions_bypass_and_terminate_round_trip() {
        // A deterministic pseudo-random mix of all three bin kinds.
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let inits = [139u8, 154, 63, 184, 111];
        let mut enc_ctx: Vec<Context> = inits.iter().map(|&i| Context::new(i, 32)).collect();
        let mut ops = Vec::new();
        let mut enc = CabacWriter::new();
        for _ in 0..5000 {
            let r = next();
            match r % 4 {
                0 | 1 => {
                    let c = (r >> 8) as usize % inits.len();
                    // Skewed bins so states move away from equiprobable.
                    let bin = (r >> 16) % 5 == 0;
                    enc.encode_bin(&mut enc_ctx[c], bin);
                    ops.push((0, c as u32, u32::from(bin)));
                }
                2 => {
                    let n = 1 + ((r >> 8) % 16) as u32;
                    let v = (r >> 24) as u32 & ((1 << n) - 1);
                    enc.encode_bypass(v, n);
                    ops.push((1, n, v));
                }
                _ => {
                    enc.encode_terminate(false);
                    ops.push((2, 0, 0));
                }
            }
        }
        enc.encode_terminate(true);
        let mut bits = enc.finish();
        bits.trailing_bits();
        let bytes = bits.into_bytes();

        let mut dec_ctx: Vec<Context> = inits.iter().map(|&i| Context::new(i, 32)).collect();
        let mut dec = Decoder::new(&bytes);
        for (kind, a, b) in ops {
            match kind {
                0 => assert_eq!(u32::from(dec.decision(&mut dec_ctx[a as usize])), b),
                1 => {
                    let v = (0..a).fold(0, |v, _| (v << 1) | u32::from(dec.bypass()));
                    assert_eq!(v, b);
                }
                _ => assert!(!dec.terminate()),
            }
        }
        assert!(dec.terminate());
    }
}
