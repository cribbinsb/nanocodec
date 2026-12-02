//! One transform's coefficients (dav2d `decode_coefs`; AVM
//! `av2_read_coeffs_txb`, `av2_read_sig_txtype`, `read_tx_type`,
//! `av2_read_cctx_type`, `read_stx_type`): the all-zero flag, the end of
//! block, the transform type, the secondary or cross-chroma transform,
//! the levels in reverse scan order (low and high frequency models, TCQ
//! states, parity hiding), forward skip coding's forward walk, signs, the
//! high-range remainders and the dequantization; and the context later
//! transforms read (level sum and DC sign).
//!
//! Decoder-only: the general layer's reader for every transform size and
//! type (our own encoder's coefficient syntax is `crate::coeff`, square
//! transforms only). The level buffers and their padded, flat indexing
//! follow dav2d exactly, since its neighbour reads past a row's end are
//! what AVM's contexts see.
use super::Tile;
use super::context::NO_COEFFICIENTS;
use super::size::BlockSize;
use super::transform::TxSize;
use crate::general::sample::{Av2Sample, Coefficient};
use contexts::{dc_sign_context, skip_context};
use levels::{LevelFlags, LevelState};
use nc_common::decode::{DecodeError, Result};
use tables::{
    CHROMA_TYPES, COEFFICIENT_EXTRA_BITS, DC_SIGN_NONE, DEQUANT_SHIFT, DEQUANT_SIZE_CONTEXT_FREE,
    EOB_ESCAPE, FSC_SKIP_CONTEXT, INTER_DCT_IDTX_IDDCT, INTER_EOB_FAR_MARGIN, INTER_EOB_MAX_UNITS,
    INTER_EOB_NEAR, INTER_SECOND_SET, INTER_TYPES, INTER_TYPES_16X16, INTRA_TYPES, LEVEL_SUM_MAX,
    LONG_TYPES, PH_MIN_EOB, REDUCED_DCT_IDTX, REDUCED_DCT_IDTX_IDDCT, STX_ADST_SET_OFFSET,
    STX_EOB_LIMIT_ADST, STX_EOB_LIMITS, STX_SETS, STX_SETS_ADST, TX32_LOG2, TX64_LOG2,
};

/// dav2d `enum TxfmType`: horizontal 1-D type | class << 3 | vertical
/// 1-D type << 5 (`levels.h`).
pub mod tx_type {
    /// 1-D types.
    const DCT: u16 = 0;
    const IDENTITY: u16 = 1;
    const ADST: u16 = 2;
    const FLIPADST: u16 = 3;
    const WHT: u16 = 6;
    /// Classes.
    pub const CLASS_2D: u16 = 0;
    pub const CLASS_2D_INV: u16 = 1;
    pub const CLASS_H: u16 = 2;
    pub const CLASS_V: u16 = 3;
    /// The class field.
    pub const CLASS_SHIFT: u16 = 3;
    pub const CLASS_MASK: u16 = 3;

