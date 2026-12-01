//! The coefficient levels: the level walk over the scan (base and range
//! symbols, trellis-coded quantization state), signs and remainders, the DC
//! coefficient and the forward-skip path.

use super::super::Tile;
use super::TransformInput;
use super::contexts::{
    idtx_context, idtx_sign_context, lo_context, parity_context, signed, weighted,
};
use super::tables::{
    CHROMA_LF_MAX_BASE_RANGE, DC_SIGN_POSITIVE, DEQUANT_ROUNDING, HF_LIMIT, HF_MAX_BASE_RANGE,
    IDTX_MAX_BASE_RANGE, LF_EOB_RANGE_CONTEXT, LF_LIMIT, LUMA_LF_MAX_BASE_RANGE,
    LUMA_LOW_FREQUENCIES, ONE_D_STRIDE, PH_ACTIVE_SHIFT, PH_COUNT_ONE, PRODUCT_MASK, TCQ_OFF,
    TOKEN_MASK, scan_for,
};
use super::tx_type::{CLASS_2D, CLASS_H, CLASS_V};
use crate::general::sample::{Av2Sample, Coefficient};
use nc_common::decode::Result;
use nc_dsp::Av1Coefficient;

/// The TCQ state after a level (dav2d `tcq_next_state`): bits 1-2 shift
/// down, bit 2 from bit 0 and bit 2 against the level's parity; a state
/// with its sign bit clear (TCQ off) stays 0.
fn tcq_next(state: i32, level: i32) -> i32 {
    (((state & 4) ^ (((level & 1) ^ (state & 1)) << 2)) | ((state & 6) >> 1) | i32::MIN)
        & (state >> 31)
}

/// The quantizer index of TCQ's current state (bit 1).
fn tcq_quantizer(state: i32) -> i32 {
    (state & 2) >> 1
}

/// Which level syntax a transform uses.
#[derive(Debug, Clone, Copy)]
pub(super) struct LevelFlags {
    pub(super) class: u16,
    pub(super) stx: bool,
    pub(super) tcq: bool,
    pub(super) parity: bool,
}

/// What the level walk accumulates for the context it leaves.
#[derive(Debug, Clone, Copy)]
pub(super) struct LevelState {
    pub(super) sum: u32,
    pub(super) dc_sign: u8,
    pub(super) dequant_shift: u32,
    /// The quantizer matrix weighting each step (dav2d `qm_tbl`).
    pub(super) matrix: Option<&'static [u8]>,
}

/// The geometry of the level buffer and scan of one class.
#[derive(Debug, Clone, Copy)]
struct Walk {
    class: u16,
    stride: usize,
    shift: u32,
    shift2: u32,
    mask: u32,
    /// Scan positions below this are low frequencies.
    low: i32,
}

impl Walk {
    /// The coefficient index and level index of scan position `i`.
    fn at(self, scan: &[u16], i: u32) -> (usize, usize, u32) {
        match self.class {
            CLASS_2D => {
                let rc = u32::from(scan[i as usize]);
                (
                    rc as usize,
                    rc as usize,
                    (rc >> self.shift) + (rc & self.mask),
                )
            }
            CLASS_H => {
                let (x, y) = (i & self.mask, i >> self.shift);
                (i as usize, x as usize * self.stride + y as usize, y)
            }
            _ => {
                let (x, y) = (i & self.mask, i >> self.shift);
                let rc = (x << self.shift2) | y;
                (rc as usize, x as usize * self.stride + y as usize, y)
            }
        }
    }
}

