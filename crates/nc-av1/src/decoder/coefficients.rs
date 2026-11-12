//! Coefficient syntax of one transform block (AV1 §5.11.39 `coeffs()`,
//! contexts §8.3.2) for every transform size and type: the all-zero flag,
//! the luma transform type (§5.11.47), the end of block, levels in reverse
//! scan order with the context of their transform class, signs and Golomb
//! remainders, dequantised (§7.12.3) straight into the coefficient buffer.
//!
//! Follows libaom `av1/decoder/decodetxb.c` and `av1/common/txb_common.h`
//! (BSD-2-Clause, Copyright (c) 2016, Alliance for Open Media; see
//! `THIRD_PARTY.md`): levels are kept in its padded column-major map, and
//! coefficients in its column-major layout (`col * coded_height + row`),
//! which the inverse transforms take.
use super::transform::{TX_SIZE_CONTEXTS, TxClass, TxSet, TxSize};
use crate::cdf::ResetCounters;
use crate::coeff::{PlaneType, TxbContext};
use crate::decoder_range::{Cdf, DecoderDefaults, SymbolReader};
use crate::tables::{
    COEFF_BASE_CDF, COEFF_BASE_EOB_CDF, COEFF_BR_CDF, DC_SIGN_CDF, DEFAULT_SCAN_4X4,
    DEFAULT_SCAN_4X8, DEFAULT_SCAN_4X16, DEFAULT_SCAN_8X4, DEFAULT_SCAN_8X8, DEFAULT_SCAN_8X16,
    DEFAULT_SCAN_8X32, DEFAULT_SCAN_16X4, DEFAULT_SCAN_16X8, DEFAULT_SCAN_16X16,
    DEFAULT_SCAN_16X32, DEFAULT_SCAN_32X8, DEFAULT_SCAN_32X16, DEFAULT_SCAN_32X32, EOB_EXTRA_CDF,
    EOB_PT_16_CDF, EOB_PT_32_CDF, EOB_PT_64_CDF, EOB_PT_128_CDF, EOB_PT_256_CDF, EOB_PT_512_CDF,
    EOB_PT_1024_CDF, INTER_EXT_TX_CDF, INTRA_EXT_TX_CDF, INTRA_MODES, NZ_MAP_CTX_OFFSET_4X4,
    NZ_MAP_CTX_OFFSET_4X8, NZ_MAP_CTX_OFFSET_4X16, NZ_MAP_CTX_OFFSET_8X8, NZ_MAP_CTX_OFFSET_8X16,
    NZ_MAP_CTX_OFFSET_8X32, NZ_MAP_CTX_OFFSET_16X4, NZ_MAP_CTX_OFFSET_16X16,
    NZ_MAP_CTX_OFFSET_16X32, NZ_MAP_CTX_OFFSET_32X8, NZ_MAP_CTX_OFFSET_32X16,
    NZ_MAP_CTX_OFFSET_32X32, NZ_MAP_CTX_OFFSET_32X64, NZ_MAP_CTX_OFFSET_64X32, TXB_SKIP_CDF,
};
use nc_common::decode::DecodeError;
use nc_dsp::Av1TxType;