    const fn tx(horizontal: u16, vertical: u16, class: u16) -> u16 {
        horizontal | (class << CLASS_SHIFT) | (vertical << 5)
    }
    pub const DCT_DCT: u16 = tx(DCT, DCT, CLASS_2D);
    pub const ADST_DCT: u16 = tx(DCT, ADST, CLASS_2D);
    pub const DCT_ADST: u16 = tx(ADST, DCT, CLASS_2D);
    pub const ADST_ADST: u16 = tx(ADST, ADST, CLASS_2D);
    pub const FLIPADST_DCT: u16 = tx(DCT, FLIPADST, CLASS_2D);
    pub const DCT_FLIPADST: u16 = tx(FLIPADST, DCT, CLASS_2D);
    pub const FLIPADST_FLIPADST: u16 = tx(FLIPADST, FLIPADST, CLASS_2D);
    pub const ADST_FLIPADST: u16 = tx(FLIPADST, ADST, CLASS_2D);
    pub const FLIPADST_ADST: u16 = tx(ADST, FLIPADST, CLASS_2D);
    pub const IDTX: u16 = tx(IDENTITY, IDENTITY, CLASS_2D);
    pub const IDTX_INV: u16 = tx(IDENTITY, IDENTITY, CLASS_2D_INV);
    pub const V_DCT: u16 = tx(IDENTITY, DCT, CLASS_V);
    pub const H_DCT: u16 = tx(DCT, IDENTITY, CLASS_H);
    pub const V_ADST: u16 = tx(IDENTITY, ADST, CLASS_V);
    pub const H_ADST: u16 = tx(ADST, IDENTITY, CLASS_H);
    pub const V_FLIPADST: u16 = tx(IDENTITY, FLIPADST, CLASS_V);
    pub const H_FLIPADST: u16 = tx(FLIPADST, IDENTITY, CLASS_H);
    pub const WHT_WHT: u16 = tx(WHT, WHT, CLASS_2D);
    /// The horizontal (bit 1) and vertical (bit 6) "is an ADST" bits.
    pub const HORIZONTAL_ADST_BIT: u16 = 0x02;
    pub const VERTICAL_ADST_BIT: u16 = 0x40;
    /// The bits of a horizontal or vertical (flip)ADST or identity.
    pub const HORIZONTAL_NOT_DCT_BITS: u16 = 0x03;
    pub const VERTICAL_NOT_DCT_BITS: u16 = 0x60;
    /// The type's low byte; the secondary or cross-chroma transform rides
    /// above it.
    pub const TYPE_MASK: u16 = 0xff;
    pub const EXTRA_SHIFT: u16 = 8;
}

use tx_type::{
    ADST_ADST, CLASS_2D, CLASS_2D_INV, CLASS_MASK, CLASS_SHIFT, DCT_DCT, EXTRA_SHIFT, H_DCT,
    HORIZONTAL_ADST_BIT, HORIZONTAL_NOT_DCT_BITS, IDTX, IDTX_INV, V_DCT, VERTICAL_ADST_BIT,
    VERTICAL_NOT_DCT_BITS, WHT_WHT,
};
mod contexts;
mod levels;
mod tables;
pub(super) use contexts::one_d_name;
pub use tables::LEVELS;

/// What a transform's coefficients decode to.
#[derive(Debug, Clone, Copy)]
pub struct Residual {
    /// The end of block (the last nonzero scan position), `None` when the
    /// transform has no coefficients.
    pub eob: Option<u16>,
    /// The transform type, with the secondary transform (`type | set <<
    /// 2`) or the cross-chroma type above [`tx_type::EXTRA_SHIFT`].
    pub tx_type: u16,
    /// The context the transform leaves (dav2d `res_ctx`).
    pub context: u8,
}

/// The block-level inputs of one transform's coefficients.
#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_excessive_bools, reason = "the block's flags")]
pub struct TransformInput {
    /// 0 luma, 1 U, 2 V.
    pub plane: usize,
    pub tx: TxSize,
    /// The block size the skip context compares against (luma or chroma
    /// tree size).
    pub block: BlockSize,
    /// Intra prediction (not block copy).
    pub intra: bool,
    /// Forward skip coding of the luma block (or, for chroma of separate
    /// trees, of the co-located luma).
    pub fsc: bool,
    /// The co-located luma's forward skip coding (lossless chroma).
    pub luma_fsc: bool,
    /// Luma and chroma intra modes (dav2d `IntraPredMode`).
    pub y_mode: u8,
    pub uv_mode: u8,
    /// Whether U of this chroma transform has coefficients (V's skip
    /// context).
    pub u_has_coefficients: bool,
    /// The luma transform type an inter chroma transform inherits.
    pub luma_type: u16,
    /// Dequantizer steps: DC, AC.
    pub dequant: [u32; 2],
}

impl<T: Av2Sample> Tile<'_, '_, T> {
    /// The largest dequantized magnitude at the sequence's depth (dav2d
    /// `cf_max`; a constant in 8-bit tiles).
    fn coefficient_max(&self) -> u32 {
        (1 << (self.depth().bits() + COEFFICIENT_EXTRA_BITS)) - 1
    }

