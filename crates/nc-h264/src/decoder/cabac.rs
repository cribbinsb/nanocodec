//! Independent H.264 arithmetic decoding (§9.3.3), not encoder replay.
use super::bits::Bits;
use super::{DecodeError, Result};
use crate::cabac::SliceKind;
use crate::tables::{CABAC_INIT_MN, CONTEXT_COUNT, RANGE_TAB_LPS, TRANS_IDX};
// A generous 8-bit emitted-subset bound, scaled down with QP to keep
// malformed coefficient products within shared i32 inverse-transform bounds.
const MAX_LEVEL_QP0: u32 = 32766;
#[derive(Clone, Copy)]
struct Context {
    state: usize,
    mps: bool,
}
pub(super) struct Cabac<'a> {
    bits: Bits<'a>,
    contexts: [Context; CONTEXT_COUNT],
    range: u32,
    offset: u32,
    maximum_level: u32,
}
impl<'a> Cabac<'a> {
    pub fn new(data: &'a [u8], kind: SliceKind, cabac_init_idc: u8, qp: u8) -> Result<Self> {
        let mut bits = Bits::new(data);
        let offset = bits.bits(9)?;
        if offset >= 510 {
            return Err(DecodeError::Malformed("CABAC initial offset"));
        }
        let mut contexts = [Context {
            state: 0,
            mps: false,
        }; CONTEXT_COUNT];
        for (ctx, mn) in contexts.iter_mut().zip(CABAC_INIT_MN.iter()) {
            let (m, n) = mn[kind.init_column(cabac_init_idc)];
            let pre = (((i32::from(m) * i32::from(qp)) >> 4) + i32::from(n)).clamp(1, 126);
            *ctx = if pre <= 63 {
                Context {
                    state: (63 - pre) as usize,
                    mps: false,
                }
            } else {
                Context {
                    state: (pre - 64) as usize,
                    mps: true,
                }
            };
        }
        Ok(Self {
            bits,
            contexts,
            range: 510,
            offset,
            maximum_level: MAX_LEVEL_QP0 >> (qp / 6),
        })
    }
    /// Bound scaled coefficient magnitude before invoking shared i32 inverse kernels.
    pub fn maximum_level(&self) -> u32 {
        self.maximum_level
    }
    fn renorm(&mut self) -> Result<()> {
        while self.range < 256 {
            self.range <<= 1;
            self.offset = (self.offset << 1) | u32::from(self.bits.bit()?);
        }
        Ok(())
    }
    pub fn decision(&mut self, index: usize) -> Result<bool> {
        let ctx = self
            .contexts
            .get_mut(index)
            .ok_or(DecodeError::Malformed("CABAC context"))?;
        let lps = u32::from(RANGE_TAB_LPS[ctx.state][((self.range >> 6) & 3) as usize]);
        self.range -= lps;
        let (next_lps, next_mps) = TRANS_IDX[ctx.state];
        let value = if self.offset < self.range {
            let value = ctx.mps;
            ctx.state = usize::from(next_mps);
            value
        } else {
            self.offset -= self.range;
            self.range = lps;
            let value = !ctx.mps;
            if ctx.state == 0 {
                ctx.mps = !ctx.mps;
            }
            ctx.state = usize::from(next_lps);
            value
        };
        self.renorm()?;
        Ok(value)
    }
    pub fn bypass(&mut self) -> Result<bool> {
        self.offset = (self.offset << 1) | u32::from(self.bits.bit()?);
        if self.offset >= self.range {
            self.offset -= self.range;
            Ok(true)
        } else {
            Ok(false)
        }
    }
    pub fn terminate(&mut self) -> Result<bool> {
        self.range -= 2;
        if self.offset >= self.range {
            Ok(true)
        } else {
            self.renorm()?;
            Ok(false)
        }
    }
    pub fn exp(&mut self, mut order: u32) -> Result<u32> {
        let mut value = 0u32;
        while self.bypass()? {
            if order > 15 {
                return Err(DecodeError::Malformed("CABAC bypass magnitude"));
            }
            value += 1 << order;
            order += 1;
        }
        if order > 16 {
            return Err(DecodeError::Malformed("CABAC bypass magnitude"));
        }
        let mut suffix = 0;
        for bit in (0..order).rev() {
            suffix |= u32::from(self.bypass()?) << bit;
        }
        Ok(value + suffix)
    }
}
