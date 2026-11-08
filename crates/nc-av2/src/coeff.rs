//! Final AV2 coefficient syntax for square DCT/WHT transforms, TX4 to TX64.
//!
//! One transform block is coded as: all-zero flag, end of block, the inter
//! transform type (always DCT), base and low-range levels in reverse scan
//! order, then signs and adaptive high-range Rice remainders. All planes and
//! both prediction kinds are covered; TX64 codes its top-left 32×32 only.
//! TCQ, parity hiding, forward skip coding and secondary transforms are off
//! in our sequence header, so their syntax never appears. CDF adaptation is
//! optional (see `entropy`).
//!
//! The coefficient walk is written once over `SymbolCoder`: the writer
//! derives every symbol from the source block, the reader decodes it, and both
//! rebuild identical level maps, so contexts cannot drift apart.
//!
//! Reimplemented from AVM v1.0.0 `av2/encoder/encodetxb.c`
//! (`av2_write_coeffs_txb`, `code_eob`), `av2/decoder/decodetxb.c`
//! (`av2_read_sig_txtype`, `decode_eob`, `av2_read_coeffs_txb`),
//! `av2/common/txb_common.h` and `av2/common/hr_coding.c`; see `THIRD_PARTY.md`
//! for attribution and patent terms.
mod context;
mod levels;
mod models;
mod symbols;

pub use crate::tx_size::TxSize;
pub use context::{Context, entropy_context};

use crate::entropy::{Reader, Writer};
use levels::{LevelMap, Region};
use nc_common::decode::{DecodeError, Result};
use symbols::SymbolCoder;

/// Largest coefficient magnitude: AVM rejects levels needing more than 20 bits.
const MAX_LEVEL: u32 = (1 << 20) - 1;
/// Plane indices as used by [`Context::plane`].
const PLANE_Y: u8 = 0;
const PLANE_U: u8 = 1;
const PLANE_V: u8 = 2;
/// Start of each end-of-block class (AVM `av2_eob_group_start`); class `c`
/// covers `EOB_GROUP_START[c]..EOB_GROUP_START[c + 1]`.
const EOB_GROUP_START: [usize; 12] = [0, 1, 2, 3, 5, 9, 17, 33, 65, 129, 257, 513];
/// Classes below this one carry no offset bits (AVM `av2_eob_offset_bits`).
const FIRST_EOB_CLASS_WITH_OFFSET: usize = 3;
/// Last symbol of the capped EOB class models (`EOB_PT_INDEX_COUNT - 1`).
const EOB_CAPPED_SYMBOL: usize = 7;
/// Index of `DCT_DCT` in the inter `EXT_TX_SET_DCT_IDTX` set used with
/// `reduced_tx_set_used = 2` (AVM `av2_ext_tx_inv`).
const INTER_DCT_SYMBOL: usize = 1;
/// Lossless inter TX4 type symbol meaning WHT rather than IDTX.
const LOSSLESS_WHT_SYMBOL: usize = 0;
/// Source used by the reader, which derives no symbols from it.
const NO_SOURCE: [i32; TxSize::Tx64.coded_len()] = [0; TxSize::Tx64.coded_len()];

/// Write one transform block, including its all-zero flag.
///
/// `coefficients` holds the quantized levels of the coded region in raster
/// order with stride [`TxSize::coded_width`]: the whole block up to TX32,
/// the top-left 32×32 for TX64 (as AVM stores them). Inter luma blocks
/// signal `DCT_DCT`; lossless (`qindex == 0`) blocks use TX4 WHT.
/// # Errors
/// Rejects invalid contexts, unsupported plane/size/quantizer combinations,
/// a wrongly sized slice and magnitudes above 20 bits.
pub fn write(
    w: &mut Writer,
    coefficients: &[i32],
    tx: TxSize,
    ctx: Context,
    qindex: u8,
) -> Result<()> {
    validate(tx, ctx, qindex, coefficients.len())?;
    // A maximum, not `any`: the loop has no early exit and vectorizes.
    let largest = coefficients
        .iter()
        .fold(0, |largest, c| c.unsigned_abs().max(largest));
    if largest > MAX_LEVEL {
        return Err(DecodeError::Malformed("AV2 coefficient exceeds 20 bits"));
    }
    let eob = levels::end_of_block(coefficients, tx);
    code(w, coefficients, eob, tx, ctx, qindex, |_, _| {})
}

