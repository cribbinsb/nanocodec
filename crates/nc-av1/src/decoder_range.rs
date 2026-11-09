//! Independent AV1 arithmetic decoder, inverse of AV1 §8.2 symbol intervals.
use crate::cdf::Cdf;
use nc_common::decode::DecodeError;

pub(crate) struct SymbolReader<'a> {
    data: &'a [u8],
    position: usize,
    padding: usize,
    range: u32,
    value: u32,
    /// Whether decoded symbols adapt their CDFs (`disable_cdf_update = 0`).
    adapt: bool,
}
impl<'a> SymbolReader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Result<Self, DecodeError> {
        if data.is_empty() {
            return Err(DecodeError::Truncated);
        }
        let mut result = Self {
            data,
            position: 0,
            padding: 0,
            range: 32768,
            value: 0,
            adapt: true,
        };
        for _ in 0..15 {
            result.value = (result.value << 1) | result.bit()?;
        }
        Ok(result)
    }
    /// This reader with symbols adapting their CDFs (`adapt`) or not (a
    /// frame with `disable_cdf_update = 1`, AV1 §5.9.2).
    pub(crate) fn adapting(self, adapt: bool) -> Self {
        Self { adapt, ..self }
    }
    fn bit(&mut self) -> Result<u32, DecodeError> {
        let bit = if let Some(&byte) = self.data.get(self.position / 8) {
            u32::from((byte >> (7 - self.position % 8)) & 1)
        } else {
            self.padding += 1;
            if self.padding > 15 {
                return Err(DecodeError::Truncated);
            }
            0
        };
        self.position += 1;
        Ok(bit)
    }
    fn normalize(&mut self) -> Result<(), DecodeError> {
        while self.range < 32768 {
            self.range <<= 1;
            self.value = (self.value << 1) | self.bit()?;
        }
        if self.value >= self.range {
            return Err(DecodeError::Malformed("AV1 entropy interval"));
        }
        Ok(())
    }
    pub(crate) fn fixed(&mut self, cdf: &[u16], symbols: usize) -> Result<usize, DecodeError> {
        let mut low = 0;
        for (symbol, &probability) in cdf.iter().take(symbols).enumerate() {
            let high = self.range
                - (((self.range >> 8) * (u32::from(probability) >> 6)) >> 1)
                - 4 * (symbols - 1 - symbol) as u32;
            if self.value < high {
                self.value -= low;
                self.range = high - low;
                self.normalize()?;
                return Ok(symbol);
            }
            low = high;
        }
        Err(DecodeError::Malformed("AV1 entropy symbol"))
    }
    pub(crate) fn symbol<const N: usize>(
        &mut self,
        cdf: &mut Cdf<N>,
        symbols: usize,
    ) -> Result<usize, DecodeError> {
        let symbol = self.fixed(&cdf.icdf, symbols)?;
        if self.adapt {
            cdf.adapt(symbol, symbols);
        }
        Ok(symbol)
    }
    pub(crate) fn boolean(&mut self, cdf: &mut Cdf<2>) -> Result<bool, DecodeError> {
        Ok(self.symbol(cdf, 2)? != 0)
    }
    pub(crate) fn literal(&mut self, bits: u32) -> Result<u32, DecodeError> {
        let mut value = 0;
        for _ in 0..bits {
            value = (value << 1) | self.fixed(&[16384, 0], 2)? as u32;
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::range_coder::SymbolWriter;
    #[test]
    fn independent_adaptive_and_literal_roundtrip() {
        let mut w = SymbolWriter::new();
        let mut cdf = Cdf::new([30000, 16000, 5000, 0]);
        let mut state = 12345u32;
        let mut symbols = Vec::new();
        for _ in 0..10000 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let s = (state >> 30) as usize;
            symbols.push((s, state & 1));
            w.write_symbol(s, &mut cdf, 4);
            w.write_literal_bit(state & 1 != 0);
        }
        let bytes = w.finish();
        let mut r = SymbolReader::new(&bytes).unwrap();
        let mut decoded = Cdf::new([30000, 16000, 5000, 0]);
        for (s, b) in symbols {
            assert_eq!(r.symbol(&mut decoded, 4).unwrap(), s);
            assert_eq!(r.literal(1).unwrap(), b);
        }
        assert_eq!(cdf, decoded);
    }
}
