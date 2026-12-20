//! The coefficient symbols' contexts: skip, DC sign, low-frequency, identity
//! transform and parity contexts from the neighbouring levels.

use super::super::context::NO_COEFFICIENTS;
use super::super::size::BlockSize;
use super::super::transform::TxSize;
use super::tables::DC_SIGN_SHIFT;
use super::tx_type::CLASS_2D;
use nc_dsp::Av1Coefficient;

/// A dequantizer step weighted by a quantizer matrix's entry for the
/// coefficient at `position` (dav2d `ac_dq`, `dc_dq`).
pub(super) fn weighted(step: u32, matrix: Option<&[u8]>, position: impl FnOnce() -> u16) -> u32 {
    matrix.map_or(step, |matrix| {
        nc_dsp::txfm::quantizer_matrix::weighted_step(step, matrix[usize::from(position())])
    })
}

/// A dequantized magnitude with its sign, as dav2d's `coef` store (16
/// bits at 8 bpc, where the magnitude is at most `0x8000`).
pub(super) fn signed<C: Av1Coefficient>(value: u32, negative: bool) -> C {
    let value = value as i32;
    C::from_i32(if negative { -value } else { value })
}

/// The all-zero flag's context (dav2d `get_skip_ctx`).
pub(super) fn skip_context(
    tx: TxSize,
    block: BlockSize,
    above: &[u8],
    left: &[u8],
    plane: usize,
    u_has_coefficients: bool,
) -> usize {
    let (tw, th) = tx.units();
    let (above, left) = (&above[..tw as usize], &left[..th as usize]);
    let (bw, bh) = block.log2_units();
    if plane > 0 {
        let not_one = bw.saturating_sub(u8::from(bw > 0)) > tx.w
            || bh.saturating_sub(u8::from(bh > 0)) > tx.h;
        let coded = |edge: &[u8]| usize::from(edge.iter().any(|&c| c != NO_COEFFICIENTS));
        let offset = if plane == 1 {
            6
        } else {
            6 * usize::from(u_has_coefficients) + 3 * usize::from(not_one)
        };
        return offset + coded(above) + coded(left);
    }
    if (bw, bh) == (tx.w, tx.h) {
        return 0;
    }
    let merged = |edge: &[u8]| usize::from((edge.iter().fold(0, |a, &c| a | c) & 0x3f).min(4));
    (merged(above) + merged(left) + 3) >> 1
}

/// The DC sign context (dav2d `get_dc_sign_ctx`): the balance of positive
/// and negative DC signs along both edges.
pub(super) fn dc_sign_context(tx: TxSize, above: &[u8], left: &[u8]) -> usize {
    let (tw, th) = tx.units();
    let sum: i32 = above[..tw as usize]
        .iter()
        .chain(&left[..th as usize])
        .map(|&c| i32::from(c >> DC_SIGN_SHIFT))
        .sum();
    let balance = sum - (tw + th) as i32;
    usize::from(balance != 0) + usize::from(balance > 0)
}

/// The base level context and the range context of a level (dav2d
/// `get_lo_ctx`); `levels` starts at the level.
pub(super) fn lo_context(
    levels: &[i8],
    class: u16,
    xy: u32,
    plane: usize,
    stride: usize,
) -> (usize, usize) {
    let chroma = plane > 0;
    let at = |offset: usize| u32::from(levels[offset] as u8);
    let low_frequency = xy
        < if chroma {
            1
        } else if class == CLASS_2D {
            4
        } else {
            2
        };
    let mut limit = if low_frequency { 5 } else { 3 };
    let (mut lo, mut hi) = (0, 0);
    let mut add = |value: u32, limit: u32, lo: &mut u32| {
        *lo += value.min(limit);
        hi += value.min(5);
    };
    add(at(1), limit, &mut lo);
    add(at(stride), limit, &mut lo);
    let offset;
    if class == CLASS_2D {
        add(at(stride + 1), limit, &mut lo);
        if chroma {
            limit = 3;
            offset = if plane == 1 { 0 } else { 4 };
        } else {
            lo += at(2).min(limit) + at(2 * stride).min(limit);
            if low_frequency {
                (offset, limit) = if xy == 0 {
                    (0, 8)
                } else if xy < 2 {
                    (9, 6)
                } else {
                    (16, 4)
                };
            } else {
                offset = if xy < 6 {
                    0
                } else if xy < 8 {
                    5
                } else {
                    10
                };
                limit = 4;
            }
        }
    } else if chroma {
        offset = 8;
        limit = 3;
    } else {
        add(at(2), 3, &mut lo);
        lo += at(3).min(3) + at(4).min(3);
        if low_frequency {
            (offset, limit) = if xy == 0 { (21, 6) } else { (28, 4) };
        } else {
            offset = 15;
            limit = 4;
        }
    }
    let range_offset = if !chroma && low_frequency && (xy > 0 || class != CLASS_2D) {
        7
    } else {
        0
    };
    let range = range_offset + ((hi + 1) >> 1).min(if chroma { 3 } else { 6 });
    (offset + ((lo + 1) >> 1).min(limit) as usize, range as usize)
}

/// Forward skip coding's level context: the left and above neighbours
/// (dav2d `get_lo_ctx_idtx`).
pub(super) fn idtx_context(levels: &[i8], index: usize, stride: usize) -> (usize, usize) {
    let left = u32::from(levels[index - 1] as u8);
    let above = u32::from(levels[index - stride] as u8);
    let lo = left.min(3) + above.min(3);
    let hi = (left.min(5) + above.min(5)).min(6);
    (lo as usize, hi as usize)
}

/// Forward skip coding's sign context (dav2d `get_sign_ctx_idtx`): the
/// signs of the three causal neighbours (stored as ±1) and the level's
/// size.
pub(super) fn idtx_sign_context(levels: &[i8], index: usize, stride: usize) -> usize {
    let sum = i32::from(levels[index - 1])
        + i32::from(levels[index - stride])
        + i32::from(levels[index - stride - 1]);
    let offset = if levels[index] > 3 { 2 } else { 0 };
    match sum {
        -3 => offset + 6,
        -2 | -1 => offset + 2,
        1 | 2 => offset + 1,
        3 => offset + 5,
        _ => 0,
    }
}

/// The parity-hidden DC's context (dav2d `get_ph_ctx`).
pub(super) fn parity_context(levels: &[i8], class: u16, stride: usize) -> usize {
    let at = |offset: usize| u32::from(levels[offset] as u8).min(3);
    let mut sum = at(1) + at(2) + at(stride);
    sum += if class == CLASS_2D {
        at(stride + 1) + at(2 * stride)
    } else {
        at(3) + at(4)
    };
    if sum < 7 {
        ((sum + 1) >> 1) as usize
    } else {
        4
    }
}

/// dav2d `dav2d_tx1d_names` of a 1-D type (for traces; reconstruction's
/// traces use it too).
pub(in crate::general::block) fn one_d_name(kind: u16) -> &'static str {
    [
        "dct", "identity", "adst", "flipadst", "ddt", "flipddt", "wht", "?",
    ][usize::from(kind & 7)]
}
