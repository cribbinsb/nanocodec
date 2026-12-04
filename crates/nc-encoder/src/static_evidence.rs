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
//! copies another 0.9 M).
//!
//! The pass writes one eligibility flag per *unit*, the codec's smallest
//! block (H.264: the 16x16 macroblock, its four 8x8 cells all tested;
//! other codecs: the 8x8 cell), so the decision's main test reads one flag
//! per unit of the block asked. A unit is eligible where every cell of it
//! is refined and the 16x16 analysis vector over each is zero; the zero
//! vector is read first, so on moving content the pass reads one vector a
//! unit and tests no cell. A coding with no eligible unit (most frames of
//! moving content) tracks nothing more: no block of it can be static.
//! Built as a cell map, a square scan, a zero-vector grid and a mask, the
//! same answer cost a 720p moving clip about 1 M instructions a frame
//! (`frame_cost`, H.264 veryfast, ducks, aeae3e18d).
//!
//! With the fast path off (or off the reference, or on a moving camera)
//! nothing is built (`StaticRule::Scene`): `decision::is_static` reads the
//! scene's flags as main does, and the coding costs what main's does.
//!
//! One map per encoder, cleared as each coding of a frame begins; every
//! site that reports a coded leaf to the reuse term reports it here too
//! (`Encoder::note_coded_block`).

use crate::decision::PRE_ANALYSIS_BLOCK_LOG2;
use nc_analysis::MotionAnalysis;
use nc_analysis::preanalysis::PreAnalysis;

/// The analysis field size the zero-vector evidence is read at (16x16:
/// the whole-pool records' macroblock vector; the 8x8 search's best on a
/// still block is often a sample off zero).
const ZERO_LOG2: u8 = PRE_ANALYSIS_BLOCK_LOG2 + 1;
/// The zero-vector square's side in cells, log2.
const ZERO_SHIFT: u8 = ZERO_LOG2 - PRE_ANALYSIS_BLOCK_LOG2;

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

/// The evidence of the coding in progress (module docs): one eligibility
/// flag per unit, raster order, so the decision's main test is a run of
/// flags read with no per-cell lookup; the neighbour state one per cell.
#[derive(Debug, Default)]
pub(crate) struct StaticEvidence {
    /// The picture in cells.
    cols: usize,
    rows: usize,
    /// A unit's side in cells, log2 (module docs).
    unit_shift: u8,
    /// Units per row (a partial unit at the picture's edge is never
    /// eligible).
    unit_cols: usize,
    /// Per unit, one bit: every cell a candidate (refined rule: refined at
    /// the coding's step, with a zero analysis vector on the 16x16 square
    /// holding it).
    eligible: BitRows,
    /// Per unit row: whether any unit of it is eligible.
    eligible_rows: Vec<bool>,
    /// Per 16x16 square, one bit, rows of `zero_words` words
    /// (`Residual::zero_best_into`): whether the analysis vector is zero
    /// (the neighbour test of a cell not coded yet).
    zero: Vec<u64>,
    /// The zero-vector grid's size in squares.
    zero_size: (usize, usize),
    /// Words per row of `zero`.
    zero_words: usize,
    /// Per cell: what the coding made of it so far (built only while
    /// `active`).
    coded: Vec<Coded>,
    /// Every write to `coded` this coding since its first trial began,
    /// in order: trials mark, undo and restore by its length.
    journal: Vec<EvidenceWrite>,
    /// Whether a trial has marked the journal this coding: writes before
    /// the first mark are never undone, so they are not journalled (a
    /// coding without trials, H.264's, journals nothing).
    journalling: bool,
    /// Whether any block may be static under the refined rule: without
    /// one, nothing else is tracked (no reader asks for neighbours past
    /// `all_static`).
    active: bool,
    /// The coding's rule.
    rule: StaticRule,
}

