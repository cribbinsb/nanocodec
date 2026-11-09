//! `residual_coding()` (H.265 §7.3.8.11) of Main-profile streams: last
//! position, coded sub-block and significance flags, greater-1/2 flags,
//! Rice/Exp-Golomb remainders (§9.3.3.11), sign data hiding and
//! `transform_skip_flag`.
//!
//! The context selection of `sig_coeff_flag` and `coded_sub_block_flag` is
//! the encoder's (`crate::residual`), which follows §9.3.4.2.4–5.

use super::cabac::Engine;
use super::ctx::{self, Contexts};
use crate::residual::{SIGN_HIDING_THRESHOLD, neighbour_coded, sig_ctx_inc, sig_pattern};
use crate::scan::{SUB_BLOCK_COEFFS, Scan, ScanKind};
use nc_common::decode::DecodeError;

/// Smallest value of each `last_sig_coeff_x/y_prefix` group: the last
/// position before its suffix is added (§7.4.9.11).
const MIN_IN_GROUP: [u32; 10] = [0, 1, 2, 3, 4, 6, 8, 12, 16, 24];
/// Greater-1 flags coded per sub-block.
const MAX_GREATER1: usize = 8;
/// Largest Rice parameter (§9.3.3.11).
const MAX_RICE: u32 = 4;
/// Prefix length below which the remainder is plain Rice coded.
const RICE_PREFIX: u32 = 3;
/// Longest Exp-Golomb suffix that keeps a level within 16 bits plus margin.
const MAX_SUFFIX: u32 = 28;
/// `CoeffMinY` magnitude for 8-bit video (§7.4.9.11).
const MAX_MAGNITUDE: u32 = 1 << 15;
/// Transform skip is allowed for 4x4 blocks only in version 1 (§7.3.8.11).
const TRANSFORM_SKIP_LOG2: u8 = 2;

/// The `sig_ctx_inc` cases a sub-block's 16 positions can fall in: the
/// transform class (4x4; 8x8 diagonal; 8x8 horizontal or vertical; larger),
/// luma or chroma, whether it is the first (DC) sub-block, and the coded
/// pattern of its right and lower neighbours (`prevCsbf`, 0..4; ignored
/// for 4x4 transforms).
const SIG_CLASSES: usize = 4;
/// `prevCsbf` values.
const SIG_PATTERNS: usize = 4;

/// The class of a transform for [`SIG_TABLE`].
const fn sig_class(log2: u8, kind: ScanKind) -> usize {
    match (log2, kind) {
        (2, _) => 0,
        (3, ScanKind::Diagonal) => 1,
        (3, _) => 2,
        _ => 3,
    }
}

/// `sig_ctx_inc` of every case and position, by raster position
/// `4 * yp + xp` within the sub-block: looked up per coefficient instead
/// of re-deriving the context (with its divisions and branches) each time.
/// Index: `[class][luma][first sub-block][prevCsbf][position]`.
#[allow(clippy::type_complexity)]
const SIG_TABLE: [[[[[u8; SUB_BLOCK_COEFFS]; SIG_PATTERNS]; 2]; 2]; SIG_CLASSES] = {
    // A representative transform of each class: its log2 and scan.
    const CLASSES: [(u8, ScanKind); SIG_CLASSES] = [
        (2, ScanKind::Diagonal),
        (3, ScanKind::Diagonal),
        (3, ScanKind::Horizontal),
        (5, ScanKind::Diagonal),
    ];
    let mut table = [[[[[0; SUB_BLOCK_COEFFS]; SIG_PATTERNS]; 2]; 2]; SIG_CLASSES];
    let mut class = 0;
    while class < SIG_CLASSES {
        let (log2, kind) = CLASSES[class];
        let mut luma = 0;
        while luma < 2 {
            let mut first = 0;
            while first < 2 {
                let mut pattern = 0;
                while pattern < SIG_PATTERNS {
                    let mut position = 0;
                    while position < SUB_BLOCK_COEFFS {
                        let (xp, yp) = (position & 3, position >> 2);
                        // Any sub-block other than the first will do: only
                        // whether it is the first matters (a 4x4 transform
                        // has only the first).
                        let x = if first == 1 || log2 == 2 { xp } else { xp + 4 };
                        let inc = sig_ctx_inc(
                            if log2 == 2 { None } else { Some(pattern) },
                            x,
                            yp,
                            log2,
                            luma == 1,
                            kind,
                        );
                        table[class][luma][first][pattern][position] = inc as u8;
                        position += 1;
                    }
                    pattern += 1;
                }
                first += 1;
            }
            luma += 1;
        }
        class += 1;
    }
    table
};

