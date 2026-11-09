//! HEVC coefficient syntax decoding with sign hiding and adaptive Rice tails.
use super::decoder_cabac::Reader;
use crate::contexts::{
    CODED_SUB_BLOCK_CHROMA_OFFSET, Contexts, GREATER1_CHROMA_OFFSET, GREATER2_CHROMA_OFFSET,
    LAST_CHROMA_OFFSET, SIG_CHROMA_OFFSET,
};
use crate::residual::{SIGN_HIDING_THRESHOLD, neighbour_coded, sig_ctx_inc, sig_pattern};
use crate::scan::{Scan, ScanKind};
use nc_common::decode::DecodeError;
/// Coefficients in one 4x4 coefficient sub-block (HEVC §7.3.8.11).
const SUB_BLOCK_COEFFICIENTS: usize = 16;
const MIN_GROUP: [u32; 10] = [0, 1, 2, 3, 4, 6, 8, 12, 16, 24];
fn last(
    r: &mut Reader<'_>,
    ctx: &mut Contexts,
    scan: &Scan,
    luma: bool,
) -> Result<usize, DecodeError> {
    let log2 = u32::from(scan.log2);
    let size = 1usize << log2;
    let (offset, shift) = if luma {
        (
            (3 * (log2 - 2) + ((log2 - 1) >> 2)) as usize,
            (log2 + 1) >> 2,
        )
    } else {
        (LAST_CHROMA_OFFSET, log2 - 2)
    };
    let mut group = [0u32; 2];
    for (axis, contexts) in [&mut ctx.last_x_prefix, &mut ctx.last_y_prefix]
        .into_iter()
        .enumerate()
    {
        while group[axis] < 2 * log2 - 1
            && r.bin(&mut contexts[offset + (group[axis] >> shift) as usize])?
        {
            group[axis] += 1;
        }
    }
    let mut xy = [0usize; 2];
    for axis in 0..2 {
        let g = group[axis];
        xy[axis] = (MIN_GROUP[g as usize]
            + if g > 3 {
                r.bypass_bits((g - 2) / 2)?
            } else {
                0
            }) as usize;
        if xy[axis] >= size {
            return Err(DecodeError::Malformed("last coefficient position"));
        }
    }
    if scan.kind == ScanKind::Vertical {
        xy.swap(0, 1);
    }
    let position = xy[1] * size + xy[0];
    scan.positions
        .iter()
        .position(|&p| p == position)
        .ok_or(DecodeError::Malformed("coefficient scan"))
}
fn remaining(r: &mut Reader<'_>, rice: u32) -> Result<u32, DecodeError> {
    let mut prefix = 0;
    while r.bypass()? {
        prefix += 1;
        if prefix > 20 {
            return Err(DecodeError::Malformed("coefficient Rice prefix"));
        }
    }
    if prefix < 3 {
        Ok((prefix << rice) + r.bypass_bits(rice)?)
    } else {
        let length = rice + prefix - 3;
        Ok((3 << rice) + (1 << length) - (1 << rice) + r.bypass_bits(length)?)
    }
}
fn levels(
    r: &mut Reader<'_>,
    ctx: &mut Contexts,
    positions: &[usize],
    sub: usize,
    luma: bool,
    hidden: bool,
    state: &mut usize,
    out: &mut [i32],
) -> Result<(), DecodeError> {
    let mut set = if sub > 0 && luma { 2 } else { 0 };
    if *state == 0 {
        set += 1;
    }
    *state = 1;
    let base = if luma { 0 } else { GREATER1_CHROMA_OFFSET } + 4 * set;
    let mut mag = [1u32; 16];
    let mut first = None;
    for (i, m) in mag[..positions.len().min(8)].iter_mut().enumerate() {
        if r.bin(&mut ctx.greater1_flag[base + *state])? {
            *m = 2;
            *state = 0;
            first.get_or_insert(i);
        } else if (1..3).contains(state) {
            *state += 1;
        }
    }
    if let Some(i) = first {
        let base = if luma { 0 } else { GREATER2_CHROMA_OFFSET };
        mag[i] += u32::from(r.bin(&mut ctx.greater2_flag[base + set])?);
    }
    let sign_count = positions.len() - usize::from(hidden);
    let signs = r.bypass_bits(sign_count as u32)?;
    if *state == 0 || positions.len() > 8 {
        let mut rice = 0;
        let mut pending = true;
        for (i, m) in mag[..positions.len()].iter_mut().enumerate() {
            let base = if i < 8 { 2 + u32::from(pending) } else { 1 };
            if *m >= base {
                *m = base + remaining(r, rice)?;
                if *m > 3 * (1 << rice) {
                    rice = (rice + 1).min(4);
                }
            }
            if *m >= 2 {
                pending = false;
            }
        }
    }
    let sum = mag[..positions.len()].iter().sum::<u32>();
    for (i, &p) in positions.iter().enumerate() {
        if mag[i] > 32767 {
            return Err(DecodeError::Malformed("coefficient magnitude"));
        }
        let negative = if i < sign_count {
            (signs >> (sign_count - 1 - i)) & 1 != 0
        } else {
            sum & 1 != 0
        };
        out[p] = if negative {
            -(mag[i] as i32)
        } else {
            mag[i] as i32
        };
    }
    Ok(())
}
/// Read one transform block's levels (§7.3.8.11) into the first
/// `size * size` entries of `out`, raster order, clearing the rest of them.
pub(super) fn read(
    r: &mut Reader<'_>,
    ctx: &mut Contexts,
    scan: &Scan,
    luma: bool,
    sign_hiding: bool,
    out: &mut [i32],
) -> Result<(), DecodeError> {
    let size = 1usize << scan.log2;
    let side = size / 4;
    let out = &mut out[..size * size];
    out.fill(0);
    let last = last(r, ctx, scan, luma)?;
    let last_group = last / 16;
    let mut coded = [false; 64];
    let mut position = last as isize;
    let mut state = 1;
    for group in (0..=last_group).rev() {
        let (xs, ys) = scan.sub_blocks[group];
        let first = group * 16;
        // At most the 16 positions of one sub-block, without a heap vector.
        let mut found = [0usize; SUB_BLOCK_COEFFICIENTS];
        let mut count = 0;
        if position == last as isize {
            found[count] = scan.positions[last];
            count += 1;
            position -= 1;
        }
        let flag = if group == last_group || group == 0 {
            true
        } else {
            let base = if luma {
                0
            } else {
                CODED_SUB_BLOCK_CHROMA_OFFSET
            };
            let i = usize::from(neighbour_coded(&coded, side, xs, ys));
            r.bin(&mut ctx.coded_sub_block_flag[base + i])?
        };
        coded[ys * side + xs] = flag;
        let mut lowest = if count == 0 { 0 } else { last };
        let mut highest = if count == 0 { None } else { Some(last) };
        if flag {
            let pattern = sig_pattern(&coded, side, xs, ys);
            while position >= first as isize {
                let p = scan.positions[position as usize];
                let inferred = position as usize == first && group > 0 && count == 0;
                let significant = if inferred {
                    true
                } else {
                    let base = if luma { 0 } else { SIG_CHROMA_OFFSET };
                    let i = sig_ctx_inc(pattern, p % size, p / size, scan.log2, luma, scan.kind);
                    r.bin(&mut ctx.sig_coeff_flag[base + i])?
                };
                if significant {
                    found[count] = p;
                    count += 1;
                    highest.get_or_insert(position as usize);
                    lowest = position as usize;
                }
                position -= 1;
            }
        } else {
            position = first as isize - 1;
        }
        if let Some(high) = highest {
            let hidden = sign_hiding && high - lowest > SIGN_HIDING_THRESHOLD;
            levels(
                r,
                ctx,
                &found[..count],
                group,
                luma,
                hidden,
                &mut state,
                out,
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cabac::CabacWriter, contexts::SliceKind, residual::write_residual};
    #[test]
    fn all_scans_and_level_tails_round_trip() {
        for log2 in 2..=5 {
            for kind in [ScanKind::Diagonal, ScanKind::Horizontal, ScanKind::Vertical] {
                for luma in [true, false] {
                    if kind != ScanKind::Diagonal && ((luma && log2 > 3) || (!luma && log2 > 2)) {
                        continue;
                    }
                    let scan = Scan::new(log2, kind);
                    let mut coeff = vec![0; 1 << (2 * log2)];
                    for (i, v) in coeff.iter_mut().enumerate() {
                        if i % 7 == 0 || i % 11 == 3 {
                            *v = (i % 19 + 1) as i32;
                            if i % 3 == 0 {
                                *v = -*v;
                            }
                        }
                    }
                    for group in scan.positions.chunks(16) {
                        let nz: Vec<_> = group
                            .iter()
                            .enumerate()
                            .filter(|(_, p)| coeff[**p] != 0)
                            .collect();
                        if let (Some((first, p)), Some((last, _))) = (nz.first(), nz.last())
                            && last - first > SIGN_HIDING_THRESHOLD
                        {
                            let sum: i32 = nz.iter().map(|(_, p)| coeff[**p].abs()).sum();
                            coeff[**p] = coeff[**p].abs() * if sum & 1 != 0 { -1 } else { 1 };
                        }
                    }
                    let mut w = CabacWriter::new();
                    let mut ctx = Contexts::for_slice(SliceKind::Predicted, 28);
                    write_residual(&mut w, &mut ctx, &scan, &coeff, luma, true);
                    w.encode_terminate(true);
                    let mut b = w.finish();
                    b.trailing_bits();
                    let bytes = b.into_bytes();
                    let mut r = Reader::new(&bytes).unwrap();
                    let mut ctx = Contexts::for_slice(SliceKind::Predicted, 28);
                    let mut decoded = vec![i32::MAX; coeff.len()];
                    read(&mut r, &mut ctx, &scan, luma, true, &mut decoded).unwrap();
                    assert_eq!(decoded, coeff, "{log2} {kind:?} {luma}");
                    assert!(r.terminate().unwrap());
                }
            }
        }
    }
}