/// Read one transform block into `coefficients` (layout as for [`write()`]).
/// # Errors
/// Rejects invalid contexts, unsupported combinations, a wrongly sized slice,
/// non-DCT transform types, level overflow and exhausted input.
pub fn read(
    r: &mut Reader<'_>,
    coefficients: &mut [i32],
    tx: TxSize,
    ctx: Context,
    qindex: u8,
) -> Result<()> {
    validate(tx, ctx, qindex, coefficients.len())?;
    coefficients.fill(0);
    code(
        r,
        &NO_SOURCE[..tx.coded_len()],
        0,
        tx,
        ctx,
        qindex,
        |pos, value| {
            coefficients[pos] = value;
        },
    )
}

fn validate(tx: TxSize, ctx: Context, qindex: u8, len: usize) -> Result<()> {
    ctx.validate()?;
    if len != tx.coded_len() {
        return Err(DecodeError::Malformed(
            "AV2 coefficient block size mismatch",
        ));
    }
    // AVM `get_lossless_tx_size` keeps lossless chroma and intra at TX4 and
    // makes larger lossless inter transforms IDTX, which this subset never uses.
    if qindex == 0 && tx != TxSize::Tx4 {
        return Err(DecodeError::Unsupported("AV2 lossless requires TX4"));
    }
    // AVM `av2_get_tx_size` caps chroma at TX32 (`av2_get_adjusted_tx_size`).
    if ctx.plane != PLANE_Y && tx == TxSize::Tx64 {
        return Err(DecodeError::Unsupported(
            "AV2 chroma transforms stop at TX32",
        ));
    }
    Ok(())
}

/// Coefficient CDF quantizer category (AVM `get_q_ctx` in `entropy.c`).
fn quantizer_category(qindex: u8) -> usize {
    match qindex {
        0..=90 => 0,
        91..=140 => 1,
        141..=190 => 2,
        _ => 3,
    }
}

/// The fixed parameters of one transform block.
#[derive(Clone, Copy, Debug)]
struct Block {
    tx: TxSize,
    ctx: Context,
    /// Coefficient CDF quantizer category.
    q: usize,
}

/// Code one block. The writer takes every symbol from `source` and its end
/// of block `source_eob`; the reader ignores both (all zeros) and reports
/// each nonzero coefficient to `store`.
fn code<C: SymbolCoder>(
    coder: &mut C,
    source: &[i32],
    source_eob: usize,
    tx: TxSize,
    ctx: Context,
    qindex: u8,
    mut store: impl FnMut(usize, i32),
) -> Result<()> {
    let block = Block {
        tx,
        ctx,
        q: quantizer_category(qindex),
    };
    let scan = levels::scan(tx);
    if models::all_zero(coder, usize::from(source_eob == 0), block)? != 0 {
        return Ok(());
    }
    let eob = code_eob(coder, source_eob, block)?;
    code_tx_type(coder, eob, block, qindex)?;
    let mut map = LevelMap::new(tx);
    for (index, &pos) in scan[..eob].iter().enumerate().rev() {
        let pos = usize::from(pos);
        let last = index + 1 == eob;
        let base_context = if last {
            levels::last_base_context(index, tx)
        } else {
            map.base_context(pos, ctx.plane)
        };
        let target = source[pos].unsigned_abs();
        let level = code_level(coder, &map, block, pos, target, last, base_context)?;
        map.set(pos, level);
    }
    let mut average = 0;
    for &pos in scan[..eob].iter().rev() {
        let pos = usize::from(pos);
        let coded = map.get(pos);
        if coded == 0 {
            continue;
        }
        let negative = source[pos] < 0;
        // AVM codes only the luma DC sign with a model; U and V DC signs and
        // every AC sign are bypass bits.
        let sign = if pos == 0 && ctx.plane == PLANE_Y {
            models::dc_sign(coder, usize::from(negative), block)? != 0
        } else {
            coder.code_literal(u32::from(negative), 1)? != 0
        };
        let mut level = coded;
        if coded == Region::of(pos, tx, ctx.plane).saturation() {
            let remainder = source[pos].unsigned_abs().saturating_sub(coded);
            let high = coder.code_high_range(remainder, average)?;
            level += high;
            average = u32::midpoint(average, high);
        }
        if level > MAX_LEVEL {
            return Err(DecodeError::Malformed("AV2 coefficient exceeds 20 bits"));
        }
        let magnitude = level as i32;
        store(pos, if sign { -magnitude } else { magnitude });
    }
    Ok(())
}

