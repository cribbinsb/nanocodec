//! VP9 boolean arithmetic coding, specification §9.2 (Boolean decoding).
//!
//! The byte-emission algorithm is reimplemented from libvpx v1.16.0,
//! `vpx_dsp/bitwriter.{h,c}` (`WebM` Project, BSD-3-Clause). See `THIRD_PARTY.md`.
//! The bounded decoder follows the specification with an eight-bit window;
//! it deliberately favors an auditable scalar reference over word-wide refill.

use nc_common::decode::{BitReader, DecodeError, Result};

/// Boolean arithmetic encoder with VP9's initial zero marker and final padding.
#[derive(Debug, Clone)]
pub struct BoolWriter {
    bytes: Vec<u8>,
    low: u32,
    range: u32,
    pending: i32,
}

impl Default for BoolWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl BoolWriter {
    /// Start a new compressed header or tile partition, including its zero marker.
    #[must_use]
    pub fn new() -> Self {
        let mut writer = Self {
            bytes: Vec::new(),
            low: 0,
            range: 255,
            pending: -24,
        };
        writer.write(false, 128);
        writer
    }

    /// Encode a bit with an eight-bit probability of zero (0..255).
    pub fn write(&mut self, bit: bool, probability: u8) {
        let split = 1 + (((self.range - 1) * u32::from(probability)) >> 8);
        if bit {
            self.low += split;
            self.range -= split;
        } else {
            self.range = split;
        }
        let mut shift = self.range.leading_zeros() as i32 - 24;
        self.range <<= shift;
        self.pending += shift;
        if self.pending >= 0 {
            let offset = shift - self.pending;
            if self.low.wrapping_shl((offset - 1) as u32) & 0x8000_0000 != 0 {
                // Carry through any run of FF bytes. The initial zero marker
                // ensures there is a preceding byte in which the carry fits.
                let mut index = self.bytes.len();
                loop {
                    index = index.checked_sub(1).expect("initial marker absorbs carry");
                    if self.bytes[index] != 255 {
                        self.bytes[index] += 1;
                        break;
                    }
                    self.bytes[index] = 0;
                }
            }
            self.bytes.push((self.low >> (24 - offset)) as u8);
            self.low = self.low.wrapping_shl(offset as u32) & 0x00ff_ffff;
            shift = self.pending;
            self.pending -= 8;
        }
        self.low = self.low.wrapping_shl(shift as u32);
    }

    /// Finalize the partition; also prevent collision with a superframe marker.
    #[must_use]
    pub fn finish(mut self) -> Vec<u8> {
        for _ in 0..32 {
            self.write(false, 128);
        }
        if self.bytes.last().is_some_and(|byte| byte & 0xe0 == 0xc0) {
            self.bytes.push(0);
        }
        self.bytes
    }
}

/// Anything that takes boolean-coded bits: the writer itself, or a tile
/// recorder that writes them later.
pub(crate) trait BitSink {
    /// Encode `bit` with probability-of-zero `prob` (/256).
    fn write(&mut self, bit: bool, prob: u8);
}

impl BitSink for BoolWriter {
    fn write(&mut self, bit: bool, prob: u8) {
        BoolWriter::write(self, bit, prob);
    }
}

/// Bounded VP9 boolean decoder. Each instance reads exactly one partition slice.
#[derive(Debug, Clone)]
pub struct BoolReader<'a> {
    bits: BitReader<'a>,
    value: u32,
    range: u32,
}

impl<'a> BoolReader<'a> {
    /// Initialize and consume the required zero marker.
    /// # Errors
    /// Rejects truncated input or a nonzero marker.
    pub fn new(data: &'a [u8]) -> Result<Self> {
        let mut bits = BitReader::new(data);
        let value = bits.read_bits(8)?;
        let mut reader = Self {
            bits,
            value,
            range: 255,
        };
        if reader.read(128)? {
            return Err(DecodeError::Malformed("VP9 boolean marker must be zero"));
        }
        Ok(reader)
    }

    /// Decode a bit with an eight-bit probability of zero.
    /// # Errors
    /// Returns `Truncated` if normalization requires bits beyond the partition.
    /// The reader must be discarded after any error.
    pub fn read(&mut self, probability: u8) -> Result<bool> {
        let split = 1 + (((self.range - 1) * u32::from(probability)) >> 8);
        let bit = self.value >= split;
        if bit {
            self.value -= split;
            self.range -= split;
        } else {
            self.range = split;
        }
        while self.range < 128 {
            self.range <<= 1;
            self.value = (self.value << 1) | u32::from(self.bits.read_bit()?);
        }
        Ok(bit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diverse_probabilities_and_carry_runs() {
        let mut writer = BoolWriter::new();
        let mut symbols = Vec::new();
        let mut state = 0x9173_5aefu32;
        for i in 0..20000u32 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let probability = i as u8;
            let bit = state & 1 != 0;
            writer.write(bit, probability);
            symbols.push((bit, probability));
        }
        let encoded = writer.finish();
        // Independent pinned libvpx writer, generated by gen_vp9_bool_vector.py.
        assert_eq!(
            encoded,
            include_bytes!("../tests/data/libvpx-bool.bin").as_slice()
        );
        let mut reader = BoolReader::new(&encoded).unwrap();
        for (bit, probability) in symbols {
            assert_eq!(reader.read(probability).unwrap(), bit);
        }
    }

    #[test]
    fn rejects_bad_marker_and_exhaustion() {
        assert!(BoolReader::new(&[]).is_err());
        assert!(BoolReader::new(&[0xff, 0xff]).is_err());
        let mut reader = BoolReader::new(&[0, 0]).unwrap();
        assert!((0..32).any(|_| reader.read(128).is_err()));
    }
}