    /// Decode one transform's coefficients into `coefficients` (dav2d's
    /// layout: column-major at the coded size) given its above and left
    /// level contexts.
    #[allow(clippy::too_many_lines, reason = "one syntax structure, as dav2d's")]
    pub(super) fn coefficients(
        &mut self,
        depth: usize,
        input: &TransformInput,
        (above, left): (&[u8], &[u8]),
        coefficients: &mut [Coefficient<T>],
    ) -> Result<Residual> {
        let chroma = input.plane > 0;
        let tx = input.tx;
        let lossless = self.lossless();
        let range = self.reader.range();
        let (tw, th) = tx.samples();
        trace!(
            self,
            depth - 1,
            "decode_cf[y={},x={},pl={},tx={tw}x{th}]: r={range}",
            self.row,
            self.column,
            input.plane
        );
        let fsc_luma = input.fsc && !chroma && self.sequence.transform.fsc;
        let skip_context = if fsc_luma {
            FSC_SKIP_CONTEXT
        } else {
            skip_context(
                tx,
                input.block,
                above,
                left,
                input.plane,
                input.u_has_coefficients,
            )
        };
        let inter_or_fsc = usize::from(!input.intra || input.fsc);
        let size_context = tx.context();
        let all_zero = if input.plane == 2 {
            self.bool(|m| &mut m.txb_skip_v[skip_context])?
        } else {
            self.bool(|m| &mut m.txb_skip[inter_or_fsc][size_context][skip_context])?
        };
        let range = self.reader.range();
        trace!(
            self,
            depth,
            "Post-all_zero[ctx={}|{size_context}|{skip_context},{}]: r={range}",
            if input.plane == 2 {
                -1
            } else {
                inter_or_fsc as i32
            },
            u8::from(all_zero)
        );
        if all_zero {
            let tx_type = if !chroma && input.fsc {
                IDTX
            } else if lossless {
                if tx == TxSize::TX4 { WHT_WHT } else { IDTX }
            } else {
                DCT_DCT
            };
            return Ok(Residual {
                eob: None,
                tx_type,
                context: NO_COEFFICIENTS,
            });
        }
        let eob = self.end_of_block(depth, tx, chroma, input.intra)?;
        let mut tx_type = self.transform_type(depth, input, eob, lossless)?;
        let class = (tx_type >> CLASS_SHIFT) & CLASS_MASK;
        let (extra, stx) = self.secondary_or_cross(depth, input, tx_type, eob, lossless)?;
        let mut state = LevelState {
            sum: 0,
            dc_sign: DC_SIGN_NONE,
            dequant_shift: u32::from(self.frame.tcq && !chroma && class == CLASS_2D && !lossless)
                + DEQUANT_SHIFT
                + tx.context().saturating_sub(DEQUANT_SIZE_CONTEXT_FREE) as u32,
            // Identity, Walsh-Hadamard and one-dimensional classes are unweighted.
            matrix: if class == CLASS_2D && tx_type != IDTX && tx_type != WHT_WHT {
                self.quantizer_matrix(input.plane, tx)
            } else {
                None
            },
        };
        if self.sequence.transform.fsc && (!input.intra || input.fsc) && tx_type == IDTX && !chroma
        {
            tx_type = IDTX_INV;
            self.forward_skip_levels(depth, input, eob, coefficients, &mut state)?;
        } else {
            let tcq = !chroma && self.frame.tcq && class == CLASS_2D && !lossless;
            let parity = !chroma
                && self.frame.parity_hiding
                && tx_type != IDTX
                && !lossless
                && i32::from(eob) > PH_MIN_EOB;
            let flags = LevelFlags {
                class,
                stx: stx != 0,
                tcq,
                parity,
            };
            let dc_sign_context = if chroma {
                0
            } else {
                dc_sign_context(tx, above, left)
            };
            self.levels(
                depth,
                input,
                eob,
                flags,
                dc_sign_context,
                coefficients,
                &mut state,
            )?;
        }
        Ok(Residual {
            eob: Some(eob),
            tx_type: tx_type | (extra << EXTRA_SHIFT),
            context: (state.sum.min(LEVEL_SUM_MAX) as u8) | state.dc_sign,
        })
    }

