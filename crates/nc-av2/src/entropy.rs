//! AV2 multi-symbol range coding and bypass bits, with bounded native decoding.
//!
//! AVM v1.0.0 `avm_dsp/{entenc,entdec,entcode,prob}` is the reference (Clear
//! BSD + separate AOM patent terms). AV2 differs from AV1 in probability scaling,
//! true bypass coding and trained CDF adaptation rates. No AV1 coder is reused.
//!
//! A writer can also record its committed coding operations and replay them
//! once the tile is coded, filling in symbols that were deferred because
//! their value is only chosen after reconstruction (the CDEF strength index,
//! [`crate::cdef`]). Recorded symbols keep the probabilities they were coded
//! with, so the replay codes exactly the tile the live writer measured, plus
//! the deferred symbols, without coding any block twice.

use crate::cdf_models::TileCdfs;
use nc_common::decode::{DecodeError, Result};

const TOP: u32 = 32768;

fn validate_cdf(cdf: &[u16]) -> Result<()> {
    if !(2..=16).contains(&cdf.len())
        || cdf.last() != Some(&0)
        || u32::from(cdf[0]) >= TOP
        || cdf.windows(2).any(|p| p[0] < p[1])
    {
        return Err(DecodeError::Malformed("AV2 invalid inverse CDF"));
    }
    Ok(())
}

fn scaled(probability: u16, range: u32, symbol: usize, count: usize) -> u32 {
    // AVM's av2_prob_inc_tbl[n-2][s] is floor(16*(n-1-s)/n).
    let increment = (16 * (count - 1 - symbol) / count) as u32;
    let adjusted = ((u32::from(probability) >> 7) << 4) + increment;
    (((range >> 8) * adjusted) >> 7) << 3
}

/// An inverse CDF and its three trained adaptation-rate offsets. `Copy`, so
/// [`TileCdfs`](crate::cdf_models::TileCdfs) snapshots are one block copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cdf<const N: usize> {
    inverse: [u16; N],
    count: u8,
    rate_offsets: [u8; 3],
}

impl<const N: usize> Cdf<N> {
    /// Construct a 2..16-symbol CDF with AVM's stored rate offsets (not raw PARA).
    /// # Errors
    /// Rejects malformed probabilities or rates that cannot update 15-bit CDFs.
    pub fn new(inverse: [u16; N], rate_offsets: [u8; 3]) -> Result<Self> {
        validate_cdf(&inverse)?;
        if rate_offsets.iter().any(|&r| r > 13) {
            return Err(DecodeError::Malformed("AV2 CDF adaptation rate"));
        }
        Ok(Self {
            inverse,
            count: 0,
            rate_offsets,
        })
    }

    /// Current inverse probabilities, including the final zero boundary.
    #[must_use]
    pub const fn inverse(&self) -> &[u16; N] {
        &self.inverse
    }

    fn adapt(&mut self, symbol: usize) {
        let interval = usize::from(self.count > 15) + usize::from(self.count > 31);
        let rate = 2 + self.rate_offsets[interval];
        for (i, value) in self.inverse[..N - 1].iter_mut().enumerate() {
            if i < symbol {
                *value += ((TOP - u32::from(*value)) >> rate) as u16;
            } else {
                *value -= *value >> rate;
            }
        }
        self.count = (self.count + 1).min(32);
    }
}

/// One committed coding operation of a recording [`Writer`].
#[derive(Debug, Clone, Copy)]
enum Operation {
    /// A symbol coded with the inverse CDF values at its two edges
    /// (`upper` is unused for symbol 0, whose upper edge is the range).
    Symbol {
        symbol: u8,
        count: u8,
        upper: u16,
        lower: u16,
    },
    /// Bypass bits.
    Literal { value: u32, bits: u8 },
    /// A symbol whose value is chosen after the tile is coded.
    Deferred,
}

/// Per-tile native AV2 entropy writer; no global probability state.
#[derive(Debug)]
pub struct Writer {
    models: Option<Box<TileCdfs>>,
    precarry: Vec<u16>,
    low: u64,
    range: u32,
    pending: i32,
    /// Committed operations, when recording for [`Writer::replay`].
    log: Option<Vec<Operation>>,
}

