//! CAVLC: the exp-Golomb macroblock syntax elements (§9.1) and
//! `residual_block_cavlc()` (§7.3.5.3.2, §9.2), with `nC` from the
//! neighbouring blocks' `TotalCoeff` (§9.2.1), of every chroma format.

use core::marker::PhantomData;

use super::chroma::{CHROMA_DC_420, CHROMA_DC_422, ChromaArray};
use super::mb::PCM_LUMA_SAMPLES;
use super::mbstate::{MbState, Neighbours};
use super::reader::Reader;
use super::slice::SliceType;
use super::syntax::{Block4x4, Coeffs, MbSyntax};
use super::vlc::VlcTable;
use super::{DecodeError, Result};
use crate::cavlc::predicted_nc;
use crate::tables::cavlc::{
    CODED_BLOCK_PATTERN_400, CODED_BLOCK_PATTERN_420, COEFF_TOKEN, RUN_BEFORE, TOTAL_ZEROS,
    TOTAL_ZEROS_CHROMA_DC,
};
use crate::tables::cavlc_422::{COEFF_TOKEN_CHROMA_DC_422, TOTAL_ZEROS_CHROMA_DC_422};

/// Largest `mb_type` of I slices (Table 7-11), P slices (Table 7-13 + 26)
/// and B slices (Table 7-14 + 26).
const MAX_MB_TYPE_I: u32 = 25;
/// Largest `mb_type` of SI slices (Table 7-12: `SI`, then the I types).
const MAX_MB_TYPE_SI: u32 = MAX_MB_TYPE_I + 1;
const MAX_MB_TYPE_P: u32 = 30;
const MAX_MB_TYPE_B: u32 = 48;
/// Largest `sub_mb_type` of P slices (Table 7-17) and B slices (Table 7-18).
const MAX_SUB_MB_TYPE_P: u32 = 3;
const MAX_SUB_MB_TYPE_B: u32 = 12;
const MAX_CHROMA_PRED_MODE: u32 = 3;
const REM_INTRA_PRED_MODE_BITS: u32 = 3;
/// `mb_qp_delta` range (§7.4.5: ±(26 + `QpBdOffsetY` / 2), here at 14
/// bits; the QP wraps into the stream's own range, eq. 7-37).
const MIN_QP_DELTA: i32 = -(26 + 18);
const MAX_QP_DELTA: i32 = 25 + 18;
/// Bound on `|mvd|` for robustness against hostile input.
const MAX_ABS_MVD: i32 = 1 << 15;
/// `nC` from which `coeff_token` is a 6-bit fixed-length code (Table 9-5).
const FLC_NC: i32 = 8;
const FLC_BITS: u8 = 6;
/// The fixed-length code of `TotalCoeff` 0 (`0000 11`).
const FLC_NO_COEFFS: u32 = 3;
/// `coeff_token` tables: the three `nC` classes of Table 9-5 (0 <= `nC` < 2,
/// 2 <= `nC` < 4, 4 <= `nC` < 8), 4:2:0 chroma DC (`nC` == -1), the
/// fixed-length code and 4:2:2 chroma DC (`nC` == -2).
const CHROMA_DC_TABLE: usize = 3;
const FLC_TABLE: usize = 4;
const CHROMA_DC_422_TABLE: usize = 5;
const COEFF_TOKEN_TABLES: usize = 6;
/// `nC` of 4:2:0 and of 4:2:2 chroma DC blocks (§9.2.1).
const NC_CHROMA_DC_420: i32 = -1;
const NC_CHROMA_DC_422: i32 = -2;
/// `coeff_token` table by `nC + 2`, `nC` clamped to [`FLC_NC`].
const NC_TABLE: [usize; FLC_NC as usize + 3] = [
    CHROMA_DC_422_TABLE,
    CHROMA_DC_TABLE,
    0,
    0,
    1,
    1,
    2,
    2,
    2,
    2,
    FLC_TABLE,
];
/// `coeff_token` symbols are `TotalCoeff * 4 + TrailingOnes`.
const TRAILING_ONES_BITS: u32 = 2;
/// Maximum trailing ones (`TrailingOnes` is 0..=3).
const MAX_TRAILING_ONES: usize = 3;
/// `level_prefix` from which `levelSuffixSize` grows (§9.2.2.1); escape
/// codes longer than a 16-bit level are rejected.
const LEVEL_PREFIX_ESCAPE: u32 = 15;
const MAX_LEVEL_PREFIX: u32 = 25;
/// `level_prefix` 14 with `suffixLength` 0 has a 4-bit suffix (§9.2.2.1).
const LEVEL_PREFIX_14: u32 = 14;
const LEVEL_PREFIX_14_SUFFIX: u32 = 4;
/// `suffixLength` grows while it is below this (§9.2.2.1).
const MAX_SUFFIX_LENGTH: u32 = 6;
/// Coefficients of 4x4 and AC blocks.
const BLOCK_COEFFS: usize = 16;
const AC_COEFFS: usize = 15;
/// `total_zeros` tables: 15 for 4x4 blocks, then 3 for 4:2:0 chroma DC,
/// then 7 for 4:2:2 chroma DC.
const TOTAL_ZEROS_CHROMA_DC_BASE: usize = 15;
const TOTAL_ZEROS_CHROMA_DC_422_BASE: usize = 18;
/// `run_before` tables by `min(zerosLeft, 7)`; table 0 is the empty code.
const RUN_BEFORE_TABLES: usize = 7;

