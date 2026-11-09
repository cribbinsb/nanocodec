//! Tile decoding: the partition walk, block syntax, prediction and
//! residuals of one tile (AV1 §5.11, §7.11–7.13), and the loop filters
//! run on the result. Intra blocks of every size are decoded
//! (`intra`, `residual`); inter blocks are the square ones of 8x8 and up
//! that reference `LAST_FRAME`. Frame headers outside the subset are
//! rejected earlier by `subset`.
use super::availability::DecodedUnits;
use super::block_info::{BlockContexts, BlockInfo, ChromaSmooth, Neighbours, TxContexts};
use super::block_size::{BlockSize, MI_SIZE_LOG2};
use super::cdef::{self, CdefMap};
use super::cdf::Cdfs;
use super::coefficients::{CoefficientBuffer, Steps};
use super::deblock::{self, EdgeBlock, EdgeMap, LevelTable};
use super::frame_header::{INTRA_FRAME, LAST_FRAME};
use super::subset::FrameParameters;
use super::transform::TxSize;
use crate::backend::{
    Av1Mv, Block, BlockMode, Dsp, FrameKind, HORZ_ALIKE, ModeInfo, ModeInfoGrid, MvStack, Picture,
    PlaneIndex, SINGLE_REF_SYMBOLS_FOR_LAST, VERT_ALIKE, find_mv_stack, gather, inter,
};
use crate::decoder_range::SymbolReader;
use crate::tables::Partition;
use crate::tables::{AC_QLOOKUP, DC_QLOOKUP};
use crate::txsize::{TX_4X4_LOG2, TxSplit};
use nc_common::decode::DecodeError;
use nc_dsp::{Av1TxType, CdefSource};

mod intra;
mod lr_units;
mod residual;

pub(super) use lr_units::LrUnitReader;

/// The decoder's per-frame block state, reused by every frame.
#[derive(Debug)]
pub(super) struct FrameMaps {
    /// Block state along the above row and left column, which every
    /// context reads.
    blocks: BlockContexts,
    /// The encoder-layout mode info the shared MV stack reads (inter
    /// frames only).
    mode_info: ModeInfoGrid,
    /// Transform and level state of every 4x4 unit, for deblocking.
    edges: EdgeMap,
    /// CDEF strength indices and coded 8x8 units.
    cdef: CdefMap,
    /// The unfiltered samples CDEF reads.
    cdef_source: CdefSource,
}

impl FrameMaps {
    pub(super) fn new() -> Self {
        Self {
            blocks: BlockContexts::new(),
            mode_info: ModeInfoGrid::new(0, 0),
            edges: EdgeMap::default(),
            cdef: CdefMap::default(),
            cdef_source: CdefSource::new(),
        }
    }
}

pub(super) struct FrameDecoder<'a> {
    header: FrameParameters,
    /// Boxed so the frame state stays small to move (about 16 KiB).
    pub(super) cdfs: Box<Cdfs>,
    maps: &'a mut FrameMaps,
    /// The frame's deblocking level of each reference and mode type.
    levels: LevelTable,
    /// Coefficient contexts of each plane: per 4x4 unit of the frame
    /// (with a superblock of spare units) above, and of the superblock
    /// row to the left.
    above: [Vec<u8>; 3],
    left: [Vec<u8>; 3],
    /// Dequantiser steps of each plane.
    steps: [Steps; 3],
    pub(super) recon: Picture,
    reference: Option<&'a Picture>,
    dsp: &'a Dsp,
    /// Transform-size contexts.
    txfm: TxContexts,
    /// Which 4x4 units of the current superblock are decoded.
    decoded: DecodedUnits,
    /// The chroma modes intra edge filtering reads.
    uv_smooth: ChromaSmooth,
    /// The sequence enables filter intra (`use_filter_intra` is coded).
    filter_intra: bool,
    /// The sequence's superblock size (64x64 or 128x128).
    superblock: BlockSize,
    /// `enable_intra_edge_filter`: directional prediction filters its edges.
    intra_edge_filter: bool,
    /// `enable_cdef`: non-skipped blocks code `cdef_idx`.
    cdef: bool,
    /// Coefficient scratch, kept zero between transform blocks: a block
    /// clears only the positions it coded (zeroing whole arrays per block
    /// was once the largest single cost of native AV1 decode).
    coefficients: Box<CoefficientBuffer>,
    /// The restoration units superblocks code, when a plane is restored.
    pub(super) restoration: Option<LrUnitReader>,
}