/// Levels coded by `coeff_base` / `coeff_base_eob` (`NUM_BASE_LEVELS`).
const NUM_BASE_LEVELS: u8 = 2;
/// Levels `coeff_br` adds at most (`COEFF_BASE_RANGE`).
const COEFF_BASE_RANGE: u8 = 12;
/// Symbols per `coeff_br` (`BR_CDF_SIZE`).
const BR_CDF_SIZE: usize = 4;
/// Levels from which a Golomb remainder follows (`MAX_BASE_BR_RANGE`).
const MAX_BASE_BR_RANGE: u8 = NUM_BASE_LEVELS + COEFF_BASE_RANGE + 1;
/// Longest Golomb prefix (libaom rejects longer codes).
const MAX_GOLOMB_LENGTH: u32 = 20;
/// Start of each `eob_pt` group and the extra bits after it.
const EOB_GROUP_START: [usize; 12] = [0, 1, 2, 3, 5, 9, 17, 33, 65, 129, 257, 513];
const EOB_OFFSET_BITS: [u32; 12] = [0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9];
/// `eob_pt` values below which no `eob_extra` is coded.
const EOB_EXTRA_FIRST: usize = 3;
/// Rows/columns of zero padding past the coded area: the farthest
/// neighbour a context reads (libaom `TX_PAD_HOR`, 4 for the 1-D classes).
const PAD: usize = 4;
/// Padded map entries of the largest coded area (32x32).
const MAP_SIZE: usize = (32 + PAD) * (32 + PAD);
/// `coeff_base` contexts of the 1-D classes start after the 2-D ones
/// (`SIG_COEF_CONTEXTS_2D`), in three groups of five by distance.
const CONTEXTS_2D: usize = 26;
const CONTEXT_GROUP: usize = 5;
/// The neighbour magnitude each `coeff_base` context counts saturates here.
const BASE_NEIGHBOUR_MAX: u8 = 3;
/// A level map entry packs the level (at most 15, bits 0-5) and the level
/// saturated at [`BASE_NEIGHBOUR_MAX`] (bits 6-7), so one sum of entries
/// gives both context magnitudes (dav1d's level byte): the saturated sum
/// in units of 64 and the plain sum below them.
const SATURATED_SHIFT: u32 = 6;
const PLAIN_MASK: u32 = (1 << SATURATED_SHIFT) - 1;
/// `coeff_base` context from a packed sum `m` of its five neighbours:
/// `min((sat + 1) >> 1, 4)` is `(m + 64) >> 7`, or 4 above 512. Exact
/// because a sum of at most 512 has at most two neighbours above 3 (sat
/// at most 7), so its plain part stays below 64 and cannot carry.
const BASE_SUM_SATURATED: u32 = 8 << SATURATED_SHIFT;
const BASE_SUM_ROUND: u32 = 1 << SATURATED_SHIFT;
const BASE_SUM_SHIFT: u32 = SATURATED_SHIFT + 1;
/// `coeff_base` / `coeff_br` magnitude-term caps.
const BASE_MAG_MAX: usize = 4;
const BR_MAG_MAX: usize = 6;
/// `coeff_br` context groups: DC, the low-frequency corner, the rest.
const BR_LOW_GROUP: usize = 7;
const BR_HIGH_GROUP: usize = 14;
/// Coefficient magnitudes keep 20 bits and dequantised values 24 before
/// the shift (§7.12.3; libaom masks the same).
const LEVEL_MASK: u32 = 0xf_ffff;
const DEQUANT_MASK: u64 = 0xff_ffff;
/// Dequantised coefficients clamp to `BitDepth + 8` bits.
const COEFF_MIN: i32 = -(1 << 15);
const COEFF_MAX: i32 = (1 << 15) - 1;
/// The entropy context a block leaves: the level sum saturates at 3 bits,
/// the DC sign category above it (libaom `COEFF_CONTEXT_MASK`, `set_dc_sign`).
const CONTEXT_LEVEL_MAX: u32 = 7;
const DC_SIGN_SHIFT: u32 = 3;
const DC_NEGATIVE: u8 = 1 << DC_SIGN_SHIFT;
const DC_POSITIVE: u8 = 2 << DC_SIGN_SHIFT;

/// CDF array shapes (libaom `entropy.h`).
const PLANE_TYPES: usize = 2;
const TXB_SKIP_CONTEXTS: usize = 13;
const EOB_MULTI_CONTEXTS: usize = 2;
const EOB_COEF_CONTEXTS: usize = 9;
const SIG_COEF_CONTEXTS_EOB: usize = 4;
const SIG_COEF_CONTEXTS: usize = 42;
const LEVEL_CONTEXTS: usize = 21;
const DC_SIGN_CONTEXTS: usize = 3;
const TX_TYPES: usize = 16;
const EXT_TX_SIZES: usize = 4;
const EXT_TX_SETS_INTRA: usize = 3;
const EXT_TX_SETS_INTER: usize = 4;
/// `coeff_br` CDFs stop at the 32x32 context (libaom `AOMMIN(txs_ctx,
/// TX_32X32)`).
const BR_SIZE_CONTEXTS: usize = 4;

/// The transform-type and coefficient CDFs of a tile.
#[derive(Debug, Clone)]
pub(crate) struct CoefficientCdfs {
    intra_tx_type: [[[Cdf<TX_TYPES>; INTRA_MODES]; EXT_TX_SIZES]; EXT_TX_SETS_INTRA],
    inter_tx_type: [[Cdf<TX_TYPES>; EXT_TX_SIZES]; EXT_TX_SETS_INTER],
    txb_skip: [[Cdf<2>; TXB_SKIP_CONTEXTS]; TX_SIZE_CONTEXTS],
    eob_pt_16: [[Cdf<5>; EOB_MULTI_CONTEXTS]; PLANE_TYPES],
    eob_pt_32: [[Cdf<6>; EOB_MULTI_CONTEXTS]; PLANE_TYPES],
    eob_pt_64: [[Cdf<7>; EOB_MULTI_CONTEXTS]; PLANE_TYPES],
    eob_pt_128: [[Cdf<8>; EOB_MULTI_CONTEXTS]; PLANE_TYPES],
    eob_pt_256: [[Cdf<9>; EOB_MULTI_CONTEXTS]; PLANE_TYPES],
    eob_pt_512: [[Cdf<10>; EOB_MULTI_CONTEXTS]; PLANE_TYPES],
    eob_pt_1024: [[Cdf<11>; EOB_MULTI_CONTEXTS]; PLANE_TYPES],
    eob_extra: [[[Cdf<2>; EOB_COEF_CONTEXTS]; PLANE_TYPES]; TX_SIZE_CONTEXTS],
    base_eob: [[[Cdf<3>; SIG_COEF_CONTEXTS_EOB]; PLANE_TYPES]; TX_SIZE_CONTEXTS],
    base: [[[Cdf<4>; SIG_COEF_CONTEXTS]; PLANE_TYPES]; TX_SIZE_CONTEXTS],
    br: [[[Cdf<BR_CDF_SIZE>; LEVEL_CONTEXTS]; PLANE_TYPES]; BR_SIZE_CONTEXTS],
    dc_sign: [[Cdf<2>; DC_SIGN_CONTEXTS]; PLANE_TYPES],
}

