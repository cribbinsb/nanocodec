//! Persistent stillness: which 8x8 blocks are reliably static, for the
//! encoder's static-content levers (zero-vector shortcut, disposable
//! frames).
//!
//! Pre-analysis' `is_static` compares a block with the same block of the
//! reference source only. On its own that is not reliable enough to skip
//! work on (`docs/handoff/static-detect.md`):
//!
//! - slow or low-contrast movers (small people in a crowd, a slow pan over
//!   flat areas) stay under the per-frame threshold while drifting;
//! - the edges of moving objects leave single static blocks next to motion.
//!
//! A block is *still* when
//!
//! 1. it has been static for at least `min_run` consecutive analysed frames
//!    (hysteresis: entering takes several frames, one non-static frame
//!    leaves at once), and
//! 2. every block within `guard` blocks of it is static in this frame (a
//!    moving object's neighbourhood never counts).
//!
//! The tracker only reads pre-analysis results, so it costs a few
//! operations per block. Its state is per instance (one per stream).

use crate::grid::Grid;
use crate::preanalysis::{BLOCK, PreAnalysis, static_block_limit};

/// How strict the stillness test is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StillConfig {
    /// Consecutive static frames a block needs before it counts as still.
    pub min_run: u8,
    /// Neighbourhood radius, in blocks, that must also be static now.
    pub guard: u8,
}

impl Default for StillConfig {
    fn default() -> Self {
        Self {
            min_run: DEFAULT_MIN_RUN,
            guard: DEFAULT_GUARD,
        }
    }
}

/// Default [`StillConfig::min_run`] (see `docs/handoff/static-detect.md`
/// for the classifier measurements behind it).
pub const DEFAULT_MIN_RUN: u8 = 8;
/// Default [`StillConfig::guard`].
pub const DEFAULT_GUARD: u8 = 1;

/// One frame's stillness, on the pre-analysis 8x8 grid.
#[derive(Debug, Clone, PartialEq)]
pub struct StillMap {
    /// Per-block stillness.
    pub blocks: Grid<bool>,
    /// Consecutive static frames of every still block, saturating at 255;
    /// 0 where the block is not still. How long a block has been reused is
    /// the encoder's estimate of how long it will be (`reuse.rs`).
    pub runs: Grid<u8>,
    /// Consecutive static frames of every block, still or not, saturating
    /// at 255 (0: it changed in this frame).
    pub static_runs: Grid<u8>,
    /// Fraction of blocks that are still.
    pub fraction: f32,
    /// Against the reconstruction: the runs from the source's own change
    /// ([`PreAnalysis::source_change`]), `None` against a source frame (the
    /// runs above are the source's then) or before every row's source
    /// change was measured. See [`StillMap::persistence`].
    pub source: Option<SourceRuns>,
}

/// Still and static runs measured on the source's own frame-to-frame
/// change ([`StillMap::source`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SourceRuns {
    /// As [`StillMap::runs`].
    pub runs: Grid<u8>,
    /// As [`StillMap::static_runs`].
    pub static_runs: Grid<u8>,
}

impl StillMap {
    /// How long each block's *source* has been still and static: the
    /// persistence a block's reuse is estimated from (`reuse.rs`).
    ///
    /// Against the reconstruction, `is_static` compares a block with what
    /// the encoder predicts from, so a reference's coding error counts as
    /// change: after a starved key the blocks it left worst reset their
    /// runs although their source never moved, and the reuse term forgot
    /// exactly the cells it exists to refine (AV1 Default and Fast,
    /// `static_recovery.rs`: 36 of 56 still cells planned after the key,
    /// the static half recovered to 39.55 / 39.69 dB against 40.00 /
    /// 40.48 undisturbed; on the source's change all 56, 45.27 / 44.46 dB).
    /// The source runs are measured on the rows whose source change is
    /// refreshed in rotation (`SOURCE_CHANGE_PERIOD` frames), so a block
    /// that starts moving is seen at most that many frames late.
    #[must_use]
    pub fn persistence(&self) -> (&Grid<u8>, &Grid<u8>) {
        match &self.source {
            Some(source) => (&source.runs, &source.static_runs),
            None => (&self.runs, &self.static_runs),
        }
    }
}

/// Per-block static run lengths carried between frames, plus scratch.
#[derive(Debug, Clone)]
pub struct StillTracker {
    cols: usize,
    /// Consecutive static frames per block, raster order.
    runs: Vec<u8>,
    /// The same, by the source's own change ([`StillMap::source`]).
    source_runs: Vec<u8>,
    /// 1 where a block (or, once dilated, a neighbour) is not static.
    moving: Vec<u8>,
    /// Dilation scratch, the size of `moving`.
    scratch: Vec<u8>,
}

