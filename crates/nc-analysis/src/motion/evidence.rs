//! What one searched superblock's full-pel results say about the scene's
//! motion, counted where the search produces them (no pass of its own):
//! the evidence the frame's noisy-still observation (`motion_analysis.rs`)
//! sums. Counted only on frames whose encoder asks for it
//! ([`SearchConfig::motion_evidence`](super::SearchConfig::motion_evidence)):
//! an adaptive structure with the noisy-still gate, on a frame analysed
//! against its immediate predecessor.
//!
//! Each textured 8x8 block of a superblock the search actually ran on
//! (8x8 luma variance at least [`MIN_TEXTURE_VARIANCE`]; flatter blocks
//! match about as well at every vector, a flat sky under a pan, and
//! abstain) takes one of three outcomes (external review, 2026-12-04):
//!
//! - **moving**: its best vector is not zero and removes at least
//!   [`MIN_GAIN_PERCENT`] % of the zero vector's SAD measured on the SAME
//!   rows against the same reference (the search's grid SADs at the zero
//!   position: a positive, comparable gain; a 0 -> 0 tie never moves), and
//!   at least [`COHERENT_NEIGHBOURS`] of its four textured neighbours in
//!   the superblock moved the same way (within [`COHERENT_TOLERANCE`]):
//!   noise matches are isolated, real motion is coherent;
//! - **stationary support**: the zero vector was evaluated and won, or
//!   comes within [`COMPETITIVE_PERCENT`] % of the winner on the same rows;
//! - **ambiguous**: anything else (a gain between the two, or a strong
//!   winner no textured neighbour corroborates): no vote either way.
//!
//! A superblock a zero-vector gate bypassed casts no vote: nothing was
//! searched there.
//!
//! Only the complete superblocks of a sparse lattice are labelled
//! ([`EvidenceLattice`]: one in [`LATTICE_SPACING`] in every superblock
//! row, shifted row to row, its phase rotated from one observation to the
//! next so that four observations cover every superblock once): the gate
//! reads one frame-level share, and a quarter of the superblocks measures it
//! with thousands of blocks at 720p (labelling every superblock added
//! 1.6-3.2 % of H.264 Veryfast's instructions, 2026-12-04). Coherence is
//! judged among the 8x8 blocks of one superblock, so the lattice leaves
//! that rule unchanged. Pictures under [`MIN_SPARSE_SUPERBLOCKS`]
//! superblocks, and grids too narrow for every phase to select a superblock
//! (one superblock column: the row shift reaches only two of the four
//! phases, external review 2026-12-04), are labelled whole.

use std::cell::LazyCell;

use super::{BLOCKS_PER_SB, MotionBlock, SbBest};
use crate::mv::Mv;
use crate::preanalysis::PreAnalysis;

/// Smallest 8x8 luma variance (per sample) of a block whose vector is read
/// as evidence.
const MIN_TEXTURE_VARIANCE: u32 = 16;
/// Share of the same-row zero-vector SAD a moving block's best vector must
/// remove. The winner of a window over pure noise sits a few percent under
/// the zero vector (winner-selection bias: homes390 4 % on average).
const MIN_GAIN_PERCENT: u32 = 20;
/// A non-zero winner within this share of the same-row zero-vector SAD
/// leaves the zero vector competitive: stationary support.
const COMPETITIVE_PERCENT: u32 = 8;
/// Neighbours (of four, inside the superblock) that must move with a block
/// for its motion to count.
const COHERENT_NEIGHBOURS: usize = 2;
/// Two vectors move together when each component differs by at most this
/// (luma samples).
const COHERENT_TOLERANCE: i16 = 1;
/// One superblock in this many is labelled ([`EvidenceLattice`]).
const LATTICE_SPACING: usize = 4;
/// Pictures with fewer superblocks than this are labelled whole: a quarter
/// of them would leave too few blocks to read a share of 1 %.
const MIN_SPARSE_SUPERBLOCKS: usize = 16;

/// Which superblocks one observation labels (module docs): the
/// observation's index (`phase`) rotates the lattice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvidenceLattice {
    phase: usize,
}

impl EvidenceLattice {
    /// The lattice of the noisy-still gate's observation number `sample`.
    #[must_use]
    pub fn new(sample: u32) -> Self {
        Self {
            phase: sample as usize % LATTICE_SPACING,
        }
    }