/// The CAVLC code tables, built once per decoder.
#[derive(Debug, Clone)]
pub(super) struct CavlcTables {
    /// `coeff_token` per table of [`NC_TABLE`].
    coeff_token: [VlcTable; COEFF_TOKEN_TABLES],
    /// `total_zeros` by `TotalCoeff - 1`, 4x4 blocks then 4:2:0 and 4:2:2
    /// chroma DC.
    total_zeros: Vec<VlcTable>,
    /// `run_before` by `min(zerosLeft, 7)`.
    run_before: Vec<VlcTable>,
}

impl CavlcTables {
    pub fn new() -> Self {
        let token = |rows: &[[(u8, u8); 4]]| {
            VlcTable::new(rows.iter().enumerate().flat_map(|(total, row)| {
                row.iter().enumerate().map(move |(ones, &(code, length))| {
                    (u32::from(code), length, (total * 4 + ones) as u16)
                })
            }))
        };
        // §9.2.1: six bits, `TotalCoeff - 1` then `TrailingOnes`, except
        // `0000 11` for no coefficients.
        let fixed = VlcTable::new((0..1u32 << FLC_BITS).map(|code| {
            let symbol = if code == FLC_NO_COEFFS {
                0
            } else {
                (((code >> TRAILING_ONES_BITS) + 1) << TRAILING_ONES_BITS) | (code & 3)
            };
            (code, FLC_BITS, symbol as u16)
        }));
        let simple = |codes: &[(u8, u8)]| {
            VlcTable::new(
                codes
                    .iter()
                    .enumerate()
                    .map(|(symbol, &(code, length))| (u32::from(code), length, symbol as u16)),
            )
        };
        Self {
            coeff_token: [
                token(&COEFF_TOKEN[0]),
                token(&COEFF_TOKEN[1]),
                token(&COEFF_TOKEN[2]),
                token(&COEFF_TOKEN[CHROMA_DC_TABLE]),
                fixed,
                token(&COEFF_TOKEN_CHROMA_DC_422),
            ],
            total_zeros: TOTAL_ZEROS
                .iter()
                .map(|codes| simple(codes))
                .chain(TOTAL_ZEROS_CHROMA_DC.iter().map(|codes| simple(codes)))
                .chain(TOTAL_ZEROS_CHROMA_DC_422.iter().map(|codes| simple(codes)))
                .collect(),
            run_before: std::iter::once(VlcTable::new([]))
                .chain(RUN_BEFORE.iter().map(|codes| simple(codes)))
                .collect(),
        }
    }
}

/// The CAVLC syntax decoder of one slice.
/// `T`: the decoder's sample type, unused but giving each instance its own
/// copy of the methods (as `CabacSyntax`).
pub(super) struct CavlcSyntax<'a, 't, T = u8> {
    pub reader: Reader<'a>,
    tables: &'t CavlcTables,
    /// `ChromaArrayType` of the slice.
    chroma: ChromaArray,
    sample: PhantomData<T>,
}

