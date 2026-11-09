//! Tile decoding of the subset the block layer supports so far: block
//! syntax, prediction, residuals and the loop filters of one tile (AV1
//! §5.11, §7.11–7.15). Frame headers outside it are rejected earlier by
//! `subset`.
use super::block_info::{BlockContexts, BlockInfo, Neighbours};
use super::block_size::{BlockSize, MI_SIZE_LOG2};
use super::cdef::{self, CdefMap};
use super::cdf::Cdfs;
use super::coefficients::{self, Coded, CoefficientBuffer, Request, Steps, TxTypeSource};
use super::deblock::{self, EdgeBlock, EdgeMap, LevelTable};
use super::frame_header::{INTRA_FRAME, LAST_FRAME};
use super::subset::FrameParameters;
use super::transform::{TxSet, TxSize, intra_mode_tx_type};
use crate::backend::{
    ANGLE_DELTA_SYMBOLS, Av1Mv, Block, BlockMode, Dsp, FrameKind, HORZ_ALIKE, INTRA_MODES,
    IntraMode, ModeInfo, ModeInfoGrid, MvStack, Picture, PlaneIndex, PlaneType,
    SINGLE_REF_SYMBOLS_FOR_LAST, TxbContext, UV_CFL_PRED, UV_DC_PRED, VERT_ALIKE, dc_value,
    find_mv_stack, gather, inter, size_group, uv_mode_alphabet,
};
use crate::decoder_range::SymbolReader;
use crate::intra::{
    FILTER_INTRA_MODES, LumaIntra, MAX_ANGLE_DELTA, filter_intra_allowed, filter_intra_size_context,
};
use crate::predict::FilterIntraMode;
use crate::tables::Partition;
use crate::tables::{AC_QLOOKUP, DC_QLOOKUP};
use crate::txsize::{self, TX_4X4_LOG2, TxSplit, TxfmContexts};
use nc_common::decode::DecodeError;
use nc_dsp::{Av1TxType, CdefSource};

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
    above: [Vec<u8>; 3],
    left: [Vec<u8>; 3],
    pub(super) recon: Picture,
    reference: Option<&'a Picture>,
    dsp: &'a Dsp,
    /// Transform-size contexts (frames with `TX_MODE_SELECT`).
    txfm: TxfmContexts,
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