/// The sequence-header tools the block layer follows.
#[derive(Clone, Copy)]
pub(super) struct SequenceTools {
    pub superblock: BlockSize,
    pub filter_intra: bool,
    pub intra_edge_filter: bool,
    pub cdef: bool,
}

/// Luma samples per mode-info unit (`MI_SIZE`).
const MI_SIZE: usize = 1 << MI_SIZE_LOG2;
/// 4x4 units per side of the largest superblock.
const MAX_SUPERBLOCK_MI: usize = 32;
/// Partition contexts per block size (§8.3.2: above and left flags).
const PARTITION_CONTEXTS: usize = 4;
/// `partition` alphabet sizes: 8x8 blocks have no T-shaped or 4-way
/// splits, 128x128 blocks no 4-way splits (§5.11.4).
const PARTITION_SYMBOLS_8X8: usize = 4;
const PARTITION_SYMBOLS_128X128: usize = 8;
const PARTITION_SYMBOLS: usize = 10;
/// Partition types in symbol order.
const PARTITIONS: [Partition; PARTITION_SYMBOLS] = [
    Partition::None,
    Partition::Horz,
    Partition::Vert,
    Partition::Split,
    Partition::HorzA,
    Partition::HorzB,
    Partition::VertA,
    Partition::VertB,
    Partition::Horz4,
    Partition::Vert4,
];

/// A block being decoded: its top-left 4x4 unit and size.
#[derive(Debug, Clone, Copy)]
struct BlockPos {
    mi_col: usize,
    mi_row: usize,
    size: BlockSize,
}

impl BlockPos {
    /// `HasChroma` (§5.11.5, 4:2:0): a block 4 wide (high) at an even
    /// column (row) leaves its chroma to the block after it.
    fn has_chroma(self) -> bool {
        let thin = |mi4: usize, at: usize| mi4 == 1 && at.is_multiple_of(2);
        !thin(self.size.height_mi(), self.mi_row) && !thin(self.size.width_mi(), self.mi_col)
    }
    /// (`AvailU`, `AvailL`) of `plane`: one tile, so the frame edges; the
    /// chroma of a 4-wide (high) block starts a unit further left (up).
    fn available(self, plane: PlaneIndex) -> (bool, bool) {
        if plane == PlaneIndex::Y {
            return (self.mi_row > 0, self.mi_col > 0);
        }
        let reach = |mi4: usize| if mi4 == 1 { 2 } else { 1 };
        (
            self.mi_row >= reach(self.size.height_mi()),
            self.mi_col >= reach(self.size.width_mi()),
        )
    }
    /// The block's 4x4 units (width, height).
    fn units(self) -> (usize, usize) {
        (self.size.width_mi(), self.size.height_mi())
    }
}

/// How far above and left of a block `find_mv_stack` reads candidates
/// (AV1 §7.10.2: rows and columns -1, -3 and -5).
const MV_CANDIDATE_REACH: usize = 5;

