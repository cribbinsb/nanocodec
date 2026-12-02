//! The "possible intra" map of a frame no later frame references
//! (`decision.intra_map_lambdas`): which 16x16 cells may try intra at all,
//! decided up front from pre-analysis, and from it which cells'
//! reconstruction nothing ever reads.
//!
//! Why up front: on such a frame the reconstruction serves only intra
//! prediction inside the frame (no later frame predicts from it, and an
//! encoder whose output nobody displays needs no picture). A cell's samples
//! are read only by intra prediction of the cells right, below-left, below
//! and below-right of it (H.264 §8.3: the left, above-right, above and
//! above-left neighbours; `Intra_4x4` and `Intra_8x8` read at most 4 or 8
//! samples above-right, inside the above-right macroblock). When the map
//! shuts intra out of all four, nothing reads the cell and a backend may
//! leave out its whole reconstruction
//! ([`crate::CodecBackend::set_block_reconstruction_unread`]). An in-loop
//! intra decision cannot tell this before the neighbours are coded.
//!
//! One continuous threshold is the speed/quality knob: a cell is
//! intra-possible where its pre-analysis motion residual (the 16x16 field's
//! best full-sample SAD against the previous source frame, the disposable
//! frames' reference in the dyadic patterns), as a squared mean per sample,
//! reaches `decision.intra_map_lambdas` times the decision λ, the same
//! λ-scaled form as the in-loop gate (`intra_gate.rs`). 0 opens every cell
//! (intra tried as without the map); the top of the range shuts every cell
//! (no intra on these frames). Inside the map the in-loop gate still decides.

use nc_analysis::MotionAnalysis;

/// Edge of a map cell in luma samples: the 16x16 field of pre-analysis, the
/// H.264 macroblock.
pub const CELL: usize = 16;

/// `decision.intra_map_lambdas` from which no cell may try intra (the top
/// of its range).
pub const CLOSED_LAMBDAS: f32 = 1.0;

/// The squared mean residual per sample of every cell, from which the map
/// for a frame's λ is drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct IntraMap {
    cols: usize,
    rows: usize,
    energy: Vec<f32>,
    allowed: Vec<bool>,
}

impl IntraMap {
    /// The evidence of a `cols` x `rows` cell frame from its motion
    /// analysis, every cell open, or `None` where the analysis does not
    /// cover that grid (it ran at another size).
    #[must_use]
    pub fn from_motion(motion: &MotionAnalysis, (cols, rows): (usize, usize)) -> Option<Self> {
        let field = motion.aggregated.iter().find(|f| f.size == CELL)?;
        let blocks = &field.blocks;
        if blocks.cols() != cols || blocks.rows() != rows {
            return None;
        }
        let samples = (CELL * CELL) as f32;
        let energy = blocks
            .cells()
            .iter()
            .map(|block| {
                let mean = block.whole_sad.min(block.split_sad) as f32 / samples;
                mean * mean
            })
            .collect();
        Some(Self {
            cols,
            rows,
            energy,
            allowed: vec![true; cols * rows],
        })
    }

    /// Open the cells whose evidence reaches `lambdas` times `lambda`
    /// (shut every cell from [`CLOSED_LAMBDAS`]).
    pub fn open(&mut self, lambdas: f32, lambda: f32) {
        let closed = lambdas >= CLOSED_LAMBDAS;
        let threshold = lambdas * lambda;
        for (allowed, &energy) in self.allowed.iter_mut().zip(&self.energy) {
            *allowed = !closed && energy >= threshold;
        }
    }

    /// Whether cell `(col, row)` may try intra.
    #[must_use]
    pub fn allows(&self, col: usize, row: usize) -> bool {
        col < self.cols && row < self.rows && self.allowed[row * self.cols + col]
    }

    /// Whether intra prediction of a later cell may read cell
    /// `(col, row)`: one of its right, below-left, below and below-right
    /// neighbours may try intra.
    #[must_use]
    pub fn read_by_neighbours(&self, col: usize, row: usize) -> bool {
        self.allows(col + 1, row)
            || (col > 0 && self.allows(col - 1, row + 1))
            || self.allows(col, row + 1)
            || self.allows(col + 1, row + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(cols: usize, rows: usize, energy: &[f32]) -> IntraMap {
        IntraMap {
            cols,
            rows,
            energy: energy.to_vec(),
            allowed: vec![true; cols * rows],
        }
    }

    #[test]
    fn a_cell_is_read_only_by_its_right_and_lower_neighbours() {
        let mut energy = vec![0.0; 12];
        energy[4 + 1] = 100.0;
        let mut m = map(4, 3, &energy);
        m.open(0.5, 10.0);
        // (1,1) may try intra: it reads (0,1) left, (0,0) above-left,
        // (1,0) above and (2,0) above-right.
        let read: Vec<(usize, usize)> = (0..3)
            .flat_map(|r| (0..4).map(move |c| (c, r)))
            .filter(|&(c, r)| m.read_by_neighbours(c, r))
            .collect();
        assert_eq!(read, vec![(0, 0), (1, 0), (2, 0), (0, 1)]);
    }

    #[test]
    fn the_threshold_runs_from_every_cell_to_none() {
        let mut m = map(2, 1, &[0.0, 1e6]);
        m.open(0.0, 10.0);
        assert!(m.allows(0, 0) && m.allows(1, 0));
        m.open(0.5, 10.0);
        assert!(!m.allows(0, 0) && m.allows(1, 0));
        m.open(CLOSED_LAMBDAS, 10.0);
        assert!(!m.allows(0, 0) && !m.allows(1, 0));
    }
}