impl<T: Av2Sample> Tile<'_, '_, T> {
    /// The level walk of every class but forward skip coding (dav2d
    /// `DECODE_COEFS_CLASS` and the DC that follows).
    #[allow(clippy::too_many_lines, reason = "dav2d's walk")]
    pub(super) fn levels(
        &mut self,
        depth: usize,
        input: &TransformInput,
        eob: u16,
        flags: LevelFlags,
        dc_sign_context: usize,
        coefficients: &mut [Coefficient<T>],
        state: &mut LevelState,
    ) -> Result<()> {
        let chroma = input.plane > 0;
        let tx = input.tx;
        let (slw, slh) = tx.coded();
        let size_context = tx.context();
        let class_context = u32::from(slw + slh);
        let mut levels = std::mem::take(&mut self.levels);
        let walk = match flags.class {
            CLASS_2D => {
                let stride = 4 << slh;
                levels[..stride * ((4 << slw) + 2)].fill(0);
                Walk {
                    class: CLASS_2D,
                    stride,
                    shift: u32::from(slh) + 2,
                    shift2: 0,
                    mask: (4 << slh) - 1,
                    low: if chroma { 1 } else { LUMA_LOW_FREQUENCIES },
                }
            }
            CLASS_H => {
                levels[..ONE_D_STRIDE * ((4 << slh) + 2)].fill(0);
                Walk {
                    class: CLASS_H,
                    stride: ONE_D_STRIDE,
                    shift: u32::from(slh) + 2,
                    shift2: 0,
                    mask: (4 << slh) - 1,
                    low: (8 << slh) >> u8::from(chroma),
                }
            }
            _ => {
                levels[..ONE_D_STRIDE * ((4 << slw) + 2)].fill(0);
                Walk {
                    class: CLASS_V,
                    stride: ONE_D_STRIDE,
                    shift: u32::from(slw) + 2,
                    shift2: u32::from(slh) + 2,
                    mask: (4 << slw) - 1,
                    low: (8 << slw) >> u8::from(chroma),
                }
            }
        };
        let scan = scan_for(tx);
        let mut tcq_state = if flags.tcq { i32::MIN } else { TCQ_OFF };
        let mut parity: u32 = if flags.parity { 2 } else { 0 };
        let mut hr_average = 0;
        let mut dc_token;
        if eob > 0 {
            let eob = i32::from(eob);
            let context =
                1 + usize::from(eob > 2 << class_context) + usize::from(eob > 4 << class_context);
            let mut high = eob >= walk.low;
            let mut limit = if high { HF_LIMIT } else { LF_LIMIT };
            let mut token = 1 + if high {
                if chroma {
                    self.symbol(|m| &mut m.eob_base_uv_hf[context])?
                } else {
                    self.symbol(|m| &mut m.eob_base_hf[size_context][context])?
                }
            } else if chroma {
                self.symbol(|m| &mut m.eob_base_uv_lf[context])?
            } else {
                self.symbol(|m| &mut m.eob_base_lf[size_context][context])?
            } as i32;
            let has_range = !chroma || high;
            let (rc, level_index, _) = walk.at(scan, eob as u32);
            let mut range_context = None;
            if token == limit && has_range {
                let ctx = if limit == LF_LIMIT {
                    LF_EOB_RANGE_CONTEXT
                } else {
                    0
                };
                range_context = Some(ctx);
                token += self.range_symbol(chroma, high, ctx)? as i32;
                if parity != 0 {
                    parity += PH_COUNT_ONE + token as u32 + u32::from(token == 7);
                }
            } else if parity != 0 {
                parity += PH_COUNT_ONE + token as u32;
            }
            let range = self.reader.range();
            trace!(
                self,
                depth,
                "Post-eob_tok[pos={eob},ctx={size_context}|{context}|{},freq={},plane={},{token}]: r={range}",
                range_context.map_or(-1, |c| c as i32),
                if limit == LF_LIMIT { "lo" } else { "hi" },
                if chroma { "uv" } else { "y" }
            );
            tcq_state = tcq_next(tcq_state, token);
            coefficients[if flags.stx { eob as usize } else { rc }] =
                Av1Coefficient::from_i32(token);
            levels[level_index] = token as i8;
            let mut i = eob - 1;
            loop {
                if i == walk.low - 1 {
                    high = false;
                    limit = LF_LIMIT;
                }
                if i == 0 {
                    break;
                }
                let (rc, level_index, xy) = walk.at(scan, i as u32);
                let (context, hr_context) = lo_context(
                    &levels[level_index..],
                    walk.class,
                    xy,
                    input.plane,
                    walk.stride,
                );
                let tcq = tcq_quantizer(tcq_state) as usize;
                let mut token = if limit == LF_LIMIT {
                    if chroma {
                        self.symbol(|m| &mut m.base_uv_lf[context])?
                    } else {
                        self.symbol(|m| &mut m.base_lf[size_context][context][tcq])?
                    }
                } else if chroma {
                    self.symbol(|m| &mut m.base_uv_hf[context])?
                } else {
                    self.symbol(|m| &mut m.base_hf[size_context][context][tcq])?
                } as i32;
                let has_range = !chroma || high;
                let mut shown_hr = None;
                if token == limit && has_range {
                    shown_hr = Some(hr_context);
                    token += self.range_symbol(chroma, high, hr_context)? as i32;
                    if parity != 0 {
                        parity += PH_COUNT_ONE + token as u32 + u32::from(token == 7);
                    }
                } else if parity != 0 {
                    parity += (token.wrapping_neg() as u32) & (PH_COUNT_ONE | 1);
                }
                let range = self.reader.range();
                trace!(
                    self,
                    depth,
                    "Post-tok[pos={i},ctx={size_context}|{context}|{tcq}|{},freq={},plane={},{token}]: r={range}",
                    shown_hr.map_or(-1, |c| c as i32),
                    if limit == LF_LIMIT { "lo" } else { "hi" },
                    if chroma { "uv" } else { "y" }
                );
                tcq_state = tcq_next(tcq_state, token);
                levels[level_index] = token as i8;
                coefficients[if flags.stx { i as usize } else { rc }] =
                    Av1Coefficient::from_i32(token);
                i -= 1;
            }
            // DC
            if parity >> PH_ACTIVE_SHIFT != 0 {
                let context = parity_context(&levels, walk.class, walk.stride);
                let index = self.symbol(|m| &mut m.parity_dc[context])? as i32;
                dc_token = (index << 1) + (parity & 1) as i32;
                let range = self.reader.range();
                trace!(
                    self,
                    depth,
                    "Post-dc_tok_ph[pos=0,ctx={size_context}|{context}|{index},plane=y,{dc_token}]: r={range}"
                );
            } else {
                let tcq = tcq_quantizer(tcq_state) as usize;
                let (context, hr_context) =
                    lo_context(&levels, walk.class, 0, input.plane, walk.stride);
                dc_token = if limit == LF_LIMIT {
                    if chroma {
                        self.symbol(|m| &mut m.base_uv_lf[context])?
                    } else {
                        self.symbol(|m| &mut m.base_lf[size_context][context][tcq])?
                    }
                } else if chroma {
                    self.symbol(|m| &mut m.base_uv_hf[context])?
                } else {
                    self.symbol(|m| &mut m.base_hf[size_context][context][tcq])?
                } as i32;
                let has_range = !chroma || high;
                let mut shown_hr = None;
                if dc_token == limit && has_range {
                    shown_hr = Some(hr_context);
                    dc_token += self.range_symbol(chroma, high, hr_context)? as i32;
                }
                let range = self.reader.range();
                trace!(
                    self,
                    depth,
                    "Post-dc_tok[pos=0,ctx={size_context}|{context}|{tcq}|{},freq={},plane={},{dc_token}]: r={range}",
                    shown_hr.map_or(-1, |c| c as i32),
                    if limit == LF_LIMIT { "lo" } else { "hi" },
                    if chroma { "uv" } else { "y" }
                );
                tcq_state = if flags.tcq { i32::MIN } else { TCQ_OFF };
            }
            self.signs_and_remainders(
                depth,
                input,
                (eob, walk, scan, flags),
                (&mut tcq_state, &mut hr_average, parity),
                coefficients,
                state,
            )?;
        } else if chroma {
            dc_token = 1 + self.symbol(|m| &mut m.eob_base_uv_lf[0])? as i32;
            let range = self.reader.range();
            trace!(
                self,
                depth,
                "Post-eob_tok[pos=0,ctx={size_context}|0|-1,freq=lo,plane=uv,{dc_token}]: r={range}"
            );
        } else {
            dc_token = 1 + self.symbol(|m| &mut m.eob_base_lf[size_context][0])? as i32;
            let ctx = if flags.class == CLASS_2D {
                0
            } else {
                LF_EOB_RANGE_CONTEXT
            };
            if dc_token == LF_LIMIT {
                dc_token += self.symbol(|m| &mut m.range_lf[ctx])? as i32;
            }
            let range = self.reader.range();
            trace!(
                self,
                depth,
                "Post-eob_tok[pos=0,ctx={size_context}|0|{},freq=lo,plane=y,{dc_token}]: r={range}",
                if dc_token < LF_LIMIT { -1 } else { ctx as i32 }
            );
        }
        self.levels = levels;
        if dc_token != 0 {
            self.dc(
                depth,
                input,
                dc_token,
                (tcq_state, hr_average, parity),
                dc_sign_context,
                coefficients,
                state,
            )?;
        }
        Ok(())
    }

