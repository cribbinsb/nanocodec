//! The static decision's evidence for one coding (`decision::is_static`;
//! docs/handoff/static-detect.md "The static decision"): what the coding in
//! progress made of each 8x8 cell so far (not coded yet, coded, or coded as
//! a copy of the primary reference at the zero vector with no luma
//! residual), and which cells are static candidates: refined at the
//! coding's step (`nc_analysis::refined`) where the analysis' 16x16 vector
//! against the reconstruction is zero.
//!
//! The candidates are computed in one pass as the coding begins, not per
//! call: every reader (planner, RD split, skip run, static skip, leaf) asks
//! of each of its nodes, and evaluating the refined test per call cost a
//! moving clip about 3 % of its instructions for a decision that almost
//! never fires there (`frame_cost`, H.264 veryfast, ducks, 093f6729e:
//! `is_static` 1.46 M instructions a frame, the per-cell vector reads and
//! copies another 0.9 M). A coding where no aligned square of the
//! codec's smallest block is all refined (most frames of moving content)
//! builds neither the zero vectors nor the neighbour map: no block of it
//! can be static.
//!
//! The 16x16 vectors are read from the motion field once as the coding
//! begins, not per call: the decision is asked of each block by several
//! readers (planner, RD split, skip run, static skip), and reading the
//! aggregated field per call cost about 1.5 % of an H.264 medium T0 frame
//! (`frame_cost`, `static_chirla_s000c3`).
//!
//! One map per encoder, cleared as each coding of a frame begins; every
//! site that reports a coded leaf to the reuse term reports it here too
//! (`Encoder::note_coded_block`).

use crate::decision::PRE_ANALYSIS_BLOCK_LOG2;
use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::{Grid, MotionAnalysis};

/// The analysis field size the zero-vector evidence is read at (16x16:
/// the whole-pool records' macroblock vector; the 8x8 search's best on a
/// still block is often a sample off zero).
const ZERO_LOG2: u8 = PRE_ANALYSIS_BLOCK_LOG2 + 1;

/// Which static decision a coding reads (`decision::is_static`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) enum StaticRule {
    /// The scene's noise-relative static flag on every cell: where the
    /// refined fast path is off (`decision.refined_skip` 0).
    #[default]
    Scene,
    /// The refined rule at sample step `step` (`nc_analysis::refined`)
    /// with zero analysis vectors and still neighbours, the smallest block
    /// of side `1 << min_log2`: with the fast path on.
    Refined {
        /// The coding's sample step.
        step: f32,
        /// The codec's smallest block.
        min_log2: u8,
    },
}

/// One cell write of [`StaticEvidence::coded`], journalled so a discarded
/// trial coding can be undone and a kept one put back (`engine_trial.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EvidenceWrite {
    cell: u32,
    before: Coded,
    after: Coded,
}

/// A cell's state in the coding in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Coded {
    /// Not coded yet: still where its 16x16 analysis vector is zero.
    #[default]
    Pending,
    /// Coded as a zero-vector copy: still.
    Copy,
    /// Coded otherwise.
    Other,
}

/// The evidence of the coding in progress (module docs): the candidates
/// one flag per 8x8 cell, raster order, so the decision's main test is a
/// run of flags read with no per-cell lookup (read through lookups per
/// call, the tests cost an H.264 veryfast frame of a static clip about 2 M
/// instructions, `frame_cost`); the neighbour state one per cell.
#[derive(Debug, Default)]
pub(crate) struct StaticEvidence {
    cols: usize,
    rows: usize,
    /// Per cell: what the coding made of it so far (built only while
    /// `active`).
    coded: Vec<Coded>,
    /// Every write to `coded` this coding, in order: trials mark, undo and
    /// restore by its length.
    journal: Vec<EvidenceWrite>,
    /// The 16x16 squares whose analysis vector is zero (`None` while not
    /// `active`).
    zero: Option<Grid<bool>>,
    /// Per cell: a static candidate, refined at the coding's step with a
    /// zero analysis vector on the 16x16 square holding it.
    candidate: Vec<bool>,
    /// Whether any block may be static under the refined rule: without
    /// one, nothing else is built or tracked (no reader asks for
    /// neighbours past `all_static`).
    active: bool,
    /// The coding's rule.
    rule: StaticRule,
}

