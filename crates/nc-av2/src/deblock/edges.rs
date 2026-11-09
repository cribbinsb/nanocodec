//! Which AV2 edges are deblocked, with which lengths and thresholds (AVM
//! v1.0.0 `set_lpf_parameters`, `get_transform_size` and
//! `av2_filter_block_plane_{vert,horz}` in `av2/common/av2_loopfilter.c`;
//! BSD-3-Clause-Clear, see `THIRD_PARTY.md`), driving nc-dsp's
//! [`Dsp::av2_deblock_edge`] over a reconstructed picture.
//!
//! The coder records each block in an [`EdgeGrid`] (its square transform
//! sizes, whether it is a skipped inter block, its qindex). An edge segment
//! (four samples along a transform edge) is filtered when:
//!
//! - it is not on the picture's left or top border;
//! - the block on its q side has a transform edge there;
//! - either side's thresholds are nonzero;
//! - the q-side block is not a skipped inter block, or the edge is that
//!   block's own boundary (a skipped block has no residual edges inside).
//!
//! The maximum filter lengths come from the smaller of the two sides'
//! transform sizes (clipped near the right/bottom border), shortened on the
//! p side of chroma edges on 64-row luma superblock boundaries.
//!
//! AVM filters superblock by superblock, interleaving vertical edges of one
//! superblock with horizontal edges of the previous. Every filter stays
//! inside its own superblock row and column span except for the p side of
//! edges on a superblock boundary, which it reaches only after those
//! samples' own edges are done, so filtering all vertical edges of a plane
//! (left to right in each row) and then all horizontal edges (top to bottom
//! in each column) gives identical samples.
//!
//! The subset has no sub-PU edges (`enable_lf_sub_pu` off), no lossless
//! segments (a lossless frame has no deblocking syntax) and one tile.

use super::thresholds::ThresholdTable;
use super::{DeblockParams, FilterChannel};
use crate::tx_size::TxSize;
use nc_common::{Picture, PlaneIndex};
use nc_dsp::{AV2_EDGE_LINES, Av2EdgeFilter, Dsp};

/// Mode-information unit (AVM `MI_SIZE`): 4×4 luma samples.
const MI_LOG2: u32 = 2;
/// Spacing of the edges the filter visits, in samples of any plane.
const EDGE_STEP: usize = 4;
/// AVM `DF_DELTA_SCALE`: qindex offset per signalled delta unit.
pub(crate) const DELTA_SCALE: i32 = 8;
/// Rows of the 64×64 luma superblock grid whose chroma edges use a short
/// p side (`horz_superblock_edge`), in luma samples.
const SUPERBLOCK_ROW: usize = 64;
/// Within this many samples of the right/bottom border the luma (chroma)
/// transform size is clipped to 16 (8) so the filter stays inside.
const LUMA_BORDER_CLIP: usize = 16;
const CHROMA_BORDER_CLIP: usize = 8;

/// Maximum filter lengths `(p side, q side)` by the smaller transform side.
const LENGTH_4: (u8, u8) = (4, 4);
const LENGTH_8: (u8, u8) = (8, 8);
const LUMA_LENGTH_16: (u8, u8) = (14, 14);
const LUMA_LENGTH_32: (u8, u8) = (18, 18);
/// Luma 32+ edges on a superblock row keep a 14-tap p side.
const LUMA_LENGTH_32_SUPERBLOCK: (u8, u8) = (14, 18);
const CHROMA_LENGTH_16: (u8, u8) = (10, 10);
/// Chroma edges on a superblock row: at most two p samples change, which
/// keeps the line buffer above the superblock row short.
const CHROMA_LENGTH_8_SUPERBLOCK: (u8, u8) = (6, 8);
const CHROMA_LENGTH_16_SUPERBLOCK: (u8, u8) = (6, 10);

/// What one coded block contributes to its edges. Positions are `u16`
/// (pictures stay below 2^16 samples) and the side `u8` (at most 64), so a
/// record is 8 bytes instead of 32 (read for every filtered edge segment).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlockEdges {
    /// Top-left luma sample.
    pub x: u16,
    pub y: u16,
    /// Side of the square block in luma samples.
    pub size: u8,
    /// Luma transform size (the whole block for a skipped inter block,
    /// AVM `max_txsize_rect_lookup`).
    pub luma_tx: TxSize,
    /// Chroma transform size (AVM `av2_get_max_uv_txsize`).
    pub chroma_tx: TxSize,
    /// An inter block without residual (`skip_txfm`).
    pub skipped_inter: bool,
    /// The block's luma AC qindex (`final_qindex_ac[0]`).
    pub luma_qindex: u8,
    /// The block's chroma AC qindex (`final_qindex_ac[1]`, equal for V:
    /// the frame chroma delta applied, [`crate::transform::plane_qindex`]).
    pub chroma_qindex: u8,
}