    /// A low-range symbol: luma high or low frequency, or chroma high.
    fn range_symbol(&mut self, chroma: bool, high: bool, context: usize) -> Result<usize> {
        match (chroma, high) {
            (true, _) => self.symbol(|m| &mut m.range_uv_hf[context]),
            (false, true) => self.symbol(|m| &mut m.range_hf[context]),
            (false, false) => self.symbol(|m| &mut m.range_lf[context]),
        }
    }

    /// The signs, remainders and dequantization of the AC levels, from the
    /// end of block down (dav2d's second loop of `DECODE_COEFS_CLASS`).
    #[allow(clippy::type_complexity, reason = "the walk's running state")]
    fn signs_and_remainders(
        &mut self,
        depth: usize,
        input: &TransformInput,
        (eob, walk, scan, flags): (i32, Walk, &[u16], LevelFlags),
        (tcq_state, hr_average, parity): (&mut i32, &mut i32, u32),
        coefficients: &mut [Coefficient<T>],
        state: &mut LevelState,
    ) -> Result<()> {
        let chroma = input.plane > 0;
        let tcq_on = u32::from(flags.tcq);
        for i in (1..=eob).rev() {
            let (rc, y) = match walk.class {
                CLASS_2D => {
                    let rc = if flags.stx {
                        i as usize
                    } else {
                        usize::from(scan[i as usize])
                    };
                    (rc, 0)
                }
                CLASS_H => (i as usize, i as u32 >> walk.shift),
                _ => {
                    let (x, y) = (i as u32 & walk.mask, i as u32 >> walk.shift);
                    (((x << walk.shift2) | y) as usize, y)
                }
            };
            let mut token = coefficients[rc].to_i32();
            if token == 0 {
                *tcq_state = tcq_next(*tcq_state, 0);
                continue;
            }
            let sign = if walk.class == CLASS_2D || y > 0 || chroma {
                let sign = self.bypass()?;
                let range = self.reader.range();
                let prefix = if walk.class != CLASS_2D && y == 0 {
                    "dc_"
                } else {
                    ""
                };
                trace!(
                    self,
                    depth,
                    "Post-{prefix}sign[pos={i},{}]: r={range}",
                    u8::from(sign)
                );
                sign
            } else {
                let hidden = usize::from(parity >> PH_ACTIVE_SHIFT != 0);
                let sign = self.bool(|m| &mut m.dc_sign[usize::from(chroma)][hidden][0])?;
                let range = self.reader.range();
                trace!(
                    self,
                    depth,
                    "Post-dc_sign[pos={i},ctx=0,{}]: r={range}",
                    u8::from(sign)
                );
                sign
            };
            let tcq = tcq_quantizer(*tcq_state);
            *tcq_state = tcq_next(*tcq_state, token);
            let max_base_range = if i < walk.low {
                if chroma {
                    CHROMA_LF_MAX_BASE_RANGE
                } else {
                    LUMA_LF_MAX_BASE_RANGE
                }
            } else {
                HF_MAX_BASE_RANGE
            };
            let step = weighted(input.dequant[1], state.matrix, || scan[i as usize]);
            let value = if token >= max_base_range - tcq_on as i32 {
                let remainder = self.high_range(*hr_average)?;
                token += remainder << tcq_on;
                let range = self.reader.range();
                trace!(
                    self,
                    depth, "Post-residual[pos={i},{remainder}->{token}]: r={range}"
                );
                *hr_average = (*hr_average + remainder) >> 1;
                token &= TOKEN_MASK as i32;
                let level = ((token << tcq_on) - tcq) as u32;
                let value = ((level.wrapping_mul(step) & PRODUCT_MASK) + DEQUANT_ROUNDING)
                    >> state.dequant_shift;
                value.min(self.coefficient_max() + u32::from(sign))
            } else {
                let level = ((token << tcq_on) - tcq) as u32;
                (level.wrapping_mul(step) + DEQUANT_ROUNDING) >> state.dequant_shift
            };
            state.sum += token as u32;
            coefficients[rc] = signed(value, sign);
        }
        Ok(())
    }