impl<'a, 't, T> CavlcSyntax<'a, 't, T> {
    pub fn new(reader: Reader<'a>, tables: &'t CavlcTables, chroma: ChromaArray) -> Self {
        Self {
            reader,
            tables,
            chroma,
            sample: PhantomData,
        }
    }

    /// `mb_field_decoding_flag` (MBAFF frames).
    pub fn mb_field_decoding_flag(&mut self) -> Result<bool> {
        self.reader.flag()
    }

    /// `residual_block_cavlc()` of up to `max_coeffs` coefficients with
    /// context `nc` (-1, -2: 4:2:0, 4:2:2 chroma DC); returns `TotalCoeff`.
    ///
    /// The block is parsed from 32-bit peeks with unchecked consumption and
    /// one end-of-data check (as openh264 parses a block from a local bit
    /// cache): every code is one table lookup, the trailing ones are read
    /// together, and the only data-dependent loops are over the coefficients.
    fn residual(&mut self, nc: i32, max_coeffs: usize, out: &mut Coeffs) -> Result<u8> {
        out.count = 0;
        let r = &mut self.reader;
        let table = NC_TABLE[(nc.min(FLC_NC) + 2) as usize];
        let (symbol, length) = self.tables.coeff_token[table]
            .lookup(r.peek32())
            .ok_or(DecodeError::Malformed("coeff_token"))?;
        r.consume(length);
        let total = usize::from(symbol >> TRAILING_ONES_BITS);
        let trailing_ones = usize::from(symbol & 3);
        if total > max_coeffs || trailing_ones > total {
            return Err(DecodeError::Malformed("coeff_token"));
        }
        if total == 0 {
            r.check_end()?;
            return Ok(0);
        }
        let mut levels = [0i32; BLOCK_COEFFS];
        Self::levels(r, total, trailing_ones, &mut levels)?;
        let mut zeros_left = 0;
        if total < max_coeffs {
            let base = match max_coeffs {
                CHROMA_DC_420 => TOTAL_ZEROS_CHROMA_DC_BASE,
                CHROMA_DC_422 => TOTAL_ZEROS_CHROMA_DC_422_BASE,
                _ => 0,
            };
            let (zeros, length) = self.tables.total_zeros[base + total - 1]
                .lookup(r.peek32())
                .ok_or(DecodeError::Malformed("total_zeros"))?;
            r.consume(length);
            zeros_left = usize::from(zeros);
            if zeros_left > max_coeffs - total {
                return Err(DecodeError::Malformed("total_zeros"));
            }
        }
        // Coefficients from the highest frequency down, each followed by
        // its `run_before` (§9.2.3): the zero-length code once no zeros
        // are left, so there is no branch on it.
        let mut position = total + zeros_left - 1;
        for &level in &levels[..total - 1] {
            out.push(position, level);
            let table = &self.tables.run_before[zeros_left.min(RUN_BEFORE_TABLES)];
            let (run, length) = table
                .lookup(r.peek32())
                .ok_or(DecodeError::Malformed("run_before"))?;
            r.consume(length);
            let run = usize::from(run);
            if run > zeros_left {
                return Err(DecodeError::Malformed("run_before"));
            }
            zeros_left -= run;
            position -= run + 1;
        }
        out.push(position, levels[total - 1]);
        r.check_end()?;
        Ok(total as u8)
    }