/// Record an inter frame's block for the MV stacks of later blocks: they
/// read only its bottom and right [`MV_CANDIDATE_REACH`] rows and
/// columns, so a 64x64 block writes those, not all its cells.
fn fill_mv_candidates(grid: &mut ModeInfoGrid, (mi_row, mi_col): (usize, usize), info: ModeInfo) {
    let side = info.size_mi();
    if side <= 2 * MV_CANDIDATE_REACH {
        grid.fill(mi_row, mi_col, info);
        return;
    }
    let inner = side - MV_CANDIDATE_REACH;
    grid.fill_rect((mi_row + inner, mi_col), (MV_CANDIDATE_REACH, side), info);
    grid.fill_rect((mi_row, mi_col + inner), (inner, MV_CANDIDATE_REACH), info);
}

/// Dequantiser steps of `base_q_idx` with the DC and AC deltas of a plane
/// (§7.12.2 `dc_q`, `ac_q`).
fn steps(base_q_idx: u32, (dc_delta, ac_delta): (i32, i32)) -> Steps {
    let q = |delta: i32| (base_q_idx as i32 + delta).clamp(0, DC_QLOOKUP.len() as i32 - 1) as usize;
    Steps {
        dc: i32::from(DC_QLOOKUP[q(dc_delta)]),
        ac: i32::from(AC_QLOOKUP[q(ac_delta)]),
    }
}
impl<'a> FrameDecoder<'a> {
    /// The decoder of one frame of `header`'s coded size.
    pub(super) fn new(
        header: FrameParameters,
        cdfs: Box<Cdfs>,
        dsp: &'a Dsp,
        reference: Option<&'a Picture>,
        recon: Picture,
        maps: &'a mut FrameMaps,
        sequence_tools: SequenceTools,
    ) -> Self {
        let (w, h) = (header.width, header.height);
        let (mi_cols, mi_rows) = (w / MI_SIZE, h / MI_SIZE);
        let margin = MAX_SUPERBLOCK_MI;
        let sb_mi = sequence_tools.superblock.width_mi();
        maps.blocks.start_frame(mi_cols);
        maps.edges.start_frame(mi_cols, mi_rows);
        maps.cdef.start_frame(mi_cols, mi_rows);
        // Every cell inside the frame is written before it is read (the
        // MV stack reads decoded neighbours only), so the grid is reused
        // uncleared.
        if header.kind == FrameKind::Inter
            && (maps.mode_info.mi_cols, maps.mode_info.mi_rows) != (mi_cols, mi_rows)
        {
            maps.mode_info = ModeInfoGrid::new(mi_cols, mi_rows);
        }
        let plane_steps = header
            .quant_deltas
            .map(|deltas| steps(header.base_q_idx, deltas));
        let restoration = header
            .restoration
            .any()
            .then(|| LrUnitReader::new(header.restoration, header.size));
        Self {
            levels: LevelTable::new(&header.loop_filter),
            header,
            cdfs,
            maps,
            above: [
                vec![0; mi_cols + margin],
                vec![0; mi_cols / 2 + margin / 2],
                vec![0; mi_cols / 2 + margin / 2],
            ],
            left: [vec![0; sb_mi], vec![0; sb_mi / 2], vec![0; sb_mi / 2]],
            steps: plane_steps,
            recon,
            reference,
            dsp,
            txfm: TxContexts::new(mi_cols),
            decoded: DecodedUnits::new(mi_cols, mi_rows, sequence_tools.superblock),
            uv_smooth: ChromaSmooth::new(mi_cols),
            filter_intra: sequence_tools.filter_intra,
            superblock: sequence_tools.superblock,
            intra_edge_filter: sequence_tools.intra_edge_filter,
            cdef: sequence_tools.cdef,
            restoration,
            coefficients: CoefficientBuffer::new(),
        }
    }
    /// Deblocking (§7.14) of the `width` x `height` frame.
    pub(super) fn deblock(&mut self, (width, height): (usize, usize)) {
        deblock::apply(
            self.dsp,
            &mut self.recon,
            &self.maps.edges,
            &self.header.loop_filter,
            (width, height),
        );
    }
    /// CDEF (§7.15) of the deblocked frame.
    pub(super) fn cdef(&mut self) {
        cdef::apply(
            self.dsp,
            &mut self.recon,
            &self.maps.cdef,
            &self.header.cdef,
            &mut self.maps.cdef_source,
        );
    }
    pub(super) fn tiles(&mut self, r: &mut SymbolReader<'_>) -> Result<(), DecodeError> {
        let side = self.superblock.width();
        for y in (0..self.header.height).step_by(side) {
            for left in &mut self.left {
                left.fill(0);
            }
            self.txfm.start_row();
            for x in (0..self.header.width).step_by(side) {
                let (mi_col, mi_row) = (x / MI_SIZE, y / MI_SIZE);
                self.decoded.start_superblock(mi_col, mi_row);
                if let Some(lr) = &mut self.restoration {
                    lr.read_superblock(r, &mut self.cdfs, (mi_col, mi_row), side / MI_SIZE)?;
                }
                self.partition(r, mi_col, mi_row, self.superblock)?;
            }
        }
        Ok(())
    }
    /// `decode_partition()` (AV1 §5.11.4) of the square `size` block at
    /// 4x4 unit (`mi_col`, `mi_row`).
    fn partition(
        &mut self,
        r: &mut SymbolReader<'_>,
        mi_col: usize,
        mi_row: usize,
        size: BlockSize,
    ) -> Result<(), DecodeError> {
        let (mi_cols, mi_rows) = (self.header.width / MI_SIZE, self.header.height / MI_SIZE);
        if mi_row >= mi_rows || mi_col >= mi_cols {
            return Ok(());
        }
        let half = size.width_mi() / 2;
        let quarter = half / 2;
        let has_rows = mi_row + half < mi_rows;
        let has_cols = mi_col + half < mi_cols;
        let partition = self.partition_symbol(r, mi_col, mi_row, size, has_rows, has_cols)?;
        let sub = size
            .subsize(partition)
            .ok_or(DecodeError::Malformed("AV1 partition of a block size"))?;
        if partition == Partition::Split {
            for (dy, dx) in [(0, 0), (0, half), (half, 0), (half, half)] {
                self.partition(r, mi_col + dx, mi_row + dy, sub)?;
            }
            return Ok(());
        }
        // The square quarters of T-shaped partitions (8x8 and up).
        let split = size.subsize(Partition::Split).unwrap_or(sub);
        // (row offset, column offset, size) of each block, in coding order.
        let blocks: &[(usize, usize, BlockSize)] = match partition {
            Partition::None => &[(0, 0, sub)],
            Partition::Horz => &[(0, 0, sub), (half, 0, sub)],
            Partition::Vert => &[(0, 0, sub), (0, half, sub)],
            Partition::HorzA => &[(0, 0, split), (0, half, split), (half, 0, sub)],
            Partition::HorzB => &[(0, 0, sub), (half, 0, split), (half, half, split)],
            Partition::VertA => &[(0, 0, split), (half, 0, split), (0, half, sub)],
            Partition::VertB => &[(0, 0, sub), (0, half, split), (half, half, split)],
            Partition::Horz4 => &[
                (0, 0, sub),
                (quarter, 0, sub),
                (2 * quarter, 0, sub),
                (3 * quarter, 0, sub),
            ],
            Partition::Vert4 => &[
                (0, 0, sub),
                (0, quarter, sub),
                (0, 2 * quarter, sub),
                (0, 3 * quarter, sub),
            ],
            Partition::Split => unreachable!("handled above"),
        };
        for &(dy, dx, block) in blocks {
            // Blocks starting outside the frame are not coded: the second
            // half of a HORZ/VERT at the frame edge (`hasRows`/`hasCols`)
            // and the last strip of a 4-way split (§5.11.4).
            if mi_row + dy < mi_rows && mi_col + dx < mi_cols {
                self.leaf(r, mi_col + dx, mi_row + dy, block)?;
            }
        }
        Ok(())
    }
    /// The partition type: `partition`, `split_or_horz` or `split_or_vert`
    /// as the frame edge allows (§5.11.4), with the §8.3.2 context.
    fn partition_symbol(
        &mut self,
        r: &mut SymbolReader<'_>,
        mi_col: usize,
        mi_row: usize,
        size: BlockSize,
        has_rows: bool,
        has_cols: bool,
    ) -> Result<Partition, DecodeError> {
        if size.width_log2() < BlockSize::BLOCK_8X8.width_log2() {
            return Ok(Partition::None);
        }
        if !has_rows && !has_cols {
            return Ok(Partition::Split);
        }
        let ctx = usize::from(size.width_mi_log2() - 1) * PARTITION_CONTEXTS
            + self
                .maps
                .blocks
                .neighbours(mi_col, mi_row)
                .partition_context(size);
        let cdf = &mut self.cdfs.partition[ctx];
        if has_rows && has_cols {
            let symbols = if size == BlockSize::BLOCK_8X8 {
                PARTITION_SYMBOLS_8X8
            } else if size == BlockSize::BLOCK_128X128 {
                PARTITION_SYMBOLS_128X128
            } else {
                PARTITION_SYMBOLS
            };
            return Ok(PARTITIONS[r.symbol(cdf, symbols)?]);
        }
        // 128x128 blocks have no 4-way splits to fold in (§8.3.2).
        let alike = if has_cols {
            &VERT_ALIKE[..]
        } else {
            &HORZ_ALIKE[..]
        };
        let alike = if size == BlockSize::BLOCK_128X128 {
            &alike[..alike.len() - 1]
        } else {
            alike
        };
        let split = r.fixed(&gather(&cdf.icdf, alike), 2)? == 1;
        Ok(match (split, has_cols) {
            (true, _) => Partition::Split,
            (false, true) => Partition::Horz,
            (false, false) => Partition::Vert,
        })
    }
    /// One coded block (`decode_block()`, §5.11.5): `skip`, `cdef_idx`,
    /// `is_inter`, then an intra block of any size or a square inter block.
    fn leaf(
        &mut self,
        r: &mut SymbolReader<'_>,
        mi_col: usize,
        mi_row: usize,
        size: BlockSize,
    ) -> Result<(), DecodeError> {
        let block = BlockPos {
            mi_col,
            mi_row,
            size,
        };
        let inter_frame = self.header.kind == FrameKind::Inter;
        if inter_frame
            && (self.superblock != BlockSize::BLOCK_64X64
                || !size.is_square()
                || size.width_log2() < BlockSize::BLOCK_8X8.width_log2())
        {
            return Err(DecodeError::Unsupported(
                "AV1 rectangular, 4xN and 128x128-superblock blocks in inter frames",
            ));
        }
        let near = self.maps.blocks.neighbours(mi_col, mi_row);
        let skip = r.boolean(&mut self.cdfs.skip[near.skip_context()])?;
        if !skip {
            self.read_cdef(r, (mi_col, mi_row), block.units())?;
        }
        let inter =
            inter_frame && r.boolean(&mut self.cdfs.intra_inter[near.intra_inter_context()])?;
        if inter {
            let square = Block {
                x: mi_col * MI_SIZE,
                y: mi_row * MI_SIZE,
                log2_size: size.width_log2(),
            };
            self.inter_block(r, square, near, skip)
        } else {
            self.intra_block(r, block, near, skip)
        }
    }
    /// An intra block (§5.11.7, §5.11.22): its modes, transform size and
    /// residual, then the state later blocks and the loop filters read.
    fn intra_block(
        &mut self,
        r: &mut SymbolReader<'_>,
        block: BlockPos,
        near: Neighbours,
        skip: bool,
    ) -> Result<(), DecodeError> {
        let intra_frame = self.header.kind == FrameKind::Key;
        let modes = self.intra_modes(r, block, near, intra_frame)?;
        let tx = self.intra_tx_size(r, block, near)?;
        let units = block.units();
        let at = (block.mi_col, block.mi_row);
        self.txfm
            .fill(at, units, (tx.width() as u8, tx.height() as u8));
        let edge_block = EdgeBlock {
            size: (block.size.width_log2(), block.size.height_log2()),
            skipped_inter: false,
            levels: self.levels.get(INTRA_FRAME, 0),
        };
        let luma_tx = (tx.width_log2(), tx.height_log2());
        self.maps
            .edges
            .block(at, edge_block, Some(luma_tx), block.has_chroma());
        self.intra_residual(r, block, &modes, skip, tx)?;
        let y_mode = modes.luma.mode.symbol() as u8;
        self.maps.blocks.fill(
            block.mi_col,
            block.mi_row,
            BlockInfo::intra(block.size, skip, y_mode),
        );
        if self.intra_edge_filter && block.has_chroma() {
            // The chroma covers whole 8x8 luma areas.
            let origin = (block.mi_col & !1, block.mi_row & !1);
            let span = (units.0.max(2), units.1.max(2));
            self.uv_smooth
                .fill(origin, span, modes.smooth(PlaneIndex::U));
        }
        self.decoded.mark(at, units);
        if !intra_frame {
            let info = ModeInfo {
                size_log2_mi: block.size.width_mi_log2(),
                skip,
                intra_mode: y_mode,
                tx_log2: block.size.width_log2(),
                ..ModeInfo::default()
            };
            fill_mv_candidates(&mut self.maps.mode_info, (block.mi_row, block.mi_col), info);
        }
        Ok(())
    }
    /// A square inter block predicted from `LAST_FRAME` (§5.11.23): its
    /// reference, mode and vector, transform tree, prediction and residual.
    fn inter_block(
        &mut self,
        reader: &mut SymbolReader<'_>,
        block: Block,
        near: Neighbours,
        skip: bool,
    ) -> Result<(), DecodeError> {
        let (mi_col, mi_row) = (block.x / MI_SIZE, block.y / MI_SIZE);
        let mut info = ModeInfo {
            size_log2_mi: block.log2_size - 2,
            skip,
            tx_log2: block.log2_size,
            ..ModeInfo::default()
        };
        let counts = near.reference_counts();
        for p in SINGLE_REF_SYMBOLS_FOR_LAST {
            if reader.boolean(&mut self.cdfs.single_ref[counts.single_ref_context(p)][p])? {
                return Err(DecodeError::Unsupported("AV1 reference other than LAST"));
            }
        }
        let stack = find_mv_stack(&self.maps.mode_info, block.x, block.y, block.log2_size);
        let (mv, kind) = self.inter_mode(reader, &stack)?;
        info.mv = mv;
        info.mode = kind;
        let split = if self.header.tx_mode_select {
            self.inter_tx_split(reader, &block, skip)?
        } else {
            TxSplit::NONE
        };
        let leaves = split.leaves(block.log2_size);
        // `GLOBALMV` is mode type 0, the other inter modes 1.
        let levels = self
            .levels
            .get(LAST_FRAME, usize::from(info.mode != BlockMode::Global));
        let edge_block = EdgeBlock {
            size: (block.log2_size, block.log2_size),
            skipped_inter: skip,
            levels,
        };
        let luma_tx = if let [(_, _, tx)] = leaves[..] {
            Some((tx, tx))
        } else {
            for &(dx, dy, tx) in &leaves {
                let origin = ((block.x + dx) / MI_SIZE, (block.y + dy) / MI_SIZE);
                self.maps.edges.leaf(origin, (tx, tx), edge_block);
            }
            None
        };
        self.maps
            .edges
            .block((mi_col, mi_row), edge_block, luma_tx, true);
        // Chroma takes the type of the luma transform at its position (the
        // block's first: one chroma transform covers the block here).
        let mut chroma_kind = Av1TxType::DctDct;
        for plane in PlaneIndex::ALL {
            let plane_leaves = if plane == PlaneIndex::Y {
                &leaves[..]
            } else {
                &[(0, 0, block.log2_size)][..]
            };
            let first = self.inter_plane(
                reader,
                &block,
                plane,
                info.mv,
                skip,
                plane_leaves,
                chroma_kind,
            )?;
            if plane == PlaneIndex::Y {
                chroma_kind = first;
            }
        }
        fill_mv_candidates(&mut self.maps.mode_info, (mi_row, mi_col), info);
        let size = BlockSize::square(block.log2_size);
        self.maps
            .blocks
            .fill(mi_col, mi_row, BlockInfo::single(size, skip, LAST_FRAME));
        let side_mi = block.size() / MI_SIZE;
        self.decoded.mark((mi_col, mi_row), (side_mi, side_mi));
        if self.intra_edge_filter {
            self.uv_smooth
                .fill((mi_col, mi_row), (side_mi, side_mi), false);
        }
        Ok(())
    }
    /// `read_cdef()` (§5.11.56) of a non-skipped block of `w4` x `h4`
    /// units: the first in its 64x64 filter block codes `cdef_idx`.
    fn read_cdef(
        &mut self,
        reader: &mut SymbolReader<'_>,
        (mi_col, mi_row): (usize, usize),
        (w4, h4): (usize, usize),
    ) -> Result<(), DecodeError> {
        if !self.cdef {
            return Ok(());
        }
        self.maps.cdef.coded_block((mi_col, mi_row), (w4, h4));
        if self.maps.cdef.needs_index(mi_col, mi_row) {
            let index = reader.literal(u32::from(self.header.cdef.bits))? as i8;
            self.maps.cdef.set_index((mi_col, mi_row), (w4, h4), index);
        }
        Ok(())
    }
    /// The transform tree of a square inter block in a `TX_MODE_SELECT`
    /// frame (§5.11.17 `read_var_tx_size`), updating the transform-size
    /// contexts; a skipped block uses its largest transform.
    fn inter_tx_split(
        &mut self,
        reader: &mut SymbolReader<'_>,
        block: &Block,
        skip: bool,
    ) -> Result<TxSplit, DecodeError> {
        let at = (block.x / MI_SIZE, block.y / MI_SIZE);
        let side_mi = block.size() / MI_SIZE;
        let side = block.size() as u8;
        let fill =
            |txfm: &mut TxContexts, at, mi: usize, side: u8| txfm.fill(at, (mi, mi), (side, side));
        let block_log2 = block.log2_size;
        let full = (block_log2, block_log2);
        if skip {
            fill(&mut self.txfm, at, side_mi, side);
            return Ok(TxSplit::NONE);
        }
        let ctx = self.txfm.split_context(at, block_log2, full);
        let mut split = TxSplit::NONE;
        split.split = reader.boolean(&mut self.cdfs.txfm_split[ctx])?;
        if !split.split {
            fill(&mut self.txfm, at, side_mi, side);
            return Ok(split);
        }
        let half = block_log2 - 1;
        let half_mi = side_mi / 2;
        if half == TX_4X4_LOG2 {
            // An 8x8 block split into 4x4 transforms.
            fill(&mut self.txfm, at, side_mi, 1 << half);
            return Ok(split);
        }
        for i in 0..4 {
            let quadrant = (at.0 + (i % 2) * half_mi, at.1 + (i / 2) * half_mi);
            if TxSplit::flag_coded(1, half) {
                let ctx = self.txfm.split_context(quadrant, block_log2, (half, half));
                split.quadrants[i] = reader.boolean(&mut self.cdfs.txfm_split[ctx])?;
            }
            if split.quadrants[i] {
                let quarter_mi = half_mi / 2;
                for j in 0..4 {
                    let leaf = (
                        quadrant.0 + (j % 2) * quarter_mi,
                        quadrant.1 + (j / 2) * quarter_mi,
                    );
                    fill(&mut self.txfm, leaf, quarter_mi.max(1), 1 << (half - 1));
                }
            } else {
                fill(&mut self.txfm, quadrant, half_mi, 1 << half);
            }
        }
        Ok(split)
    }
    fn inter_mode(
        &mut self,
        r: &mut SymbolReader<'_>,
        stack: &MvStack,
    ) -> Result<(Av1Mv, BlockMode), DecodeError> {
        if !r.boolean(&mut self.cdfs.new_mv[stack.new_mv_context()])? {
            let index = self.drl_index(r, stack, 0)?;
            return Ok((self.cdfs.mv.read(r, stack.vector(index))?, BlockMode::New));
        }
        if !r.boolean(&mut self.cdfs.zero_mv[stack.zero_mv_context()])? {
            return Ok((Av1Mv::ZERO, BlockMode::Global));
        }
        if !r.boolean(&mut self.cdfs.ref_mv[stack.ref_mv_context()])? {
            return Ok((stack.vector(0), BlockMode::Nearest));
        }
        let index = self.drl_index(r, stack, 1)?;
        Ok((stack.vector(index), BlockMode::Near))
    }
    /// `RefMvIdx` from the `drl_mode` run starting at list position `first`
    /// (0 for `NEWMV`, 1 for `NEARMV`; AV1 §5.11.23 `read_drl_mode`).
    fn drl_index(
        &mut self,
        r: &mut SymbolReader<'_>,
        stack: &MvStack,
        first: usize,
    ) -> Result<usize, DecodeError> {
        let mut index = first;
        for position in first..first + 2 {
            if stack.count > position + 1 {
                if !r.boolean(&mut self.cdfs.drl[stack.drl_context(position)])? {
                    break;
                }
                index = position + 1;
            }
        }
        Ok(index)
    }
    /// Predict and reconstruct one plane of a square inter block with
    /// vector `mv`; returns the type of its first transform. Chroma
    /// transforms take `chroma_kind` where their set allows it.
    #[allow(clippy::too_many_arguments)]
    fn inter_plane(
        &mut self,
        reader: &mut SymbolReader<'_>,
        block: &Block,
        plane: PlaneIndex,
        mv: Av1Mv,
        skip: bool,
        leaves: &[(usize, usize, u8)],
        chroma_kind: Av1TxType,
    ) -> Result<Av1TxType, DecodeError> {
        let shift = usize::from(plane != PlaneIndex::Y);
        let side = block.size() >> shift;
        let (x, y) = (block.x >> shift, block.y >> shift);
        let reference = self
            .reference
            .ok_or(DecodeError::Malformed("AV1 missing reference"))?;
        let mut dst = self
            .recon
            .plane_mut(plane)
            .region_mut(x as isize, y as isize, side, side)
            .ok_or(DecodeError::Malformed("AV1 prediction rectangle"))?;
        inter::predict(
            self.dsp,
            reference.plane(plane),
            x,
            y,
            side,
            mv,
            shift != 0,
            &mut dst,
        );
        let mut first = None;
        for &(dx, dy, tx_log2) in leaves {
            let tx = TxSize::square(tx_log2 - shift as u8)
                .ok_or(DecodeError::Unsupported("AV1 transform size"))?;
            let fills_block = tx_log2 == block.log2_size;
            let (tx_x, tx_y) = (x + (dx >> shift), y + (dy >> shift));
            let source = self.tx_type_source(plane, tx, true, 0, chroma_kind);
            let kind =
                self.transform_block(reader, plane, skip, tx, fills_block, (tx_x, tx_y), source)?;
            first.get_or_insert(kind);
        }
        Ok(first.unwrap_or(Av1TxType::DctDct))
    }
}
