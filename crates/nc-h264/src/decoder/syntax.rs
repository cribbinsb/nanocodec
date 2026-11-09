//! Macroblock syntax decoded from CABAC bins; supports the emitted subset only.
use super::cabac::Cabac;
use super::residual::{self, Cat};
use super::{DecodeError, Result};
use crate::cabac::SliceKind;
use crate::macroblock::{CBP_CHROMA_DC, Residual, ResidualKind, blocks_of_8x8};
use crate::mbinfo::{MbInfo, MbKind, MbPartition, Neighbours};
use crate::mbqp::{QpTracker, delta_bin_ctx, delta_in_range, unmapped_delta};
use crate::mvpred::{predict_mv, skip_mv};
use crate::predict::{ChromaMode, Intra16x16Mode};
use crate::tables::{ZIGZAG_4X4, ZIGZAG_8X8};
use nc_encoder::Mv;
/// A macroblock's syntax other than its levels, which go to a reused
/// [`Residual`] (zeroing and moving a fresh 2.6 KB one per macroblock was
/// the largest cost of the decoder).
pub(super) struct Macroblock {
    pub info: MbInfo,
    pub luma_mode: Intra16x16Mode,
}
fn empty(kind: MbKind) -> MbInfo {
    MbInfo {
        kind,
        cbp_luma: 0,
        cbp_chroma: 0,
        luma_dc_coded: false,
        luma_coded: 0,
        chroma_dc_coded: [false; 2],
        chroma_ac_coded: [0; 2],
        mvs: [Mv::ZERO; 4],
        abs_mvd: [[0; 2]; 4],
        transform_8x8: false,
        chroma_pred_mode: ChromaMode::Dc,
        intra_4x4_modes: [2; 16],
        qp: 0,
    }
}
/// Largest mapped `mb_qp_delta` (delta -26, §7.4.5).
const MAX_MAPPED_QP_DELTA: u32 = 52;

/// One macroblock, its levels into `res`; `qp` predicts and receives its
/// `QP_Y`.
pub(super) fn macroblock(
    c: &mut Cabac<'_>,
    slice: SliceKind,
    nb: &Neighbours<'_>,
    qp: &mut QpTracker,
    res: &mut Residual,
) -> Result<Macroblock> {
    let (mut mb, qp_coded) = macroblock_layer(c, slice, nb, qp, res)?;
    if !qp_coded {
        mb.info.qp = qp.uncoded();
    }
    Ok(mb)
}

/// `mb_qp_delta` (§7.3.5, unary bins §9.3.2.7); returns the `QP_Y` it sets.
fn mb_qp_delta(c: &mut Cabac<'_>, qp: &mut QpTracker) -> Result<u8> {
    let first_inc = qp.delta_ctx_inc();
    let mut mapped = 0;
    while c.decision(delta_bin_ctx(mapped, first_inc))? {
        mapped += 1;
        if mapped > MAX_MAPPED_QP_DELTA {
            return Err(DecodeError::Malformed("mb_qp_delta"));
        }
    }
    let delta = unmapped_delta(mapped);
    if !delta_in_range(delta) {
        return Err(DecodeError::Malformed("mb_qp_delta"));
    }
    Ok(qp.coded(delta))
}