/// Per-4×4 record of the blocks of one picture.
///
/// Each 4×4 unit holds the index of its block in `blocks` rather than the
/// block itself: recording a 64×64 block then writes 256 four-byte indices
/// instead of 256 32-byte records, which made `record` most of
/// `encode_inter`'s self time on the Jetson (perf, 7c7bf5b9).
#[derive(Debug, Clone)]
pub(crate) struct EdgeGrid {
    columns: usize,
    rows: usize,
    blocks: Vec<BlockEdges>,
    units: Vec<u32>,
}

/// Index of a unit no block has been recorded over yet.
const UNRECORDED: u32 = u32::MAX;

impl EdgeGrid {
    /// An empty grid for a `width` x `height` luma picture.
    pub fn new(width: usize, height: usize) -> Self {
        let columns = width.div_ceil(1 << MI_LOG2);
        let rows = height.div_ceil(1 << MI_LOG2);
        Self {
            columns,
            rows,
            blocks: Vec::new(),
            units: vec![UNRECORDED; columns * rows],
        }
    }

    /// Record a coded block.
    pub fn record(&mut self, block: BlockEdges) {
        let index = u32::try_from(self.blocks.len()).expect("a picture has fewer than 2^32 blocks");
        self.blocks.push(block);
        let first_column = usize::from(block.x) >> MI_LOG2;
        let first_row = usize::from(block.y) >> MI_LOG2;
        let units = usize::from(block.size) >> MI_LOG2;
        for row in first_row..(first_row + units).min(self.rows) {
            let start = row * self.columns + first_column;
            let end = row * self.columns + (first_column + units).min(self.columns);
            self.units[start..end].fill(index);
        }
    }

    /// The block covering luma sample `(x, y)`.
    fn block_at(&self, x: usize, y: usize) -> BlockEdges {
        let index = self.units[(y >> MI_LOG2) * self.columns + (x >> MI_LOG2)];
        assert!(
            index != UNRECORDED,
            "every block of the picture is recorded before deblocking"
        );
        self.blocks[index as usize]
    }
}

/// One plane's view of a block: transform side, block origin and side, in
/// that plane's samples.
#[derive(Debug, Clone, Copy)]
struct PlaneBlock {
    tx: usize,
    origin: usize,
    /// The block's AC qindex in this plane.
    qindex: u8,
    block: BlockEdges,
}

/// Filter `picture` (the complete reconstruction) in place.
pub(crate) fn filter_picture(
    picture: &mut Picture,
    grid: &EdgeGrid,
    params: DeblockParams,
    dsp: &Dsp,
) {
    for plane in PlaneIndex::ALL {
        for vertical in [true, false] {
            let channel = FilterChannel::of(plane, vertical);
            if let Some(delta) = params.delta(channel) {
                let thresholds = ThresholdTable::new(i32::from(delta) * DELTA_SCALE);
                filter_direction(picture, grid, plane, vertical, &thresholds, dsp);
            }
        }
    }
}

/// All edges of one plane and direction, in AVM's order along each line.
fn filter_direction(
    picture: &mut Picture,
    grid: &EdgeGrid,
    plane: PlaneIndex,
    vertical: bool,
    thresholds: &ThresholdTable,
    dsp: &Dsp,
) {
    let mut view = picture.plane_mut(plane).view_mut();
    let (width, height) = (view.width(), view.height());
    debug_assert!(width.is_multiple_of(AV2_EDGE_LINES) && height.is_multiple_of(AV2_EDGE_LINES));
    let lines = EdgeLines {
        grid,
        shift: usize::from(plane != PlaneIndex::Y),
        luma: plane == PlaneIndex::Y,
        vertical,
        across_extent: if vertical { width } else { height },
        along_extent: if vertical { height } else { width },
    };
    let mut filters = vec![None; lines.along_extent / EDGE_STEP];
    // Edge line by edge line (vertical edges column by column, horizontal
    // edges row by row) keeps AVM's order along every line: a vertical
    // edge's segments of different rows share no sample, nor do a
    // horizontal edge's segments of different columns. The picture border
    // (coordinate 0) is not filtered.
    for coordinate in (EDGE_STEP..lines.across_extent).step_by(EDGE_STEP) {
        // Most lines inside large transforms filter nothing.
        if lines.filters(coordinate, thresholds, &mut filters) {
            dsp.av2_deblock_line(&mut view, coordinate, vertical, &filters);
        }
    }
}

/// The edge lines of one plane and direction.
struct EdgeLines<'a> {
    grid: &'a EdgeGrid,
    /// Chroma subsampling shift of the plane.
    shift: usize,
    luma: bool,
    vertical: bool,
    /// Plane size across and along the edges.
    across_extent: usize,
    along_extent: usize,
}