impl StaticEvidence {
    /// Begin a coding of a `width` x `height` luma picture with
    /// pre-analysis `pre` and motion `motion` (none on a key frame) under
    /// `rule`: every cell not coded, and the candidates.
    pub(crate) fn begin(
        &mut self,
        (width, height): (usize, usize),
        (pre, motion): (Option<&PreAnalysis>, Option<&MotionAnalysis>),
        rule: StaticRule,
    ) {
        let cell = 1usize << PRE_ANALYSIS_BLOCK_LOG2;
        (self.cols, self.rows) = (width.div_ceil(cell), height.div_ceil(cell));
        let cells = self.cols * self.rows;
        self.coded.clear();
        self.journal.clear();
        self.candidate.clear();
        self.zero = None;
        self.active = false;
        self.rule = rule;
        let StaticRule::Refined { step, min_log2 } = rule else {
            if let Some(pre) = pre {
                let (analysed_cols, cells) = pre.scene().static_cells();
                self.fill_candidates(analysed_cols, cells);
            }
            self.candidate.resize(cells, false);
            return;
        };
        // The smallest block the decision is asked about, in cells: no
        // block is static unless an aligned square of this side is all
        // candidates.
        let side = 1usize << min_log2.saturating_sub(PRE_ANALYSIS_BLOCK_LOG2);
        // Refined first: on moving content no such square is, and the
        // coding then reads and tracks nothing more (`active`; module docs).
        let field = pre
            .zip(motion)
            .map(|(pre, motion)| motion.residual_with(pre));
        if let Some(field) = field {
            let (analysed_cols, refined) = field.refined_cells(field.refined_limit_at(step));
            self.fill_candidates(analysed_cols, refined);
        }
        self.candidate.resize(cells, false);
        self.zero = field
            .filter(|_| self.any_square(side))
            .and_then(|field| field.zero_best(ZERO_LOG2));
        if let Some(zero) = &self.zero {
            let shift = ZERO_LOG2 - PRE_ANALYSIS_BLOCK_LOG2;
            for (row, candidates) in self.candidate.chunks_exact_mut(self.cols).enumerate() {
                let squares = zero.row_run(0, row >> shift, zero.cols());
                let mut pairs = candidates.chunks_mut(1 << shift);
                for (pair, &zero) in pairs.by_ref().zip(squares) {
                    if !zero {
                        pair.fill(false);
                    }
                }
                // Cells past the zero grid's edge.
                pairs.for_each(|pair| pair.fill(false));
            }
        }
        self.active = self.zero.is_some() && self.any_square(side);
        if self.active {
            self.coded.resize(cells, Coded::Pending);
        } else {
            self.zero = None;
            self.candidate.clear();
            self.candidate.resize(cells, false);
        }
    }

    /// The candidates from `analysed`, raster order on a grid
    /// `analysed_cols` wide. The analysed grid may be narrower and shorter
    /// than the coded picture's (padded to the block size): its cells beyond
    /// are never candidates, as a block reaching outside the analysis is
    /// never static.
    fn fill_candidates(&mut self, analysed_cols: usize, analysed: impl Iterator<Item = bool>) {
        if analysed_cols == self.cols {
            self.candidate.extend(analysed.take(self.cols * self.rows));
            return;
        }
        let used = analysed_cols.min(self.cols);
        let mut analysed = analysed;
        for _ in 0..self.rows {
            let start = self.candidate.len();
            self.candidate.extend(analysed.by_ref().take(used));
            // A wider analysed grid's surplus, then the padding.
            analysed.by_ref().take(analysed_cols - used).for_each(drop);
            self.candidate.resize(start + self.cols, false);
        }
    }

    /// Whether the coding reads the refined rule (with still neighbours;
    /// the scene rule reads the cells alone): the refined fast path's
    /// evidence, measured against the reference the coding copies from.
    pub(crate) fn refined(&self) -> bool {
        matches!(self.rule, StaticRule::Refined { .. })
    }

    /// Whether some aligned square of `side` cells is all candidates.
    fn any_square(&self, side: usize) -> bool {
        let cols = self.cols - self.cols % side;
        (0..self.rows / side).any(|square_row| {
            let top = square_row * side * self.cols;
            (0..cols).step_by(side).any(|col| {
                (0..side).all(|r| {
                    let start = top + r * self.cols + col;
                    self.candidate[start..start + side].iter().all(|&c| c)
                })
            })
        })
    }

