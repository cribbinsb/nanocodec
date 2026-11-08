//! Per-4x4 ("mode info") state of already coded blocks.
//!
//! AV1 derives most contexts, and the reference motion-vector list, from the
//! blocks above and to the left. Every coded block writes its state into the
//! 4x4 cells it covers; later blocks read it back.

/// AV1 "mode info" unit: 4x4 luma samples.
pub const MI_LOG2: usize = 2;

/// A motion vector in AV1 units: eighths of a luma sample, row first
/// (AV1 `Mv[]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Av1Mv {
    /// Vertical component, 1/8 luma sample.
    pub row: i32,
    /// Horizontal component, 1/8 luma sample.
    pub col: i32,
}

impl Av1Mv {
    /// The zero vector (also the `GLOBALMV` vector: global motion is never
    /// signalled, so every reference has the identity model).
    pub const ZERO: Av1Mv = Av1Mv { row: 0, col: 0 };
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
    /// Intra luma mode symbol, for key-frame neighbour CDF contexts.
    pub intra_mode: u8,
    /// The block's vector (inter blocks only).
    pub mv: Av1Mv,
    /// log2 of the luma transform side covering this cell (the block's own
    /// side unless an inter transform tree split it).
    pub tx_log2: u8,
}

impl ModeInfo {
    /// Inter (predicted from `LAST_FRAME`) rather than intra.
    #[must_use]
    pub fn is_inter(&self) -> bool {
        self.mode != BlockMode::Intra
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
}
