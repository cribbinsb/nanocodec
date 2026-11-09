//! The decoder's motion store: the references, vectors, inter mode,
//! interpolation filters and size of the block covering each 4x4 unit
//! (AV1 §6.10 `RefFrames`, `Mvs`, `YModes`, `InterpFilters`, `MiSizes`),
//! as the reference MV stack (`super::mv_stack`, §7.10.2), the filter
//! contexts, OBMC and warped motion read them from blocks decoded
//! earlier.
//!
//! The stack reads only rows 1 to 5 above a block and columns 1 to 5 to
//! its left (§7.10.2.2–3 scan rows -1, -3, -5, shifted by one for blocks
//! at odd positions, and the corners next to row/column -1). Any unit it
//! reads therefore lies within [`CANDIDATE_REACH`] units of the bottom or
//! right edge of the block covering it, so a block writes only those
//! units: a 64x64 block writes 5 rows and 5 columns, not 16x16 cells.
//! Units inside a block are never read again in that frame, so the store
//! is reused across frames without clearing.
use super::block_size::BlockSize;
use crate::backend::Av1Mv;
use nc_dsp::av1_mc::filter::{Av1Filter, Av1Filters};

/// `NONE` in `RefFrame[1]` (single prediction, §6.10.24).
pub(crate) const NONE_FRAME: i8 = -1;
/// `INTRA_FRAME` in `RefFrame[0]`.
pub(crate) const INTRA_FRAME: i8 = 0;
/// Rows (columns) above (left of) a block the MV stack reads.
const CANDIDATE_REACH: usize = 5;

/// The inter `YMode` of a block (§6.10.22). The compound modes join with
/// compound prediction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[expect(
    clippy::enum_variant_names,
    reason = "the specification's names (NEARESTMV, NEARMV, GLOBALMV, NEWMV)"
)]
pub(crate) enum InterMode {
    #[default]
    NearestMv = 0,
    NearMv = 1,
    GlobalMv = 2,
    NewMv = 3,
}

impl InterMode {
    /// Every mode, by discriminant.
    const ALL: [Self; 4] = [Self::NearestMv, Self::NearMv, Self::GlobalMv, Self::NewMv];

    /// A mode that codes a vector difference (libaom
    /// `have_newmv_in_inter_mode`): counted for the `new_mv` context.
    pub(crate) fn has_new_mv(self) -> bool {
        self == Self::NewMv
    }
    /// `GLOBALMV` (or `GLOBAL_GLOBALMV`).
    pub(crate) fn is_global(self) -> bool {
        self == Self::GlobalMv
    }
}

/// Fields of [`MotionCell`]'s packed `info`: block width and height
/// (log2 of 4x4 units), inter mode, vertical and horizontal filter.
const WIDTH_SHIFT: u32 = 0;
const HEIGHT_SHIFT: u32 = 3;
const MODE_SHIFT: u32 = 6;
const FILTER_Y_SHIFT: u32 = 10;
const FILTER_X_SHIFT: u32 = 12;
const SIZE_MASK: u16 = 7;
const MODE_MASK: u16 = 15;
const FILTER_MASK: u16 = 3;

/// One 4x4 unit: the block covering it, in 12 bytes padded to 16 so that
/// recording a block stores one 128-bit vector per unit (three scalar
/// stores per unit at 12 bytes cost ~40M instructions on static 720p).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C, align(16))]
pub(crate) struct MotionCell {
    /// `Mvs[][][list]`; zero for unused lists.
    pub mv: [Av1Mv; 2],
    /// `RefFrames[][][list]`: [`INTRA_FRAME`] and [`NONE_FRAME`] for
    /// intra blocks, [`INTRA_FRAME`] second for inter-intra.
    pub refs: [i8; 2],
    /// Size, mode and filters, packed (`*_SHIFT`).
    info: u16,
}