impl CoefficientCdfs {
    /// The defaults for coefficient CDF set `q_ctx` (§7.20
    /// `init_coeff_cdfs`; the transform-type CDFs do not depend on it).
    pub(crate) fn new(q_ctx: usize) -> Self {
        let br = COEFF_BR_CDF[q_ctx].cdfs();
        Self {
            intra_tx_type: INTRA_EXT_TX_CDF.cdfs(),
            inter_tx_type: INTER_EXT_TX_CDF.cdfs(),
            txb_skip: TXB_SKIP_CDF[q_ctx].cdfs(),
            eob_pt_16: EOB_PT_16_CDF[q_ctx].cdfs(),
            eob_pt_32: EOB_PT_32_CDF[q_ctx].cdfs(),
            eob_pt_64: EOB_PT_64_CDF[q_ctx].cdfs(),
            eob_pt_128: EOB_PT_128_CDF[q_ctx].cdfs(),
            eob_pt_256: EOB_PT_256_CDF[q_ctx].cdfs(),
            eob_pt_512: EOB_PT_512_CDF[q_ctx].cdfs(),
            eob_pt_1024: EOB_PT_1024_CDF[q_ctx].cdfs(),
            eob_extra: EOB_EXTRA_CDF[q_ctx].cdfs(),
            base_eob: COEFF_BASE_EOB_CDF[q_ctx].cdfs(),
            base: COEFF_BASE_CDF[q_ctx].cdfs(),
            br: std::array::from_fn(|i| br[i]),
            dc_sign: DC_SIGN_CDF[q_ctx].cdfs(),
        }
    }
}

impl ResetCounters for CoefficientCdfs {
    fn reset_counters(&mut self) {
        self.intra_tx_type.reset_counters();
        self.inter_tx_type.reset_counters();
        self.txb_skip.reset_counters();
        self.eob_pt_16.reset_counters();
        self.eob_pt_32.reset_counters();
        self.eob_pt_64.reset_counters();
        self.eob_pt_128.reset_counters();
        self.eob_pt_256.reset_counters();
        self.eob_pt_512.reset_counters();
        self.eob_pt_1024.reset_counters();
        self.eob_extra.reset_counters();
        self.base_eob.reset_counters();
        self.base.reset_counters();
        self.br.reset_counters();
        self.dc_sign.reset_counters();
    }
}

/// How a transform block's type is found.
#[derive(Debug, Clone, Copy)]
pub(crate) enum TxTypeSource {
    /// Luma with a coded type (§5.11.47): the set, and the intra direction
    /// (`intraDir`) whose CDF codes it, or `None` for an inter block.
    Coded {
        set: TxSet,
        intra_dir: Option<usize>,
    },
    /// Known without syntax (chroma, a one-type set, `qindex` 0).
    Known(Av1TxType),
}

/// Dequantiser steps of one plane (§7.12.2 `dc_q`, `ac_q`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Steps {
    pub dc: i32,
    pub ac: i32,
}

/// What a transform block's coefficients decoded to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Coded {
    /// End of block: 0 when nothing is coded.
    pub eob: usize,
    /// The transform type (`DCT_DCT` when nothing is coded).
    pub kind: Av1TxType,
    /// The entropy context the block leaves its neighbours.
    pub context: u8,
}

impl Coded {
    pub(crate) const NONE: Self = Self {
        eob: 0,
        kind: Av1TxType::DctDct,
        context: 0,
    };
}

/// Neighbour magnitudes, saturated at [`MAX_BASE_BR_RANGE`] and packed with
/// their [`BASE_NEIGHBOUR_MAX`]-saturated value ([`LevelMap::entry`]), in
/// libaom's padded column-major layout: each column of `coded_height` levels is
/// followed by [`PAD`] zero rows, and [`PAD`] zero columns follow the
/// block, so every neighbour a context reads is inside the map.
struct LevelMap {
    levels: [u8; MAP_SIZE],
}

