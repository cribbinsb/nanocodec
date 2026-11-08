//! Final AV2 4×4 DCT/WHT and 8×8 luma DCT coefficient syntax.
//!
//! Supports all coefficients and 20-bit magnitudes, EOB grouping,
//! low-frequency contexts, signed levels and adaptive high-range Rice coding.
//! TCQ, parity hiding and secondary transforms are disabled; CDF adaptation is optional.
//! Audited against AVM v1.0.0 `encodetxb.c`, `decodetxb.c`, `txb_common.h` and
//! `hr_coding.c`; see `THIRD_PARTY.md` for attribution and patent terms.
use crate::{
    coeff_tables as t,
    entropy::{Reader, Writer},
};
use nc_common::decode::{DecodeError, Result};

const SCAN: [usize; 16] = [0, 4, 1, 8, 5, 2, 12, 9, 6, 3, 13, 10, 7, 14, 11, 15];
const SCAN8: [usize; 64] = [
    0, 8, 1, 16, 9, 2, 24, 17, 10, 3, 32, 25, 18, 11, 4, 40, 33, 26, 19, 12, 5, 48, 41, 34, 27, 20,
    13, 6, 56, 49, 42, 35, 28, 21, 14, 7, 57, 50, 43, 36, 29, 22, 15, 58, 51, 44, 37, 30, 23, 59,
    52, 45, 38, 31, 60, 53, 46, 39, 61, 54, 47, 62, 55, 63,
];
const MAX_LEVEL: u32 = (1 << 20) - 1;