impl StaticEvidence {
    /// Begin a coding of a `width` x `height` luma picture with
    /// pre-analysis `pre` and motion `motion` (none on a key frame) under
    /// `rule`: every cell not coded, and the eligible units.
    pub(crate) fn begin(
        &mut self,
        (width, height): (usize, usize),
        (pre, motion): (Option<&PreAnalysis>, Option<&MotionAnalysis>),
        rule: StaticRule,
    ) {
        let cell = 1usize << PRE_ANALYSIS_BLOCK_LOG2;
        (self.cols, self.rows) = (width.div_ceil(cell), height.div_ceil(cell));
        self.journal.clear();
        self.journalling = false;
        self.active = false;
        self.rule = rule;
        self.eligible.clear();
        self.eligible_rows.clear();
        // The scene rule builds nothing: `decision::is_static` reads the
        // scene's flags as main does.
        let StaticRule::Refined { step, min_log2 } = rule else {
            return;
        };
        self.unit_shift = min_log2.saturating_sub(PRE_ANALYSIS_BLOCK_LOG2);
        let side = 1usize << self.unit_shift;
        self.unit_cols = self.cols.div_ceil(side);
        let unit_rows = self.rows.div_ceil(side);
        let Some(field) = pre
            .zip(motion)
            .map(|(pre, motion)| motion.residual_with(pre))
        else {
            return;
        };
        let Some(zero_size) = field.zero_best_into(ZERO_LOG2, &mut self.zero) else {
            return;
        };
        self.zero_size = zero_size;
        self.zero_words = zero_size.0.div_ceil(WORD_BITS);
        self.eligible.reset(self.unit_cols, unit_rows);
        self.eligible_rows.resize(unit_rows, false);
        let refined = field.refined_cells(field.refined_limit_at(step));
        // A unit lies within one zero-vector square (no codec's smallest
        // block is larger than 16x16): a square's bit covers its units.
        debug_assert!(self.unit_shift <= ZERO_SHIFT);
        let spread = ZERO_SHIFT - self.unit_shift;
        // Units wholly inside the picture's columns (a partial unit at the
        // edge is never eligible).
        let inside_units = self.cols >> self.unit_shift;
        let zero_rows = zero_size.1;
        for unit_row in 0..unit_rows {
            let row = unit_row << self.unit_shift;
            let zero_row = row >> ZERO_SHIFT;
            // A unit reaching below the picture or the field: none.
            if zero_row >= zero_rows || row + side > self.rows {
                continue;
            }
            let zero = &self.zero[zero_row * self.zero_words..(zero_row + 1) * self.zero_words];
            // The unit's first and last cell rows (one row at 8x8), fetched
            // only for a row segment with a candidate: on moving content
            // most segments' zero word is empty and no cell is tested.
            let mut cells = None;
            let mut any = false;
            for word in 0..self.eligible.words_per_row {
                let mut candidates = spread_bits(zero, word, spread)
                    & low_bits(inside_units.saturating_sub(word * WORD_BITS));
                let mut eligible = 0u64;
                while candidates != 0 {
                    let bit = candidates.trailing_zeros() as usize;
                    candidates &= candidates - 1;
                    let col = (word * WORD_BITS + bit) << self.unit_shift;
                    let (first, last) = cells
                        .get_or_insert_with(|| (refined.row(row), refined.row(row + side - 1)));
                    let refined_unit = |cells: &nc_analysis::RefinedRow<'_>| {
                        (col..col + side).all(|c| cells.get(c))
                    };
                    // H.264: a failed cell of the first row skips the second.
                    if refined_unit(first) && (side == 1 || refined_unit(last)) {
                        eligible |= 1 << bit;
                    }
                }
                self.eligible.words[unit_row * self.eligible.words_per_row + word] = eligible;
                any |= eligible != 0;
            }
            self.eligible_rows[unit_row] = any;
            self.active |= any;
        }
        if self.active {
            self.reset_tracked_rows(unit_rows);
        }
    }

    /// Whether the coded state of the cells of unit row `unit_row` is
    /// tracked: only where it or the row below has an eligible unit, the
    /// only blocks whose neighbours are read (left: the same rows; above:
    /// the row above). Elsewhere the state is left as it is, unread.
    #[inline]
    fn tracks(&self, unit_row: usize) -> bool {
        // Under the refined rule only: the scene rule reads no neighbour.
        let eligible = |row| self.eligible_rows.get(row) == Some(&true);
        self.active && (eligible(unit_row) || eligible(unit_row + 1))
    }

    /// Whether any unit row from luma row `y` down `height` rows is
    /// tracked ([`Self::tracks`]).
    #[inline]
    fn tracks_any(&self, y: usize, height: usize) -> bool {
        let shift = PRE_ANALYSIS_BLOCK_LOG2 + self.unit_shift;
        (y >> shift..=(y + height.max(1) - 1) >> shift).any(|unit_row| self.tracks(unit_row))
    }

    /// Every tracked cell not coded yet; the others are left unread (no
    /// clearing of the whole map a frame).
    fn reset_tracked_rows(&mut self, unit_rows: usize) {
        let cells = self.cols * self.rows;
        if self.coded.len() != cells {
            self.coded.clear();
            self.coded.resize(cells, Coded::Pending);
            return;
        }
        let rows_per_unit = 1 << self.unit_shift;
        for unit_row in 0..unit_rows {
            if !self.tracks(unit_row) {
                continue;
            }
            let first = unit_row * rows_per_unit * self.cols;
            let end = ((unit_row + 1) * rows_per_unit).min(self.rows) * self.cols;
            self.coded[first..end].fill(Coded::Pending);
        }
    }

    /// Whether the coding reads the refined rule (with still neighbours;
    /// the scene rule reads the cells alone): the refined fast path's
    /// evidence, measured against the reference the coding copies from.
    #[inline]
    pub(crate) fn refined(&self) -> bool {
        matches!(self.rule, StaticRule::Refined { .. })
    }

    /// Whether the 16x16 analysis vector over cell (`col`, `row`) is zero;
    /// false past the field's edge.
    #[inline]
    fn zero_at(&self, col: usize, row: usize) -> bool {
        let (zero_col, zero_row) = (col >> ZERO_SHIFT, row >> ZERO_SHIFT);
        let (zero_cols, zero_rows) = self.zero_size;
        zero_col < zero_cols
            && zero_row < zero_rows
            && self.zero[zero_row * self.zero_words + zero_col / WORD_BITS]
                >> (zero_col % WORD_BITS)
                & 1
                != 0
    }

    /// The block at luma (`x`, `y`) of `extent` luma samples was coded,
    /// as a copy where `copy`.
    #[inline]
    pub(crate) fn coded(&mut self, origin: (usize, usize), extent: (usize, usize), copy: bool) {
        // Nothing is tracked under the scene rule or without an eligible
        // unit: one flag read a coded block.
        if self.active {
            self.coded_tracked(origin, extent, copy);
        }
    }

    /// [`Self::coded`] while the refined rule tracks neighbours.
    fn coded_tracked(&mut self, (x, y): (usize, usize), extent: (usize, usize), copy: bool) {
        if !self.tracks_any(y, extent.1) {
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
            if !self.journalling {
                // No trial open: a plain write of the row's cells.
                let cells = &mut self.coded[start + columns.start..start + columns.end];
                for cell in cells {
                    if !(state == Coded::Copy && *cell == Coded::Other) {
                        *cell = state;
                    }
                }
                continue;
            }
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
        if self.journalling && before != after {
            // Cells number under 2^32 (a picture of 2^16 x 2^16 luma).
            let cell = u32::try_from(cell).expect("a cell index fits u32");
            self.journal.push(EvidenceWrite {
                cell,
                before,
                after,
            });
        }
    }

    /// Where a trial coding begins: writes are journalled from here on.
    pub(crate) fn mark(&mut self) -> usize {
        self.journalling = true;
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
    fn still(&self, col: usize, row: usize) -> bool {
        match self.coded[row * self.cols + col] {
            Coded::Copy => true,
            Coded::Other => false,
            Coded::Pending => self.zero_at(col, row),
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
        if !self.active {
            return false;
        }
        let left = col.checked_sub(1).filter(|&left| left < self.cols);
        let left_still =
            left.is_none_or(|left| (row..(row + rows).min(self.rows)).all(|r| self.still(left, r)));
        let above = row.checked_sub(1).filter(|&above| above < self.rows);
        left_still
            && above.is_none_or(|above| {
                (col.min(self.cols)..(col + cols).min(self.cols)).all(|c| self.still(c, above))
            })
    }

    /// Whether every cell of the block of `extent` cells at `first` is a
    /// static candidate (refined at the coding's step, zero analysis
    /// vector); false where the block reaches outside the picture. The row
    /// flag first, inlined into every reader: on moving content most
    /// blocks' unit row has no eligible unit.
    #[inline]
    pub(crate) fn all_static(&self, first: (usize, usize), extent: (usize, usize)) -> bool {
        // No eligible unit (most frames of moving content): no block.
        if !self.active {
            return false;
        }
        let shift = self.unit_shift;
        // One unit inside the picture's columns (every H.264 macroblock):
        // its bit, which is clear for a unit reaching below the picture.
        // The general walk cost such a block ~68 instructions a call
        // (`frame_cost`, a static 720p call).
        let side = 1 << shift;
        if extent == (side, side) && first.0 + side <= self.cols {
            return self.eligible.get(first.0 >> shift, first.1 >> shift);
        }
        self.units_eligible(first, extent)
    }

    /// [`Self::all_static`] past the row flag: one flag per unit, as a
    /// block is a whole number of units, aligned to them (no block is
    /// smaller than the codec's smallest).
    fn units_eligible(&self, (col, row): (usize, usize), (cols, rows): (usize, usize)) -> bool {
        let shift = self.unit_shift;
        let side = 1 << shift;
        debug_assert!(
            ((col | row | cols | rows) & (side - 1)) == 0,
            "a block is a whole number of aligned units"
        );
        if col + cols > self.cols || row + rows > self.rows {
            return false;
        }
        // Rounded out, so a smaller block (none is asked) is never
        // answered by an empty run.
        let units = (col >> shift)..(col + cols).div_ceil(side);
        ((row >> shift)..(row + rows).div_ceil(side))
            .all(|unit_row| self.eligible.all_set(unit_row, units.clone()))
    }
}

/// Bits in a word of [`BitRows`].
const WORD_BITS: usize = u64::BITS as usize;

/// The `n` lowest bits of a word (all where `n` >= 64).
#[inline]
fn low_bits(n: usize) -> u64 {
    if n >= WORD_BITS {
        u64::MAX
    } else {
        (1 << n) - 1
    }
}

/// Word `word` of a row of bits each standing for `1 << spread` positions
/// of a finer row (`spread` 0 or 1), at the finer row's positions: 0 past
/// the row's end.
#[inline]
fn spread_bits(coarse: &[u64], word: usize, spread: u8) -> u64 {
    if spread == 0 {
        return coarse.get(word).copied().unwrap_or(0);
    }
    debug_assert_eq!(spread, 1, "a square spreads over at most two units a row");
    let Some(&source) = coarse.get(word / 2) else {
        return 0;
    };
    // The half of the coarse word this fine word covers, each bit doubled
    // (the bit-interleave spread of a 32-bit half).
    let mut x = (source >> ((word % 2) * WORD_BITS / 2)) & u64::from(u32::MAX);
    x = (x | (x << 16)) & 0x0000_FFFF_0000_FFFF;
    x = (x | (x << 8)) & 0x00FF_00FF_00FF_00FF;
    x = (x | (x << 4)) & 0x0F0F_0F0F_0F0F_0F0F;
    x = (x | (x << 2)) & 0x3333_3333_3333_3333;
    x = (x | (x << 1)) & 0x5555_5555_5555_5555;
    x | (x << 1)
}

/// A grid of bits, a whole number of words a row, so a row segment of up
/// to 64 positions is one word: a reader rules out a segment with one test
/// and a writer touches a segment with one store.
#[derive(Debug, Default)]
struct BitRows {
    /// The grid's size in positions.
    cols: usize,
    rows: usize,
    /// Words a row.
    words_per_row: usize,
    /// The bits, row by row; position `col` at bit `col % 64` of word
    /// `col / 64`.
    words: Vec<u64>,
}

impl BitRows {
    /// No positions.
    fn clear(&mut self) {
        (self.cols, self.rows, self.words_per_row) = (0, 0, 0);
        self.words.clear();
    }

    /// A `cols` x `rows` grid, every bit clear.
    fn reset(&mut self, cols: usize, rows: usize) {
        (self.cols, self.rows) = (cols, rows);
        self.words_per_row = cols.div_ceil(WORD_BITS);
        self.words.clear();
        self.words.resize(self.words_per_row * rows, 0);
    }

    /// Position (`col`, `row`)'s bit; false outside the grid.
    #[inline]
    fn get(&self, col: usize, row: usize) -> bool {
        col < self.cols
            && row < self.rows
            && self.words[row * self.words_per_row + col / WORD_BITS] >> (col % WORD_BITS) & 1 != 0
    }

    /// Whether every bit of `cols` (inside the grid) of row `row` is set.
    fn all_set(&self, row: usize, cols: std::ops::Range<usize>) -> bool {
        if row >= self.rows || cols.end > self.cols {
            return false;
        }
        let words = &self.words[row * self.words_per_row..(row + 1) * self.words_per_row];
        (cols.start / WORD_BITS..cols.end.div_ceil(WORD_BITS)).all(|word| {
            let base = word * WORD_BITS;
            let span = low_bits(cols.end - base) & !low_bits(cols.start.saturating_sub(base));
            words[word] & span == span
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_analysis::Grid;
    use nc_analysis::preanalysis::BlockStats;

    #[test]
    fn a_coded_block_sets_its_cells_and_nothing_else() {
        // No cell has a zero analysis vector (as `begin` leaves a frame
        // with one candidate somewhere else), so the map is tracked.
        let mut map = StaticEvidence {
            cols: 4,
            rows: 3,
            unit_cols: 4,
            // Every row eligible somewhere (not in these cells), so the
            // coded state is tracked.
            eligible_rows: vec![true; 3],
            zero: vec![0; 2],
            zero_size: (2, 2),
            zero_words: 1,
            coded: vec![Coded::Pending; 12],
            active: true,
            rule: StaticRule::Refined {
                step: 1.0,
                min_log2: 4,
            },
            journal: Vec::new(),
            ..StaticEvidence::default()
        };
        map.eligible.reset(4, 3);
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
        // The scene rule builds nothing (`decision::is_static` reads the
        // scene): no refined verdict, no neighbour state.
        map.begin((32, 24), (Some(&pre), None), StaticRule::Scene);
        assert!(!map.refined() && !map.all_static((0, 0), (4, 2)));
        map.coded((0, 0), (16, 16), true);
        assert_eq!(map.journal, Vec::new());
    }

    #[test]
    fn a_discarded_trial_leaves_no_neighbour_state() {
        let mut map = StaticEvidence {
            cols: 4,
            rows: 2,
            unit_cols: 4,
            eligible_rows: vec![true; 2],
            zero: vec![0b11],
            zero_size: (2, 1),
            zero_words: 1,
            coded: vec![Coded::Pending; 8],
            active: true,
            rule: StaticRule::Refined {
                step: 1.0,
                min_log2: 3,
            },
            journal: Vec::new(),
            ..StaticEvidence::default()
        };
        map.eligible.reset(4, 2);
        map.eligible.words.fill(0b1111);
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