/// A coefficient whose level pass found it nonzero.
#[derive(Clone, Copy, Default)]
struct Nonzero {
    /// Storage position.
    pos: u16,
    /// Its base and range level (at most [`MAX_BASE_BR_RANGE`]).
    level: u8,
}

/// Coefficient scratch of the decoder, reused for every transform block.
pub(crate) struct CoefficientBuffer {
    map: LevelMap,
    /// The nonzero coefficients of the block, in reverse scan order (the
    /// order the level pass reads them), so the sign pass and
    /// [`CoefficientBuffer::clear`] visit only those instead of testing
    /// every position up to the end of block (a branch the data decides).
    nonzero: [Nonzero; MAX_CODED],
    nonzero_count: usize,
    /// Dequantised coefficients of the block being decoded; all zero
    /// between blocks ([`CoefficientBuffer::clear`]).
    pub coefficients: [i32; MAX_CODED],
}

/// Coefficients of the largest coded area (32x32).
const MAX_CODED: usize = 1024;

impl CoefficientBuffer {
    pub(crate) fn new() -> Box<Self> {
        Box::new(Self {
            map: LevelMap {
                levels: [0; MAP_SIZE],
            },
            nonzero: [Nonzero::default(); MAX_CODED],
            nonzero_count: 0,
            coefficients: [0; MAX_CODED],
        })
    }
    /// Zero what the last block wrote, so the buffer is clear for the
    /// next: only its nonzero positions, not the whole area.
    pub(crate) fn clear(&mut self) {
        for coefficient in &self.nonzero[..self.nonzero_count] {
            self.coefficients[usize::from(coefficient.pos)] = 0;
        }
        self.nonzero_count = 0;
    }
}

/// A scan order (libaom `av1_scan_orders`): the storage position of
/// each scan index. Readers are generic over it, so the 2-D table walk
/// and the 1-D raster orders each get their own loop.
trait ScanOrder: Copy {
    fn position(self, c: usize) -> usize;
}

/// The 2-D classes' diagonal scan tables.
impl ScanOrder for &'static [u16] {
    #[inline]
    fn position(self, c: usize) -> usize {
        usize::from(self[c])
    }
}

/// Raster scans of the 1-D classes.
#[derive(Clone, Copy)]
enum Raster {
    /// Column by column (`H_*` types): positions in storage order.
    Columns,
    /// Row by row (`V_*` types) over a `1 << width_log2`-wide block of
    /// `1 << height_log2` rows.
    Rows { width_log2: u8, height_log2: u8 },
}

impl Raster {
    fn new(tx: TxSize, class: TxClass) -> Self {
        if class == TxClass::Horizontal {
            Self::Columns
        } else {
            Self::Rows {
                width_log2: tx.coded_width_log2(),
                height_log2: tx.coded_height_log2(),
            }
        }
    }
}

impl ScanOrder for Raster {
    #[inline]
    fn position(self, c: usize) -> usize {
        match self {
            Self::Columns => c,
            Self::Rows {
                width_log2,
                height_log2,
            } => ((c & ((1 << width_log2) - 1)) << height_log2) | (c >> width_log2),
        }
    }
}

/// libaom's 2-D scan of each coded size.
fn default_scan(tx: TxSize) -> &'static [u16] {
    match (tx.coded_width_log2(), tx.coded_height_log2()) {
        (2, 2) => &DEFAULT_SCAN_4X4,
        (3, 3) => &DEFAULT_SCAN_8X8,
        (4, 4) => &DEFAULT_SCAN_16X16,
        (2, 3) => &DEFAULT_SCAN_4X8,
        (3, 2) => &DEFAULT_SCAN_8X4,
        (3, 4) => &DEFAULT_SCAN_8X16,
        (4, 3) => &DEFAULT_SCAN_16X8,
        (4, 5) => &DEFAULT_SCAN_16X32,
        (5, 4) => &DEFAULT_SCAN_32X16,
        (2, 4) => &DEFAULT_SCAN_4X16,
        (4, 2) => &DEFAULT_SCAN_16X4,
        (3, 5) => &DEFAULT_SCAN_8X32,
        (5, 3) => &DEFAULT_SCAN_32X8,
        _ => &DEFAULT_SCAN_32X32,
    }
}