impl MotionCell {
    /// An inter block of `size`.
    pub(crate) fn inter(
        size: BlockSize,
        refs: [i8; 2],
        mode: InterMode,
        mv: [Av1Mv; 2],
        filters: Av1Filters,
    ) -> Self {
        let info = (u16::from(size.width_mi_log2()) << WIDTH_SHIFT)
            | (u16::from(size.height_mi_log2()) << HEIGHT_SHIFT)
            | ((mode as u16) << MODE_SHIFT)
            | ((filters.y as u16) << FILTER_Y_SHIFT)
            | ((filters.x as u16) << FILTER_X_SHIFT);
        Self { mv, refs, info }
    }
    /// An intra block of `size`.
    pub(crate) fn intra(size: BlockSize) -> Self {
        Self::inter(
            size,
            [INTRA_FRAME, NONE_FRAME],
            InterMode::default(),
            [Av1Mv::ZERO; 2],
            Av1Filters::both(Av1Filter::Regular),
        )
    }
    pub(crate) fn is_inter(&self) -> bool {
        self.refs[0] > INTRA_FRAME
    }
    /// `Num_4x4_Blocks_Wide` of the block.
    pub(crate) fn width_mi(&self) -> usize {
        1 << ((self.info >> WIDTH_SHIFT) & SIZE_MASK)
    }
    /// `Num_4x4_Blocks_High` of the block.
    pub(crate) fn height_mi(&self) -> usize {
        1 << ((self.info >> HEIGHT_SHIFT) & SIZE_MASK)
    }
    /// The block's inter mode (meaningless for intra blocks).
    pub(crate) fn mode(&self) -> InterMode {
        InterMode::ALL[usize::from((self.info >> MODE_SHIFT) & MODE_MASK)]
    }
    /// The block's interpolation filters (`InterpFilters`).
    pub(crate) fn filters(&self) -> Av1Filters {
        let filter = |shift: u32| Av1Filter::ALL[usize::from((self.info >> shift) & FILTER_MASK)];
        Av1Filters {
            x: filter(FILTER_X_SHIFT),
            y: filter(FILTER_Y_SHIFT),
        }
    }
}

/// The motion store of one frame, in 4x4 units.
#[derive(Debug, Default)]
pub(crate) struct MotionGrid {
    cells: Vec<MotionCell>,
    mi_cols: usize,
    mi_rows: usize,
}

impl MotionGrid {
    /// Size the store for a frame of `mi_cols` x `mi_rows` units. Every
    /// unit the MV stack reads is written by this frame first, so a store
    /// of the same size is kept as it is.
    pub(crate) fn start_frame(&mut self, mi_cols: usize, mi_rows: usize) {
        if (self.mi_cols, self.mi_rows) != (mi_cols, mi_rows) {
            self.cells = vec![MotionCell::intra(BlockSize::BLOCK_4X4); mi_cols * mi_rows];
            self.mi_cols = mi_cols;
            self.mi_rows = mi_rows;
        }
    }
    /// The unit at (`mi_row`, `mi_col`), inside the frame.
    pub(crate) fn at(&self, mi_row: usize, mi_col: usize) -> &MotionCell {
        &self.cells[mi_row * self.mi_cols + mi_col]
    }
    /// Record the block `cell` at (`mi_col`, `mi_row`): the units of it
    /// within [`CANDIDATE_REACH`] of its bottom or right edge, inside the
    /// frame.
    pub(crate) fn fill(&mut self, (mi_col, mi_row): (usize, usize), cell: MotionCell) {
        let w4 = cell.width_mi().min(self.mi_cols - mi_col);
        let h4 = cell.height_mi().min(self.mi_rows - mi_row);
        let inner_rows = h4.saturating_sub(CANDIDATE_REACH);
        let right = w4.saturating_sub(CANDIDATE_REACH);
        let start = mi_row * self.mi_cols + mi_col;
        let mut rows = self.cells[start..].chunks_mut(self.mi_cols).take(h4);
        for row in rows.by_ref().take(inner_rows) {
            row[right..w4].fill(cell);
        }
        for row in rows {
            row[..w4].fill(cell);
        }
    }
}