// Candidate pricing snapshots probabilities once; restores reuse their allocation.
#[derive(Clone)]
pub(crate) struct Checkpoint {
    // Bounded <8 KiB inline snapshot: no per-block heap allocation.
    models: Option<TileCdfs>,
    length: usize,
    log_length: usize,
    low: u64,
    range: u32,
    pending: i32,
}

impl Default for Writer {
    fn default() -> Self {
        Self::new()
    }
}

impl Writer {
    /// Start a new independent entropy tile.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            models: None,
            precarry: Vec::new(),
            low: 0,
            range: TOP,
            pending: -9,
            log: None,
        }
    }

    /// Record every committed operation so that [`Self::replay`] can code
    /// the tile again with deferred symbols filled in. Call before coding
    /// any symbols.
    pub(crate) fn record(&mut self) {
        self.log = Some(Vec::new());
    }

    /// Reserve a symbol whose value is chosen after the tile is coded: the
    /// live coder codes nothing here and [`Self::replay`] asks for it.
    /// Its probability models must not be used by any other syntax, so they
    /// are still untouched when the replay codes it.
    pub(crate) fn defer(&mut self) {
        self.log
            .as_mut()
            .expect("deferred symbols need a recording writer")
            .push(Operation::Deferred);
    }

    /// Enable normative within-tile adaptation from fresh frame defaults.
    /// Call before coding any symbols, once for each tile.
    pub fn enable_adaptation(&mut self, qindex: u8) {
        self.models = Some(Box::new(TileCdfs::new(qindex)));
    }

    /// Code a syntax model, retaining fixed probabilities when adaptation is off.
    /// # Errors
    /// Rejects invalid CDFs or symbols outside the alphabet.
    pub fn model<const N: usize>(
        &mut self,
        symbol: usize,
        fixed: &[u16],
        select: impl FnOnce(&mut TileCdfs) -> &mut Cdf<N>,
    ) -> Result<()> {
        let Some(mut models) = self.models.take() else {
            return self.fixed(symbol, fixed);
        };
        let result = self.symbol(symbol, select(&mut models));
        self.models = Some(models);
        result
    }

    pub(crate) fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            models: self.models.as_deref().copied(),
            length: self.precarry.len(),
            log_length: self.log.as_ref().map_or(0, Vec::len),
            low: self.low,
            range: self.range,
            pending: self.pending,
        }
    }
    pub(crate) fn restore(&mut self, checkpoint: &Checkpoint) {
        match (&mut self.models, &checkpoint.models) {
            (Some(current), Some(saved)) => **current = *saved,
            (slot @ None, Some(saved)) => *slot = Some(Box::new(*saved)),
            (slot, None) => *slot = None,
        }
        self.precarry.truncate(checkpoint.length);
        if let Some(log) = self.log.as_mut() {
            log.truncate(checkpoint.log_length);
        }
        self.low = checkpoint.low;
        self.range = checkpoint.range;
        self.pending = checkpoint.pending;
    }
    // Fractional bits consumed, including buffered arithmetic interval precision.
    pub(crate) fn bits(&self) -> f64 {
        (self.precarry.len() * 8) as f64 + f64::from(self.pending + 24)
            - f64::from(self.range).log2()
    }

    /// Write a symbol without updating the CDF (`disable_cdf_update = 1`).
    /// # Errors
    /// Rejects an invalid CDF or a symbol outside its alphabet.
    #[inline]
    pub fn fixed(&mut self, symbol: usize, cdf: &[u16]) -> Result<()> {
        validate_cdf(cdf)?;
        if symbol >= cdf.len() {
            return Err(DecodeError::Malformed("AV2 symbol outside CDF"));
        }
        let upper = if symbol == 0 { 0 } else { cdf[symbol - 1] };
        self.code_interval(symbol, cdf.len(), upper, cdf[symbol]);
        if self.log.is_some() {
            // Alphabets have at most 16 symbols (`validate_cdf`).
            self.log_operation(Operation::Symbol {
                symbol: symbol as u8,
                count: cdf.len() as u8,
                upper,
                lower: cdf[symbol],
            });
        }
        Ok(())
    }

    /// Append to the recording. Kept out of line so that symbol coding,
    /// inlined at every call site, stays small when not recording.
    #[inline(never)]
    fn log_operation(&mut self, operation: Operation) {
        if let Some(log) = self.log.as_mut() {
            log.push(operation);
        }
    }

    /// Narrow the interval to `symbol` of `count`, whose inverse CDF edges
    /// are `upper` (ignored for symbol 0) and `lower`.
    #[inline]
    fn code_interval(&mut self, symbol: usize, count: usize, upper: u16, lower: u16) {
        let upper = if symbol == 0 {
            self.range
        } else {
            scaled(upper, self.range, symbol - 1, count)
        };
        let lower = scaled(lower, self.range, symbol, count);
        self.low += u64::from(self.range - upper);
        self.range = upper - lower;
        self.normalize(0);
    }

    /// Write a symbol and apply final AV2's trained-rate adaptation.
    /// # Errors
    /// Rejects symbols outside the alphabet.
    pub fn symbol<const N: usize>(&mut self, symbol: usize, cdf: &mut Cdf<N>) -> Result<()> {
        self.fixed(symbol, &cdf.inverse)?;
        cdf.adapt(symbol);
        Ok(())
    }

    /// Write true bypass bits, most significant first, without changing range.
    /// # Errors
    /// Rejects widths above 32 and values that exceed their declared width.
    pub fn literal(&mut self, value: u32, bits: u32) -> Result<()> {
        if bits > 32 || (bits < 32 && value >= (1 << bits)) {
            return Err(DecodeError::Malformed("AV2 bypass literal exceeds width"));
        }
        if self.log.is_some() {
            self.log_operation(Operation::Literal {
                value,
                bits: bits as u8,
            });
        }
        // Range is constant across bypass bits. Compose up to 16 updates before
        // normalizing; the u64 accumulator and two-byte carry flush bound this.
        let mut remaining = bits;
        while remaining != 0 {
            let count = remaining.min(16);
            let chunk = (value >> (remaining - count)) & ((1 << count) - 1);
            self.low = (self.low << count) + u64::from(self.range) * u64::from(chunk);
            self.normalize(count as i32);
            remaining -= count;
        }
        Ok(())
    }

    fn normalize(&mut self, bypass: i32) {
        let shift = if bypass != 0 {
            0
        } else {
            self.range.leading_zeros() as i32 - 16
        };
        let mut pending = self.pending + bypass;
        let mut ready = pending + shift;
        if ready >= 0 {
            pending += 16;
            let mut mask = (1_u64 << pending) - 1;
            if ready >= 8 {
                self.precarry.push((self.low >> pending) as u16);
                self.low &= mask;
                pending -= 8;
                mask >>= 8;
            }
            self.precarry.push((self.low >> pending) as u16);
            self.low &= mask;
            ready = pending + shift - 24;
        }
        self.low <<= shift;
        self.range <<= shift;
        self.pending = ready;
    }

    /// Finish a recording writer's tile: code its operations again into a
    /// fresh writer, calling `fill` at each deferred symbol (in coding
    /// order) to code it there. `fill` sees this writer's final models, in
    /// which the deferred symbols' models are still at their defaults. A
    /// writer that did not record just finishes.
    /// # Errors
    /// Propagates errors from `fill`.
    pub(crate) fn replay(
        mut self,
        mut fill: impl FnMut(&mut Self) -> Result<()>,
    ) -> Result<Vec<u8>> {
        let Some(log) = self.log.take() else {
            return Ok(self.finish());
        };
        let mut replay = Self {
            models: self.models.take(),
            ..Self::new()
        };
        for operation in log {
            match operation {
                Operation::Symbol {
                    symbol,
                    count,
                    upper,
                    lower,
                } => replay.code_interval(usize::from(symbol), usize::from(count), upper, lower),
                Operation::Literal { value, bits } => replay.literal(value, u32::from(bits))?,
                Operation::Deferred => fill(&mut replay)?,
            }
        }
        Ok(replay.finish())
    }

    /// Finish the tile with AV2's minimal interval termination and carry handling.
    #[must_use]
    pub fn finish(mut self) -> Vec<u8> {
        let mut remaining = self.pending + 10;
        let mut shift = self.pending + 16;
        let mut end = ((self.low + 0x3fff) & !0x3fff_u64) | 0x4000;
        while remaining > 0 {
            self.precarry.push((end >> shift) as u16);
            end &= (1_u64 << shift) - 1;
            remaining -= 8;
            shift -= 8;
        }
        let mut bytes = vec![0; self.precarry.len()];
        let mut carry = 0_u32;
        for (byte, pending) in bytes.iter_mut().zip(self.precarry).rev() {
            carry += u32::from(pending);
            *byte = carry as u8;
            carry >>= 8;
        }
        bytes
    }
}