/// Code the base symbol and low-range increment of one coefficient whose
/// source magnitude is `target`, returning its level saturated at the
/// region's high-range start.
fn code_level<C: SymbolCoder>(
    coder: &mut C,
    map: &LevelMap,
    block: Block,
    pos: usize,
    target: u32,
    last: bool,
    base_context: usize,
) -> Result<u32> {
    let region = Region::of(pos, block.tx, block.ctx.plane);
    let base_limit = region.base_levels() + 1;
    // The last coefficient is nonzero by definition, so its alphabet omits zero.
    let offset = u32::from(last);
    let symbol = target.min(base_limit).saturating_sub(offset) as usize;
    let mut level = models::base(coder, symbol, block, region, last, base_context)? as u32 + offset;
    if region.has_low_range() && level > region.base_levels() {
        let increment = target.saturating_sub(base_limit).min(levels::MAX_LOW_RANGE);
        let context = map.low_range_context(pos, region);
        level += models::low_range(coder, increment as usize, block.q, region, context)? as u32;
    }
    Ok(level)
}

/// Code the end of block (AVM `code_eob` / `decode_eob`) and return it.
/// Sizes from TX16 cap the class model and code the overflow as bypass bits.
fn code_eob<C: SymbolCoder>(coder: &mut C, source_eob: usize, block: Block) -> Result<usize> {
    let source_class = EOB_GROUP_START
        .iter()
        .rposition(|&start| start <= source_eob)
        .unwrap_or_default();
    let source_symbol = source_class.saturating_sub(1);
    let class = match eob_overflow_bits(block.tx) {
        0 => models::eob_class(coder, source_symbol, block)? + 1,
        bits => {
            let capped = models::eob_class(coder, source_symbol.min(EOB_CAPPED_SYMBOL), block)?;
            let overflow = if capped == EOB_CAPPED_SYMBOL {
                coder.code_literal(source_symbol.saturating_sub(capped) as u32, bits)?
            } else {
                0
            };
            capped + overflow as usize + 1
        }
    };
    let mut eob = EOB_GROUP_START[class];
    if class >= FIRST_EOB_CLASS_WITH_OFFSET {
        let bits = (class - FIRST_EOB_CLASS_WITH_OFFSET + 1) as u32;
        let offset = source_eob.saturating_sub(eob) as u32;
        let top = models::eob_extra(coder, (offset >> (bits - 1)) as usize, block.q)? as u32;
        let rest = coder.code_literal(offset & ((1 << (bits - 1)) - 1), bits - 1)?;
        eob += ((top << (bits - 1)) | rest) as usize;
    }
    Ok(eob)
}

/// Bypass bits after a capped EOB class symbol (AVM `code_eob` cases 4..6).
fn eob_overflow_bits(tx: TxSize) -> u32 {
    match tx {
        TxSize::Tx4 | TxSize::Tx8 => 0,
        TxSize::Tx16 => 1,
        TxSize::Tx32 | TxSize::Tx64 => 2,
    }
}

/// Inter luma transform type (AVM `av2_write_tx_type` / `av2_read_tx_type`).
///
/// Our header fixes `reduced_tx_set_used = 2`: intra blocks infer `DCT_DCT`
/// without a symbol for every mode, chroma never signals a type, and TX64 is
/// DCT-only. Inter luma TX4..TX32 uses the two-entry DCT/IDTX set, lossless
/// inter TX4 the WHT/IDTX flag; we always choose the DCT (WHT) entry.
fn code_tx_type<C: SymbolCoder>(coder: &mut C, eob: usize, block: Block, qindex: u8) -> Result<()> {
    let (tx, ctx) = (block.tx, block.ctx);
    if !ctx.is_inter || ctx.plane != PLANE_Y || tx == TxSize::Tx64 {
        return Ok(());
    }
    let (expected, symbol) = if qindex == 0 {
        (
            LOSSLESS_WHT_SYMBOL,
            models::lossless_inter_tx_type(coder, LOSSLESS_WHT_SYMBOL)?,
        )
    } else {
        let eob_context = levels::tx_type_eob_context(eob, tx);
        (
            INTER_DCT_SYMBOL,
            models::inter_tx_type(coder, INTER_DCT_SYMBOL, tx, eob_context)?,
        )
    };
    if symbol != expected {
        return Err(DecodeError::Unsupported("AV2 non-DCT inter transform"));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