    /// The DC sign, remainder and dequantization.
    fn dc(
        &mut self,
        depth: usize,
        input: &TransformInput,
        mut token: i32,
        (tcq_state, hr_average, parity): (i32, i32, u32),
        dc_sign_context: usize,
        coefficients: &mut [Coefficient<T>],
        state: &mut LevelState,
    ) -> Result<()> {
        let chroma = input.plane > 0;
        let sign = if chroma {
            let sign = self.bypass()?;
            let range = self.reader.range();
            trace!(
                self,
                depth,
                "Post-dc_sign[pos=0,{}]: r={range}",
                u8::from(sign)
            );
            sign
        } else {
            let hidden = usize::from(parity >> PH_ACTIVE_SHIFT != 0);
            let sign = self.bool(|m| &mut m.dc_sign[0][hidden][dc_sign_context])?;
            let range = self.reader.range();
            trace!(
                self,
                depth,
                "Post-dc_sign[pos=0,ctx={dc_sign_context},{}]: r={range}",
                u8::from(sign)
            );
            sign
        };
        let step = weighted(input.dequant[0], state.matrix, || 0);
        state.dc_sign = if sign { 0 } else { DC_SIGN_POSITIVE };
        let max_base_range = if chroma {
            CHROMA_LF_MAX_BASE_RANGE
        } else {
            LUMA_LF_MAX_BASE_RANGE
        };
        let tcq_on = i32::from(tcq_state != TCQ_OFF);
        let tcq = tcq_quantizer(tcq_state);
        let value = if parity >> PH_ACTIVE_SHIFT != 0 && token > 5 {
            let remainder = self.high_range(hr_average >> 1)? << 1;
            token += remainder;
            let range = self.reader.range();
            trace!(
                self,
                depth, "Post-residual_ph[pos=0,{remainder}->{token}]: r={range}"
            );
            // Masked and clamped as the other high-range path (dav2d
            // b11a8fd0).
            token &= TOKEN_MASK as i32;
            let value = (((token as u32).wrapping_mul(step) & PRODUCT_MASK) + DEQUANT_ROUNDING)
                >> state.dequant_shift;
            value.min(self.coefficient_max() + u32::from(sign))
        } else if token >= max_base_range - tcq_on {
            let remainder = self.high_range(hr_average)?;
            token += remainder << tcq_on;
            let range = self.reader.range();
            trace!(
                self,
                depth, "Post-residual[pos=0,{remainder}->{token}]: r={range}"
            );
            token &= TOKEN_MASK as i32;
            let level = ((token << tcq_on) - tcq) as u32;
            let value = ((level.wrapping_mul(step) & PRODUCT_MASK) + DEQUANT_ROUNDING)
                >> state.dequant_shift;
            value.min(self.coefficient_max() + u32::from(sign))
        } else {
            let level = ((token << tcq_on) - tcq) as u32;
            (level.wrapping_mul(step) + DEQUANT_ROUNDING) >> state.dequant_shift
        };
        state.sum += token as u32;
        coefficients[0] = signed(value, sign);
        Ok(())
    }