impl StillTracker {
    /// A tracker for a `cols` x `rows` block grid, with no history.
    #[must_use]
    pub fn new(cols: usize, rows: usize) -> Self {
        let cells = cols * rows;
        Self {
            cols,
            runs: vec![0; cells],
            source_runs: vec![0; cells],
            moving: vec![0; cells],
            scratch: vec![0; cells],
        }
    }

    /// Advance the runs with this frame's pre-analysis and return its
    /// stillness under `config`; against the reconstruction also the runs
    /// of the source's own change, static at most `static_block_limit`
    /// of the frame's source noise `noise_sigma`. Scene cuts need no
    /// reset: every block of a cut is non-static, which restarts its run.
    ///
    /// # Panics
    ///
    /// If `pre` is not on this tracker's grid.
    pub fn update(&mut self, pre: &PreAnalysis, config: StillConfig, noise_sigma: f32) -> StillMap {
        let cells = pre.blocks.cells();
        assert!(
            pre.blocks.cols() == self.cols && cells.len() == self.runs.len(),
            "pre-analysis grid does not match the tracker"
        );
        let statics = cells.iter().map(|block| u8::from(block.is_static()));
        let mut tracked = std::mem::take(&mut self.runs);
        let (runs, static_runs, still) = self.advance(&mut tracked, statics, config);
        self.runs = tracked;
        // The share reads the frame's sampled rows (`PreAnalysis::sample`).
        let count: usize = still
            .chunks(self.cols.max(1))
            .enumerate()
            .filter(|&(row, _)| pre.sample.keeps(row, BLOCK))
            .map(|(_, run)| run.iter().filter(|&&s| s).count())
            .sum();
        let total = pre.sampled_count();
        // Until every row's source change is measured the unmeasured rows
        // hold `UNMEASURED`, not a change: no source runs yet.
        let source = pre
            .source_sads
            .as_ref()
            .filter(|_| pre.source_change_complete())
            .map(|sads| {
                let limit = static_block_limit(noise_sigma);
                let statics = sads.iter().map(|&sad| u8::from(u32::from(sad) <= limit));
                let mut tracked = std::mem::take(&mut self.source_runs);
                let (runs, static_runs, _) = self.advance(&mut tracked, statics, config);
                self.source_runs = tracked;
                SourceRuns { runs, static_runs }
            });
        let rows = still.len() / self.cols.max(1);
        StillMap {
            fraction: count as f32 / total.max(1) as f32,
            blocks: Grid::from_cells(self.cols, rows, still),
            runs,
            static_runs,
            source,
        }
    }

    /// Advance the static `runs` with this frame's per-block static flags
    /// (1 static), and return the still runs, the static runs and the
    /// stillness under `config`.
    fn advance(
        &mut self,
        runs: &mut [u8],
        statics: impl Iterator<Item = u8>,
        config: StillConfig,
    ) -> (Grid<u8>, Grid<u8>, Vec<bool>) {
        // Plain byte arithmetic over flat slices (branch-free, so it
        // vectorises): the first version, with per-block window slices and
        // grid lookups, cost 2.5% of an HEVC Fast P frame.
        for ((run, moving), is_static) in runs.iter_mut().zip(&mut self.moving).zip(statics) {
            *run = run.saturating_add(1) * is_static;
            *moving = 1 - is_static;
        }
        for _ in 0..config.guard {
            dilate(&mut self.moving, &mut self.scratch, self.cols);
        }
        let still: Vec<bool> = runs
            .iter()
            .zip(&self.moving)
            .map(|(&run, &moving)| moving == 0 && run >= config.min_run)
            .collect();
        let still_runs = runs
            .iter()
            .zip(&still)
            .map(|(&run, &s)| if s { run } else { 0 })
            .collect();
        let rows = still.len() / self.cols.max(1);
        let static_runs = Grid::from_cells(self.cols, rows, runs.to_vec());
        (
            Grid::from_cells(self.cols, rows, still_runs),
            static_runs,
            still,
        )
    }
}