/// What `residual_coding()` needs besides the scan.
#[derive(Debug, Clone, Copy)]
pub(super) struct Options {
    pub luma: bool,
    /// `sign_data_hiding_enabled_flag && !cu_transquant_bypass_flag`.
    pub sign_hiding: bool,
    /// `transform_skip_enabled_flag && !cu_transquant_bypass_flag`.
    pub transform_skip: bool,
}

/// Parse one transform block's levels into `levels` (raster, all zero on
/// entry) and list the non-zero positions in `positions`. Returns
/// `transform_skip_flag`.
pub(super) fn read(
    e: &mut Engine<'_>,
    ctx: &mut Contexts,
    scan: &Scan,
    options: Options,
    levels: &mut [i32],
    positions: &mut Vec<u16>,
) -> Result<bool, DecodeError> {
    let luma = options.luma;
    let skip = options.transform_skip
        && scan.log2 == TRANSFORM_SKIP_LOG2
        && e.bin(ctx.at(ctx::TRANSFORM_SKIP, usize::from(!luma)));
    let size = 1usize << scan.log2;
    let side = size >> 2;
    let last = last_position(e, ctx, scan, luma)?;
    let last_group = last / SUB_BLOCK_COEFFS;
    let mut coded = [false; 64];
    let mut greater1_state = 1;
    let mut found = [0usize; SUB_BLOCK_COEFFS];
    for group in (0..=last_group).rev() {
        let (xs, ys) = scan.sub_blocks[group];
        let first = group * SUB_BLOCK_COEFFS;
        let top = if group == last_group {
            last
        } else {
            first + SUB_BLOCK_COEFFS - 1
        };
        let flag = if group == last_group || group == 0 {
            true
        } else {
            let base = if luma { 0 } else { ctx::CODED_SUB_BLOCK_CHROMA };
            let inc = base + usize::from(neighbour_coded(&coded, side, xs, ys));
            e.bin(ctx.at(ctx::CODED_SUB_BLOCK, inc))
        };
        coded[ys * side + xs] = flag;
        if !flag {
            continue;
        }
        // Significant scan positions, highest first.
        let mut count = 0;
        let mut position = top as isize;
        if group == last_group {
            found[0] = last;
            count = 1;
            position -= 1;
        }
        let pattern = sig_pattern(&coded, side, xs, ys).unwrap_or(0);
        let first_sub_block = usize::from(xs + ys == 0);
        let sig_contexts = &SIG_TABLE[sig_class(scan.log2, scan.kind)][usize::from(luma)]
            [first_sub_block][pattern];
        let sig_base = if luma { 0 } else { ctx::SIG_CHROMA };
        let in_block = |raster: usize| ((raster >> scan.log2) & 3) * 4 + (raster & 3);
        while position >= first as isize {
            let p = position as usize;
            // The sub-block's DC is inferred significant when nothing else
            // in a coded (non-first, non-last) sub-block was (§7.4.9.11).
            let inferred = p == first && group > 0 && group < last_group && count == 0;
            let raster = scan.positions[p];
            let significant = inferred || {
                let inc = usize::from(sig_contexts[in_block(raster)]);
                e.bin(ctx.at(ctx::SIG_COEFF, sig_base + inc))
            };
            if significant {
                found[count] = p;
                count += 1;
            }
            position -= 1;
        }
        if count == 0 {
            continue;
        }
        let hidden = options.sign_hiding && found[0] - found[count - 1] > SIGN_HIDING_THRESHOLD;
        sub_block_levels(
            e,
            ctx,
            &found[..count],
            group,
            luma,
            hidden,
            &mut greater1_state,
            |p, level| {
                let raster = scan.positions[p];
                levels[raster] = level;
                positions.push(raster as u16);
            },
        )?;
    }
    Ok(skip)
}

/// `last_sig_coeff_{x,y}_{prefix,suffix}` as a scan position.
fn last_position(
    e: &mut Engine<'_>,
    ctx: &mut Contexts,
    scan: &Scan,
    luma: bool,
) -> Result<usize, DecodeError> {
    let log2 = u32::from(scan.log2);
    let size = 1usize << log2;
    // §9.3.4.2.3: ctxOffset and ctxShift.
    let (offset, shift) = if luma {
        (
            (3 * (log2 - 2) + ((log2 - 1) >> 2)) as usize,
            (log2 + 1) >> 2,
        )
    } else {
        (ctx::LAST_CHROMA, log2 - 2)
    };
    let mut prefix = [0u32; 2];
    for (axis, element) in [ctx::LAST_X, ctx::LAST_Y].into_iter().enumerate() {
        while prefix[axis] < 2 * log2 - 1
            && e.bin(ctx.at(element, offset + (prefix[axis] >> shift) as usize))
        {
            prefix[axis] += 1;
        }
    }
    let mut xy = [0usize; 2];
    for axis in 0..2 {
        let g = prefix[axis];
        let suffix = if g > 3 {
            e.bypass_bits((g >> 1) - 1)
        } else {
            0
        };
        xy[axis] = (MIN_IN_GROUP[g as usize] + suffix) as usize;
        if xy[axis] >= size {
            return Err(DecodeError::Malformed("last coefficient position"));
        }
    }
    if scan.kind == ScanKind::Vertical {
        xy.swap(0, 1);
    }
    // Both coordinates are below `size`, so the raster index is in range.
    Ok(usize::from(scan.index_of[xy[1] * size + xy[0]]))
}