    /// The `total` levels, highest frequency first (§9.2.2).
    #[inline]
    fn levels(
        r: &mut Reader<'_>,
        total: usize,
        trailing_ones: usize,
        levels: &mut [i32; BLOCK_COEFFS],
    ) -> Result<()> {
        // `trailing_ones_sign_flag`s, all at once: 1 - 2 * flag.
        let signs = r.peek32();
        for (i, level) in levels.iter_mut().take(MAX_TRAILING_ONES).enumerate() {
            *level = 1 - ((signs >> (30 - i)) & 2) as i32;
        }
        r.consume(trailing_ones as u32);
        let mut suffix_length = u32::from(total > 10 && trailing_ones < MAX_TRAILING_ONES);
        // The first level after fewer than 3 trailing ones cannot be +-1, so
        // its code is offset by 2 (§9.2.2.1).
        let mut first_offset = if trailing_ones < MAX_TRAILING_ONES {
            2
        } else {
            0
        };
        for level in &mut levels[trailing_ones..total] {
            let word = r.peek32();
            let prefix = word.leading_zeros();
            let code = if prefix < LEVEL_PREFIX_ESCAPE {
                let suffix_size = if prefix == LEVEL_PREFIX_14 && suffix_length == 0 {
                    LEVEL_PREFIX_14_SUFFIX
                } else {
                    suffix_length
                };
                // The suffix follows the prefix's one; `>> 1 >> (31 - n)`
                // is a shift by `32 - n` that stays defined for `n == 0`.
                let suffix = (word << prefix << 1) >> 1 >> (31 - suffix_size);
                r.consume(prefix + 1 + suffix_size);
                (prefix << suffix_length) + suffix
            } else {
                Self::escape_level_code(r, prefix, suffix_length)?
            };
            let code = code + first_offset;
            first_offset = 0;
            // Even codes are positive, odd ones negative.
            let magnitude = ((code >> 1) + 1) as i32;
            let value = if code & 1 == 0 { magnitude } else { -magnitude };
            *level = value;
            suffix_length = suffix_length.max(1);
            let grows = value.unsigned_abs() > (3 << (suffix_length - 1))
                && suffix_length < MAX_SUFFIX_LENGTH;
            suffix_length += u32::from(grows);
        }
        Ok(())
    }

    /// `levelCode` of a `level_prefix` of 15 or more (§9.2.2.1).
    #[cold]
    fn escape_level_code(r: &mut Reader<'_>, prefix: u32, suffix_length: u32) -> Result<u32> {
        if prefix > MAX_LEVEL_PREFIX {
            return Err(DecodeError::Malformed("level_prefix"));
        }
        r.consume(prefix + 1);
        let suffix_size = prefix - 3;
        let mut code = (LEVEL_PREFIX_ESCAPE << suffix_length) + r.peek(suffix_size);
        r.consume(suffix_size);
        if suffix_length == 0 {
            code += 15;
        }
        if prefix >= 16 {
            code += (1 << (prefix - 3)) - 4096;
        }
        Ok(code)
    }
}

/// One `residual_block_cavlc()` of `max_coeffs` coefficients with context
/// `nc` read from `bytes`, as levels in scan order: the encoder's tests
/// check its CAVLC writer against this parser.
#[cfg(test)]
pub(crate) fn block_for_tests(bytes: &[u8], nc: i32, max_coeffs: usize) -> Vec<i32> {
    let tables = CavlcTables::new();
    let mut syntax = CavlcSyntax::<u8>::new(Reader::new(bytes), &tables, ChromaArray::Yuv420);
    let mut coeffs = Coeffs::new();
    syntax
        .residual(nc, max_coeffs, &mut coeffs)
        .expect("a well-formed block");
    let mut levels = vec![0; max_coeffs];
    for (scan, level) in coeffs.iter() {
        levels[scan] = level;
    }
    levels
}

/// The slice-level elements of a CAVLC `slice_data()` (§7.3.4) beside the
/// macroblock layer: `mb_skip_run` and the end of the slice data.
pub(super) trait CavlcSlice: MbSyntax {
    fn mb_skip_run(&mut self) -> Result<u32>;
    /// `more_rbsp_data()`.
    fn more_rbsp_data(&self) -> bool;
    /// Check, at the end of the slice data, that every partition's
    /// syntax ended at its `rbsp_stop_one_bit`.
    fn rbsp_end(&self) -> Result<()>;
}

impl<T> CavlcSlice for CavlcSyntax<'_, '_, T> {
    #[inline]
    fn mb_skip_run(&mut self) -> Result<u32> {
        self.reader.ue()
    }