/// libaom `av1_nz_map_ctx_offset[tx_size]`, which shares tables between
/// sizes of equal coded height.
fn nz_map_offsets(tx: TxSize) -> &'static [u8] {
    match (tx.width_log2(), tx.height_log2()) {
        (2, 2) => &NZ_MAP_CTX_OFFSET_4X4,
        (3, 3) => &NZ_MAP_CTX_OFFSET_8X8,
        (4, 4) => &NZ_MAP_CTX_OFFSET_16X16,
        (5, 5) | (6, 6) => &NZ_MAP_CTX_OFFSET_32X32,
        (2, 3) => &NZ_MAP_CTX_OFFSET_4X8,
        (3 | 4, 2) => &NZ_MAP_CTX_OFFSET_16X4,
        (3, 4) => &NZ_MAP_CTX_OFFSET_8X16,
        (4 | 5, 3) => &NZ_MAP_CTX_OFFSET_32X8,
        (4, 5) => &NZ_MAP_CTX_OFFSET_16X32,
        (5 | 6, 4) => &NZ_MAP_CTX_OFFSET_32X16,
        (4 | 5, 6) => &NZ_MAP_CTX_OFFSET_32X64,
        (6, 5) => &NZ_MAP_CTX_OFFSET_64X32,
        (2, 4) => &NZ_MAP_CTX_OFFSET_4X16,
        (3, 5) => &NZ_MAP_CTX_OFFSET_8X32,
        _ => unreachable!("not a transform size"),
    }
}

/// The geometry the level contexts of one block use.
#[derive(Clone, Copy)]
struct Shape {
    /// log2 of the coded height (libaom `bhl`).
    height_log2: u8,
    /// Map column stride: the coded height plus padding.
    stride: usize,
}

impl Shape {
    fn new(tx: TxSize) -> Self {
        let height_log2 = tx.coded_height_log2();
        Self {
            height_log2,
            stride: (1 << height_log2) + PAD,
        }
    }
    /// Map index of the coefficient at storage position `pos`.
    #[inline]
    fn padded(self, pos: usize) -> usize {
        pos + ((pos >> self.height_log2) * PAD)
    }
    /// Column and row of storage position `pos`.
    #[inline]
    fn column_row(self, pos: usize) -> (usize, usize) {
        let col = pos >> self.height_log2;
        (col, pos - (col << self.height_log2))
    }
}

impl LevelMap {
    /// The packed entry of a coefficient with level `level`.
    #[inline]
    fn entry(level: u8) -> u8 {
        level | level.min(BASE_NEIGHBOUR_MAX) << SATURATED_SHIFT
    }
    /// `coeff_base` context (libaom `get_lower_levels_ctx`) of the
    /// coefficient at padded map index `at` and storage position `pos`
    /// (not the last one), and the packed sum of the three neighbours the
    /// `coeff_br` context reads.
    #[inline]
    fn base_context<const CLASS: u8>(
        &self,
        shape: Shape,
        (at, pos): (usize, usize),
        offsets: &[u8],
    ) -> (usize, u32) {
        let s = shape.stride;
        let near = |offset: usize| u32::from(self.levels[at + offset]);
        let br_sum = near(1)
            + near(s)
            + match CLASS {
                CLASS_2D => near(s + 1),
                CLASS_VERTICAL => near(2),
                _ => near(2 * s),
            };
        let sum = br_sum
            + match CLASS {
                CLASS_2D => near(2 * s) + near(2),
                CLASS_VERTICAL => near(3) + near(4),
                _ => near(3 * s) + near(4 * s),
            };
        let ctx = if sum > BASE_SUM_SATURATED {
            BASE_MAG_MAX
        } else {
            ((sum + BASE_SUM_ROUND) >> BASE_SUM_SHIFT) as usize
        };
        let (col, row) = shape.column_row(pos);
        let ctx = match CLASS {
            CLASS_2D if pos == 0 => 0,
            CLASS_2D => ctx + usize::from(offsets[pos]),
            CLASS_VERTICAL => ctx + offset_1d(row),
            _ => ctx + offset_1d(col),
        };
        (ctx, br_sum)
    }
}

/// `coeff_br` context (libaom `get_br_ctx`) of the coefficient at storage
/// position `pos` from the packed sum of its three neighbours.
#[inline]
fn br_context<const CLASS: u8>(shape: Shape, pos: usize, br_sum: u32) -> usize {
    let mag = (br_sum & PLAIN_MASK) as usize;
    br_group::<CLASS>(shape, pos) + ((mag + 1) >> 1).min(BR_MAG_MAX)
}

/// The `coeff_br` context group of position `pos`: 0 for DC, then whether
/// it lies in the low-frequency corner (2-D) or first line (1-D classes).
#[inline]
fn br_group<const CLASS: u8>(shape: Shape, pos: usize) -> usize {
    if pos == 0 {
        return 0;
    }
    let (col, row) = shape.column_row(pos);
    let low = match CLASS {
        CLASS_2D => row < 2 && col < 2,
        CLASS_VERTICAL => row == 0,
        _ => col == 0,
    };
    if low { BR_LOW_GROUP } else { BR_HIGH_GROUP }
}