    /// The block at luma (`x`, `y`) of `extent` luma samples was coded,
    /// as a copy where `copy`.
    pub(crate) fn coded(&mut self, (x, y): (usize, usize), extent: (usize, usize), copy: bool) {
        if !self.active {
            return;
        }
        let state = if copy { Coded::Copy } else { Coded::Other };
        // A block narrower than a cell shares it: a cell any of whose
        // blocks was coded otherwise is never a still neighbour.
        let (c0, r0) = (x >> PRE_ANALYSIS_BLOCK_LOG2, y >> PRE_ANALYSIS_BLOCK_LOG2);
        let cols = (extent.0 >> PRE_ANALYSIS_BLOCK_LOG2).max(1);
        let rows = (extent.1 >> PRE_ANALYSIS_BLOCK_LOG2).max(1);
        let columns = c0.min(self.cols)..(c0 + cols).min(self.cols);
        for r in r0..(r0 + rows).min(self.rows) {
            let start = r * self.cols;
            for cell in start + columns.start..start + columns.end {
                if !(state == Coded::Copy && self.coded[cell] == Coded::Other) {
                    self.write(cell, state);
                }
            }
        }
    }

    /// Set cell `cell` to `after`, journalled.
    fn write(&mut self, cell: usize, after: Coded) {
        let before = std::mem::replace(&mut self.coded[cell], after);
        if before != after {
            // Cells number under 2^32 (a picture of 2^16 x 2^16 luma).
            let cell = u32::try_from(cell).expect("a cell index fits u32");
            self.journal.push(EvidenceWrite {
                cell,
                before,
                after,
            });
        }
    }

    /// Where a trial coding begins.
    pub(crate) fn mark(&self) -> usize {
        self.journal.len()
    }

    /// Undo every write since `mark`.
    pub(crate) fn undo(&mut self, mark: usize) {
        while self.journal.len() > mark {
            let write = self
                .journal
                .pop()
                .expect("the journal is longer than the mark");
            self.coded[write.cell as usize] = write.before;
        }
    }

    /// The writes since `mark`, into `kept`.
    pub(crate) fn keep(&self, mark: usize, kept: &mut Vec<EvidenceWrite>) {
        kept.clear();
        kept.extend_from_slice(&self.journal[mark.min(self.journal.len())..]);
    }

    /// Undo every write since `mark` and apply `kept` (a trial's writes
    /// from the same mark) again.
    pub(crate) fn restore(&mut self, mark: usize, kept: &[EvidenceWrite]) {
        self.undo(mark);
        for write in kept {
            self.write(write.cell as usize, write.after);
        }
    }

    /// Whether cell (`col`, `row`), inside the picture, counts as a still
    /// neighbour now: coded as a zero-vector copy, or not coded yet with a
    /// zero 16x16 analysis vector.
    fn still(&self, zero: &Grid<bool>, col: usize, row: usize) -> bool {
        match self.coded[row * self.cols + col] {
            Coded::Copy => true,
            Coded::Other => false,
            Coded::Pending => {
                let shift = ZERO_LOG2 - PRE_ANALYSIS_BLOCK_LOG2;
                zero.try_get((col >> shift) as isize, (row >> shift) as isize)
                    .copied()
                    .unwrap_or(false)
            }
        }
    }

    /// Whether the cells left of and above the block of `extent` cells at
    /// `first` are still: each coded in this coding as a zero-vector copy,
    /// or not coded yet with a zero 16x16 analysis vector; a cell outside
    /// the picture does not count against it (table:
    /// `decision::is_static`).
    pub(crate) fn neighbours_still(
        &self,
        (col, row): (usize, usize),
        (cols, rows): (usize, usize),
    ) -> bool {
        let Some(zero) = self.zero.as_ref().filter(|_| self.active) else {
            return false;
        };
        let left = col.checked_sub(1).filter(|&left| left < self.cols);
        let left_still = left.is_none_or(|left| {
            (row..(row + rows).min(self.rows)).all(|r| self.still(zero, left, r))
        });
        let above = row.checked_sub(1).filter(|&above| above < self.rows);
        left_still
            && above.is_none_or(|above| {
                (col.min(self.cols)..(col + cols).min(self.cols))
                    .all(|c| self.still(zero, c, above))
            })
    }

