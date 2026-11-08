//! Small H.264 naming adapter over the shared bounded syntax reader.
use super::{DecodeError, Result};
use nc_common::decode::BitReader;
pub(super) struct Bits<'a> {
    reader: BitReader<'a>,
}
impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            reader: BitReader::new(data),
        }
    }
    pub fn bit(&mut self) -> Result<bool> {
        self.reader.read_bit()
    }
    pub fn bits(&mut self, count: usize) -> Result<u32> {
        self.reader.read_bits(count as u32)
    }
    pub fn ue(&mut self) -> Result<u32> {
        self.reader.read_ue()
    }
    pub fn se(&mut self) -> Result<i32> {
        self.reader.read_se()
    }
    /// The underlying reader, for syntax shared with other codecs.
    pub fn reader(&mut self) -> &mut BitReader<'a> {
        &mut self.reader
    }
    pub fn position(&self) -> usize {
        self.reader.position()
    }
    pub fn expect(&mut self, value: u32) -> Result<()> {
        if self.ue()? == value {
            Ok(())
        } else {
            Err(DecodeError::Unsupported(
                "H264 syntax outside emitted subset",
            ))
        }
    }
    pub fn trailing(&mut self) -> Result<()> {
        self.reader.trailing_bits()
    }
    pub fn align_cabac(&mut self) -> Result<()> {
        while !self.reader.is_byte_aligned() {
            if !self.bit()? {
                return Err(DecodeError::Malformed("CABAC alignment"));
            }
        }
        Ok(())
    }
}
