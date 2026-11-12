//! Per-4x4 ("mode info") state of already coded blocks.
//!
//! AV1 derives most contexts, and the reference motion-vector list, from the
//! blocks above and to the left. Every coded block writes its state into the
//! 4x4 cells it covers; later blocks read it back.

/// AV1 "mode info" unit: 4x4 luma samples.
pub const MI_LOG2: usize = 2;

/// A motion vector in AV1 units: eighths of a luma sample, row first
/// (AV1 `Mv[]`).
///
/// Components are `i16`: a conforming vector lies strictly between
/// [`MV_LOW`] and [`MV_UPP`] (AV1 §6.10.25 `is_mv_valid`), and the
/// mode-info grid stores one per 4x4 cell (10 bytes a cell instead of 16).
/// Arithmetic on components widens to `i32` first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Av1Mv {
    /// Vertical component, 1/8 luma sample.
    pub row: i16,
    /// Horizontal component, 1/8 luma sample.
    pub col: i16,
}

/// Exclusive lower bound of a valid vector component (AV1 `MV_LOW`).
pub const MV_LOW: i32 = -(1 << 14);

/// Exclusive upper bound of a valid vector component (AV1 `MV_UPP`).
pub const MV_UPP: i32 = 1 << 14;

impl Av1Mv {
    /// The zero vector (also the `GLOBALMV` vector: global motion is never
    /// signalled, so every reference has the identity model).
    pub const ZERO: Av1Mv = Av1Mv { row: 0, col: 0 };

    /// The vector `(row, col)`, or `None` unless both components are valid
    /// (strictly between [`MV_LOW`] and [`MV_UPP`]).
    #[must_use]
    pub fn checked(row: i32, col: i32) -> Option<Self> {
        let valid = |v: i32| (MV_LOW + 1..MV_UPP).contains(&v);
        (valid(row) && valid(col)).then_some(Self {
            row: row as i16,
            col: col as i16,
        })
    }
}

/// How a coded block was predicted, as far as later contexts care.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BlockMode {
    /// Intra (or not coded yet).
    #[default]
    Intra,
    /// Inter, `NEARESTMV`.
    Nearest,
    /// Inter, `NEARMV`.
    Near,
    /// Inter, `GLOBALMV`.
    Global,
    /// Inter, `NEWMV`.
    New,
}

/// State of one 4x4 cell.
#[derive(Debug, Clone, Copy, Default)]
pub struct ModeInfo {
    /// log2 of the covering block's width/height in 4x4 units (blocks are
    /// square).
    pub size_log2_mi: u8,
    /// The block's `skip` flag.
    pub skip: bool,
    /// Prediction mode.
    pub mode: BlockMode,
    /// Intra luma mode symbol on intra blocks; [`Self::COMPOUND_INTER_TAG`] on
    /// compound `[LAST_FRAME, LAST2_FRAME]` inter blocks (`0` on single-reference
    /// inter blocks).
    pub intra_mode: u8,
    /// The block's vector (inter blocks only; list 0 for compound blocks).
    pub mv: Av1Mv,
    /// log2 of the luma transform side covering this cell (the block's own
    /// side unless an inter transform tree split it).
    pub tx_log2: u8,
    /// Inter blocks: `LAST2_FRAME` (secondary / inter-layer reference) rather
    /// than `LAST_FRAME` (primary reference).
    pub secondary_ref: bool,
}

impl ModeInfo {
    /// Tag stored in [`Self::intra_mode`] (unused on inter blocks) when the
    /// cell belongs to a compound `[LAST_FRAME, LAST2_FRAME]` inter block
    /// (`AV1 §5.11.25`), keeping [`ModeInfo`] at 10 bytes per 4x4 cell.
    pub const COMPOUND_INTER_TAG: u8 = 1;

    /// Inter (predicted from `LAST_FRAME` / `LAST2_FRAME`) rather than intra.
    #[must_use]
    pub fn is_inter(&self) -> bool {
        self.mode != BlockMode::Intra
    }

    /// Compound `[LAST_FRAME, LAST2_FRAME]` inter block (`AV1 §5.11.25`).
    #[must_use]
    pub fn is_compound(&self) -> bool {
        self.is_inter() && self.intra_mode == Self::COMPOUND_INTER_TAG
    }

    /// Coded with `NEWMV` (libaom `have_newmv_in_inter_mode`, which feeds
    /// the reference-list mode contexts).
    #[must_use]
    pub fn is_new_mv(&self) -> bool {
        self.mode == BlockMode::New
    }