/// Neighbour-derived contexts for one transform, provided by the tile walker.
#[derive(Clone, Copy, Debug, Default)]
pub struct Context {
    /// Inter residual prediction (changes skip/EOB and transform-type syntax).
    pub is_inter: bool,
    /// Plane index: zero for Y, one U, two V.
    pub plane: u8,
    /// Transform skip context; V already includes the U-nonzero offset of six.
    pub skip: u8,
    /// Luma DC sign context, in 0..3.
    pub dc_sign: u8,
}
impl Context {
    fn validate(self) -> Result<()> {
        if self.plane > 2 || self.skip >= if self.plane == 2 { 12 } else { 10 } || self.dc_sign > 2
        {
            return Err(DecodeError::Malformed(
                "AV2 coefficient context outside range",
            ));
        }
        Ok(())
    }
}
fn tx_context(eob: usize, tx8: bool) -> usize {
    let pos = eob - 1;
    let width = if tx8 { 8 } else { 4 };
    let diag = pos / width + pos % width;
    if diag < 2 {
        1
    } else if diag > 2 * width - 4 {
        2
    } else {
        0
    }
}
fn qcat(q: u8) -> usize {
    if q <= 90 {
        0
    } else if q <= 140 {
        1
    } else if q <= 190 {
        2
    } else {
        3
    }
}
fn low_frequency(pos: usize, plane: u8, width: usize) -> bool {
    pos / width + pos % width < if plane == 0 { 4 } else { 1 }
}
fn neighbour_sum(levels: &[u32], pos: usize, cap: u32, five: bool) -> usize {
    let width = if levels.len() == 64 { 8 } else { 4 };
    let (row, col) = (pos / width, pos % width);
    let mut sum = 0;
    for (dy, dx) in [(0, 1), (1, 0), (1, 1), (0, 2), (2, 0)]
        .into_iter()
        .take(if five { 5 } else { 3 })
    {
        if row + dy < width && col + dx < width {
            sum += levels[(row + dy) * width + col + dx].min(cap);
        }
    }
    (sum as usize).div_ceil(2)
}
fn base_context(levels: &[u32], pos: usize, plane: u8, last: Option<usize>) -> usize {
    if let Some(scan) = last {
        return if scan == 0 {
            0
        } else if scan <= levels.len() / 8 {
            1
        } else if scan <= levels.len() / 4 {
            2
        } else {
            3
        };
    }
    let width = if levels.len() == 64 { 8 } else { 4 };
    let lf = low_frequency(pos, plane, width);
    let n = neighbour_sum(levels, pos, if lf { 5 } else { 3 }, plane == 0);
    if plane != 0 {
        return n.min(3) + usize::from(plane == 2) * 4;
    }
    let diag = pos / width + pos % width;
    if lf {
        if pos == 0 {
            n.min(8)
        } else if diag < 2 {
            n.min(6) + 9
        } else {
            n.min(4) + 16
        }
    } else {
        n.min(4)
            + if diag < 6 {
                0
            } else if diag < 8 {
                5
            } else {
                10
            }
    }
}
fn base_cdf(q: usize, plane: u8, lf: bool, last: bool, ctx: usize, tx8: bool) -> &'static [u16] {
    match (plane == 0, lf, last) {
        (true, true, true) => {
            if tx8 {
                &t::BASE_LF_EOB8[q][ctx]
            } else {
                &t::BASE_LF_EOB[q][ctx]
            }
        }
        (true, false, true) => {
            if tx8 {
                &t::BASE_EOB8[q][ctx]
            } else {
                &t::BASE_EOB[q][ctx]
            }
        }
        (false, true, true) => &t::UV_BASE_LF_EOB[q][ctx],
        (false, false, true) => &t::UV_BASE_EOB[q][ctx],
        (true, true, false) => {
            if tx8 {
                &t::BASE_LF8[q][ctx]
            } else {
                &t::BASE_LF[q][ctx]
            }
        }
        (true, false, false) => {
            if tx8 {
                &t::BASE8[q][ctx]
            } else {
                &t::BASE[q][ctx]
            }
        }
        (false, true, false) => &t::UV_BASE_LF[q][ctx],
        (false, false, false) => &t::UV_BASE[q][ctx],
    }
}
fn br_cdf(q: usize, plane: u8, lf: bool, levels: &[u32], pos: usize) -> &'static [u16] {
    let n = neighbour_sum(levels, pos, 5, false);
    if plane != 0 {
        &t::UV_BR[q][n.min(3)]
    } else if lf {
        &t::BR_LF[q][n.min(6) + usize::from(pos != 0) * 7]
    } else {
        &t::BR[q][n.min(6)]
    }
}
fn skip_cdf(q: usize, ctx: Context, tx8: bool) -> &'static [u16] {
    if ctx.plane == 2 {
        &t::V_SKIP[q][usize::from(ctx.skip)]
    } else if ctx.is_inter {
        if tx8 {
            &t::INTER_SKIP8[q][usize::from(ctx.skip)]
        } else {
            &t::INTER_SKIP[q][usize::from(ctx.skip)]
        }
    } else {
        if tx8 {
            &t::SKIP8[q][usize::from(ctx.skip)]
        } else {
            &t::SKIP[q][usize::from(ctx.skip)]
        }
    }
}
fn skip_model(
    models: &mut crate::cdf_models::TileCdfs,
    ctx: Context,
    tx8: bool,
) -> &mut crate::entropy::Cdf<2> {
    if ctx.plane == 2 {
        &mut models.v_skip[usize::from(ctx.skip)]
    } else if ctx.is_inter {
        if tx8 {
            &mut models.inter_skip8[usize::from(ctx.skip)]
        } else {
            &mut models.inter_skip[usize::from(ctx.skip)]
        }
    } else {
        if tx8 {
            &mut models.skip8[usize::from(ctx.skip)]
        } else {
            &mut models.skip[usize::from(ctx.skip)]
        }
    }
}
fn br_model<'a>(
    models: &'a mut crate::cdf_models::TileCdfs,
    plane: u8,
    lf: bool,
    levels: &[u32],
    pos: usize,
) -> &'a mut crate::entropy::Cdf<4> {
    let n = neighbour_sum(levels, pos, 5, false);
    if plane != 0 {
        &mut models.uv_br[n.min(3)]
    } else if lf {
        &mut models.br_lf[n.min(6) + usize::from(pos != 0) * 7]
    } else {
        &mut models.br[n.min(6)]
    }
}
// The eight base families have different alphabet sizes. Keep model identity
// dispatch shared by encoder/decoder while preserving compile-time CDF sizes.
macro_rules! base_model {
    ($coder:expr, $q:expr, $plane:expr, $lf:expr, $last:expr, $ctx:expr, $tx8:expr $(, $symbol:expr)?) => {{
        let fixed = base_cdf($q, $plane, $lf, $last, $ctx, $tx8);
        match ($plane == 0, $lf, $last) {
            (true,true,true) => $coder.model($($symbol,)? fixed, |m| if $tx8 { &mut m.base_lf_eob8[$ctx] } else { &mut m.base_lf_eob[$ctx] }),
            (true,false,true) => $coder.model($($symbol,)? fixed, |m| if $tx8 { &mut m.base_eob8[$ctx] } else { &mut m.base_eob[$ctx] }),
            (false,true,true) => $coder.model($($symbol,)? fixed, |m| &mut m.uv_base_lf_eob[$ctx]),
            (false,false,true) => $coder.model($($symbol,)? fixed, |m| &mut m.uv_base_eob[$ctx]),
            (true,true,false) => $coder.model($($symbol,)? fixed, |m| if $tx8 { &mut m.base_lf8[$ctx] } else { &mut m.base_lf[$ctx] }),
            (true,false,false) => $coder.model($($symbol,)? fixed, |m| if $tx8 { &mut m.base8[$ctx] } else { &mut m.base[$ctx] }),
            (false,true,false) => $coder.model($($symbol,)? fixed, |m| &mut m.uv_base_lf[$ctx]),
            (false,false,false) => $coder.model($($symbol,)? fixed, |m| &mut m.uv_base[$ctx]),
        }
    }};
}
fn eob_context(ctx: Context) -> usize {
    if ctx.plane == 0 {
        usize::from(ctx.is_inter)
    } else {
        2
    }
}
fn hr_parameter(avg: u32) -> u32 {
    1 + [4, 8, 16, 32, 64]
        .into_iter()
        .take_while(|&v| avg >= v)
        .count() as u32
}
fn write_high(w: &mut Writer, value: u32, avg: u32) -> Result<()> {
    let m = hr_parameter(avg);
    let cap = (m + 4).min(6);
    let unary = value >> m;
    if unary < cap {
        w.literal(0, unary)?;
        w.literal(1, 1)?;
        w.literal(value & ((1 << m) - 1), m)
    } else {
        w.literal(0, cap)?;
        let k = m + 1;
        let x = value - (cap << m) + (1 << k);
        let bits = 32 - x.leading_zeros();
        w.literal(0, bits - 1 - k)?;
        w.literal(x, bits)
    }
}
fn read_high(r: &mut Reader<'_>, avg: u32) -> Result<u32> {
    let m = hr_parameter(avg);
    let cap = (m + 4).min(6);
    for unary in 0..cap {
        if r.literal(1)? != 0 {
            return Ok((unary << m) + r.literal(m)?);
        }
    }
    let k = m + 1;
    let mut extra = 0;
    while r.literal(1)? == 0 {
        extra += 1;
        if extra + k > 20 {
            return Err(DecodeError::Malformed("AV2 coefficient Rice overflow"));
        }
    }
    let bits = extra + k;
    Ok((cap << m) + (1 << bits) + r.literal(bits)? - (1 << k))
}

