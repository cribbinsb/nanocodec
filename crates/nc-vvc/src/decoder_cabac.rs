//! Bounded H.266 §9.3 arithmetic decoding using the dual-window model.
use crate::contexts::Context;
use nc_common::decode::{BitReader, DecodeError};

pub(super) struct Reader<'a> {
    bits: BitReader<'a>,
    range: u32,
    offset: u32,
}
impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<Self, DecodeError> {
        let mut bits = BitReader::new(bytes);
        let offset = bits.read_bits(9)?;
        if offset >= 510 {
            return Err(DecodeError::Malformed("CABAC initial offset"));
        }
        Ok(Self {
            bits,
            range: 510,
            offset,
        })
    }
    fn renormalize(&mut self) -> Result<(), DecodeError> {
        while self.range < 256 {
            self.range <<= 1;
            self.offset = (self.offset << 1) | u32::from(self.bits.read_bit()?);
        }
        Ok(())
    }
    pub fn bin(&mut self, ctx: &mut Context) -> Result<bool, DecodeError> {
        let lps = ctx.lps(self.range);
        self.range -= lps;
        let mps = ctx.mps();
        let value = if self.offset < self.range {
            mps
        } else {
            self.offset -= self.range;
            self.range = lps;
            !mps
        };
        ctx.update(value);
        self.renormalize()?;
        Ok(value)
    }
    pub fn bypass(&mut self) -> Result<bool, DecodeError> {
        self.offset = (self.offset << 1) | u32::from(self.bits.read_bit()?);
        if self.offset >= self.range {
            self.offset -= self.range;
            Ok(true)
        } else {
            Ok(false)
        }
    }
    pub fn bypass_bits(&mut self, count: u32) -> Result<u32, DecodeError> {
        if count > 31 {
            return Err(DecodeError::Malformed("CABAC bypass width"));
        }
        let mut value = 0;
        for _ in 0..count {
            value = (value << 1) | u32::from(self.bypass()?);
        }
        Ok(value)
    }
    pub fn terminate(&mut self) -> Result<bool, DecodeError> {
        self.range -= 2;
        if self.offset >= self.range {
            return Ok(true);
        }
        self.renormalize()?;
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cabac::CabacWriter;
    #[test]
    fn arithmetic_bins_round_trip() {
        let mut w = CabacWriter::new();
        let mut c = Context::new(45, 6, 28);
        let values: Vec<_> = (0..600).map(|i| (i * 19 + i / 7) % 11 < 4).collect();
        for (i, &v) in values.iter().enumerate() {
            w.encode_bin(&mut c, v);
            w.encode_bypass((i % 8) as u32, 3);
        }
        w.encode_terminate(true);
        let mut out = w.finish();
        out.trailing_bits();
        let bytes = out.into_bytes();
        let mut r = Reader::new(&bytes).unwrap();
        let mut c = Context::new(45, 6, 28);
        for (i, &v) in values.iter().enumerate() {
            assert_eq!(r.bin(&mut c).unwrap(), v, "{i}");
            assert_eq!(r.bypass_bits(3).unwrap(), (i % 8) as u32);
        }
        assert!(r.terminate().unwrap());
    }
}