/// `nz_map_ctx_offset_1d`: the 1-D classes' context group by distance.
#[inline]
fn offset_1d(distance: usize) -> usize {
    CONTEXTS_2D + CONTEXT_GROUP * distance.min(2)
}

/// [`TxClass`] as a const parameter, so each class gets its own loop.
const CLASS_2D: u8 = 0;
const CLASS_HORIZONTAL: u8 = 1;
const CLASS_VERTICAL: u8 = 2;

/// One transform block to read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Request {
    pub tx: TxSize,
    pub plane: PlaneType,
    /// The contexts from the neighbouring blocks' entropy contexts.
    pub ctx: TxbContext,
    pub source: TxTypeSource,
    pub steps: Steps,
}

/// Read one transform block's coefficients (§5.11.39) into
/// `buffer.coefficients` (zero on entry, column-major over the coded
/// area), dequantised with the request's steps and `dqDenom`.
///
/// # Errors
/// Malformed entropy-coded data.
pub(crate) fn read(
    cdfs: &mut CoefficientCdfs,
    r: &mut SymbolReader<'_>,
    buffer: &mut CoefficientBuffer,
    request: Request,
) -> Result<Coded, DecodeError> {
    let Request {
        tx,
        plane,
        ctx,
        source,
        steps,
    } = request;
    let size_ctx = tx.context();
    let p = plane as usize;
    if r.boolean(&mut cdfs.txb_skip[size_ctx][ctx.skip]) {
        return Ok(Coded::NONE);
    }
    let kind = match source {
        TxTypeSource::Known(kind) => kind,
        TxTypeSource::Coded { set, intra_dir } => read_tx_type(cdfs, r, tx, set, intra_dir)?,
    };
    let class = TxClass::of(kind);
    let eob = read_eob(cdfs, r, tx, p, class);
    let block = Levels {
        tx,
        shape: Shape::new(tx),
        eob,
        p,
    };
    let context = match class {
        TxClass::TwoD => {
            block.read::<CLASS_2D, _>(cdfs, r, buffer, default_scan(tx), ctx, steps)?
        }
        TxClass::Horizontal => block.read::<CLASS_HORIZONTAL, _>(
            cdfs,
            r,
            buffer,
            Raster::new(tx, class),
            ctx,
            steps,
        )?,
        TxClass::Vertical => {
            block.read::<CLASS_VERTICAL, _>(cdfs, r, buffer, Raster::new(tx, class), ctx, steps)?
        }
    };
    Ok(Coded { eob, kind, context })
}

/// A transform block whose end of block is known: the rest of its syntax.
#[derive(Clone, Copy)]
struct Levels {
    tx: TxSize,
    shape: Shape,
    eob: usize,
    /// The plane type, as a CDF index.
    p: usize,
}

impl Levels {
    /// Levels in reverse scan order, then signs and remainders; returns
    /// the entropy context the block leaves.
    fn read<const CLASS: u8, S: ScanOrder>(
        self,
        cdfs: &mut CoefficientCdfs,
        r: &mut SymbolReader<'_>,
        buffer: &mut CoefficientBuffer,
        scan: S,
        ctx: TxbContext,
        steps: Steps,
    ) -> Result<u8, DecodeError> {
        let Self { tx, shape, eob, p } = self;
        let size_ctx = tx.context();
        let br_ctx = size_ctx.min(BR_SIZE_CONTEXTS - 1);
        let map = &mut buffer.map;
        if eob > 1 {
            let columns = 1 << tx.coded_width_log2();
            map.levels[..(columns + PAD) * shape.stride].fill(0);
        }
        // The last coefficient: its context depends on the scan index alone.
        let last = scan.position(eob - 1);
        let area = tx.coded_area();
        let eob_ctx = match eob - 1 {
            0 => 0,
            c if c <= area / 8 => 1,
            c if c <= area / 4 => 2,
            _ => 3,
        };
        let mut level = r.symbol(&mut cdfs.base_eob[size_ctx][p][eob_ctx], 3) as u8 + 1;
        if level > NUM_BASE_LEVELS {
            let group = br_group::<CLASS>(shape, last);
            level += read_br(r, &mut cdfs.br[br_ctx][p][group]);
        }
        map.levels[shape.padded(last)] = LevelMap::entry(level);
        let nonzero = &mut buffer.nonzero;
        nonzero[0] = Nonzero {
            pos: last as u16,
            level,
        };
        let mut count = 1;
        let base = &mut cdfs.base[size_ctx][p];
        let br = &mut cdfs.br[br_ctx][p];
        let offsets = nz_map_offsets(tx);
        for c in (0..eob - 1).rev() {
            let pos = scan.position(c);
            let at = shape.padded(pos);
            let (ctx, br_sum) = map.base_context::<CLASS>(shape, (at, pos), offsets);
            let mut level = r.symbol(&mut base[ctx], 4) as u8;
            if level > NUM_BASE_LEVELS {
                level += read_br(r, &mut br[br_context::<CLASS>(shape, pos, br_sum)]);
            }
            map.levels[at] = LevelMap::entry(level);
            // Written always, kept only when nonzero: no branch on the level.
            nonzero[count] = Nonzero {
                pos: pos as u16,
                level,
            };
            count += usize::from(level != 0);
        }
        buffer.nonzero_count = count;
        self.read_signs(cdfs, r, buffer, ctx, steps)
    }

