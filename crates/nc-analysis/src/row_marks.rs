//! A frame's row marks: a 64-bit hash of the luma of each marked block row,
//! which frame hold's exact-repeat test compares between an input and the
//! last coded frame (`nc-encoder` `hold.rs`, "Decision").
//!
//! Equal block statistics (sum and spread) do not make two pictures equal:
//! any permutation within a block keeps them (an alternating pattern
//! swapped every frame was held as a still picture: AV1 Medium, review
//! 2026-12-02). A mark reads every sample of its row in order, and it is
//! all that is kept of the row: no input pixels are kept to compare with,
//! on either analysis path. Pre-analysis marks the rows as it reads them
//! ([`PreAnalysis::row_marks`](crate::preanalysis::PreAnalysis::row_marks)),
//! so the last coded frame's marks stay with its analysis.
//!
//! **What passes.** Rows of equal samples have equal marks, always. Rows
//! that differ in one 8-sample word never have (each step of [`mark`] is a
//! bijection of the state); rows that differ in more collide as any 64-bit
//! hash does. Only every [`PERIOD`]-th block row is marked, a quarter of
//! the luma, as the kept rows this replaced read: a change confined to the
//! block rows between two marked ones that also keeps every 8x8 block's sum
//! and spread is not seen (the statistics see any other change). Such
//! content is taken as pathological (owner, 2026-12-02).

use core::ops::Range;

use nc_common::SourcePart;

/// Every this many block rows one is marked (module docs).
pub const PERIOD: usize = 4;

/// Samples a step of [`mark`] reads.
const WORD: usize = 8;

/// The odd multiplier of [`mark`]'s steps: 2^64 over the golden ratio,
/// whose products spread a changed bit over the high bits (Fibonacci
/// hashing).
const MULTIPLIER: u64 = 0x9E37_79B9_7F4A_7C15;

/// The marks of a frame's marked block rows (rows 0, [`PERIOD`], ...), in
/// order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RowMarks {
    marks: Vec<u64>,
}

impl RowMarks {
    /// These marks, one per marked block row from row 0.
    #[must_use]
    pub fn new(marks: Vec<u64>) -> Self {
        Self { marks }
    }

    /// Whether block row `row` is a marked one.
    #[must_use]
    pub fn marks_row(row: usize) -> bool {
        row.is_multiple_of(PERIOD)
    }

    /// Mark the next marked block row, whose luma is `parts` side by side,
    /// left to right (each a whole number of 8-sample blocks wide, all of
    /// one height).
    pub(crate) fn push(&mut self, parts: &[SourcePart<'_>]) {
        self.marks.push(mark(parts));
    }

    /// Whether every marked row among block rows `rows` has the same mark
    /// here and in `other`; false where either has not marked one of them.
    #[must_use]
    pub fn equal_over(&self, other: &Self, rows: Range<usize>) -> bool {
        let marked = rows.start.div_ceil(PERIOD)..rows.end.div_ceil(PERIOD);
        match (self.marks.get(marked.clone()), other.marks.get(marked)) {
            (Some(ours), Some(theirs)) => ours == theirs,
            _ => false,
        }
    }
}

/// The mark of a block row held as `parts` side by side: its samples
/// folded in raster order, a word of [`WORD`] at a time, each step an
/// exclusive-or and a multiplication by an odd number (both bijections of
/// the state, so one changed word always changes the mark).
fn mark(parts: &[SourcePart<'_>]) -> u64 {
    let height = parts.first().map_or(0, |part| part.view.height());
    let mut state = 0u64;
    for y in 0..height {
        for SourcePart { view, .. } in parts {
            // A part is whole blocks wide: no samples are left over.
            let (words, _) = view.row(y)[..view.width()].as_chunks::<WORD>();
            for word in words {
                state = (state ^ u64::from_le_bytes(*word)).wrapping_mul(MULTIPLIER);
            }
        }
    }
    state
}

#[cfg(test)]
mod tests {
    use super::{PERIOD, RowMarks};
    use nc_common::{PlaneView, SourcePart};

    /// A 16x8 block row of `samples` repeated.
    fn marks_of(rows: &[[u8; 16]]) -> RowMarks {
        let mut marks = RowMarks::default();
        for samples in rows {
            let data: Vec<u8> = samples.iter().copied().cycle().take(16 * 8).collect();
            let view = PlaneView::new(&data, 16, 16, 8).unwrap();
            marks.push(&[SourcePart { x: 0, y: 0, view }]);
        }
        marks
    }

    #[test]
    fn equal_rows_have_equal_marks_and_a_permutation_within_a_block_has_not() {
        let stripes = [220, 220, 220, 220, 32, 32, 32, 32].repeat(2);
        let swapped = [32, 32, 32, 32, 220, 220, 220, 220].repeat(2);
        let (stripes, swapped): ([u8; 16], [u8; 16]) =
            (stripes.try_into().unwrap(), swapped.try_into().unwrap());
        let ours = marks_of(&[stripes, stripes]);
        assert!(ours.equal_over(&marks_of(&[stripes, stripes]), 0..2 * PERIOD));
        // The same sum and spread in every block, other samples.
        let theirs = marks_of(&[stripes, swapped]);
        assert!(ours.equal_over(&theirs, 0..PERIOD));
        assert!(!ours.equal_over(&theirs, 0..2 * PERIOD));
        // Rows between marked ones hold no mark to differ.
        assert!(ours.equal_over(&theirs, 1..PERIOD));
        assert!(!ours.equal_over(&theirs, PERIOD..PERIOD + 1));
    }

    #[test]
    fn a_row_not_marked_yet_is_not_equal() {
        let row = [7u8; 16];
        let (one, two) = (marks_of(&[row]), marks_of(&[row, row]));
        assert!(one.equal_over(&two, 0..PERIOD));
        assert!(!one.equal_over(&two, 0..2 * PERIOD));
        assert!(!two.equal_over(&one, PERIOD..2 * PERIOD));
    }
}