    /// The end of block: a class symbol, then its high bit and the rest
    /// in bypass bits (dav2d `decode_coefs` "find end-of-block").
    fn end_of_block(&mut self, depth: usize, tx: TxSize, chroma: bool, intra: bool) -> Result<u16> {
        let (slw, slh) = tx.coded();
        let class_context = slw + slh;
        let context = if chroma { 2 } else { usize::from(!intra) };
        let mut class = match class_context {
            0 => self.symbol(|m| &mut m.eob16[context])?,
            1 => self.symbol(|m| &mut m.eob32[context])?,
            2 => self.symbol(|m| &mut m.eob64[context])?,
            3 => self.symbol(|m| &mut m.eob128[context])?,
            4 => self.symbol(|m| &mut m.eob256[context])?,
            5 => self.symbol(|m| &mut m.eob512[context])?,
            _ => self.symbol(|m| &mut m.eob1024[context])?,
        };
        if class == EOB_ESCAPE && class_context >= 4 {
            let bits = if class_context == 4 { 1 } else { 2 };
            class += self.reader.literal(bits)? as usize;
            if class_context == 5 && class == 10 {
                return Err(DecodeError::Malformed("AV2 end-of-block class"));
            }
        }
        let range = self.reader.range();
        trace!(
            self,
            depth,
            "Post-eob_bin_{}[ctx={context},{class}]: r={range}",
            16 << class_context
        );
        let mut eob = class as u32;
        if class > 1 {
            let high = u32::from(self.bool(|m| &mut m.eob_extra)?);
            let low_bits = class as u32 - 2;
            eob = high | 2;
            if low_bits > 0 {
                eob = (eob << low_bits) | self.reader.literal(low_bits)?;
            }
            let range = self.reader.range();
            trace!(self, depth, "Post-eob[{eob}]: r={range}");
        }
        if eob >= 16 << class_context {
            return Err(DecodeError::Malformed("AV2 end of block"));
        }
        Ok(eob as u16)
    }

    /// The transform type: implied for chroma, lossless and large
    /// transforms, coded for intra luma.
    fn transform_type(
        &mut self,
        depth: usize,
        input: &TransformInput,
        eob: u16,
        lossless: bool,
    ) -> Result<u16> {
        let tx = input.tx;
        let chroma = input.plane > 0;
        let tx_type = if lossless {
            if chroma {
                if input.intra {
                    if input.luma_fsc { IDTX } else { WHT_WHT }
                } else {
                    input.luma_type & !(CLASS_2D_INV << CLASS_SHIFT)
                }
            } else if input.intra {
                if input.fsc { IDTX } else { WHT_WHT }
            } else if tx.max() == 0 {
                if self.bool(|m| &mut m.tx_type_lossless)? {
                    IDTX
                } else {
                    WHT_WHT
                }
            } else {
                IDTX
            }
        } else if chroma {
            self.chroma_type(input)
        } else if input.intra {
            self.intra_luma_type(input, eob)?
        } else {
            self.inter_luma_type(input, eob)?
        };
        let range = self.reader.range();
        trace!(
            self,
            depth,
            "Post-txtp[{}/{}]: r={range}",
            one_d_name(tx_type & 7),
            one_d_name((tx_type >> 5) & 7)
        );
        Ok(tx_type)
    }

    /// A chroma transform's type: DCT only, or the intra mode's or the
    /// luma's type where the size allows it.
    fn chroma_type(&self, input: &TransformInput) -> u16 {
        if self.sequence.transform.chroma_dct_only {
            return DCT_DCT;
        }
        let tx_type = if input.intra {
            CHROMA_TYPES[usize::from(input.uv_mode)]
        } else {
            input.luma_type
        };
        // The chroma size's transform set (AVM v1.0.0 `av2_get_tx_type`
        // takes DCT_DCT for a type outside it; dav2d ec810ff1): no
        // (flip)ADST from 32 samples, no identity along a 64-sample side,
        // only DCT_DCT and IDTX at 32x32, only DCT_DCT from 32x64 up.
        let (tw, th) = (input.tx.w, input.tx.h);
        let excluded = |side: u8, adst: u16, not_dct: u16| {
            side >= TX32_LOG2 && tx_type & if side == TX64_LOG2 { not_dct } else { adst } != 0
        };
        let square16 = input.tx == TxSize { w: 2, h: 2 };
        let square32 = input.tx
            == TxSize {
                w: TX32_LOG2,
                h: TX32_LOG2,
            };
        if excluded(tw, HORIZONTAL_ADST_BIT, HORIZONTAL_NOT_DCT_BITS)
            || excluded(th, VERTICAL_ADST_BIT, VERTICAL_NOT_DCT_BITS)
            || (square16 && ((tx_type & 0x47) == 0x41 || (tx_type & 0xe2) == 0x22))
            || (square32 && (tx_type == V_DCT || tx_type == H_DCT))
            || (tw.min(th) >= TX32_LOG2 && tw.max(th) == TX64_LOG2)
        {
            DCT_DCT
        } else if tx_type == IDTX_INV {
            IDTX
        } else {
            tx_type
        }
    }