    /// Signs and Golomb remainders of the nonzero coefficients in scan
    /// order, dequantising each; returns the entropy context the block
    /// leaves. Scan index 0 is always the DC coefficient (storage position
    /// 0), whose sign has its own CDF.
    fn read_signs(
        self,
        cdfs: &mut CoefficientCdfs,
        r: &mut SymbolReader<'_>,
        buffer: &mut CoefficientBuffer,
        ctx: TxbContext,
        steps: Steps,
    ) -> Result<u8, DecodeError> {
        let shift = self.tx.dequant_shift();
        let mut level_sum = 0;
        let mut dc_category = 0;
        let CoefficientBuffer {
            nonzero,
            nonzero_count,
            coefficients,
            ..
        } = buffer;
        let mut in_scan_order = nonzero[..*nonzero_count].iter().rev().peekable();
        if let Some(dc) = in_scan_order.next_if(|c| c.pos == 0) {
            let negative = r.boolean(&mut cdfs.dc_sign[self.p][ctx.dc_sign]);
            dc_category = if negative { DC_NEGATIVE } else { DC_POSITIVE };
            let level = full_level(r, dc.level)?;
            level_sum += level;
            coefficients[0] = dequantize(level, negative, steps.dc, shift);
        }
        for coefficient in in_scan_order {
            let negative = r.literal(1) != 0;
            let level = full_level(r, coefficient.level)?;
            level_sum += level;
            coefficients[usize::from(coefficient.pos)] =
                dequantize(level, negative, steps.ac, shift);
        }
        Ok(level_sum.min(CONTEXT_LEVEL_MAX) as u8 | dc_category)
    }
}

/// A coefficient's magnitude: its base and range level plus any Golomb
/// remainder, kept to 20 bits.
#[inline]
fn full_level(r: &mut SymbolReader<'_>, base: u8) -> Result<u32, DecodeError> {
    let mut level = u32::from(base);
    if base >= MAX_BASE_BR_RANGE {
        level += read_golomb(r)?;
    }
    Ok(level & LEVEL_MASK)
}

/// §7.12.3: the product wraps at 24 bits, is divided by `dqDenom` and
/// clamped to the coefficient range.
#[inline]
fn dequantize(level: u32, negative: bool, step: i32, shift: u32) -> i32 {
    let magnitude = (((u64::from(level) * step as u64) & DEQUANT_MASK) >> shift) as i32;
    let value = if negative { -magnitude } else { magnitude };
    value.clamp(COEFF_MIN, COEFF_MAX)
}

/// The `coeff_br` run: up to four symbols of up to 3 each.
#[inline]
fn read_br(r: &mut SymbolReader<'_>, cdf: &mut Cdf<BR_CDF_SIZE>) -> u8 {
    let mut extra = 0;
    for _ in 0..COEFF_BASE_RANGE / (BR_CDF_SIZE as u8 - 1) {
        let k = r.symbol(cdf, BR_CDF_SIZE) as u8;
        extra += k;
        if k < BR_CDF_SIZE as u8 - 1 {
            break;
        }
    }
    extra
}

/// A Golomb-coded remainder (§5.11.39 `read_golomb`).
fn read_golomb(r: &mut SymbolReader<'_>) -> Result<u32, DecodeError> {
    let mut zeros = 0;
    while r.literal(1) == 0 {
        zeros += 1;
        if zeros >= MAX_GOLOMB_LENGTH {
            return Err(DecodeError::Malformed("AV1 coefficient magnitude"));
        }
    }
    Ok((1u32 << zeros) + r.literal(zeros) - 1)
}

/// `eob_pt_*` and `eob_extra` (§5.11.39).
fn read_eob(
    cdfs: &mut CoefficientCdfs,
    r: &mut SymbolReader<'_>,
    tx: TxSize,
    p: usize,
    class: TxClass,
) -> usize {
    let m = usize::from(class != TxClass::TwoD);
    let point = 1 + match tx.eob_alphabet() {
        0 => r.symbol(&mut cdfs.eob_pt_16[p][m], 5),
        1 => r.symbol(&mut cdfs.eob_pt_32[p][m], 6),
        2 => r.symbol(&mut cdfs.eob_pt_64[p][m], 7),
        3 => r.symbol(&mut cdfs.eob_pt_128[p][m], 8),
        4 => r.symbol(&mut cdfs.eob_pt_256[p][m], 9),
        5 => r.symbol(&mut cdfs.eob_pt_512[p][m], 10),
        _ => r.symbol(&mut cdfs.eob_pt_1024[p][m], 11),
    };
    let bits = EOB_OFFSET_BITS[point];
    let mut extra = 0;
    if bits > 0 {
        let cdf = &mut cdfs.eob_extra[tx.context()][p][point - EOB_EXTRA_FIRST];
        extra = usize::from(r.boolean(cdf)) << (bits - 1);
        extra |= r.literal(bits - 1) as usize;
    }
    EOB_GROUP_START[point] + extra
}