    /// Whether superblock (`col`, `row`) of a picture of `size` (columns,
    /// rows) superblocks is labelled: every [`LATTICE_SPACING`]th of each
    /// row, shifted by half the spacing row to row, so that each phase
    /// spreads over the picture and the four phases cover every superblock
    /// once.
    #[must_use]
    pub(crate) fn contains(self, (col, row): (usize, usize), size: (usize, usize)) -> bool {
        !Self::is_sparse(size)
            || (Self::offset((col, row)) + self.phase).is_multiple_of(LATTICE_SPACING)
    }

    /// Where superblock (`col`, `row`) sits on the lattice's cycle: phase
    /// `p` labels the superblocks whose offset plus `p` is a multiple of
    /// [`LATTICE_SPACING`].
    fn offset((col, row): (usize, usize)) -> usize {
        col + row * (LATTICE_SPACING / 2)
    }

    /// Whether a picture of `size` (columns, rows) superblocks is labelled
    /// sparsely: it has at least [`MIN_SPARSE_SUPERBLOCKS`] and every phase
    /// selects some of them, so that no scheduled observation is empty. With
    /// the row shift of half the spacing, two columns of two rows reach every
    /// offset, and a single row that large has at least the spacing's
    /// columns; one column reaches only half of them.
    fn is_sparse((cols, rows): (usize, usize)) -> bool {
        cols * rows >= MIN_SPARSE_SUPERBLOCKS && cols >= LATTICE_SPACING / 2
    }
}

/// One superblock's motion evidence (module docs). Counts of 8x8 blocks;
/// all zero for a bypassed superblock or one whose evidence was not asked
/// for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SbEvidence {
    /// Textured blocks that move coherently.
    pub moving: u8,
    /// Textured blocks whose zero vector won or is competitive.
    pub stationary: u8,
    /// Of the stationary blocks, those whose winner is not zero but within
    /// [`COMPETITIVE_PERCENT`] of it (zero loses narrowly).
    pub competitive: u8,
    /// Textured blocks whose winner gains but that no neighbour corroborates
    /// (texture motion or noise matches: water, foliage).
    pub isolated: u8,
    /// The textured blocks' zero-vector SADs (the winner's where zero won),
    /// on the rows the search measured. At most 64 blocks of 64 * 255.
    pub zero_sad: u32,
    /// The textured blocks' winning SADs on the same rows.
    pub best_sad: u32,
}

/// A textured block's outcome before the coherence test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// Not textured, outside the picture, or ambiguous: no vote.
    Abstain,
    Stationary,
    /// A beneficial non-zero winner, still to be corroborated.
    Gains(Mv),
}

impl SbEvidence {
    /// The evidence of the superblock whose first 8x8 block is `first` on
    /// `pre`'s grid, from `best`, its blocks' best vectors and SADs, and
    /// `zero`, which measures every block's SAD at the zero vector on the
    /// rows `best` was measured on (called at most once, and only where a
    /// textured block's winner is not zero).
    pub(super) fn of(
        pre: &PreAnalysis,
        first: (usize, usize),
        best: &SbBest,
        zero: impl FnOnce() -> SbBest,
    ) -> Self {
        let (c0, r0) = first;
        let cols = BLOCKS_PER_SB.min(pre.blocks.cols().saturating_sub(c0));
        let rows = BLOCKS_PER_SB.min(pre.blocks.rows().saturating_sub(r0));
        let zero = LazyCell::new(zero);
        let mut evidence = Self::default();
        // The textured blocks whose winner gains, by bit (`r * 8 + c`), and
        // their vectors: only they take part in the coherence test.
        let mut gains = Gains::new();
        let width = pre.blocks.cols();
        for r in 0..rows {
            let start = (r0 + r) * width + c0;
            let stats = &pre.blocks.cells()[start..start + cols];
            for (c, block) in stats.iter().enumerate() {
                if block.sum_sq_dev < MIN_TEXTURE_VARIANCE * 64 {
                    continue;
                }
                let i = r * BLOCKS_PER_SB + c;
                let MotionBlock { mv, sad } = best.block(i);
                let zero_sad = if mv == Mv::ZERO {
                    sad
                } else {
                    zero.block(i).sad
                };
                evidence.zero_sad += zero_sad;
                evidence.best_sad += sad;
                let outcome = if mv == Mv::ZERO {
                    Outcome::Stationary
                } else {
                    classify(mv, sad, zero_sad)
                };
                match outcome {
                    Outcome::Abstain => {}
                    Outcome::Stationary => {
                        evidence.stationary += 1;
                        evidence.competitive += u8::from(mv != Mv::ZERO);
                    }
                    Outcome::Gains(mv) => gains.add(i, mv),
                }
            }
        }
        evidence.moving = gains.coherent((cols, rows));
        evidence.isolated = gains.count() - evidence.moving;
        evidence
    }
}