    /// Whether every cell of the block of `extent` cells at `first` is a
    /// static candidate (refined at the coding's step, zero analysis
    /// vector); false where the block reaches outside the picture.
    pub(crate) fn all_static(
        &self,
        (col, row): (usize, usize),
        (cols, rows): (usize, usize),
    ) -> bool {
        col + cols <= self.cols
            && row + rows <= self.rows
            && (row..row + rows).all(|r| {
                let start = r * self.cols;
                self.candidate[start + col..start + col + cols]
                    .iter()
                    .all(|&candidate| candidate)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_analysis::preanalysis::BlockStats;

    #[test]
    fn a_coded_block_sets_its_cells_and_nothing_else() {
        // No cell has a zero analysis vector (as `begin` leaves a frame
        // with one candidate somewhere else), so the map is tracked.
        let mut map = StaticEvidence {
            cols: 4,
            rows: 3,
            coded: vec![Coded::Pending; 12],
            zero: Some(Grid::from_cells(2, 2, vec![false; 4])),
            candidate: vec![false; 12],
            active: true,
            rule: StaticRule::Refined {
                step: 1.0,
                min_log2: 4,
            },
            journal: Vec::new(),
        };
        map.coded((8, 8), (16, 16), true);
        map.coded((0, 0), (8, 8), false);
        // Cell (1, 1)'s left neighbour (0, 1) is pending at a non-zero vector.
        assert!(!map.neighbours_still((1, 1), (1, 1)));
        // Cell (2, 2)'s left and top neighbours are the copy.
        assert!(map.neighbours_still((2, 2), (1, 1)));
        // Cell (1, 0)'s left neighbour was coded, not as a copy.
        assert!(!map.neighbours_still((1, 0), (1, 1)));
        // Cell (0, 0): no neighbour inside the picture.
        assert!(map.neighbours_still((0, 0), (1, 1)));
        assert!(!map.all_static((0, 0), (1, 1)));
        assert!(
            !map.all_static((3, 2), (2, 1)),
            "reaches outside the picture"
        );
    }

    #[test]
    fn a_frame_without_a_refined_cell_tracks_nothing() {
        let mut map = StaticEvidence::default();
        let rule = StaticRule::Refined {
            step: 1.0,
            min_log2: 4,
        };
        map.begin((32, 24), (None, None), rule);
        map.coded((8, 8), (16, 16), true);
        assert!(!map.all_static((2, 2), (1, 1)));
        assert!(!map.neighbours_still((2, 2), (1, 1)));
    }

    #[test]
    fn a_coded_picture_taller_than_its_analysis_is_read_on_the_analysed_grid() {
        // 32x16 analysed (4 x 2 cells), coded padded to 32x24 (3 rows): the
        // c8i screen of cf9191594 panicked on such a geometry (360-line
        // clips, coded 368).
        let still = BlockStats::new(64 * 100, 0, Some(0), true);
        let pre = PreAnalysis::from_blocks(Grid::filled(4, 2, still), 1.0);
        let mut map = StaticEvidence::default();
        let rule = StaticRule::Refined {
            step: 20.0,
            min_log2: 3,
        };
        map.begin((32, 24), (Some(&pre), None), rule);
        // No motion field: no zero vectors, so nothing is static.
        assert!(!map.all_static((0, 0), (1, 1)));
        assert!(!map.all_static((0, 2), (1, 1)));
        // The scene rule: the analysed cells' flags, the padding row not.
        map.begin((32, 24), (Some(&pre), None), StaticRule::Scene);
        assert!(map.all_static((0, 0), (4, 2)));
        assert!(!map.all_static((0, 2), (1, 1)));
    }

    #[test]
    fn a_discarded_trial_leaves_no_neighbour_state() {
        let mut map = StaticEvidence {
            cols: 4,
            rows: 2,
            coded: vec![Coded::Pending; 8],
            zero: Some(Grid::from_cells(2, 1, vec![true; 2])),
            candidate: vec![true; 8],
            active: true,
            rule: StaticRule::Refined {
                step: 1.0,
                min_log2: 3,
            },
            journal: Vec::new(),
        };
        // Leaf trial: the 16x16 at (0, 0) coded, not a copy.
        let mark = map.mark();
        map.coded((0, 0), (16, 16), false);
        let mut leaf = Vec::new();
        map.keep(mark, &mut leaf);
        assert!(!map.neighbours_still((2, 0), (1, 1)));
        map.undo(mark);
        // Split trial: its rightmost children copied.
        map.coded((0, 0), (8, 16), false);
        map.coded((8, 0), (8, 16), true);
        assert!(map.neighbours_still((2, 0), (1, 1)));
        // The leaf wins: its state, none of the split's.
        map.restore(mark, &leaf);
        assert!(!map.neighbours_still((2, 0), (1, 1)));
        // And the split's again, when it is kept instead.
        let mut split = Vec::new();
        map.undo(mark);
        map.coded((0, 0), (8, 16), false);
        map.coded((8, 0), (8, 16), true);
        map.keep(mark, &mut split);
        map.undo(mark);
        assert!(map.neighbours_still((2, 0), (1, 1)), "pending, zero vector");
        map.restore(mark, &split);
        assert!(map.neighbours_still((2, 0), (1, 1)));
        map.undo(mark);
        map.coded((0, 0), (16, 16), false);
        map.restore(mark, &split);
        assert_eq!(map.coded[1], Coded::Copy);
    }
}