/// A macroblock and whether it carried `mb_qp_delta`.
fn macroblock_layer(
    c: &mut Cabac<'_>,
    slice: SliceKind,
    nb: &Neighbours<'_>,
    qp: &mut QpTracker,
    res: &mut Residual,
) -> Result<(Macroblock, bool)> {
    if slice == SliceKind::P {
        let inc = usize::from(nb.left.is_some_and(|m| !m.is_skip()))
            + usize::from(nb.above.is_some_and(|m| !m.is_skip()));
        if c.decision(11 + inc)? {
            let mut info = empty(MbKind::Skip);
            info.mvs = [skip_mv(nb); 4];
            res.reset(ResidualKind::Inter);
            let mb = Macroblock {
                info,
                luma_mode: Intra16x16Mode::Dc,
            };
            return Ok((mb, false));
        }
    }
    let intra = if slice == SliceKind::I {
        true
    } else {
        c.decision(14)?
    };
    let mut info = empty(if intra {
        MbKind::Intra16x16
    } else {
        MbKind::Inter
    });
    let mut luma_mode = Intra16x16Mode::Dc;
    let kind = if intra {
        let (kind, mode) = intra_type(c, slice, nb, &mut info)?;
        luma_mode = mode;
        kind
    } else {
        inter_type(c, nb, &mut info)?
    };
    if intra {
        info.chroma_pred_mode = chroma_mode(c, nb)?;
    }
    res.reset(kind);
    if kind != ResidualKind::Intra16x16 {
        coded_pattern(c, nb, &mut info)?;
    }
    if !intra && info.cbp_luma != 0 && c.decision(transform_context(nb))? {
        res.kind = ResidualKind::Inter8x8;
        info.transform_8x8 = true;
    }
    res.cbp_luma = info.cbp_luma;
    res.cbp_chroma = info.cbp_chroma;
    clear_uncoded_levels(res);
    let qp_coded = kind == ResidualKind::Intra16x16 || info.cbp_luma != 0 || info.cbp_chroma != 0;
    if qp_coded {
        info.qp = mb_qp_delta(c, qp)?;
        read_residual(c, nb, &mut info, res)?;
    }
    let mb = Macroblock { info, luma_mode };
    Ok((mb, qp_coded))
}
/// Zero the levels reconstruction reads although the coded patterns leave
/// them uncoded (`Residual::reset` leaves block levels stale; coded blocks
/// are cleared as they are read): the 4x4 luma blocks of uncoded quadrants
/// where all 16 blocks are read (intra macroblocks, and inter ones with 4x4
/// transforms and some luma coded), and the chroma AC blocks when only
/// chroma DC is coded.
fn clear_uncoded_levels(res: &mut Residual) {
    if res.cbp_chroma == CBP_CHROMA_DC {
        res.chroma_ac = [[[0; 16]; 4]; 2];
    }
    let reads_all_blocks = match res.kind {
        ResidualKind::Intra16x16 | ResidualKind::Intra4x4 => true,
        ResidualKind::Inter => res.cbp_luma != 0,
        ResidualKind::Inter8x8 => false,
    };
    if !reads_all_blocks {
        return;
    }
    for quadrant in 0..4 {
        if res.cbp_luma & (1 << quadrant) == 0 {
            for block in blocks_of_8x8(quadrant) {
                res.luma[block] = [0; 16];
            }
        }
    }
}
fn transform_context(nb: &Neighbours<'_>) -> usize {
    399 + usize::from(nb.left.is_some_and(|m| m.transform_8x8))
        + usize::from(nb.above.is_some_and(|m| m.transform_8x8))
}
fn chroma_mode(c: &mut Cabac<'_>, nb: &Neighbours<'_>) -> Result<ChromaMode> {
    let cond = |m: Option<&MbInfo>| {
        usize::from(m.is_some_and(|m| m.is_intra() && m.chroma_pred_mode != ChromaMode::Dc))
    };
    if !c.decision(64 + cond(nb.left) + cond(nb.above))? {
        return Ok(ChromaMode::Dc);
    }
    if !c.decision(67)? {
        return Ok(ChromaMode::Horizontal);
    }
    Ok(if c.decision(67)? {
        ChromaMode::Plane
    } else {
        ChromaMode::Vertical
    })
}
fn motion(
    entropy: &mut Cabac<'_>,
    part: MbPartition,
    nb: &Neighbours<'_>,
    info: &mut MbInfo,
) -> Result<()> {
    let mut own = [None; 4];
    for part_index in 0..part.count() {
        let (x8, y8, width8, height8) = part.rect(part_index);
        let pred = predict_mv(nb, &own, part, part_index);
        let abs_a = if x8 > 0 {
            info.abs_mvd[y8 * 2]
        } else {
            nb.left.map_or([0; 2], |m| m.abs_mvd[y8 * 2 + 1])
        };
        let abs_b = if y8 > 0 {
            info.abs_mvd[x8]
        } else {
            nb.above.map_or([0; 2], |m| m.abs_mvd[2 + x8])
        };
        let mut delta = [0i32; 2];
        for comp in 0..2 {
            let sum = u32::from(abs_a[comp]) + u32::from(abs_b[comp]);
            let inc = if sum < 3 {
                0
            } else if sum > 32 {
                2
            } else {
                1
            };
            let base = [40, 47][comp];
            let mut abs = 0u32;
            while abs < 9 {
                let ctx = if abs == 0 {
                    base + inc
                } else {
                    base + (abs as usize + 2).min(6)
                };
                if !entropy.decision(ctx)? {
                    break;
                }
                abs += 1;
            }
            if abs == 9 {
                abs += entropy.exp(3)?;
            }
            if abs > 32767 {
                return Err(DecodeError::Malformed("motion difference"));
            }
            delta[comp] = abs as i32;
            if abs != 0 && entropy.bypass()? {
                delta[comp] = -delta[comp];
            }
        }
        let mv = Mv {
            x: i16::try_from(i32::from(pred.x) + delta[0])
                .map_err(|_| DecodeError::Malformed("motion overflow"))?,
            y: i16::try_from(i32::from(pred.y) + delta[1])
                .map_err(|_| DecodeError::Malformed("motion overflow"))?,
        };
        for yy in y8..y8 + height8 {
            for xx in x8..x8 + width8 {
                let quadrant = yy * 2 + xx;
                info.mvs[quadrant] = mv;
                info.abs_mvd[quadrant] = [
                    delta[0].unsigned_abs() as u16,
                    delta[1].unsigned_abs() as u16,
                ];
                own[quadrant] = Some(mv);
            }
        }
    }
    Ok(())
}
fn coded_pattern(c: &mut Cabac<'_>, nb: &Neighbours<'_>, info: &mut MbInfo) -> Result<()> {
    for q in 0..4 {
        let ext = |m: Option<&MbInfo>, b: usize| {
            m.map_or(0, |m| {
                usize::from(m.is_skip() || (m.cbp_luma >> b) & 1 == 0)
            })
        };
        let a = if q % 2 == 1 {
            usize::from((info.cbp_luma >> (q - 1)) & 1 == 0)
        } else {
            ext(nb.left, q + 1)
        };
        let b = if q >= 2 {
            usize::from((info.cbp_luma >> (q - 2)) & 1 == 0)
        } else {
            ext(nb.above, q + 2)
        };
        if c.decision(73 + a + 2 * b)? {
            info.cbp_luma |= 1 << q;
        }
    }
    let cond = |m: Option<&MbInfo>, ac: bool| {
        usize::from(m.is_some_and(|m| {
            !m.is_skip()
                && if ac {
                    m.cbp_chroma == 2
                } else {
                    m.cbp_chroma != 0
                }
        }))
    };
    if c.decision(77 + cond(nb.left, false) + 2 * cond(nb.above, false))? {
        info.cbp_chroma =
            1 + u8::from(c.decision(81 + cond(nb.left, true) + 2 * cond(nb.above, true))?);
    }
    Ok(())
}
fn term(m: Option<&MbInfo>, intra: bool, flag: impl Fn(&MbInfo) -> bool) -> usize {
    m.map_or(usize::from(intra), |m| usize::from(!m.is_skip() && flag(m)))
}
fn read_residual(
    c: &mut Cabac<'_>,
    nb: &Neighbours<'_>,
    info: &mut MbInfo,
    res: &mut Residual,
) -> Result<()> {
    let intra = info.is_intra();
    let i16 = res.kind == ResidualKind::Intra16x16;
    if i16 {
        let f = |m: &MbInfo| m.is_intra() && m.luma_dc_coded;
        info.luma_dc_coded = residual::block(
            c,
            Cat::LumaDc,
            &ZIGZAG_4X4,
            term(nb.left, true, f) + 2 * term(nb.above, true, f),
            &mut res.luma_dc,
        )?;
    }
    for q in 0..4 {
        if res.cbp_luma & (1 << q) == 0 {
            continue;
        }
        if res.kind == ResidualKind::Inter8x8 {
            residual::block8(c, &ZIGZAG_8X8, &mut res.luma_8x8[q])?;
            for b in blocks_of_8x8(q) {
                info.luma_coded |= 1 << b;
            }
            continue;
        }
        for b in blocks_of_8x8(q) {
            let (x, y) = (b % 4, b / 4);
            let a = if x > 0 {
                usize::from(info.luma_block_coded(x - 1, y))
            } else {
                term(nb.left, intra, |m| m.luma_block_coded(3, y))
            };
            let above = if y > 0 {
                usize::from(info.luma_block_coded(x, y - 1))
            } else {
                term(nb.above, intra, |m| m.luma_block_coded(x, 3))
            };
            let (cat, scan) = if i16 {
                (Cat::LumaAc, &ZIGZAG_4X4[1..])
            } else {
                (Cat::Luma4, &ZIGZAG_4X4[..])
            };
            if residual::block(c, cat, scan, a + 2 * above, &mut res.luma[b])? {
                info.luma_coded |= 1 << b;
            }
        }
    }
    if res.cbp_chroma == 0 {
        return Ok(());
    }
    for comp in 0..2 {
        let f = |m: &MbInfo| m.chroma_dc_coded[comp];
        info.chroma_dc_coded[comp] = residual::block(
            c,
            Cat::ChromaDc,
            &[0, 1, 2, 3],
            term(nb.left, intra, f) + 2 * term(nb.above, intra, f),
            &mut res.chroma_dc[comp],
        )?;
    }
    if res.cbp_chroma != 2 {
        return Ok(());
    }
    for comp in 0..2 {
        for b in 0..4 {
            let (x, y) = (b % 2, b / 2);
            let flag =
                |m: &MbInfo, x: usize, y: usize| (m.chroma_ac_coded[comp] >> (y * 2 + x)) & 1 != 0;
            let a = if x > 0 {
                usize::from(flag(info, 0, y))
            } else {
                term(nb.left, intra, |m| flag(m, 1, y))
            };
            let above = if y > 0 {
                usize::from(flag(info, x, 0))
            } else {
                term(nb.above, intra, |m| flag(m, x, 1))
            };
            if residual::block(
                c,
                Cat::ChromaAc,
                &ZIGZAG_4X4[1..],
                a + 2 * above,
                &mut res.chroma_ac[comp][b],
            )? {
                info.chroma_ac_coded[comp] |= 1 << b;
            }
        }
    }
    Ok(())
}