/// `coeff_abs_level_remaining` with Rice parameter `rice` (§9.3.3.11).
fn remaining(e: &mut Engine<'_>, rice: u32) -> Result<u32, DecodeError> {
    let mut prefix = 0;
    while e.bypass() {
        prefix += 1;
        if prefix > RICE_PREFIX + MAX_SUFFIX {
            return Err(DecodeError::Malformed("coefficient remainder prefix"));
        }
    }
    if prefix < RICE_PREFIX {
        Ok((prefix << rice) + e.bypass_bits(rice))
    } else {
        let length = rice + prefix - RICE_PREFIX;
        if length > MAX_SUFFIX {
            return Err(DecodeError::Malformed("coefficient remainder suffix"));
        }
        Ok((2 << rice) + (1 << length) + e.bypass_bits(length))
    }
}

/// The levels of one sub-block's significant coefficients (scan positions
/// `found`, highest first): greater-1/2 flags, signs, remainders.
#[allow(clippy::too_many_arguments)]
fn sub_block_levels(
    e: &mut Engine<'_>,
    ctx: &mut Contexts,
    found: &[usize],
    group: usize,
    luma: bool,
    hidden: bool,
    greater1_state: &mut usize,
    mut store: impl FnMut(usize, i32),
) -> Result<(), DecodeError> {
    // ctxSet (§9.3.4.2.6): 2 for luma sub-blocks other than the first,
    // plus one when the previous sub-block ended with a greater-1 flag.
    let mut set = if group > 0 && luma { 2 } else { 0 };
    if *greater1_state == 0 {
        set += 1;
    }
    *greater1_state = 1;
    let g1_base = if luma { 0 } else { ctx::GREATER1_CHROMA } + 4 * set;
    let mut magnitude = [1u32; SUB_BLOCK_COEFFS];
    let mut first_greater1 = None;
    for (i, m) in magnitude[..found.len().min(MAX_GREATER1)]
        .iter_mut()
        .enumerate()
    {
        if e.bin(ctx.at(ctx::GREATER1, g1_base + *greater1_state)) {
            *m = 2;
            *greater1_state = 0;
            first_greater1.get_or_insert(i);
        } else if (1..3).contains(greater1_state) {
            *greater1_state += 1;
        }
    }
    if let Some(i) = first_greater1 {
        let base = if luma { 0 } else { ctx::GREATER2_CHROMA };
        magnitude[i] += u32::from(e.bin(ctx.at(ctx::GREATER2, base + set)));
    }
    let signed = found.len() - usize::from(hidden);
    let signs = e.bypass_bits(signed as u32);
    if first_greater1.is_some() || found.len() > MAX_GREATER1 {
        let mut rice = 0;
        for (i, m) in magnitude[..found.len()].iter_mut().enumerate() {
            // baseLevel at which a remainder follows (§7.3.8.11).
            let threshold = if i < MAX_GREATER1 {
                if Some(i) == first_greater1 { 3 } else { 2 }
            } else {
                1
            };
            if *m == threshold {
                *m += remaining(e, rice)?;
                if *m > 3 << rice {
                    rice = (rice + 1).min(MAX_RICE);
                }
            }
        }
    }
    let mut sum = 0u32;
    for (i, &p) in found.iter().enumerate() {
        let m = magnitude[i];
        if m > MAX_MAGNITUDE {
            return Err(DecodeError::Malformed("coefficient magnitude"));
        }
        sum += m;
        let negative = if i < signed {
            (signs >> (signed - 1 - i)) & 1 != 0
        } else {
            // The hidden sign: odd sum of magnitudes means negative.
            sum & 1 != 0
        };
        let level = if negative { -(m as i32) } else { m as i32 };
        if level == MAX_MAGNITUDE as i32 {
            return Err(DecodeError::Malformed("coefficient magnitude"));
        }
        store(p, level);
    }
    Ok(())
}