fn read_eob(r: &mut Reader<'_>, q: usize, ctx: Context, tx8: bool) -> Result<usize> {
    let token = if tx8 {
        r.model(&t::EOB8[q][eob_context(ctx)], |m| {
            &mut m.eob8[eob_context(ctx)]
        })?
    } else {
        r.model(&t::EOB[q][eob_context(ctx)], |m| {
            &mut m.eob[eob_context(ctx)]
        })?
    };
    let eob = if token < 2 {
        (token + 1) as u32
    } else {
        let bits = token as u32 - 1;
        (1 << bits)
            + 1
            + ((r.model(&t::EXTRA[q], |m| &mut m.extra)? as u32) << (bits - 1))
            + r.literal(bits - 1)?
    } as usize;
    Ok(eob)
}

fn write_eob(w: &mut Writer, eob: usize, q: usize, ctx: Context, tx8: bool) -> Result<()> {
    let token = match eob {
        1 => 0,
        2 => 1,
        3..=4 => 2,
        5..=8 => 3,
        9..=16 => 4,
        17..=32 => 5,
        _ => 6,
    };
    if tx8 {
        w.model(token, &t::EOB8[q][eob_context(ctx)], |m| {
            &mut m.eob8[eob_context(ctx)]
        })?;
    } else {
        w.model(token, &t::EOB[q][eob_context(ctx)], |m| {
            &mut m.eob[eob_context(ctx)]
        })?;
    }
    if token >= 2 {
        let bits = token as u32 - 1;
        let extra = eob as u32 - ((1 << bits) + 1);
        w.model((extra >> (bits - 1)) as usize, &t::EXTRA[q], |m| {
            &mut m.extra
        })?;
        w.literal(extra & ((1 << (bits - 1)) - 1), bits - 1)?;
    }
    Ok(())
}