/// `inter_tx_type` / `intra_tx_type` (§5.11.47).
fn read_tx_type(
    cdfs: &mut CoefficientCdfs,
    r: &mut SymbolReader<'_>,
    tx: TxSize,
    set: TxSet,
    intra_dir: Option<usize>,
) -> Result<Av1TxType, DecodeError> {
    let (index, size) = set
        .cdf_index(intra_dir.is_none(), tx)
        .ok_or(DecodeError::Malformed("AV1 transform set"))?;
    let cdf = match intra_dir {
        Some(dir) => &mut cdfs.intra_tx_type[index][size][dir],
        None => &mut cdfs.inter_tx_type[index][size],
    };
    Ok(set.kind(r.symbol(cdf, set.symbols())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coeff::{CoeffCdfs, end_of_block};
    use crate::range_coder::SymbolWriter;
    use crate::transform::TxSize as EncoderTxSize;

    /// The dequantised value of `level` at unit steps (§7.12.3).
    fn dequantized(level: i32, shift: u32) -> i32 {
        let magnitude =
            ((u64::from(level.unsigned_abs() & LEVEL_MASK) & DEQUANT_MASK) >> shift) as i32;
        (if level < 0 { -magnitude } else { magnitude }).clamp(COEFF_MIN, COEFF_MAX)
    }

    /// Whatever the encoder's square `DCT_DCT` coefficient writer codes,
    /// the decoder's general reader reads back, with the same adaptation.
    #[test]
    fn square_dct_blocks_round_trip_with_the_encoder() {
        let sizes = [
            EncoderTxSize::Tx4x4,
            EncoderTxSize::Tx8x8,
            EncoderTxSize::Tx16x16,
            EncoderTxSize::Tx32x32,
            EncoderTxSize::Tx64x64,
        ];
        for q in 0..4 {
            for encoder_tx in sizes {
                let tx = TxSize::new(encoder_tx.log2(), encoder_tx.log2()).unwrap();
                let mut encoder = CoeffCdfs::new(q);
                let mut decoder = CoefficientCdfs::new(q);
                let mut buffer = CoefficientBuffer::new();
                for inter in [false, true] {
                    for pattern in 0..4 {
                        let n = tx.coded_area();
                        let levels: Vec<i32> = (0..n)
                            .map(|i| match pattern {
                                1 => i32::from(i == 0) * -32_768,
                                2 if i % 7 == 0 => (i % 39) as i32 - 19,
                                3 if i % 3 == 0 => 1 << 19,
                                3 => -17,
                                _ => 0,
                            })
                            .collect();
                        let eob = end_of_block(encoder_tx, &levels);
                        let ctx = TxbContext {
                            skip: 0,
                            dc_sign: 1,
                        };
                        let mut writer = SymbolWriter::new();
                        encoder.write(
                            &mut writer,
                            encoder_tx,
                            PlaneType::Luma,
                            inter,
                            0,
                            ctx,
                            &levels,
                            eob,
                        );
                        let bytes = writer.finish();
                        let mut reader = SymbolReader::new(&bytes);
                        let set = TxSet::of(tx, inter, false);
                        let source = if set == TxSet::DctOnly {
                            TxTypeSource::Known(Av1TxType::DctDct)
                        } else {
                            TxTypeSource::Coded {
                                set,
                                intra_dir: (!inter).then_some(0),
                            }
                        };
                        let request = Request {
                            tx,
                            plane: PlaneType::Luma,
                            ctx,
                            source,
                            steps: Steps { dc: 1, ac: 1 },
                        };
                        let coded = read(&mut decoder, &mut reader, &mut buffer, request).unwrap();
                        assert_eq!((coded.eob, coded.kind), (eob, Av1TxType::DctDct));
                        let expected: Vec<i32> = levels
                            .iter()
                            .map(|&l| dequantized(l, tx.dequant_shift()))
                            .collect();
                        assert_eq!(&buffer.coefficients[..n], &expected[..]);
                        buffer.clear();
                        assert!(buffer.coefficients.iter().all(|&c| c == 0));
                    }
                }
            }
        }
    }
}
