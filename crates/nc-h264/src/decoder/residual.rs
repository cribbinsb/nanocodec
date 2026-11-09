//! Significance maps and coefficient levels decoded independently (§9.3.3).
use super::cabac::Cabac;
use super::{DecodeError, Result};
use crate::tables::{LAST_CTX_INC_8X8, SIGNIFICANT_CTX_INC_8X8};
#[derive(Clone, Copy)]
pub(super) enum Cat {
    LumaDc = 0,
    LumaAc = 1,
    Luma4 = 2,
    ChromaDc = 3,
    ChromaAc = 4,
}
pub(super) fn block(
    c: &mut Cabac<'_>,
    cat: Cat,
    scan: &[usize],
    inc: usize,
    out: &mut [i32],
) -> Result<bool> {
    // `out` may hold an earlier macroblock's levels (reused `Residual`).
    out.fill(0);
    if !c.decision(85 + 4 * cat as usize + inc)? {
        return Ok(false);
    }
    let sig = [0, 15, 29, 44, 47][cat as usize];
    let lev = [0, 10, 20, 30, 39][cat as usize];
    levels(
        c,
        scan,
        out,
        (
            105 + sig,
            166 + sig,
            227 + lev,
            if matches!(cat, Cat::ChromaDc) { 3 } else { 4 },
        ),
        |i| {
            if matches!(cat, Cat::ChromaDc) {
                i.min(2)
            } else {
                i
            }
        },
        |i| {
            if matches!(cat, Cat::ChromaDc) {
                i.min(2)
            } else {
                i
            }
        },
    )?;
    Ok(true)
}
pub(super) fn block8(c: &mut Cabac<'_>, scan: &[usize], out: &mut [i32]) -> Result<()> {
    // `out` may hold an earlier macroblock's levels (reused `Residual`).
    out.fill(0);
    levels(
        c,
        scan,
        out,
        (402, 417, 426, 4),
        |i| usize::from(SIGNIFICANT_CTX_INC_8X8[i]),
        |i| usize::from(LAST_CTX_INC_8X8[i]),
    )
}
fn levels(
    c: &mut Cabac<'_>,
    scan: &[usize],
    out: &mut [i32],
    ctx: (usize, usize, usize, usize),
    sig: impl Fn(usize) -> usize,
    last: impl Fn(usize) -> usize,
) -> Result<()> {
    let mut positions = [0usize; 64];
    let mut count = 0;
    let mut terminated = false;
    for (i, &pos) in scan.iter().enumerate().take(scan.len() - 1) {
        if c.decision(ctx.0 + sig(i))? {
            positions[count] = pos;
            count += 1;
            if c.decision(ctx.1 + last(i))? {
                terminated = true;
                break;
            }
        }
    }
    if !terminated {
        positions[count] = *scan
            .last()
            .ok_or(DecodeError::Malformed("empty coefficient scan"))?;
        count += 1;
    }
    let (mut eq1, mut gt1) = (0usize, 0usize);
    for &pos in positions[..count].iter().rev() {
        let first = if gt1 != 0 { 0 } else { (1 + eq1).min(4) };
        let rest = 5 + gt1.min(ctx.3);
        let mut minus = 0u32;
        if c.decision(ctx.2 + first)? {
            minus = 1;
            while minus < 14 && c.decision(ctx.2 + rest)? {
                minus += 1;
            }
            if minus == 14 {
                minus += c.exp(0)?;
            }
        }
        if minus >= c.maximum_level() {
            return Err(DecodeError::Malformed("coefficient magnitude"));
        }
        let abs = (minus + 1) as i32;
        out[pos] = if c.bypass()? { -abs } else { abs };
        if minus == 0 { eq1 += 1 } else { gt1 += 1 }
    }
    Ok(())
}