    /// An intra luma transform's type.
    fn intra_luma_type(&mut self, input: &TransformInput, eob: u16) -> Result<u16> {
        let tx = input.tx;
        if tx.is_large() {
            return Ok(DCT_DCT);
        }
        if input.fsc {
            return Ok(IDTX);
        }
        if eob == 0 || tx == (TxSize { w: 3, h: 3 }) || self.frame.reduced_tx_set == 2 {
            return Ok(DCT_DCT);
        }
        let short = usize::from(tx.min());
        if tx.max() >= 3 {
            let long_dct = tx.max() == 4 || self.bool(|m| &mut m.tx_type_long32_dct[0])?;
            let index = self.symbol(|m| &mut m.tx_type_intra_short[short])?;
            return Ok(LONG_TYPES[usize::from(long_dct)][usize::from(tx.w < tx.h)][index]);
        }
        let size_context = usize::from(u8::midpoint(tx.w, tx.h));
        let index = if self.frame.reduced_tx_set != 0 {
            self.symbol(|m| &mut m.tx_type_intra_reduced[short])?
        } else {
            self.symbol(|m| &mut m.tx_type_intra[short])?
        };
        Ok(INTRA_TYPES[size_context][usize::from(input.y_mode)][index])
    }

    /// An inter (or block-copy) luma transform's type, with a context of
    /// where the end of block lies (dav2d `decode_coefs`, inter branch).
    fn inter_luma_type(&mut self, input: &TransformInput, eob: u16) -> Result<u16> {
        let tx = input.tx;
        if tx.is_large() {
            return Ok(DCT_DCT);
        }
        let (slw, _) = tx.coded();
        let eob = u32::from(eob);
        let (y, x) = (eob >> (2 + slw), eob & ((4 << slw) - 1));
        let (tw4, th4) = tx.units();
        let extent = 4 * (tw4.min(INTER_EOB_MAX_UNITS) + th4.min(INTER_EOB_MAX_UNITS));
        let context = if x + y < INTER_EOB_NEAR {
            1
        } else if x + y > extent - INTER_EOB_FAR_MARGIN {
            2
        } else {
            0
        };
        let short = usize::from(tx.min());
        let square32 = TxSize {
            w: TX32_LOG2,
            h: TX32_LOG2,
        };
        let dct_or_identity = |dct: bool| if dct { DCT_DCT } else { IDTX };
        if tx == square32 {
            let dct =
                self.bool(|m| &mut m.tx_type_inter_dct_idtx[context][usize::from(TX32_LOG2)])?;
            return Ok(dct_or_identity(dct));
        }
        if tx.max() >= TX32_LOG2 {
            let long_dct = tx.max() == TX64_LOG2 || self.bool(|m| &mut m.tx_type_long32_dct[1])?;
            let index = self.symbol(|m| &mut m.tx_type_inter_short[context][short])?;
            return Ok(LONG_TYPES[usize::from(long_dct)][usize::from(tx.w < tx.h)][index]);
        }
        let reduced = self.frame.reduced_tx_set;
        if REDUCED_DCT_IDTX.contains(&reduced) {
            let dct = self.bool(|m| &mut m.tx_type_inter_dct_idtx[context][short])?;
            return Ok(dct_or_identity(dct));
        }
        if reduced == REDUCED_DCT_IDTX_IDDCT {
            let index = self.symbol(|m| &mut m.tx_type_inter_dct_idtx_iddct[context][short])?;
            return Ok(INTER_DCT_IDTX_IDDCT[index]);
        }
        let square16 = tx == TxSize { w: 2, h: 2 };
        let set = usize::from(square16);
        let second = self.bool(|m| &mut m.tx_type_inter_set[set][context][short])?;
        Ok(match (second, square16) {
            (false, false) => {
                INTER_TYPES[self.symbol(|m| &mut m.tx_type_inter_index[set][context])?]
            }
            (false, true) => {
                INTER_TYPES_16X16[self.symbol(|m| &mut m.tx_type_inter_index[set][context])?]
            }
            (true, false) => {
                INTER_TYPES
                    [INTER_SECOND_SET + self.symbol(|m| &mut m.tx_type_inter_offset1[context])?]
            }
            (true, true) => {
                INTER_TYPES_16X16
                    [INTER_SECOND_SET + self.symbol(|m| &mut m.tx_type_inter_offset2[context])?]
            }
        })
    }