fn intra_type(
    c: &mut Cabac<'_>,
    slice: SliceKind,
    nb: &Neighbours<'_>,
    info: &mut MbInfo,
) -> Result<(ResidualKind, Intra16x16Mode)> {
    let inc = usize::from(nb.left.is_some_and(|m| m.kind != MbKind::Intra4x4))
        + usize::from(nb.above.is_some_and(|m| m.kind != MbKind::Intra4x4));
    let base = if slice == SliceKind::I { 3 } else { 17 };
    if c.decision(base + if slice == SliceKind::I { inc } else { 0 })? {
        if c.terminate()? {
            return Err(DecodeError::Unsupported("I_PCM"));
        }
        let (luma, chroma, ac, pred) = if slice == SliceKind::I {
            (6, 7, 8, [9, 10])
        } else {
            (18, 19, 19, [20, 20])
        };
        info.cbp_luma = if c.decision(luma)? { 15 } else { 0 };
        if c.decision(chroma)? {
            info.cbp_chroma = 1 + u8::from(c.decision(ac)?);
        }
        let mode = 2 * u8::from(c.decision(pred[0])?) + u8::from(c.decision(pred[1])?);
        let luma_mode = match mode {
            0 => Intra16x16Mode::Vertical,
            1 => Intra16x16Mode::Horizontal,
            2 => Intra16x16Mode::Dc,
            _ => Intra16x16Mode::Plane,
        };
        Ok((ResidualKind::Intra16x16, luma_mode))
    } else {
        info.kind = MbKind::Intra4x4;
        if c.decision(transform_context(nb))? {
            return Err(DecodeError::Unsupported("Intra8x8"));
        }
        for index in 0..16 {
            let (bx, by) = crate::intra4x4::block_position(index);
            let predicted = nb.predicted_intra_4x4_mode(bx, by, &info.intra_4x4_modes);
            let mode = if c.decision(68)? {
                predicted
            } else {
                let mut rem = 0;
                for bit in 0..3 {
                    rem |= u8::from(c.decision(69)?) << bit;
                }
                rem + u8::from(rem >= predicted)
            };
            info.intra_4x4_modes[by * 4 + bx] = mode;
        }
        Ok((ResidualKind::Intra4x4, Intra16x16Mode::Dc))
    }
}

fn inter_type(c: &mut Cabac<'_>, nb: &Neighbours<'_>, info: &mut MbInfo) -> Result<ResidualKind> {
    let b1 = c.decision(15)?;
    let b2 = c.decision(16 + usize::from(b1))?;
    let part = match (b1, b2) {
        (false, false) => MbPartition::P16x16,
        (true, true) => MbPartition::P16x8,
        (true, false) => MbPartition::P8x16,
        (false, true) => MbPartition::P8x8,
    };
    if part == MbPartition::P8x8 {
        for _ in 0..4 {
            if !c.decision(21)? {
                return Err(DecodeError::Unsupported("sub8x8 motion"));
            }
        }
    }
    motion(c, part, nb, info)?;
    Ok(ResidualKind::Inter)
}