    /// Forward skip coding's levels: the first level ("beginning of
    /// block") counted from the end, then every later position forwards,
    /// then signs from the beginning (dav2d's `IDTX_INV` branch).
    #[allow(clippy::too_many_lines, reason = "dav2d's forward walk")]
    pub(super) fn forward_skip_levels(
        &mut self,
        depth: usize,
        input: &TransformInput,
        eob: u16,
        coefficients: &mut [Coefficient<T>],
        state: &mut LevelState,
    ) -> Result<()> {
        let tx = input.tx;
        let (slw, slh) = tx.coded();
        let class_context = u32::from(slw + slh);
        let stride = 1 + (4 << slh);
        let mut levels = std::mem::take(&mut self.levels);
        levels[..stride * ((4 << slw) + 1)].fill(0);
        let scan = scan_for(tx);
        let size_context = tx.context().min(2);
        let last = (16 << class_context) - 1;
        let bob = last - i32::from(eob);
        let context = usize::from(bob > 2 << class_context) + usize::from(bob > 4 << class_context);
        let mut token = 1 + self.symbol(|m| &mut m.bob_base[size_context][context])? as i32;
        if token == 3 {
            token += self.symbol(|m| &mut m.range_idtx[size_context][0])? as i32;
        }
        let shift = u32::from(slh) + 2;
        let mask = (4 << slh) - 1;
        let at = |rc: u16| {
            let (x, y) = (usize::from(rc) >> shift, usize::from(rc) & mask);
            (1 + x) * stride + 1 + y
        };
        let rc = scan[bob as usize];
        coefficients[usize::from(rc)] = Av1Coefficient::from_i32(token);
        levels[at(rc)] = token as i8;
        let range = self.reader.range();
        trace!(
            self,
            depth,
            "Post-bob_tok[pos={bob},ctx={size_context}|{context}|{},plane=y,{token}]: r={range}",
            if token < 3 { -1 } else { 0 }
        );
        for i in bob + 1..=last {
            let rc = scan[i as usize];
            let index = at(rc);
            let (context, hr_context) = idtx_context(&levels, index, stride);
            let mut token = self.symbol(|m| &mut m.base_idtx[size_context][context])? as i32;
            if token == 3 {
                token += self.symbol(|m| &mut m.range_idtx[size_context][hr_context])? as i32;
            }
            coefficients[usize::from(rc)] = Av1Coefficient::from_i32(token);
            levels[index] = token as i8;
            let range = self.reader.range();
            trace!(
                self,
                depth,
                "Post-tok[pos={i},ctx={size_context}|{context}|{},plane=y,{token}]: r={range}",
                if token < 3 { -1 } else { hr_context as i32 }
            );
        }
        let mut hr_average = 0;
        let step = input.dequant[1];
        // Forward skip coding never uses TCQ's extra shift.
        let shift = state.dequant_shift - u32::from(self.frame.tcq && !self.lossless());
        for i in bob..=last {
            let rc = scan[i as usize];
            let mut token = coefficients[usize::from(rc)].to_i32();
            if token == 0 {
                continue;
            }
            let index = at(rc);
            let context = idtx_sign_context(&levels, index, stride);
            let sign = self.bool(|m| &mut m.sign_idtx[size_context][context])?;
            if i == 0 {
                state.dc_sign = if sign { 0 } else { DC_SIGN_POSITIVE };
            }
            let range = self.reader.range();
            trace!(
                self,
                depth,
                "Post-sign[pos={i},ctx={size_context}|{context},plane=y,{}]: r={range}",
                u8::from(sign)
            );
            levels[index] = if sign { -1 } else { 1 };
            let value = if token >= IDTX_MAX_BASE_RANGE {
                let remainder = self.high_range(hr_average)?;
                token += remainder;
                let range = self.reader.range();
                trace!(
                    self,
                    depth, "Post-residual[pos={i},{remainder}->{token}]: r={range}"
                );
                hr_average = (hr_average + remainder) >> 1;
                token &= TOKEN_MASK as i32;
                let value = (((token as u32).wrapping_mul(step) & PRODUCT_MASK) + DEQUANT_ROUNDING)
                    >> shift;
                value.min(self.coefficient_max() + u32::from(sign))
            } else {
                ((token as u32).wrapping_mul(step) + DEQUANT_ROUNDING) >> shift
            };
            state.sum += token as u32;
            coefficients[usize::from(rc)] = signed(value, sign);
        }
        self.levels = levels;
        Ok(())
    }