/// Bounded AV2 entropy reader using a direct 15-bit arithmetic interval.
#[derive(Debug)]
pub struct Reader<'a> {
    models: Option<Box<TileCdfs>>,
    data: &'a [u8],
    position: usize,
    range: u32,
    value: u32,
}

impl<'a> Reader<'a> {
    /// Start one tile. At most 15 implicit zero bits may follow its final byte.
    /// # Errors
    /// Rejects empty input.
    pub fn new(data: &'a [u8]) -> Result<Self> {
        if data.is_empty() {
            return Err(DecodeError::Truncated);
        }
        let mut reader = Self {
            models: None,
            data,
            position: 0,
            range: TOP,
            value: 0,
        };
        for _ in 0..15 {
            reader.value = (reader.value << 1) | reader.bit()?;
        }
        Ok(reader)
    }

    /// Enable normative within-tile adaptation before reading syntax symbols.
    pub fn enable_adaptation(&mut self, qindex: u8) {
        self.models = Some(Box::new(TileCdfs::new(qindex)));
    }

    /// Decode a syntax model with the tile's signalled adaptation policy.
    /// # Errors
    /// Rejects malformed CDFs, truncated streams and invalid intervals.
    pub fn model<const N: usize>(
        &mut self,
        fixed: &[u16],
        select: impl FnOnce(&mut TileCdfs) -> &mut Cdf<N>,
    ) -> Result<usize> {
        let Some(mut models) = self.models.take() else {
            return self.fixed(fixed);
        };
        let result = self.symbol(select(&mut models));
        self.models = Some(models);
        result
    }

