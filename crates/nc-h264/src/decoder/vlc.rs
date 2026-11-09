//! Table-driven decoding of the CAVLC prefix codes (§9.2): a two-level
//! lookup built once per decoder from `(code, length, symbol)` lists.
//!
//! The first level is indexed by the next [`ROOT_BITS`] bits. Codes no
//! longer than that fill every root entry they prefix; longer codes share a
//! root entry that points at a second-level table indexed by the following
//! [`MAX_CODE_BITS`]` - `[`ROOT_BITS`] bits. All H.264 CAVLC codes are at
//! most 16 bits long.

use super::reader::Reader;
use super::{DecodeError, Result};

/// Bits resolved by the first lookup.
const ROOT_BITS: u32 = 8;
/// Longest code of the CAVLC tables.
const MAX_CODE_BITS: u32 = 16;
/// Bits resolved by a second-level lookup.
const SUB_BITS: u32 = MAX_CODE_BITS - ROOT_BITS;

/// One lookup entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    /// No code starts with these bits.
    Invalid,
    /// A complete code: its symbol and length.
    Symbol { symbol: u16, length: u8 },
    /// Codes longer than [`ROOT_BITS`]: the second-level table at this offset.
    Sub(u32),
}

/// A prefix code decoder.
#[derive(Debug, Clone)]
pub(super) struct VlcTable {
    root: Vec<Entry>,
    sub: Vec<Entry>,
}

impl VlcTable {
    /// Build the decoder of `codes`: `(code value, code length, symbol)`,
    /// lengths 1..=16 (entries of length 0 are ignored).
    ///
    /// # Panics
    ///
    /// If two codes overlap: the tables are constants, so this is a bug.
    pub fn new(codes: impl IntoIterator<Item = (u32, u8, u16)>) -> Self {
        let mut table = Self {
            root: vec![Entry::Invalid; 1 << ROOT_BITS],
            sub: Vec::new(),
        };
        for (code, length, symbol) in codes {
            let length = u32::from(length);
            if length == 0 {
                continue;
            }
            assert!(length <= MAX_CODE_BITS, "CAVLC code too long");
            let entry = Entry::Symbol {
                symbol,
                length: length as u8,
            };
            if length <= ROOT_BITS {
                let first = (code << (ROOT_BITS - length)) as usize;
                for slot in &mut table.root[first..first + (1 << (ROOT_BITS - length))] {
                    assert_eq!(*slot, Entry::Invalid, "overlapping CAVLC codes");
                    *slot = entry;
                }
            } else {
                let prefix = (code >> (length - ROOT_BITS)) as usize;
                let offset = match table.root[prefix] {
                    Entry::Sub(offset) => offset as usize,
                    Entry::Invalid => {
                        let offset = table.sub.len();
                        table.sub.resize(offset + (1 << SUB_BITS), Entry::Invalid);
                        table.root[prefix] = Entry::Sub(offset as u32);
                        offset
                    }
                    Entry::Symbol { .. } => panic!("overlapping CAVLC codes"),
                };
                let rest_bits = length - ROOT_BITS;
                let rest = (code & ((1 << rest_bits) - 1)) as usize;
                let first = offset + (rest << (SUB_BITS - rest_bits));
                for slot in &mut table.sub[first..first + (1 << (SUB_BITS - rest_bits))] {
                    assert_eq!(*slot, Entry::Invalid, "overlapping CAVLC codes");
                    *slot = entry;
                }
            }
        }
        table
    }

    /// Decode one symbol.
    #[inline]
    pub fn read(&self, r: &mut Reader<'_>) -> Result<u16> {
        let bits = r.peek(MAX_CODE_BITS) as usize;
        let mut entry = self.root[bits >> SUB_BITS];
        if let Entry::Sub(offset) = entry {
            entry = self.sub[offset as usize + (bits & ((1 << SUB_BITS) - 1))];
        }
        match entry {
            Entry::Symbol { symbol, length } => {
                r.skip(usize::from(length))?;
                Ok(symbol)
            }
            _ => Err(DecodeError::Malformed("invalid CAVLC code")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_and_long_codes() {
        // "1" -> 0, "01" -> 1, "0000 0000 0000 001" (15 bits) -> 2.
        let table = VlcTable::new([(1, 1, 0), (1, 2, 1), (1, 15, 2)]);
        let data = [0b1010_0000, 0b0000_0000, 0b0100_0000];
        let mut r = Reader::new(&data);
        assert_eq!(table.read(&mut r).unwrap(), 0);
        assert_eq!(table.read(&mut r).unwrap(), 1);
        assert_eq!(table.read(&mut r).unwrap(), 2);
        assert_eq!(r.position(), 18);
        let data = [0u8; 4];
        assert!(table.read(&mut Reader::new(&data)).is_err());
    }
}