/// Grow the set flags of the `cols`-wide raster `cells` by one block in
/// every direction (a 3x3 dilation clipped to the grid), rows first.
fn dilate(cells: &mut [u8], scratch: &mut [u8], cols: usize) {
    let inner = cols - 1;
    for (src, dst) in cells.chunks_exact(cols).zip(scratch.chunks_exact_mut(cols)) {
        dst.copy_from_slice(src);
        for (d, s) in dst[1..].iter_mut().zip(&src[..inner]) {
            *d |= s;
        }
        for (d, s) in dst[..inner].iter_mut().zip(&src[1..]) {
            *d |= s;
        }
    }
    cells.copy_from_slice(scratch);
    let row_of = |r: usize| scratch.get(r * cols..(r + 1) * cols);
    for (row, out) in cells.chunks_exact_mut(cols).enumerate() {
        let neighbours = [row.checked_sub(1), Some(row + 1)];
        for near in neighbours.into_iter().flatten().filter_map(row_of) {
            for (d, s) in out.iter_mut().zip(near) {
                *d |= s;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preanalysis::BlockStats;

    fn pre_with(cols: usize, rows: usize, moving: &[(usize, usize)]) -> PreAnalysis {
        let mut blocks = Grid::filled(cols, rows, BlockStats::new(0, 0, None, true));
        for &(c, r) in moving {
            *blocks.get_mut(c, r) = BlockStats::default();
        }
        PreAnalysis {
            source_sads: None,
            sampled: None,
            corrected_sads: None,
            macroblock_energy: crate::preanalysis::macroblock_energies(&blocks),
            blocks,
            static_fraction: 0.0,
            mean_luma: 0.0,
            sample: crate::row_sample::RowSample::ALL,
        }
    }

    #[test]
    fn stillness_needs_a_run_of_static_frames() {
        let config = StillConfig {
            min_run: 3,
            guard: 0,
        };
        let mut tracker = StillTracker::new(4, 4);
        let pre = pre_with(4, 4, &[]);
        assert_eq!(tracker.update(&pre, config, 0.).fraction, 0.0);
        assert_eq!(tracker.update(&pre, config, 0.).fraction, 0.0);
        assert_eq!(tracker.update(&pre, config, 0.).fraction, 1.0);
        // One non-static frame restarts the block's run.
        let moved = tracker.update(&pre_with(4, 4, &[(1, 1)]), config, 0.);
        assert!(!*moved.blocks.get(1, 1));
        assert!(!*tracker.update(&pre, config, 0.).blocks.get(1, 1));
    }

    #[test]
    fn against_the_reconstruction_persistence_follows_the_source() {
        // A starved reference: every block differs from the reconstruction
        // (not static) while the source itself has not changed.
        let config = StillConfig {
            min_run: 2,
            guard: 1,
        };
        let mut tracker = StillTracker::new(4, 2);
        let mut pre = pre_with(4, 2, &[]);
        pre.source_sads = Some(vec![0; 8]);
        tracker.update(&pre, config, 0.);
        tracker.update(&pre, config, 0.);
        let mut changed = pre_with(
            4,
            2,
            &(0..4).flat_map(|c| [(c, 0), (c, 1)]).collect::<Vec<_>>(),
        );
        changed.source_sads = Some(vec![0; 8]);
        let map = tracker.update(&changed, config, 0.);
        assert!(map.runs.cells().iter().all(|&run| run == 0));
        let (runs, static_runs) = map.persistence();
        assert!(runs.cells().iter().all(|&run| run == 3));
        assert!(static_runs.cells().iter().all(|&run| run == 3));
        // Against a source frame there is one set of runs.
        let plain = StillTracker::new(4, 2).update(&pre_with(4, 2, &[]), config, 0.);
        assert!(plain.source.is_none());
        assert_eq!(plain.persistence().0, &plain.runs);
    }

    #[test]
    fn the_neighbourhood_of_motion_is_not_still() {
        let config = StillConfig {
            min_run: 1,
            guard: 1,
        };
        let mut tracker = StillTracker::new(6, 6);
        let map = tracker.update(&pre_with(6, 6, &[(2, 2)]), config, 0.);
        for (col, row) in map.blocks.positions() {
            let near = col.abs_diff(2) <= 1 && row.abs_diff(2) <= 1;
            assert_eq!(*map.blocks.get(col, row), !near, "block ({col}, {row})");
        }
    }

    #[test]
    fn a_wider_guard_reaches_further_and_clips_at_the_edges() {
        let config = StillConfig {
            min_run: 1,
            guard: 2,
        };
        let mut tracker = StillTracker::new(7, 5);
        let map = tracker.update(&pre_with(7, 5, &[(0, 4)]), config, 0.);
        for (col, row) in map.blocks.positions() {
            let near = col <= 2 && row >= 2;
            assert_eq!(*map.blocks.get(col, row), !near, "block ({col}, {row})");
        }
    }
}