    /// Side length of the covering block, in 4x4 units.
    #[must_use]
    pub fn size_mi(&self) -> usize {
        1 << self.size_log2_mi
    }
}

/// The mode-info grid of one frame (`mi_rows` x `mi_cols` cells).
#[derive(Debug, Clone)]
pub struct ModeInfoGrid {
    cells: Vec<ModeInfo>,
    /// Secondary motion vector (`RefFrame[1] = LAST2_FRAME`) for cells with
    /// [`ModeInfo::is_compound`], kept in a separate table so [`ModeInfo`] stays
    /// 10 bytes per 4x4 cell and single-reference frames never touch `mv2_cells`.
    mv2_cells: Vec<Av1Mv>,
    /// Columns, in 4x4 units.
    pub mi_cols: usize,
    /// Rows, in 4x4 units.
    pub mi_rows: usize,
}

impl ModeInfoGrid {
    /// A grid of default (intra, unskipped) cells.
    #[must_use]
    pub fn new(mi_cols: usize, mi_rows: usize) -> Self {
        Self {
            cells: vec![ModeInfo::default(); mi_cols * mi_rows],
            mv2_cells: Vec::new(),
            mi_cols,
            mi_rows,
        }
    }

    /// Reset every cell (start of a frame: no information crosses frames).
    pub fn clear(&mut self) {
        self.cells.fill(ModeInfo::default());
    }

    /// The cell at (`row`, `col`).
    #[must_use]
    pub fn at(&self, row: usize, col: usize) -> &ModeInfo {
        &self.cells[row * self.mi_cols + col]
    }

    /// The secondary vector (`RefFrame[1] = LAST2_FRAME`) at (`row`, `col`) for
    /// a compound inter cell.
    #[must_use]
    pub fn mv2_at(&self, row: usize, col: usize) -> Av1Mv {
        self.mv2_cells
            .get(row * self.mi_cols + col)
            .copied()
            .unwrap_or(Av1Mv::ZERO)
    }

    /// The cells of row `row`.
    #[must_use]
    pub fn row(&self, row: usize) -> &[ModeInfo] {
        &self.cells[row * self.mi_cols..(row + 1) * self.mi_cols]
    }

    /// Record `info` for the `side` x `side` cells from (`row`, `col`),
    /// clipped to the frame (a transform inside a larger block).
    pub fn fill_square(&mut self, row: usize, col: usize, side: usize, info: ModeInfo) {
        for r in row..(row + side).min(self.mi_rows) {
            let start = r * self.mi_cols;
            self.cells[start + col..start + (col + side).min(self.mi_cols)].fill(info);
        }
    }

    /// Record `info` for the square block of `1 << info.size_log2_mi` cells
    /// whose top-left cell is (`row`, `col`), clipped to the frame.
    pub fn fill(&mut self, row: usize, col: usize, info: ModeInfo) {
        let side = info.size_mi();
        for r in row..(row + side).min(self.mi_rows) {
            let start = r * self.mi_cols;
            self.cells[start + col..start + (col + side).min(self.mi_cols)].fill(info);
        }
    }

    /// Record secondary vector `mv2` for the `side` x `side` compound cells from
    /// (`row`, `col`), clipped to the frame.
    pub fn fill_mv2(&mut self, row: usize, col: usize, side: usize, mv2: Av1Mv) {
        if self.mv2_cells.len() < self.cells.len() {
            self.mv2_cells.resize(self.cells.len(), Av1Mv::ZERO);
        }
        for r in row..(row + side).min(self.mi_rows) {
            let start = r * self.mi_cols;
            self.mv2_cells[start + col..start + (col + side).min(self.mi_cols)].fill(mv2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_info_cell_stays_compact() {
        // One cell per 4x4 block: 57,600 at 720p, read for every block's
        // contexts and vector list.
        assert_eq!(size_of::<ModeInfo>(), 10);
    }

    #[test]
    fn checked_vectors_are_strictly_inside_the_range() {
        assert_eq!(
            Av1Mv::checked(MV_UPP - 1, MV_LOW + 1),
            Some(Av1Mv {
                row: (MV_UPP - 1) as i16,
                col: (MV_LOW + 1) as i16
            })
        );
        assert_eq!(Av1Mv::checked(MV_UPP, 0), None);
        assert_eq!(Av1Mv::checked(0, MV_LOW), None);
    }
}