/// A textured block's outcome from its non-zero winner (`mv`, `best`) and
/// its zero-vector SAD on the same rows (`zero`).
fn classify(mv: Mv, best: u32, zero: u32) -> Outcome {
    // Compared as `best / zero` against a percentage, in integers: an 8x8
    // SAD is at most 64 * 255, so 100 times it fits 32 bits.
    if best < zero && 100 * best <= (100 - MIN_GAIN_PERCENT) * zero {
        Outcome::Gains(mv)
    } else if 100 * best >= (100 - COMPETITIVE_PERCENT) * zero {
        Outcome::Stationary
    } else {
        Outcome::Abstain
    }
}

/// A superblock's textured blocks whose winner gains: a bit per 8x8 block
/// (`row * 8 + col`) and the winners' vectors.
struct Gains {
    mask: u64,
    mvs: [Mv; BLOCKS_PER_SB * BLOCKS_PER_SB],
}

impl Gains {
    fn new() -> Self {
        Self {
            mask: 0,
            mvs: [Mv::ZERO; BLOCKS_PER_SB * BLOCKS_PER_SB],
        }
    }

    fn count(&self) -> u8 {
        // At most 64 bits are set.
        self.mask.count_ones() as u8
    }

    fn add(&mut self, i: usize, mv: Mv) {
        self.mask |= 1 << i;
        self.mvs[i] = mv;
    }

    /// How many of the gaining blocks have at least
    /// [`COHERENT_NEIGHBOURS`] gaining neighbours of their four (inside
    /// the superblock's visible `size`) that move with them.
    fn coherent(&self, (cols, rows): (usize, usize)) -> u8 {
        let mut moving = 0;
        let mut rest = self.mask;
        while rest != 0 {
            let i = rest.trailing_zeros() as usize;
            rest &= rest - 1;
            let (c, r) = (i % BLOCKS_PER_SB, i / BLOCKS_PER_SB);
            let mv = self.mvs[i];
            let near = |j: usize| {
                self.mask >> j & 1 == 1
                    && (self.mvs[j].x - mv.x).abs() <= COHERENT_TOLERANCE
                    && (self.mvs[j].y - mv.y).abs() <= COHERENT_TOLERANCE
            };
            let agree = usize::from(c > 0 && near(i - 1))
                + usize::from(c + 1 < cols && near(i + 1))
                + usize::from(r > 0 && near(i - BLOCKS_PER_SB))
                + usize::from(r + 1 < rows && near(i + BLOCKS_PER_SB));
            moving += u8::from(agree >= COHERENT_NEIGHBOURS);
        }
        moving
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sparse_lattice_selects_superblocks_in_every_phase() {
        for cols in 1..=20 {
            for rows in 1..=20 {
                let size = (cols, rows);
                let selected = |phase: u32| {
                    let lattice = EvidenceLattice::new(phase);
                    (0..rows).any(|row| (0..cols).any(|col| lattice.contains((col, row), size)))
                };
                assert!((0..4).all(selected), "{size:?}");
            }
        }
    }

    #[test]
    fn a_tie_at_zero_sad_is_no_motion() {
        assert_eq!(classify(Mv::new(2, 0), 0, 0), Outcome::Stationary);
    }

    #[test]
    fn a_winner_is_moving_stationary_or_ambiguous_by_its_same_row_gain() {
        assert_eq!(
            classify(Mv::new(2, 0), 70, 100),
            Outcome::Gains(Mv::new(2, 0))
        );
        assert_eq!(classify(Mv::new(2, 0), 95, 100), Outcome::Stationary);
        assert_eq!(classify(Mv::new(2, 0), 85, 100), Outcome::Abstain);
    }
}