    #[inline]
    fn more_rbsp_data(&self) -> bool {
        self.reader.more_rbsp_data()
    }
    fn rbsp_end(&self) -> Result<()> {
        self.reader.rbsp_end()
    }
}

/// `nC` of the luma-like 4x4 block (`x4`, `y4`) of component `PLANE` of
/// `cur` (luma, or Cb and Cr in 4:4:4: their own blocks' counts, §9.2.1).
fn luma_nc<const PLANE: usize>(nb: &Neighbours<'_>, cur: &MbState, x4: usize, y4: usize) -> i32 {
    let count = |n: Option<(&MbState, usize, usize)>| {
        n.map(|(m, x, y)| m.plane_total_coeff(PLANE)[y * 4 + x])
    };
    predicted_nc(count(nb.left(cur, x4, y4)), count(nb.above(cur, x4, y4)))
}

impl<T> MbSyntax for CavlcSyntax<'_, '_, T> {
    #[cfg(feature = "analysis")]
    fn bits_consumed(&self) -> usize {
        self.reader.position()
    }

    fn mb_type(&mut self, slice: SliceType, _nb: &Neighbours<'_>) -> Result<u32> {
        let max = match slice {
            SliceType::I => MAX_MB_TYPE_I,
            SliceType::Si => MAX_MB_TYPE_SI,
            SliceType::P => MAX_MB_TYPE_P,
            SliceType::B => MAX_MB_TYPE_B,
        };
        self.reader.ue_max(max, "mb_type")
    }

    fn sub_mb_type(&mut self, slice: SliceType) -> Result<u8> {
        let max = if slice == SliceType::B {
            MAX_SUB_MB_TYPE_B
        } else {
            MAX_SUB_MB_TYPE_P
        };
        Ok(self.reader.ue_max(max, "sub_mb_type")? as u8)
    }

    fn transform_size_8x8_flag(&mut self, _nb: &Neighbours<'_>) -> Result<bool> {
        self.reader.flag()
    }

    fn intra_pred_mode(&mut self) -> Result<Option<u8>> {
        if self.reader.flag()? {
            return Ok(None);
        }
        Ok(Some(self.reader.bits(REM_INTRA_PRED_MODE_BITS)? as u8))
    }

    fn intra_chroma_pred_mode(&mut self, _nb: &Neighbours<'_>) -> Result<u8> {
        Ok(self
            .reader
            .ue_max(MAX_CHROMA_PRED_MODE, "intra_chroma_pred_mode")? as u8)
    }

    fn ref_idx(
        &mut self,
        _nb: &Neighbours<'_>,
        _cur: &MbState,
        _list: usize,
        _x4: usize,
        _y4: usize,
        num_ref_idx_active: usize,
    ) -> Result<u8> {
        Ok(self.reader.te(num_ref_idx_active as u32 - 1)? as u8)
    }

    fn mvd(
        &mut self,
        _nb: &Neighbours<'_>,
        _cur: &MbState,
        _list: usize,
        _x4: usize,
        _y4: usize,
    ) -> Result<[i32; 2]> {
        let mut mvd = [0; 2];
        for value in &mut mvd {
            *value = self.reader.se_range(-MAX_ABS_MVD, MAX_ABS_MVD, "mvd")?;
        }
        Ok(mvd)
    }

    fn coded_block_pattern(&mut self, _nb: &Neighbours<'_>, cur: &MbState) -> Result<u8> {
        let column = usize::from(!cur.is_intra());
        let code = self.reader.ue()? as usize;
        // Table 9-4: one column pair for `ChromaArrayType` 1 or 2, one for 0
        // or 3 (luma bits only).
        let table: &[u8] = if self.chroma.has_chroma_blocks() {
            &CODED_BLOCK_PATTERN_420[column]
        } else {
            &CODED_BLOCK_PATTERN_400[column]
        };
        table
            .get(code)
            .copied()
            .ok_or(DecodeError::Malformed("coded_block_pattern"))
    }

    fn mb_qp_delta(&mut self) -> Result<i32> {
        self.reader
            .se_range(MIN_QP_DELTA, MAX_QP_DELTA, "mb_qp_delta")
    }

