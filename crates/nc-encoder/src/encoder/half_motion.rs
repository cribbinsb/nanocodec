//! How much better the halves of a square node are predicted with a vector
//! each than the node with one: cheap evidence, from the frame's analysis
//! vectors, on whether a rectangular shape is worth coding (`rd_split.rs`).
//!
//! The candidates are the motion search's vectors of the node and of its
//! four quadrants. Each quadrant's SAD is measured at each of them once; the
//! node's and every half's best SAD are sums of those.

use nc_common::{Picture, PlaneIndex, Source};
use nc_dsp::{BlockSize, Dsp};

use super::search_seeds::square_search_vector;
use crate::mv::Mv;
use crate::partition::Block;
use nc_analysis::MotionAnalysis;
use nc_analysis::preanalysis::PreAnalysis;

/// Quadrants of a node, in raster order.
const QUADRANTS: usize = 4;
/// The node's vector and its quadrants'.
const CANDIDATES: usize = 1 + QUADRANTS;

/// The quadrants of the top, bottom, left and right half.
const HALVES: [[usize; 2]; 4] = [[0, 1], [2, 3], [0, 2], [1, 3]];

/// The best candidate of a node and of each of its halves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct HalfMotion {
    /// The node's lowest luma SAD at one vector.
    whole: u32,
    /// Each of [`HALVES`]' lowest SAD and its vector.
    halves: [(u32, Mv); HALVES.len()],
}

impl HalfMotion {
    /// Measure `node` against `reference`. Where its quadrants move with it
    /// (or there is no motion analysis) nothing is measured: a second vector
    /// saves nothing.
    pub(super) fn measure(
        dsp: &Dsp,
        motion: Option<&MotionAnalysis>,
        node: &Block,
        pictures: (&Source<'_>, &Picture),
    ) -> Self {
        let log2 = node.log2_size();
        let mut vectors = [square_search_vector(motion, node.x, node.y, log2); CANDIDATES];
        let mut count = 1;
        for quadrant in node.quadrants() {
            let mv = square_search_vector(motion, quadrant.x, quadrant.y, log2 - 1);
            if !vectors[..count].contains(&mv) {
                vectors[count] = mv;
                count += 1;
            }
        }
        let vectors = &vectors[..count];
        let mut sads = [[0u32; QUADRANTS]; CANDIDATES];
        if count > 1 {
            for (sads, &mv) in sads.iter_mut().zip(vectors) {
                *sads = node.quadrants().map(|q| sad_at(dsp, &q, mv, pictures));
            }
        }
        Self::best_of(vectors, &sads)
    }

    /// The best of `vectors`, whose SADs over each quadrant are `sads`.
    fn best_of(vectors: &[Mv], sads: &[[u32; QUADRANTS]; CANDIDATES]) -> Self {
        let best = |quadrants: &[usize]| {
            let at = |sads: &[u32; QUADRANTS]| quadrants.iter().map(|&q| sads[q]).sum::<u32>();
            // The first of equals: the node's own vector leads.
            let candidates = sads.iter().map(at).zip(vectors.iter().copied());
            candidates
                .min_by_key(|&(sad, _)| sad)
                .expect("the node's own vector is a candidate")
        };
        let (whole, _) = best(&[0, 1, 2, 3]);
        Self {
            whole,
            halves: HALVES.map(|quadrants| best(&quadrants)),
        }
    }

    /// What a vector for each half (stacked, or side by side) saves of the
    /// node's SAD at one vector.
    pub(super) fn saving(&self, stacked: bool) -> u32 {
        let [(first, _), (second, _)] = self.pair(stacked);
        self.whole.saturating_sub(first + second)
    }

    /// The halves' vectors.
    pub(super) fn vectors(&self, stacked: bool) -> [Mv; 2] {
        self.pair(stacked).map(|(_, mv)| mv)
    }

    fn pair(&self, stacked: bool) -> [(u32, Mv); 2] {
        let [top, bottom, left, right] = self.halves;
        if stacked {
            [top, bottom]
        } else {
            [left, right]
        }
    }
}

/// What a vector for each quadrant saves of `node`'s SAD in the motion
/// search's own measurements; 0 without them.
pub(super) fn quadrant_saving(
    analysis: Option<(&MotionAnalysis, &PreAnalysis)>,
    node: &Block,
) -> u32 {
    let log2 = node.log2_size();
    let (col, row) = ((node.x >> log2) as isize, (node.y >> log2) as isize);
    analysis
        .and_then(|(motion, pre)| {
            // Residual: the search's match SADs.
            let found = motion.residual_with(pre);
            found.aggregated_block(log2, col, row)
        })
        .map_or(0, |b| {
            b.whole_sad().luma().saturating_sub(b.split_sad().luma())
        })
}

/// The luma SAD of `block` at whole-sample vector `mv`.
fn sad_at(dsp: &Dsp, block: &Block, mv: Mv, (source, reference): (&Source<'_>, &Picture)) -> u32 {
    let side = block.size();
    let size = BlockSize::new(side, side).expect("a quadrant is a block size");
    let (dx, dy) = mv.full_pel();
    let at = (
        block.x as isize + dx as isize,
        block.y as isize + dy as isize,
    );
    let source = source
        .plane(PlaneIndex::Y)
        .region(block.x, block.y, side, side);
    let reference = reference
        .plane(PlaneIndex::Y)
        .region(at.0, at.1, side, side);
    match (source, reference) {
        (Some(source), Some(reference)) => dsp.sad(size, &source, &reference),
        // Beyond the padding: never the best candidate.
        _ => u32::from(u8::MAX) * block.area() as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bottom half moves apart: stacked halves save what its own vector
    /// saves, halves side by side nothing, and equal SADs keep the node's
    /// vector.
    #[test]
    fn halves_take_their_own_best_vectors() {
        let vectors = [Mv { x: 0, y: 0 }, Mv { x: 16, y: 0 }];
        let mut sads = [[0; QUADRANTS]; CANDIDATES];
        sads[0] = [10, 10, 50, 50];
        sads[1] = [90, 90, 20, 20];
        let halves = HalfMotion::best_of(&vectors, &sads);
        assert_eq!(halves.whole, 120);
        assert_eq!(halves.saving(true), 60);
        assert_eq!(halves.vectors(true), vectors);
        assert_eq!(halves.saving(false), 0);
        assert_eq!(halves.vectors(false), [vectors[0]; 2]);
    }

    /// One vector for all quadrants: nothing measured, nothing saved.
    #[test]
    fn one_motion_saves_nothing() {
        let sads = [[0; QUADRANTS]; CANDIDATES];
        let halves = HalfMotion::best_of(&[Mv { x: 8, y: 8 }], &sads);
        assert_eq!((halves.saving(true), halves.saving(false)), (0, 0));
    }
}