    fn bit(&mut self) -> Result<u32> {
        if self.position >= self.data.len().saturating_mul(8).saturating_add(15) {
            return Err(DecodeError::Truncated);
        }
        let value = self
            .data
            .get(self.position / 8)
            .map_or(0, |byte| u32::from((byte >> (7 - self.position % 8)) & 1));
        self.position += 1;
        Ok(value)
    }

    fn normalize(&mut self) -> Result<()> {
        while self.range < TOP {
            self.range <<= 1;
            self.value = (self.value << 1) | self.bit()?;
        }
        if self.value >= self.range {
            return Err(DecodeError::Malformed("AV2 entropy interval"));
        }
        Ok(())
    }

    /// Read one symbol with fixed probabilities.
    /// # Errors
    /// Rejects malformed CDFs, invalid intervals and exhausted input.
    pub fn fixed(&mut self, cdf: &[u16]) -> Result<usize> {
        validate_cdf(cdf)?;
        let mut lower = 0;
        for (symbol, &probability) in cdf.iter().enumerate() {
            let upper = self.range - scaled(probability, self.range, symbol, cdf.len());
            if self.value < upper {
                self.value -= lower;
                self.range = upper - lower;
                self.normalize()?;
                return Ok(symbol);
            }
            lower = upper;
        }
        Err(DecodeError::Malformed("AV2 entropy symbol"))
    }

    /// Read a symbol and apply final AV2's trained-rate adaptation.
    /// # Errors
    /// Rejects invalid intervals and exhausted input.
    pub fn symbol<const N: usize>(&mut self, cdf: &mut Cdf<N>) -> Result<usize> {
        let symbol = self.fixed(&cdf.inverse)?;
        cdf.adapt(symbol);
        Ok(symbol)
    }