    /// The secondary transform of a luma transform, or the cross-chroma
    /// transform of a U transform: the value stored above the type, and
    /// the secondary kernel (0 none).
    fn secondary_or_cross(
        &mut self,
        depth: usize,
        input: &TransformInput,
        tx_type: u16,
        eob: u16,
        lossless: bool,
    ) -> Result<(u16, u16)> {
        let tx = input.tx;
        let enabled = if input.intra {
            self.sequence.transform.intra_secondary
        } else {
            self.sequence.transform.inter_secondary
        };
        if enabled && input.plane == 0 {
            let mut kernel = false;
            if input.intra {
                if eob >= 1
                    && input.y_mode != super::intra::mode::PAETH
                    && (tx_type == DCT_DCT || tx_type == ADST_ADST)
                {
                    let limit = if tx == (TxSize { w: 1, h: 1 }) && tx_type == DCT_DCT {
                        STX_EOB_LIMITS[0]
                    } else if tx.min() >= 1 {
                        if tx_type == DCT_DCT {
                            STX_EOB_LIMITS[1]
                        } else {
                            STX_EOB_LIMIT_ADST
                        }
                    } else {
                        STX_EOB_LIMITS[2]
                    };
                    kernel = eob < limit;
                }
            } else {
                kernel = tx.min() >= 2 && tx_type == DCT_DCT && (3..32).contains(&eob);
            }
            if !kernel {
                return Ok((0, 0));
            }
            let inter = usize::from(!input.intra);
            let size = usize::from(tx.min());
            let kernel = self.symbol(|m| &mut m.stx[inter][size])? as u16;
            let mut set = 0;
            if kernel != 0 && input.intra {
                let mode = usize::from(input.y_mode);
                set = if tx.min() >= 1 && tx_type == ADST_ADST {
                    let index = self.symbol(|m| &mut m.stx_set_adst)?;
                    STX_SETS_ADST[mode][index]
                } else {
                    let index = self.symbol(|m| &mut m.stx_set)?;
                    STX_SETS[mode][index]
                };
                set += STX_ADST_SET_OFFSET * u8::from(tx_type == ADST_ADST);
            }
            let range = self.reader.range();
            trace!(self, depth, "Post-stx[type={kernel},set={set}]: r={range}");
            return Ok(((u16::from(set) << 2) | kernel, kernel));
        }
        if self.sequence.transform.cctx
            && input.plane == 1
            && eob >= u16::from(input.intra)
            && !lossless
        {
            let cross = self.symbol(|m| &mut m.cctx)? as u16;
            let range = self.reader.range();
            trace!(self, depth, "Post-cctx[{cross}]: r={range}");
            return Ok((cross, 0));
        }
        Ok((0, 0))
    }
}

#[cfg(test)]
mod tests {

    use crate::general::block::coefficients::tables::diagonal_scan;

    /// The diagonal rule reproduces dav2d's tabulated scans (spot checks
    /// of `scan_4x4` and `scan_4x8`; tools checked every table).
    #[test]
    fn scans_match_dav2d() {
        assert_eq!(
            diagonal_scan::<16>(4, 4),
            [0, 1, 4, 2, 5, 8, 3, 6, 9, 12, 7, 10, 13, 11, 14, 15]
        );
        assert_eq!(&diagonal_scan::<32>(4, 8)[..8], [0, 1, 8, 2, 9, 16, 3, 10]);
    }
}