    fn luma_dc<const PLANE: usize>(
        &mut self,
        nb: &Neighbours<'_>,
        cur: &mut MbState,
        out: &mut Coeffs,
    ) -> Result<()> {
        let nc = luma_nc::<PLANE>(nb, cur, 0, 0);
        self.residual(nc, BLOCK_COEFFS, out)?;
        Ok(())
    }

    fn block_4x4<const PLANE: usize>(
        &mut self,
        nb: &Neighbours<'_>,
        cur: &mut MbState,
        block: Block4x4,
        out: &mut Coeffs,
    ) -> Result<()> {
        match block {
            Block4x4::LumaAc(x, y) | Block4x4::Luma(x, y) => {
                let max = if matches!(block, Block4x4::LumaAc(..)) {
                    AC_COEFFS
                } else {
                    BLOCK_COEFFS
                };
                let nc = luma_nc::<PLANE>(nb, cur, x, y);
                cur.plane_total_coeff_mut(PLANE)[y * 4 + x] = self.residual(nc, max, out)?;
            }
            Block4x4::ChromaAc(comp, b) => {
                // Two blocks per row, 2 (4:2:0) or 4 (4:2:2) rows (§6.4.11.5).
                let (x, y) = (b % 2, b / 2);
                let last_row = self.chroma.chroma_blocks() / 2 - 1;
                let count = |m: &MbState, x: usize, y: usize| m.chroma_total_coeff[comp][y * 2 + x];
                let left = if x > 0 {
                    Some(count(cur, 0, y))
                } else {
                    nb.left_row_chroma(y).map(|(m, row)| count(m, 1, row))
                };
                let above = if y > 0 {
                    Some(count(cur, x, y - 1))
                } else {
                    nb.b.map(|m| count(m, x, last_row))
                };
                cur.chroma_total_coeff[comp][b] =
                    self.residual(predicted_nc(left, above), AC_COEFFS, out)?;
            }
        }
        Ok(())
    }

    fn luma_8x8<const PLANE: usize>(
        &mut self,
        nb: &Neighbours<'_>,
        cur: &mut MbState,
        b8: usize,
        out: &mut Coeffs,
    ) -> Result<()> {
        // Four interleaved 4x4 parses: coefficient k of part i is 8x8 scan
        // position 4k + i (§7.3.5.3.2).
        let mut part = Coeffs::new();
        let mut combined = Coeffs::new();
        for i in 0..4 {
            let (x, y) = ((b8 % 2) * 2 + i % 2, (b8 / 2) * 2 + i / 2);
            let nc = luma_nc::<PLANE>(nb, cur, x, y);
            cur.plane_total_coeff_mut(PLANE)[y * 4 + x] =
                self.residual(nc, BLOCK_COEFFS, &mut part)?;
            for (scan, level) in part.iter() {
                combined.push(4 * scan + i, level);
            }
        }
        *out = combined;
        Ok(())
    }

    fn chroma_dc(
        &mut self,
        _nb: &Neighbours<'_>,
        _cur: &mut MbState,
        _comp: usize,
        out: &mut Coeffs,
    ) -> Result<()> {
        let (nc, coefficients) = if self.chroma == ChromaArray::Yuv422 {
            (NC_CHROMA_DC_422, CHROMA_DC_422)
        } else {
            (NC_CHROMA_DC_420, CHROMA_DC_420)
        };
        self.residual(nc, coefficients, out)?;
        Ok(())
    }

    fn pcm_samples(&mut self, out: &mut [u16], bits: [u32; 2]) -> Result<()> {
        self.reader.align(false)?;
        read_pcm(&mut self.reader, out, bits)
    }
}

/// `pcm_sample_luma` (`bits[0]` bits each, the first
/// [`PCM_LUMA_SAMPLES`]) and `pcm_sample_chroma` (`bits[1]`) into `out`.
pub(super) fn read_pcm(r: &mut Reader<'_>, out: &mut [u16], bits: [u32; 2]) -> Result<()> {
    for (i, sample) in out.iter_mut().enumerate() {
        *sample = r.bits(bits[usize::from(i >= PCM_LUMA_SAMPLES)])? as u16;
    }
    Ok(())
}
