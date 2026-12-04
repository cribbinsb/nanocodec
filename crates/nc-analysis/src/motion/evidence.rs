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
//! searched there. The residual on the stationary support is the exact
//! full-resolution zero-vector SAD against the reconstructed reference
//! (pre-analysis' `sad_prev`), the unit the frame's coding pays.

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

/// One superblock's motion evidence (module docs). Counts of 8x8 blocks;
/// all zero for a bypassed superblock or one whose evidence was not asked
/// for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SbEvidence {
    /// Textured blocks that move coherently.
    pub moving: u8,
    /// Textured blocks whose zero vector won or is competitive.
    pub stationary: u8,
    /// The stationary blocks' exact zero-vector SAD against the
    /// reconstructed reference (full resolution, every row).
    pub stationary_sad: u32,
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
        let textured = |c: usize, r: usize| {
            pre.blocks.get(c0 + c, r0 + r).sum_sq_dev >= MIN_TEXTURE_VARIANCE * 64
        };
        let zero = LazyCell::new(zero);
        let mut outcomes = [Outcome::Abstain; BLOCKS_PER_SB * BLOCKS_PER_SB];
        for r in 0..rows {
            for c in 0..cols {
                if !textured(c, r) {
                    continue;
                }
                let i = r * BLOCKS_PER_SB + c;
                let MotionBlock { mv, sad } = best.block(i);
                outcomes[i] = if mv == Mv::ZERO {
                    Outcome::Stationary
                } else {
                    classify(mv, sad, zero.block(i).sad)
                };
            }
        }
        let mut evidence = Self::default();
        for r in 0..rows {
            for c in 0..cols {
                let i = r * BLOCKS_PER_SB + c;
                match outcomes[i] {
                    Outcome::Abstain => {}
                    Outcome::Stationary => {
                        evidence.stationary += 1;
                        let block = pre.blocks.get(c0 + c, r0 + r);
                        evidence.stationary_sad += u32::from(block.sad_prev().unwrap_or(0));
                    }
                    Outcome::Gains(mv) => {
                        if coherent(&outcomes, (c, r), (cols, rows), mv) {
                            evidence.moving += 1;
                        }
                    }
                }
            }
        }
        evidence
    }
}

/// A textured block's outcome from its non-zero winner (`mv`, `best`) and
/// its zero-vector SAD on the same rows (`zero`).
fn classify(mv: Mv, best: u32, zero: u32) -> Outcome {
    // Compared as `best / zero` against a percentage, in integers.
    if best < zero && 100 * u64::from(best) <= u64::from(100 - MIN_GAIN_PERCENT) * u64::from(zero) {
        Outcome::Gains(mv)
    } else if 100 * u64::from(best) >= u64::from(100 - COMPETITIVE_PERCENT) * u64::from(zero) {
        Outcome::Stationary
    } else {
        Outcome::Abstain
    }
}

/// Whether at least [`COHERENT_NEIGHBOURS`] of the block at `at`'s four
/// neighbours (inside the superblock's visible `size`) are textured blocks
/// whose own winner gains and moves with `mv`.
fn coherent(
    outcomes: &[Outcome; BLOCKS_PER_SB * BLOCKS_PER_SB],
    (c, r): (usize, usize),
    (cols, rows): (usize, usize),
    mv: Mv,
) -> bool {
    let near = |outcome: Outcome| match outcome {
        Outcome::Gains(other) => {
            (other.x - mv.x).abs() <= COHERENT_TOLERANCE
                && (other.y - mv.y).abs() <= COHERENT_TOLERANCE
        }
        _ => false,
    };
    let neighbours = [
        (c > 0).then(|| (c - 1, r)),
        (c + 1 < cols).then(|| (c + 1, r)),
        (r > 0).then(|| (c, r - 1)),
        (r + 1 < rows).then(|| (c, r + 1)),
    ];
    neighbours
        .into_iter()
        .flatten()
        .filter(|&(x, y)| near(outcomes[y * BLOCKS_PER_SB + x]))
        .count()
        >= COHERENT_NEIGHBOURS
}

#[cfg(test)]
mod tests {
    use super::*;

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