/// Write one 4×4 transform including all-zero/EOB and coefficient syntax.
/// Uses DCT-only reduced intra transform set (WHT when qindex is zero).
/// # Errors
/// Rejects invalid contexts or coefficient magnitudes above 20 bits.
pub fn write(w: &mut Writer, coefficients: &[i32; 16], qindex: u8, ctx: Context) -> Result<()> {
    write_impl(w, coefficients, qindex, ctx)
}
/// Write one lossy 8×8 luma DCT, sharing coefficient syntax with TX4.
/// # Errors
/// Rejects lossless/chroma TX8, invalid contexts and out-of-range levels.
pub fn write8(w: &mut Writer, coefficients: &[i32; 64], qindex: u8, ctx: Context) -> Result<()> {
    write_impl(w, coefficients, qindex, ctx)
}
fn write_impl<const N: usize>(
    w: &mut Writer,
    coefficients: &[i32; N],
    qindex: u8,
    ctx: Context,
) -> Result<()> {
    ctx.validate()?;
    let tx8 = N == 64;
    if tx8 && (qindex == 0 || ctx.plane != 0) {
        return Err(DecodeError::Unsupported("AV2 TX8 requires lossy luma"));
    }
    let width = if tx8 { 8 } else { 4 };
    let scan_order: &[usize] = if tx8 { &SCAN8 } else { &SCAN };
    let levels = coefficients.map(i32::unsigned_abs);
    if levels.iter().any(|&v| v > MAX_LEVEL) {
        return Err(DecodeError::Malformed("AV2 coefficient exceeds 20 bits"));
    }
    let q = qcat(qindex);
    let eob = scan_order
        .iter()
        .rposition(|&p| levels[p] != 0)
        .map_or(0, |i| i + 1);
    w.model(usize::from(eob == 0), skip_cdf(q, ctx, tx8), |m| {
        skip_model(m, ctx, tx8)
    })?;
    if eob == 0 {
        return Ok(());
    }
    write_eob(w, eob, q, ctx, tx8)?;
    // Our header fixes reduced_tx_set_used=2. Original AVM write/read_tx_type
    // infer intra DCT_DCT for every intra mode (including H/V/Paeth), without
    // any mode-dependent symbol. The C intra-mode oracle checks this branch.
    if ctx.is_inter && ctx.plane == 0 {
        if qindex == 0 {
            w.model(0, &[16384, 0], |m| &mut m.lossless_inter_tx)?;
        } else {
            w.model(
                1,
                if tx8 {
                    &t::INTER_TX8[tx_context(eob, tx8)]
                } else {
                    &t::INTER_TX[tx_context(eob, tx8)]
                },
                |m| {
                    if tx8 {
                        &mut m.inter_tx8[tx_context(eob, tx8)]
                    } else {
                        &mut m.inter_tx[tx_context(eob, tx8)]
                    }
                },
            )?;
        }
    }
    for scan in (0..eob).rev() {
        let pos = scan_order[scan];
        let level = levels[pos];
        let lf = low_frequency(pos, ctx.plane, width);
        let last = scan + 1 == eob;
        let bc = base_context(&levels, pos, ctx.plane, last.then_some(scan));
        let base = if lf { 4 } else { 2 };
        base_model!(
            w,
            q,
            ctx.plane,
            lf,
            last,
            bc,
            tx8,
            level.min(base + 1) as usize - usize::from(last)
        )?;
        if level > base && (ctx.plane == 0 || !lf) {
            w.model(
                (level - base - 1).min(3) as usize,
                br_cdf(q, ctx.plane, lf, &levels, pos),
                |m| br_model(m, ctx.plane, lf, &levels, pos),
            )?;
        }
    }
    let mut avg = 0;
    for &pos in scan_order[..eob].iter().rev() {
        let level = levels[pos];
        if level == 0 {
            continue;
        }
        let sign = usize::from(coefficients[pos] < 0);
        if pos == 0 && ctx.plane == 0 {
            w.model(sign, &t::SIGN[q][usize::from(ctx.dc_sign)], |m| {
                &mut m.sign[0][usize::from(ctx.dc_sign)]
            })?;
        } else {
            w.literal(sign as u32, 1)?;
        }
        let max = if low_frequency(pos, ctx.plane, width) {
            if ctx.plane == 0 { 7 } else { 4 }
        } else {
            5
        };
        if level > max {
            let hr = level - max - 1;
            write_high(w, hr, avg)?;
            avg = u32::midpoint(avg, hr);
        }
    }
    Ok(())
}