/// The intra modes of a block.
struct IntraModes {
    /// The `YMode` symbol.
    symbol: u8,
    /// The luma prediction.
    luma: LumaIntra,
    /// `UVMode`.
    uv: usize,
    /// The `CfL` alphas of a `UV_CFL_PRED` block.
    alpha: Option<[i8; 2]>,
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

/// Dequantiser steps of `qindex` (§7.12.2 `dc_q`, `ac_q`).
fn steps(qindex: u32) -> Steps {
    let q = (qindex as usize).min(DC_QLOOKUP.len() - 1);
    Steps {
        dc: i32::from(DC_QLOOKUP[q]),
        ac: i32::from(AC_QLOOKUP[q]),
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
        let units = w / 4;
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
        Self {
            levels: LevelTable::new(&header.loop_filter),
            header,
            cdfs,
            maps,
            above: [vec![0; units], vec![0; units / 2], vec![0; units / 2]],
            left: [vec![0; 16], vec![0; 8], vec![0; 8]],
            recon,
            reference,
            dsp,
            txfm: TxfmContexts::new(w / 4),
            filter_intra: sequence_tools.filter_intra,
            superblock: sequence_tools.superblock,
            intra_edge_filter: sequence_tools.intra_edge_filter,
            cdef: sequence_tools.cdef,
            coefficients: CoefficientBuffer::new(),
        }
    }
    /// Deblocking, then CDEF (§7.14, §7.15) of the `width` x `height`
    /// frame.
    pub(super) fn loop_filters(&mut self, (width, height): (usize, usize)) {
        deblock::apply(
            self.dsp,
            &mut self.recon,
            &self.maps.edges,
            &self.header.loop_filter,
            (width, height),
        );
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
            self.txfm.start_sb_row();
            for x in (0..self.header.width).step_by(side) {
                self.partition(r, x / MI_SIZE, y / MI_SIZE, self.superblock)?;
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
        let split = size
            .subsize(Partition::Split)
            .ok_or(DecodeError::Malformed("AV1 partition of a block size"))?;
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
    /// One coded block: the square blocks of 8x8 and up in 64x64
    /// superblocks go to the block layer; everything else is not decoded yet.
    fn leaf(
        &mut self,
        r: &mut SymbolReader<'_>,
        mi_col: usize,
        mi_row: usize,
        size: BlockSize,
    ) -> Result<(), DecodeError> {
        if self.superblock != BlockSize::BLOCK_64X64 {
            return Err(DecodeError::Unsupported(
                "AV1 blocks in 128x128 superblocks",
            ));
        }
        if !size.is_square() || size.width_log2() < BlockSize::BLOCK_8X8.width_log2() {
            return Err(DecodeError::Unsupported("AV1 rectangular and 4x4 blocks"));
        }
        let block = Block {
            x: mi_col * MI_SIZE,
            y: mi_row * MI_SIZE,
            log2_size: size.width_log2(),
        };
        if block.x + block.size() > self.header.width || block.y + block.size() > self.header.height
        {
            return Err(DecodeError::Malformed("AV1 block outside frame"));
        }
        self.block(r, block)
    }
    fn block(&mut self, reader: &mut SymbolReader<'_>, block: Block) -> Result<(), DecodeError> {
        let (mi_col, mi_row) = (block.x / MI_SIZE, block.y / MI_SIZE);
        let near = self.maps.blocks.neighbours(mi_col, mi_row);
        let skip = reader.boolean(&mut self.cdfs.skip[near.skip_context()])?;
        let side_mi = block.size() / MI_SIZE;
        if !skip {
            self.read_cdef(reader, (mi_col, mi_row), (side_mi, side_mi))?;
        }
        let inter = self.header.kind == FrameKind::Inter
            && reader.boolean(&mut self.cdfs.intra_inter[near.intra_inter_context()])?;
        let mut info = ModeInfo {
            size_log2_mi: block.log2_size - 2,
            skip,
            tx_log2: block.log2_size,
            ..ModeInfo::default()
        };
        let mut luma = LumaIntra::DC;
        let mut alpha = None;
        let mut uv_mode = UV_DC_PRED;
        if inter {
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
        } else {
            let modes = self.intra_modes(reader, &block, near)?;
            (luma, uv_mode, alpha) = (modes.luma, modes.uv, modes.alpha);
            info.intra_mode = modes.symbol;
        }
        let split = if self.header.tx_mode_select {
            self.tx_size(reader, &block, inter, skip, near)?
        } else {
            TxSplit::NONE
        };
        let leaves = split.leaves(block.log2_size);
        let levels = if inter {
            // `GLOBALMV` is mode type 0, the other inter modes 1.
            self.levels
                .get(LAST_FRAME, usize::from(info.mode != BlockMode::Global))
        } else {
            self.levels.get(INTRA_FRAME, 0)
        };
        let edge_block = EdgeBlock {
            size: (block.log2_size, block.log2_size),
            skipped_inter: skip && inter,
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
        // Chroma of an intra block takes its type from `UVMode`; of an inter
        // block from the luma transform at its position (the block's first:
        // one chroma transform covers the block here).
        let mut chroma_kind = intra_mode_tx_type(uv_mode);
        for plane in PlaneIndex::ALL {
            let plane_leaves = if plane == PlaneIndex::Y {
                &leaves[..]
            } else {
                &[(0, 0, block.log2_size)][..]
            };
            let first = self.plane(
                reader,
                &block,
                plane,
                &info,
                luma,
                alpha,
                skip,
                plane_leaves,
                chroma_kind,
            )?;
            if plane == PlaneIndex::Y && inter {
                chroma_kind = first;
            }
        }
        if self.header.kind == FrameKind::Inter {
            fill_mv_candidates(&mut self.maps.mode_info, (mi_row, mi_col), info);
        }
        let size = BlockSize::square(block.log2_size);
        self.maps.blocks.fill(
            mi_col,
            mi_row,
            if inter {
                BlockInfo::single(size, skip, LAST_FRAME)
            } else {
                BlockInfo::intra(size, skip, info.intra_mode)
            },
        );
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
    /// Luma and chroma intra modes of an intra block (§5.11.7, §5.11.22–24):
    /// the luma mode symbol, its prediction, `UVMode` and the `CfL` alphas.
    fn intra_modes(
        &mut self,
        reader: &mut SymbolReader<'_>,
        block: &Block,
        near: Neighbours,
    ) -> Result<IntraModes, DecodeError> {
        let mut alpha = None;
        let symbol = if self.header.kind == FrameKind::Key {
            let (above, left) = near.y_mode_contexts();
            reader.symbol(&mut self.cdfs.kf_y_mode[above][left], INTRA_MODES)?
        } else {
            reader.symbol(&mut self.cdfs.y_mode[size_group(block)], INTRA_MODES)?
        };
        let mode =
            IntraMode::from_symbol(symbol).ok_or(DecodeError::Malformed("AV1 intra mode"))?;
        let mut luma = LumaIntra::plain(mode);
        if let Some(ctx) = mode.angle_context() {
            if self.intra_edge_filter {
                // Directional prediction reads filtered/upsampled edges.
                return Err(DecodeError::Unsupported("AV1 intra edge filter"));
            }
            let delta = reader.symbol(&mut self.cdfs.angle_delta[ctx], ANGLE_DELTA_SYMBOLS)?;
            luma.angle_delta = delta as i8 - MAX_ANGLE_DELTA;
        }
        let (allowed, symbols) = uv_mode_alphabet(block);
        let uv = reader.symbol(&mut self.cdfs.uv_mode[allowed][symbol], symbols)?;
        if uv == UV_CFL_PRED {
            alpha = Some(self.cfl_alpha(reader)?);
        } else if uv != UV_DC_PRED {
            return Err(DecodeError::Unsupported("AV1 chroma intra mode"));
        }
        // filter_intra_mode_info() (AV1 §5.11.24).
        if self.filter_intra && mode == IntraMode::Dc && filter_intra_allowed(block.log2_size) {
            let ctx = filter_intra_size_context(block.log2_size);
            if reader.boolean(&mut self.cdfs.filter_intra[ctx])? {
                let filter = reader.symbol(&mut self.cdfs.filter_intra_mode, FILTER_INTRA_MODES)?;
                luma.filter = Some(FilterIntraMode::ALL[filter]);
            }
        }
        Ok(IntraModes {
            symbol: symbol as u8,
            luma,
            uv,
            alpha,
        })
    }
    /// Transform-size syntax of a block in a `TX_MODE_SELECT` frame (AV1
    /// §5.11.15–17), updating the transform-size contexts.
    fn tx_size(
        &mut self,
        reader: &mut SymbolReader<'_>,
        block: &Block,
        inter: bool,
        skip: bool,
        near: Neighbours,
    ) -> Result<TxSplit, DecodeError> {
        let (mi_col, mi_row) = (block.x / 4, block.y / 4);
        let side_mi = block.size() / 4;
        let side = block.size() as u8;
        if inter && skip {
            self.txfm.fill(mi_col, mi_row, side_mi, side);
            return Ok(TxSplit::NONE);
        }
        if !inter {
            let category = txsize::tx_size_category(block.log2_size);
            let ctx = near.tx_depth_context(
                usize::from(self.txfm.above(mi_col)),
                usize::from(self.txfm.left(mi_row)),
                block.size(),
            );
            let depth = reader.symbol(
                &mut self.cdfs.tx_depth[category][ctx],
                txsize::tx_depth_symbols(block.log2_size),
            )?;
            if depth != 0 {
                return Err(DecodeError::Unsupported("AV1 intra transform depth"));
            }
            self.txfm.fill(mi_col, mi_row, side_mi, side);
            return Ok(TxSplit::NONE);
        }
        let ctx =
            txsize::split_context(&self.txfm, mi_col, mi_row, block.log2_size, block.log2_size);
        let mut split = TxSplit::NONE;
        split.split = reader.boolean(&mut self.cdfs.txfm_split[ctx])?;
        if !split.split {
            self.txfm.fill(mi_col, mi_row, side_mi, side);
            return Ok(split);
        }
        let half = block.log2_size - 1;
        let half_mi = side_mi / 2;
        if half == TX_4X4_LOG2 {
            // An 8x8 block split into 4x4 transforms.
            self.txfm.fill(mi_col, mi_row, side_mi, 1 << half);
            return Ok(split);
        }
        for i in 0..4 {
            let (col, row) = (mi_col + (i % 2) * half_mi, mi_row + (i / 2) * half_mi);
            if TxSplit::flag_coded(1, half) {
                let ctx = txsize::split_context(&self.txfm, col, row, block.log2_size, half);
                split.quadrants[i] = reader.boolean(&mut self.cdfs.txfm_split[ctx])?;
            }
            if split.quadrants[i] {
                let quarter_mi = half_mi / 2;
                for j in 0..4 {
                    let (c, r) = (col + (j % 2) * quarter_mi, row + (j / 2) * quarter_mi);
                    self.txfm.fill(c, r, quarter_mi.max(1), 1 << (half - 1));
                }
            } else {
                self.txfm.fill(col, row, half_mi, 1 << half);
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
    fn cfl_alpha(&mut self, r: &mut SymbolReader<'_>) -> Result<[i8; 2], DecodeError> {
        let joint = r.symbol(&mut self.cdfs.cfl_sign, 8)? + 1;
        let signs = [joint / 3, joint % 3];
        let mut alpha = [0; 2];
        for p in 0..2 {
            if signs[p] != 0 {
                let ctx = signs[p] * 3 + signs[1 - p] - 3;
                let magnitude = r.symbol(&mut self.cdfs.cfl_alpha[ctx], 16)? as i8 + 1;
                alpha[p] = if signs[p] == 1 { -magnitude } else { magnitude };
            }
        }
        Ok(alpha)
    }
    /// Predict and reconstruct one plane of a block; returns the type of
    /// its first transform. `chroma_kind` is the type chroma transforms
    /// take where their set allows it.
    #[allow(clippy::too_many_arguments)]
    fn plane(
        &mut self,
        reader: &mut SymbolReader<'_>,
        block: &Block,
        plane: PlaneIndex,
        info: &ModeInfo,
        luma: LumaIntra,
        alpha: Option<[i8; 2]>,
        skip: bool,
        leaves: &[(usize, usize, u8)],
        chroma_kind: Av1TxType,
    ) -> Result<Av1TxType, DecodeError> {
        let plane_index = plane as usize;
        let shift = usize::from(plane_index > 0);
        let side = block.size() >> shift;
        let (x, y) = (block.x >> shift, block.y >> shift);
        if info.is_inter() {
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
                info.mv,
                shift != 0,
                &mut dst,
            );
        } else if plane_index > 0 && alpha.is_some() {
            self.predict_cfl(block, plane, alpha.unwrap()[plane_index - 1])?;
        } else {
            // Chroma intra is DC (or CfL, above) in our subset.
            let luma = if plane_index == 0 {
                luma
            } else {
                LumaIntra::DC
            };
            let edges = luma.edges(self.recon.plane(plane), x, y, side);
            let mut dst = self
                .recon
                .plane_mut(plane)
                .region_mut(x as isize, y as isize, side, side)
                .ok_or(DecodeError::Malformed("AV1 intra rectangle"))?;
            luma.predict(self.dsp, &edges, &mut dst);
        }
        let mut first = None;
        for &(dx, dy, tx_log2) in leaves {
            let tx = TxSize::square(tx_log2 - shift as u8)
                .ok_or(DecodeError::Unsupported("AV1 transform size"))?;
            let fills_block = tx_log2 == block.log2_size;
            let (tx_x, tx_y) = (x + (dx >> shift), y + (dy >> shift));
            let source = self.tx_type_source(plane, tx, info.is_inter(), luma, chroma_kind);
            let kind =
                self.transform_block(reader, plane, skip, tx, fills_block, (tx_x, tx_y), source)?;
            first.get_or_insert(kind);
        }
        Ok(first.unwrap_or(Av1TxType::DctDct))
    }
    /// How the type of a `tx` transform of `plane` is found (§5.11.47,
    /// `compute_tx_type`): luma types are coded unless the set has one
    /// type or `qindex` is 0; chroma takes `chroma_kind` if its set has it.
    fn tx_type_source(
        &self,
        plane: PlaneIndex,
        tx: TxSize,
        inter: bool,
        luma: LumaIntra,
        chroma_kind: Av1TxType,
    ) -> TxTypeSource {
        let set = TxSet::of(tx, inter, false);
        if plane != PlaneIndex::Y {
            let kind = if set.contains(chroma_kind) {
                chroma_kind
            } else {
                Av1TxType::DctDct
            };
            return TxTypeSource::Known(kind);
        }
        if set == TxSet::DctOnly || self.header.base_q_idx == 0 {
            return TxTypeSource::Known(Av1TxType::DctDct);
        }
        TxTypeSource::Coded {
            set,
            intra_dir: (!inter).then(|| luma.intra_dir()),
        }
    }
    /// One transform block of `plane` at plane sample (`x`, `y`): its
    /// coefficients (with the neighbour contexts) and inverse transform;
    /// returns its type.
    #[allow(clippy::too_many_arguments)]
    fn transform_block(
        &mut self,
        reader: &mut SymbolReader<'_>,
        plane: PlaneIndex,
        skip: bool,
        tx: TxSize,
        fills_block: bool,
        (x, y): (usize, usize),
        source: TxTypeSource,
    ) -> Result<Av1TxType, DecodeError> {
        let plane_index = plane as usize;
        let shift = usize::from(plane_index > 0);
        let (w4, h4) = (tx.width() / 4, tx.height() / 4);
        let x4 = x / 4;
        let y4 = (y / 4) % (16 >> shift);
        let coded = if skip {
            Coded::NONE
        } else {
            let pt = if plane_index == 0 {
                PlaneType::Luma
            } else {
                PlaneType::Chroma
            };
            let ctx = TxbContext::derive(
                pt,
                fills_block,
                &self.above[plane_index][x4..x4 + w4],
                &self.left[plane_index][y4..y4 + h4],
            );
            let qindex = if plane_index == 0 {
                self.header.base_q_idx
            } else {
                (self.header.base_q_idx as i32 + self.header.chroma_delta_q).clamp(0, 255) as u32
            };
            let request = Request {
                tx,
                plane: pt,
                ctx,
                source,
                steps: steps(qindex),
            };
            coefficients::read(
                &mut self.cdfs.coefficients,
                reader,
                &mut self.coefficients,
                request,
            )?
        };
        self.above[plane_index][x4..x4 + w4].fill(coded.context);
        self.left[plane_index][y4..y4 + h4].fill(coded.context);
        if coded.eob > 0 {
            let mut dst = self
                .recon
                .plane_mut(plane)
                .region_mut(x as isize, y as isize, tx.width(), tx.height())
                .ok_or(DecodeError::Malformed("AV1 inverse rectangle"))?;
            self.dsp.av1_inverse_add(
                tx.dsp(),
                coded.kind,
                &self.coefficients.coefficients,
                coded.eob,
                &mut dst,
            );
            self.coefficients.clear(tx, coded);
        }
        Ok(coded.kind)
    }
    fn predict_cfl(&mut self, b: &Block, plane: PlaneIndex, alpha: i8) -> Result<(), DecodeError> {
        if b.size() > 32 {
            return Err(DecodeError::Unsupported("AV1 CfL block size"));
        }
        let n = b.size() / 2;
        let (x, y) = (b.x / 2, b.y / 2);
        let dc = dc_value(self.recon.plane(plane), x, y, n, y > 0, x > 0);
        let mut ac = [0i16; 256];
        let luma = self.recon.plane(PlaneIndex::Y).view();
        for row in 0..n {
            for col in 0..n {
                let xx = b.x + 2 * col;
                let yy = b.y + 2 * row;
                ac[row * n + col] = 2
                    * (i16::from(luma.row(yy)[xx])
                        + i16::from(luma.row(yy)[xx + 1])
                        + i16::from(luma.row(yy + 1)[xx])
                        + i16::from(luma.row(yy + 1)[xx + 1]));
            }
        }
        let mean = (ac[..n * n].iter().map(|&v| i32::from(v)).sum::<i32>() + (n * n / 2) as i32)
            / (n * n) as i32;
        let mut dst = self
            .recon
            .plane_mut(plane)
            .region_mut(x as isize, y as isize, n, n)
            .ok_or(DecodeError::Malformed("AV1 CfL rectangle"))?;
        for row in 0..n {
            for col in 0..n {
                let value = (i32::from(ac[row * n + col]) - mean) * i32::from(alpha);
                let scaled = (value.abs() + 32) >> 6;
                dst.row_mut(row)[col] =
                    (i32::from(dc) + if value < 0 { -scaled } else { scaled }).clamp(0, 255) as u8;
            }
        }
        Ok(())
    }
}