    /// A high-range remainder (dav2d `decode_hr`): a unary prefix (zeros
    /// ended by a one) of up to
    /// 5 or 6, then `m` bits or an Exp-Golomb escape, `m` from the running
    /// average.
    fn high_range(&mut self, average: i32) -> Result<i32> {
        const MAX_PREFIX: u32 = 6;
        const PREFIX_BASE: u32 = 4;
        let m = (average.clamp(2, 64) as u32).ilog2();
        let cap = (m + PREFIX_BASE).min(MAX_PREFIX);
        let mut prefix = 0;
        while prefix < cap && !self.bypass()? {
            prefix += 1;
        }
        let remainder = if prefix == cap {
            self.exp_golomb(m + 1)?
        } else {
            self.reader.literal(m)?
        };
        Ok((remainder + (prefix << m)) as i32)
    }

    /// An Exp-Golomb value of order `k` (dav2d `decode_exp_golomb`: a unary
    /// length of at most 21 bypass bits).
    fn exp_golomb(&mut self, k: u32) -> Result<u32> {
        const MAX_LENGTH: u32 = 21;
        let mut length = 0;
        while length < MAX_LENGTH && !self.bypass()? {
            length += 1;
        }
        let length = length + k;
        let value = (1 << length) + self.reader.literal(length)?;
        Ok(value - (1 << k))
    }
}
