//! How many frames in a row each block was coded through the neighbour skip
//! (`decision.neighbour_skip`), so that a long run can be refused
//! (`decision.neighbour_skip_max_run`).
//!
//! The neighbour skip offers a block the static skip because its left, top
//! and top-right neighbours were skipped. On a pan or a moving camera a
//! region can then stay skipped frame after frame, each skip accepted
//! against a reference that was itself a skip: the screens measured the
//! worst-1 % frames and the flicker of such clips worse (H.264 fast and
//! faster, 2026-11-23: worst-1 % PSNR-Y +23 % on pan, flicker +0.49 dB). A
//! block whose run reaches the cap goes through the normal mode decision
//! once, which refreshes it, and its run starts again.
//!
//! Runs are kept per [`CELL`]-sample cell at the block's top-left corner and
//! cleared on key frames. Counts of coding decisions only: the same input
//! gives the same stream.

use crate::partition::Block;

/// Side of the cells runs are kept on (the smallest static-skip block of
/// any backend is at least this large).
const CELL: usize = 8;

/// Consecutive neighbour skips per cell, saturating.
#[derive(Debug, Default)]
pub(crate) struct NeighbourSkipRuns {
    cols: usize,
    runs: Vec<u8>,
}

impl NeighbourSkipRuns {
    /// Clears every run for pictures of `width` x `height` samples (a key
    /// frame, or the first frame).
    pub(crate) fn reset(&mut self, width: usize, height: usize) {
        self.cols = width.div_ceil(CELL);
        self.runs.clear();
        self.runs.resize(self.cols * height.div_ceil(CELL), 0);
    }

    fn cell(&self, block: &Block) -> Option<usize> {
        let index = (block.y / CELL) * self.cols + block.x / CELL;
        (index < self.runs.len()).then_some(index)
    }

    /// Whether `block` may take another neighbour skip under `max_run`
    /// (0: no cap).
    pub(crate) fn allows(&self, block: &Block, max_run: f32) -> bool {
        if max_run <= 0.0 {
            return true;
        }
        let run = self.cell(block).map_or(0, |cell| self.runs[cell]);
        f32::from(run) < max_run
    }

    /// Records whether `block` was coded through the neighbour skip this
    /// frame: its run grows by one, or starts again.
    pub(crate) fn record(&mut self, block: &Block, neighbour_skipped: bool) {
        if let Some(cell) = self.cell(block) {
            let run = &mut self.runs[cell];
            *run = if neighbour_skipped {
                run.saturating_add(1)
            } else {
                0
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(x: usize, y: usize) -> Block {
        Block::square(x, y, 4)
    }

    #[test]
    fn a_run_reaching_the_cap_is_refused_once_then_starts_again() {
        let mut runs = NeighbourSkipRuns::default();
        runs.reset(64, 64);
        let b = block(16, 16);
        for _ in 0..3 {
            assert!(runs.allows(&b, 3.0));
            runs.record(&b, true);
        }
        assert!(!runs.allows(&b, 3.0));
        runs.record(&b, false);
        assert!(runs.allows(&b, 3.0));
    }

    #[test]
    fn no_cap_always_allows_and_reset_clears() {
        let mut runs = NeighbourSkipRuns::default();
        runs.reset(32, 32);
        let b = block(0, 0);
        for _ in 0..300 {
            runs.record(&b, true);
        }
        assert!(runs.allows(&b, 0.0));
        assert!(!runs.allows(&b, 10.0));
        runs.reset(32, 32);
        assert!(runs.allows(&b, 10.0));
    }
}
