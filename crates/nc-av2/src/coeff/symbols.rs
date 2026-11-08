//! One symbol interface over the entropy writer and reader, so the
//! coefficient walk is written once for both directions.
//!
//! Writer methods code the given value and return it; reader methods ignore
//! the given value (the walk passes whatever its empty source implies) and
//! return the decoded one. High-range remainders use AVM's adaptive
//! truncated Rice code (`av2/common/hr_coding.c` `get_adaptive_param`,
//! `av2/encoder/encodetxb.c` `write_adaptive_hr`,
//! `av2/decoder/decodetxb.c` `read_adaptive_hr`).
use crate::cdf_models::TileCdfs;
use crate::entropy::{Cdf, Reader, Writer};
use nc_common::decode::{DecodeError, Result};

/// Running-average thresholds that raise the Rice parameter above one.
const RICE_THRESHOLDS: [u32; 5] = [4, 8, 16, 32, 64];
/// Longest unary prefix before the Exp-Golomb escape.
const MAX_RICE_PREFIX: u32 = 6;
/// Unary prefix extension beyond the Rice parameter.
const RICE_PREFIX_EXTENSION: u32 = 4;
/// Exp-Golomb lengths beyond 20 bits cannot belong to a valid level.
const MAX_GOLOMB_BITS: u32 = 20;

pub(super) trait SymbolCoder {
    /// Code one symbol with the fixed CDF, or the adaptive tile model when
    /// adaptation is enabled.
    fn code_model<const N: usize>(
        &mut self,
        symbol: usize,
        fixed: &[u16],
        select: impl FnOnce(&mut TileCdfs) -> &mut Cdf<N>,
    ) -> Result<usize>;

    /// Code `bits` bypass bits, most significant first.
    fn code_literal(&mut self, value: u32, bits: u32) -> Result<u32>;

    /// Code a high-range remainder given the running average of earlier ones.
    fn code_high_range(&mut self, value: u32, average: u32) -> Result<u32>;
}

/// Rice parameter and unary limit for a running average.
fn rice(average: u32) -> (u32, u32) {
    let parameter = 1 + RICE_THRESHOLDS
        .iter()
        .take_while(|&&t| average >= t)
        .count() as u32;
    (
        parameter,
        (parameter + RICE_PREFIX_EXTENSION).min(MAX_RICE_PREFIX),
    )
}

impl SymbolCoder for Writer {
    fn code_model<const N: usize>(
        &mut self,
        symbol: usize,
        fixed: &[u16],
        select: impl FnOnce(&mut TileCdfs) -> &mut Cdf<N>,
    ) -> Result<usize> {
        self.model(symbol, fixed, select)?;
        Ok(symbol)
    }

    fn code_literal(&mut self, value: u32, bits: u32) -> Result<u32> {
        self.literal(value, bits)?;
        Ok(value)
    }

    fn code_high_range(&mut self, value: u32, average: u32) -> Result<u32> {
        let (m, prefix_limit) = rice(average);
        let unary = value >> m;
        if unary < prefix_limit {
            self.literal(0, unary)?;
            self.literal(1, 1)?;
            self.literal(value & ((1 << m) - 1), m)?;
        } else {
            self.literal(0, prefix_limit)?;
            let k = m + 1;
            let x = value - (prefix_limit << m) + (1 << k);
            let bits = u32::BITS - x.leading_zeros();
            self.literal(0, bits - 1 - k)?;
            self.literal(x, bits)?;
        }
        Ok(value)
    }
}

impl SymbolCoder for Reader<'_> {
    fn code_model<const N: usize>(
        &mut self,
        _symbol: usize,
        fixed: &[u16],
        select: impl FnOnce(&mut TileCdfs) -> &mut Cdf<N>,
    ) -> Result<usize> {
        self.model(fixed, select)
    }

    fn code_literal(&mut self, _value: u32, bits: u32) -> Result<u32> {
        self.literal(bits)
    }

    fn code_high_range(&mut self, _value: u32, average: u32) -> Result<u32> {
        let (m, prefix_limit) = rice(average);
        for unary in 0..prefix_limit {
            if self.literal(1)? != 0 {
                return Ok((unary << m) + self.literal(m)?);
            }
        }
        let k = m + 1;
        let mut extra = 0;
        while self.literal(1)? == 0 {
            extra += 1;
            if extra + k > MAX_GOLOMB_BITS {
                return Err(DecodeError::Malformed("AV2 coefficient Rice overflow"));
            }
        }
        let bits = extra + k;
        Ok((prefix_limit << m) + (1 << bits) + self.literal(bits)? - (1 << k))
    }
}