    /// Read true bypass bits with no probability scaling or adaptation.
    /// # Errors
    /// Rejects widths above 32 and exhausted input.
    pub fn literal(&mut self, bits: u32) -> Result<u32> {
        if bits > 32 {
            return Err(DecodeError::Malformed("AV2 bypass width exceeds 32"));
        }
        let mut result = 0;
        for _ in 0..bits {
            self.value = (self.value << 1) | self.bit()?;
            let bit = self.value >= self.range;
            if bit {
                self.value -= self.range;
            }
            result = (result << 1) | u32::from(bit);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_literals_match_single_bits_at_carry_boundaries() {
        for bits in 0..=32 {
            let maximum = if bits == 32 {
                u32::MAX
            } else {
                (1 << bits) - 1
            };
            for value in [0, maximum, maximum / 2] {
                for prefix in 0..16 {
                    let mut grouped = Writer::new();
                    let mut scalar = Writer::new();
                    grouped.literal(0, prefix).unwrap();
                    for _ in 0..prefix {
                        scalar.literal(0, 1).unwrap();
                    }
                    assert!(grouped.literal(0, 33).is_err());
                    if bits < 32 {
                        assert!(grouped.literal(maximum + 1, bits).is_err());
                    }
                    grouped.literal(value, bits).unwrap();
                    for bit in (0..bits).rev() {
                        scalar.literal((value >> bit) & 1, 1).unwrap();
                    }
                    assert_eq!(grouped.finish(), scalar.finish());
                }
            }
        }
    }

    #[test]
    fn adaptive_trials_restore_models_without_changing_final_bytes() {
        // One nonrecursive snapshot per block; keep below an 8 KiB stack budget.
        assert!(std::mem::size_of::<Checkpoint>() <= 8192);
        let mut baseline = Writer::new();
        let mut trial = Writer::new();
        baseline.enable_adaptation(120);
        trial.enable_adaptation(120);
        for index in 0..80 {
            let symbol = index % 3;
            let fixed = [22_725, 21_668, 0];
            baseline
                .model(symbol, &fixed, |m| &mut m.inter_mode[0])
                .unwrap();
            trial
                .model(symbol, &fixed, |m| &mut m.inter_mode[0])
                .unwrap();
            let saved = trial.checkpoint();
            let address = std::ptr::from_ref(trial.models.as_deref().unwrap());
            for _ in 0..3 {
                for step in 0..40 {
                    trial
                        .model(step % 3, &fixed, |m| &mut m.inter_mode[0])
                        .unwrap();
                    trial
                        .model(step % 2, &[16_384, 0], |m| &mut m.dpcm_uv)
                        .unwrap();
                }
                trial.restore(&saved);
                assert_eq!(trial.models.as_deref(), saved.models.as_ref());
                assert_eq!(
                    std::ptr::from_ref(trial.models.as_deref().unwrap()),
                    address
                );
            }
        }
        assert_eq!(trial.models, baseline.models);
        let packet = trial.finish();
        assert_eq!(packet, baseline.finish());
        let mut reader = Reader::new(&packet).unwrap();
        reader.enable_adaptation(120);
        for index in 0..80 {
            assert_eq!(
                reader
                    .model(&[22_725, 21_668, 0], |m| &mut m.inter_mode[0])
                    .unwrap(),
                index % 3
            );
        }
    }

    #[test]
    fn candidate_rewind_preserves_carries_and_fractional_rate() {
        let cdf = [29000, 11000, 0];
        let mut baseline = Writer::new();
        let mut trial = Writer::new();
        assert_eq!(trial.bits(), 0.0);
        for index in 0..512 {
            baseline.fixed(index % 3, &cdf).unwrap();
            trial.fixed(index % 3, &cdf).unwrap();
            let saved = trial.checkpoint();
            let before = trial.bits();
            trial.literal(0x1234_5678, 32).unwrap();
            assert!((trial.bits() - before - 32.0).abs() < 1e-10);
            for symbol in 0..32 {
                trial.fixed(symbol % 3, &cdf).unwrap();
            }
            assert!(trial.bits() > before + 32.0);
            trial.restore(&saved);
            assert_eq!(trial.bits(), before);
        }
        assert_eq!(trial.finish(), baseline.finish());
    }

    #[test]
    fn replay_fills_deferred_symbols_and_drops_rewound_trials() {
        let cdf = [29000, 11000, 0];
        let mut direct = Writer::new();
        direct.enable_adaptation(120);
        let mut recorded = Writer::new();
        recorded.enable_adaptation(120);
        recorded.record();
        for index in 0..300 {
            let symbol = index % 3;
            direct.fixed(symbol, &cdf).unwrap();
            recorded.fixed(symbol, &cdf).unwrap();
            if index % 7 == 0 {
                let saved = recorded.checkpoint();
                recorded.defer();
                recorded.literal(5, 3).unwrap();
                recorded.restore(&saved);
                direct
                    .model(index % 2, &[16_384, 0], |m| &mut m.cdef_index0[1])
                    .unwrap();
                recorded.defer();
            }
            direct.literal(index as u32 & 0xff, 8).unwrap();
            recorded.literal(index as u32 & 0xff, 8).unwrap();
        }
        let mut filled = 0;
        let packet = recorded
            .replay(|writer| {
                let symbol = filled % 2;
                filled += 1;
                writer.model(symbol, &[16_384, 0], |m| &mut m.cdef_index0[1])
            })
            .unwrap();
        assert_eq!(filled, 300_usize.div_ceil(7));
        assert_eq!(packet, direct.finish());
    }

    #[test]
    fn mixed_symbols_and_bypass_roundtrip() {
        let mut writer = Writer::new();
        let mut cdf = Cdf::new([30000, 16000, 5000, 0], [2, 3, 4]).unwrap();
        let mut state = 12345_u32;
        let mut values = Vec::new();
        for _ in 0..20000 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let symbol = (state >> 30) as usize;
            let bits = state % 17;
            let literal = (state >> 8) & ((1 << bits) - 1);
            writer.symbol(symbol, &mut cdf).unwrap();
            writer.literal(literal, bits).unwrap();
            values.push((symbol, literal, bits));
        }
        let packet = writer.finish();
        assert_eq!(
            packet,
            include_bytes!("../tests/data/avm-entropy.bin").as_slice()
        );
        let mut reader = Reader::new(&packet).unwrap();
        let mut decoded_cdf = Cdf::new([30000, 16000, 5000, 0], [2, 3, 4]).unwrap();
        for (symbol, literal, bits) in values {
            assert_eq!(reader.symbol(&mut decoded_cdf).unwrap(), symbol);
            assert_eq!(reader.literal(bits).unwrap(), literal);
        }
        assert_eq!(cdf, decoded_cdf);
    }

    #[test]
    fn all_alphabets_and_full_width_bypass() {
        for size in 2..=16 {
            let cdf: Vec<u16> = (0..size)
                .map(|i| (TOP as usize * (size - 1 - i) / size) as u16)
                .collect();
            let mut writer = Writer::new();
            for symbol in 0..size {
                writer.fixed(symbol, &cdf).unwrap();
                writer.literal(u32::MAX, 32).unwrap();
                writer.literal(0, 32).unwrap();
            }
            let packet = writer.finish();
            let mut reader = Reader::new(&packet).unwrap();
            for symbol in 0..size {
                assert_eq!(reader.fixed(&cdf).unwrap(), symbol);
                assert_eq!(reader.literal(32).unwrap(), u32::MAX);
                assert_eq!(reader.literal(32).unwrap(), 0);
            }
        }
    }

    #[test]
    fn rejects_bad_cdfs_and_exhausted_packets() {
        let mut writer = Writer::new();
        for cdf in [&[][..], &[0], &[32768, 0], &[1, 2, 0], &[100, 1]] {
            assert!(writer.fixed(0, cdf).is_err());
        }
        assert!(writer.fixed(2, &[16000, 0]).is_err());
        assert!(writer.literal(4, 2).is_err());
        assert!(Reader::new(&[]).is_err());
        let mut reader = Reader::new(&[0]).unwrap();
        assert!(reader.literal(32).is_err());
    }
}