/// Read one 4×4 transform from the restricted intra toolset.
/// # Errors
/// Rejects invalid contexts, coefficient overflow or exhausted arithmetic input.
pub fn read(r: &mut Reader<'_>, qindex: u8, ctx: Context) -> Result<[i32; 16]> {
    read_impl(r, qindex, ctx)
}
/// Read one lossy 8×8 luma DCT.
/// # Errors
/// Rejects unsupported planes/lossless mode, bad contexts, levels or truncation.
pub fn read8(r: &mut Reader<'_>, qindex: u8, ctx: Context) -> Result<[i32; 64]> {
    read_impl(r, qindex, ctx)
}
fn read_impl<const N: usize>(r: &mut Reader<'_>, qindex: u8, ctx: Context) -> Result<[i32; N]> {
    ctx.validate()?;
    let tx8 = N == 64;
    if tx8 && (qindex == 0 || ctx.plane != 0) {
        return Err(DecodeError::Unsupported("AV2 TX8 requires lossy luma"));
    }
    let width = if tx8 { 8 } else { 4 };
    let scan_order: &[usize] = if tx8 { &SCAN8 } else { &SCAN };
    let q = qcat(qindex);
    let mut levels = [0u32; N];
    if r.model(skip_cdf(q, ctx, tx8), |m| skip_model(m, ctx, tx8))? != 0 {
        return Ok([0; N]);
    }
    let eob = read_eob(r, q, ctx, tx8)?;
    // Our header fixes reduced_tx_set_used=2. Original AVM write/read_tx_type
    // infer intra DCT_DCT for every intra mode (including H/V/Paeth), without
    // any mode-dependent symbol. The C intra-mode oracle checks this branch.
    if ctx.is_inter && ctx.plane == 0 {
        let (expected, cdf): (usize, &[u16]) = if qindex == 0 {
            (0, &[16384, 0])
        } else {
            (
                1,
                if tx8 {
                    &t::INTER_TX8[tx_context(eob, tx8)]
                } else {
                    &t::INTER_TX[tx_context(eob, tx8)]
                },
            )
        };
        if r.model(cdf, |m| {
            if qindex == 0 {
                &mut m.lossless_inter_tx
            } else if tx8 {
                &mut m.inter_tx8[tx_context(eob, tx8)]
            } else {
                &mut m.inter_tx[tx_context(eob, tx8)]
            }
        })? != expected
        {
            return Err(DecodeError::Unsupported("AV2 non-DCT inter transform"));
        }
    }
    for scan in (0..eob).rev() {
        let pos = scan_order[scan];
        let lf = low_frequency(pos, ctx.plane, width);
        let last = scan + 1 == eob;
        let bc = base_context(&levels, pos, ctx.plane, last.then_some(scan));
        let base = if lf { 4 } else { 2 };
        let mut level = base_model!(r, q, ctx.plane, lf, last, bc, tx8)? as u32 + u32::from(last);
        if level > base && (ctx.plane == 0 || !lf) {
            level += r.model(br_cdf(q, ctx.plane, lf, &levels, pos), |m| {
                br_model(m, ctx.plane, lf, &levels, pos)
            })? as u32;
        }
        levels[pos] = level;
    }
    let mut avg = 0;
    let mut out = [0; N];
    for &pos in scan_order[..eob].iter().rev() {
        let mut level = levels[pos];
        if level == 0 {
            continue;
        }
        let sign = if pos == 0 && ctx.plane == 0 {
            r.model(&t::SIGN[q][usize::from(ctx.dc_sign)], |m| {
                &mut m.sign[0][usize::from(ctx.dc_sign)]
            })? as u32
        } else {
            r.literal(1)?
        };
        let max = if low_frequency(pos, ctx.plane, width) {
            if ctx.plane == 0 { 7 } else { 4 }
        } else {
            5
        };
        if level > max {
            let hr = read_high(r, avg)?;
            level += hr;
            avg = u32::midpoint(avg, hr);
        }
        if level > MAX_LEVEL {
            return Err(DecodeError::Malformed("AV2 coefficient exceeds 20 bits"));
        }
        out[pos] = if sign != 0 {
            -(level as i32)
        } else {
            level as i32
        };
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tx8_all_eobs_and_quantizer_categories() {
        for q in [1, 90, 91, 140, 141, 190, 191, 255] {
            for adaptive in [false, true] {
                let mut writer = Writer::new();
                if adaptive {
                    writer.enable_adaptation(q);
                }
                let blocks: Vec<_> = (0..=64)
                    .map(|eob| {
                        let mut values = [0; 64];
                        for (scan, &pos) in SCAN8[..eob].iter().enumerate() {
                            values[pos] = if scan % 2 == 0 {
                                scan as i32 * 29 + 1
                            } else {
                                -(scan as i32 * 19 + 1)
                            };
                        }
                        values
                    })
                    .collect();
                for (i, values) in blocks.iter().enumerate() {
                    write8(
                        &mut writer,
                        values,
                        q,
                        Context {
                            is_inter: i % 2 != 0,
                            dc_sign: (i % 3) as u8,
                            ..Context::default()
                        },
                    )
                    .unwrap();
                }
                let packet = writer.finish();
                let mut reader = Reader::new(&packet).unwrap();
                if adaptive {
                    reader.enable_adaptation(q);
                }
                for (i, values) in blocks.iter().enumerate() {
                    assert_eq!(
                        read8(
                            &mut reader,
                            q,
                            Context {
                                is_inter: i % 2 != 0,
                                dc_sign: (i % 3) as u8,
                                ..Context::default()
                            }
                        )
                        .unwrap(),
                        *values
                    );
                }
            }
        }
    }

    #[test]
    fn full_range_all_planes_contexts() {
        let mut rng = 27u32;
        for q in [0, 1, 90, 91, 140, 141, 190, 191, 255] {
            for plane in 0..3 {
                for iteration in 0..96 {
                    let ctx = Context {
                        is_inter: iteration % 2 != 0,
                        plane,
                        skip: (iteration % if plane == 2 { 12 } else { 10 }) as u8,
                        dc_sign: (iteration % 3) as u8,
                    };
                    let coeff = std::array::from_fn(|i| {
                        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        if i > iteration % 16 {
                            0
                        } else {
                            ((rng >> 8) % if iteration % 3 == 0 { 1_000_000 } else { 12 }) as i32
                                - 6
                        }
                    });
                    let mut w = Writer::new();
                    write(&mut w, &coeff, q, ctx).unwrap();
                    let bytes = w.finish();
                    let mut r = Reader::new(&bytes).unwrap();
                    assert_eq!(
                        read(&mut r, q, ctx).unwrap(),
                        coeff,
                        "q={q} plane={plane} iteration={iteration}"
                    );
                }
            }
        }
    }
}