impl EdgeLines<'_> {
    /// The block covering plane sample `along` of the edge line at
    /// `across`.
    fn block_at(&self, across: usize, along: usize) -> BlockEdges {
        let (x, y) = if self.vertical {
            (across, along)
        } else {
            (along, across)
        };
        self.grid.block_at(x << self.shift, y << self.shift)
    }

    /// This plane's view of `block`.
    fn plane_block(&self, block: BlockEdges) -> PlaneBlock {
        let origin = usize::from(if self.vertical { block.x } else { block.y }) >> self.shift;
        let (tx, qindex) = if self.luma {
            (block.luma_tx, block.luma_qindex)
        } else {
            (block.chroma_tx, block.chroma_qindex)
        };
        PlaneBlock {
            tx: tx.width(),
            origin,
            qindex,
            block,
        }
    }

    /// End of `block` along the edge lines, in plane samples.
    fn along_end(&self, block: BlockEdges) -> usize {
        (usize::from(if self.vertical { block.y } else { block.x }) + usize::from(block.size))
            >> self.shift
    }

    /// The filter of every segment of the edge line at `coordinate` (q0's
    /// index across it), into `filters`; whether any segment is filtered.
    /// Segments between the same two blocks have the same filter, so it is
    /// derived once per such run.
    fn filters(
        &self,
        coordinate: usize,
        thresholds: &ThresholdTable,
        filters: &mut [Option<Av2EdgeFilter>],
    ) -> bool {
        let position = EdgePosition {
            coordinate,
            extent: self.across_extent,
            luma: self.luma,
            superblock_row: !self.vertical
                && (coordinate << self.shift).is_multiple_of(SUPERBLOCK_ROW),
        };
        let mut any = false;
        let mut along = 0;
        while along < self.along_extent {
            let block = self.block_at(coordinate, along);
            let current = self.plane_block(block);
            // Segment starts are multiples of EDGE_STEP, so a run covers
            // each segment whose start lies inside its blocks.
            let run_end = |end: usize| end.next_multiple_of(EDGE_STEP).min(self.along_extent);
            if !(coordinate - current.origin).is_multiple_of(current.tx) {
                // Not a transform edge of the q-side block: nothing along
                // it is filtered, whatever lies on the p side.
                let end = run_end(self.along_end(block));
                filters[along / EDGE_STEP..end / EDGE_STEP].fill(None);
                along = end;
                continue;
            }
            let previous = self.block_at(coordinate - 1, along);
            // The run ends where either block ends.
            let end = run_end(self.along_end(block).min(self.along_end(previous)));
            let filter = edge_filter(current, self.plane_block(previous), position, thresholds);
            any |= filter.is_some();
            filters[along / EDGE_STEP..end / EDGE_STEP].fill(filter);
            along = end;
        }
        any
    }
}

/// Where an edge lies in its plane.
#[derive(Debug, Clone, Copy)]
struct EdgePosition {
    /// Sample index of q0 across the edge.
    coordinate: usize,
    /// Plane size across the edge.
    extent: usize,
    luma: bool,
    /// A horizontal edge on a 64-row luma superblock boundary.
    superblock_row: bool,
}

/// The filter of one transform edge between `previous` (p side) and
/// `current` (q side), or `None` if it is not filtered.
fn edge_filter(
    current: PlaneBlock,
    previous: PlaneBlock,
    position: EdgePosition,
    thresholds: &ThresholdTable,
) -> Option<Av2EdgeFilter> {
    let (current_q, current_side) = thresholds.get(current.qindex);
    let (previous_q, previous_side) = thresholds.get(previous.qindex);
    let enabled = (current_q != 0 && current_side != 0) || (previous_q != 0 && previous_side != 0);
    let block_edge = position.coordinate == current.origin;
    if !enabled || (current.block.skipped_inter && !block_edge) {
        return None;
    }
    let clip = if position.luma {
        LUMA_BORDER_CLIP
    } else {
        CHROMA_BORDER_CLIP
    };
    let current_tx = if position.extent < position.coordinate + clip {
        current.tx.min(clip)
    } else {
        current.tx
    };
    let (length_neg, length_pos) = lengths(current_tx.min(previous.tx), position);
    Some(Av2EdgeFilter {
        length_neg,
        length_pos,
        q_threshold: mean(current_q, previous_q),
        side_threshold: mean(current_side, previous_side),
    })
}

/// Maximum filter lengths for the smaller transform side `tx`.
fn lengths(tx: usize, position: EdgePosition) -> (u8, u8) {
    let superblock = position.superblock_row;
    match (tx, position.luma) {
        (4, _) => LENGTH_4,
        (8, false) if superblock => CHROMA_LENGTH_8_SUPERBLOCK,
        (8, _) => LENGTH_8,
        (16, true) => LUMA_LENGTH_16,
        (_, true) if superblock => LUMA_LENGTH_32_SUPERBLOCK,
        (_, true) => LUMA_LENGTH_32,
        (_, false) if superblock => CHROMA_LENGTH_16_SUPERBLOCK,
        (_, false) => CHROMA_LENGTH_16,
    }
}

/// Rounded mean of two sides' thresholds where both are nonzero, otherwise
/// the nonzero one (a skipped side does not weaken the filter).
fn mean(current: u16, previous: u16) -> u16 {
    match (current, previous) {
        (0, other) | (other, 0) => other,
        (a, b) => (a + b).div_ceil(2),
    }
}
