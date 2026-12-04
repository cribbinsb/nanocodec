//! A superblock's zero-vector SADs from pre-analysis, and the SADs the
//! search gates judge it by.
//!
//! The gates (`ZeroVectorGates`: static, one position, skip HME) ask
//! whether the scene moved, in level SAD per level sample of the source's
//! own change. The zero-vector SAD against the reference picture, the
//! encoder's reconstruction, also holds the reference's coding error,
//! several times the change of a still block on an already-compressed
//! source (MEVA school, H.264 veryfast at 283 kbps, in luma SAD per pixel:
//! change 0.33, zero-vector SAD against the reconstruction 4.5-5.0), so
//! judged by it
//! every gate stayed shut: static superblocks 92.8 % -> 2.6 %, hierarchical
//! 0.9 % -> 74.6 %. The gates therefore judge the scene's own change
//! ([`PreAnalysis::scene_sads`]: each 8x8 block against the reference's
//! source at the half level, a level SAD); larger cells sum their 8x8
//! blocks. No SAD against the reconstruction ever stands in for it: a
//! superblock is judged wherever a gate is open. The SADs the search
//! reports stay the ones against the reference picture: they are what a
//! block predicted from it at the zero vector pays.

use super::{BLOCKS_PER_SB, GateCell, LEVEL_SAMPLES};
use crate::preanalysis::PreAnalysis;

/// 8x8 blocks of an SB.
const CELLS: usize = BLOCKS_PER_SB * BLOCKS_PER_SB;
/// 8x8 blocks along a 16x16 cell's edge.
const CELL_16: usize = 2;
/// 16x16 cells of an SB.
const CELLS_16: usize = CELLS / (CELL_16 * CELL_16);

/// The zero-vector change of each 8x8 block of an SB as the gates judge
/// it: the scene's own, read in place from pre-analysis (blocks outside the
/// picture count as 0). The gates ask threshold questions (the SB's sum,
/// one cell size's maximum), so nothing is copied or gridded: each answer
/// reads the scene's rows directly.
#[derive(Debug, Clone, Copy)]
pub(super) struct JudgedSads<'a> {
    pre: &'a PreAnalysis,
    scene: &'a [u16],
    /// The SB's first block on `pre`'s grid.
    first: (usize, usize),
    /// The SB's blocks inside the picture: columns, rows.
    inside: (usize, usize),
}

impl<'a> JudgedSads<'a> {
    /// Those of the SB whose first block is (`c0`, `r0`) on `pre`'s grid.
    ///
    /// # Panics
    ///
    /// If `pre` measured no scene change: a frame is searched only against
    /// a reference, and against one pre-analysis measures it.
    pub(super) fn of(pre: &'a PreAnalysis, first: (usize, usize)) -> Self {
        let scene = pre
            .scene_sads
            .as_deref()
            .expect("a searched frame measured its scene change");
        let (c0, r0) = first;
        let inside = (
            BLOCKS_PER_SB.min(pre.blocks.cols().saturating_sub(c0)),
            BLOCKS_PER_SB.min(pre.blocks.rows().saturating_sub(r0)),
        );
        Self {
            pre,
            scene,
            first,
            inside,
        }
    }

    /// Row `r` of the SB's blocks inside the picture (`r` below
    /// `inside.1`). A frame with a reference measured every block against
    /// it.
    fn row(&self, r: usize) -> &'a [u16] {
        let start = (self.first.1 + r) * self.pre.blocks.cols() + self.first.0;
        &self.scene[start..start + self.inside.0]
    }

    /// Row `r` of an SB wholly inside the picture.
    fn whole_row(&self, r: usize) -> &'a [u16; BLOCKS_PER_SB] {
        self.row(r).first_chunk().expect("a whole row")
    }

    /// Whether every block of the SB is inside the picture.
    fn is_whole(&self) -> bool {
        self.inside == (BLOCKS_PER_SB, BLOCKS_PER_SB)
    }

    /// The SB's zero-vector SAD as the gates judge it.
    pub(super) fn sad(&self) -> u32 {
        if self.inside.0 == BLOCKS_PER_SB {
            // A whole row is a fixed-width array: its columns add lane by
            // lane and one reduction ends the SB (a `flat_map` over the
            // rows' slices did not vectorise and cost more instructions
            // than the copy into a 64-cell array it replaced).
            let mut columns = [0u32; BLOCKS_PER_SB];
            for r in 0..self.inside.1 {
                for (column, &sad) in columns.iter_mut().zip(self.whole_row(r)) {
                    *column += u32::from(sad);
                }
            }
            columns.iter().sum()
        } else {
            (0..self.inside.1)
                .map(|r| self.row(r).iter().map(|&sad| u32::from(sad)).sum::<u32>())
                .sum()
        }
    }

    /// The largest 16x16 cell SAD of an SB wholly inside the picture.
    fn worst_whole_16x16(&self) -> u32 {
        let mut worst = 0;
        for r in (0..BLOCKS_PER_SB).step_by(CELL_16) {
            let (top, bottom) = (self.whole_row(r), self.whole_row(r + 1));
            let columns: [u32; BLOCKS_PER_SB] =
                core::array::from_fn(|c| u32::from(top[c]) + u32::from(bottom[c]));
            for cell in columns.as_chunks::<CELL_16>().0 {
                worst = worst.max(cell.iter().sum());
            }
        }
        worst
    }

    /// The largest level SAD per level sample of the SB's `cell` blocks;
    /// with [`GateCell::Noise`] only of the 8x8 blocks pre-analysis finds
    /// moving (0 when none does).
    pub(super) fn worst_cell_per_sample(&self, cell: GateCell) -> f32 {
        // A cell of `blocks` 8x8 blocks holds that many times their level
        // samples.
        let per_sample = |sad: u32, blocks: usize| sad as f32 / (blocks * LEVEL_SAMPLES) as f32;
        let (columns, rows) = self.inside;
        match cell {
            GateCell::Superblock => per_sample(self.sad(), CELLS),
            // Every cell holds four blocks: the largest sum is the largest
            // per sample (dividing by one constant keeps the order).
            GateCell::Block16 if self.is_whole() => {
                per_sample(self.worst_whole_16x16(), CELL_16 * CELL_16)
            }
            GateCell::Block16 => {
                // A 16x16 cell across the picture's edge (the last block
                // row of 1080p) sums only its 8x8 blocks inside: per level
                // sample of those, as the SB's average counts its blocks
                // inside, not of all four (half the change per sample).
                let per_row = BLOCKS_PER_SB / CELL_16;
                let mut cells = [0u32; CELLS_16];
                for r in 0..rows {
                    for (c, &sad) in self.row(r).iter().enumerate() {
                        cells[r / CELL_16 * per_row + c / CELL_16] += u32::from(sad);
                    }
                }
                // The cell's blocks inside along one axis.
                let span = |inside: usize, first: usize| inside.saturating_sub(first).min(CELL_16);
                cells
                    .iter()
                    .enumerate()
                    .map(|(i, &sad)| {
                        let (c, r) = (CELL_16 * (i % per_row), CELL_16 * (i / per_row));
                        let inside = span(columns, c) * span(rows, r);
                        if inside == 0 {
                            0.0
                        } else {
                            per_sample(sad, inside)
                        }
                    })
                    .fold(0.0, f32::max)
            }
            GateCell::Block8 => {
                let worst = (0..rows).filter_map(|r| self.row(r).iter().max()).max();
                per_sample(u32::from(worst.copied().unwrap_or(0)), 1)
            }
            GateCell::Noise => {
                let blocks = &self.pre.blocks;
                let (c0, r0) = self.first;
                let moving = (0..rows).flat_map(|r| {
                    let row = self.row(r).iter().enumerate();
                    row.filter(move |&(c, _)| !blocks.get(c0 + c, r0 + r).is_static())
                        .map(|(_, &sad)| sad)
                });
                per_sample(u32::from(moving.max().unwrap_or(0)), 1)
            }
        }
    }
}

/// The SB's zero-vector SAD from pre-analysis' 8x8 SADs against the
/// reference (blocks outside the grid count as zero, as in
/// `SbSearchContext::evaluate`).
pub(super) fn sad_from_pre(pre: &PreAnalysis, (c0, r0): (usize, usize)) -> u32 {
    (r0..r0 + BLOCKS_PER_SB)
        .flat_map(|r| pre.blocks.row_run(c0, r, BLOCKS_PER_SB))
        .map(|block| u32::from(block.sad_prev().unwrap_or(0)))
        .sum()
}

/// The variance of the SB's 64 zero-vector 8x8 SADs from pre-analysis
/// (blocks outside the grid count as zero): `SbStats::cost_variance_8x8`
/// of a bypassed SB, in the integers of `SbBest::cost_variance_8x8`.
/// `sum` is their total, [`sad_from_pre`] of the same SB, which the search
/// has already taken: only the squares are summed here.
pub(super) fn cost_variance_from_pre(pre: &PreAnalysis, (c0, r0): (usize, usize), sum: u32) -> f32 {
    let mut sum_sq = 0u64;
    for r in r0..r0 + BLOCKS_PER_SB {
        for block in pre.blocks.row_run(c0, r, BLOCKS_PER_SB) {
            let sad = u64::from(block.sad_prev().unwrap_or(0));
            sum_sq += sad * sad;
        }
    }
    let (n, sum) = (CELLS as u64, u64::from(sum));
    ((n * sum_sq - sum * sum) as f64 / (n * n) as f64) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::Grid;
    use crate::preanalysis::BlockStats;

    /// A 10x9-block picture (an SB and a partial one each way) whose blocks
    /// read `measured` against the reference, `scene` as the scene's change.
    fn pre(measured: u16, scene: Option<Vec<u16>>) -> PreAnalysis {
        let stats = BlockStats::new(0, 0, Some(measured), false);
        let blocks = Grid::filled(10, 9, stats);
        PreAnalysis {
            macroblock_energy: crate::preanalysis::macroblock_energies(&blocks),
            blocks,
            static_fraction: 0.0,
            row_marks: None,
            chroma_mark: None,
            chroma_cells: None,
            scene_sads: scene,
            refined: crate::refined::RefinedRule::default(),
            reference_sum_diffs: None,
        }
    }

    #[test]
    fn a_cell_is_judged_per_level_sample_of_its_blocks_inside() {
        // The full SB reads 1 a block, but block 0 (16x16 cell 0) 100 and
        // block 63 (16x16 cell 15) 50; the bottom partial SB's one row
        // reads 8 a block.
        let mut scene = vec![1u16; 90];
        scene[0] = 100;
        scene[7 * 10 + 7] = 50;
        scene[80..88].fill(8);
        let pre = pre(300, Some(scene));
        let level = LEVEL_SAMPLES as f32;
        let judged = JudgedSads::of(&pre, (0, 0));
        assert_eq!(judged.sad(), 62 + 150);
        assert_eq!(
            judged.worst_cell_per_sample(GateCell::Block8),
            100.0 / level
        );
        assert_eq!(
            judged.worst_cell_per_sample(GateCell::Block16),
            103.0 / (4.0 * level)
        );
        let edge = JudgedSads::of(&pre, (0, 8));
        assert_eq!(edge.sad(), 64);
        // Two of each bottom 16x16 cell's blocks are inside: 16 over 2.
        assert_eq!(
            edge.worst_cell_per_sample(GateCell::Block16),
            16.0 / (2.0 * level)
        );
    }

    #[test]
    fn the_reported_sad_sums_the_blocks_inside_the_picture() {
        let pre = pre(300, None);
        assert_eq!(sad_from_pre(&pre, (0, 0)), 64 * 300);
        // The partial SB: 2 columns, 8 rows; then 8 columns, 1 row.
        assert_eq!(sad_from_pre(&pre, (8, 0)), 16 * 300);
        assert_eq!(sad_from_pre(&pre, (0, 8)), 8 * 300);
    }

    #[test]
    fn a_bypassed_superblocks_cost_variance_counts_blocks_outside_as_zero() {
        let pre = pre(300, None);
        let variance = |first| cost_variance_from_pre(&pre, first, sad_from_pre(&pre, first));
        assert_eq!(variance((0, 0)), 0.0);
        // 16 blocks of 300 and 48 of 0: mean 75, variance 300^2 * 3 / 16.
        assert_eq!(variance((8, 0)), 16_875.0);
    }

    #[test]
    fn a_still_block_on_a_coarse_reference_is_judged_still() {
        // Every block reads 300 against the reconstruction, all of it the
        // reference's own error, but block (1, 1), which also moved.
        let mut scene = vec![0u16; 90];
        scene[11] = 200;
        let pre = pre(300, Some(scene));
        let judged = JudgedSads::of(&pre, (0, 0));
        assert_eq!(judged.sad(), 200);
        let level = LEVEL_SAMPLES as f32;
        assert_eq!(
            judged.worst_cell_per_sample(GateCell::Block8),
            200.0 / level
        );
        // The 16x16 cell holding it.
        assert_eq!(
            judged.worst_cell_per_sample(GateCell::Block16),
            200.0 / (4.0 * level)
        );
        // Pre-analysis finds every block moving: the noise cell is the 8x8.
        assert_eq!(judged.worst_cell_per_sample(GateCell::Noise), 200.0 / level);
        // The SADs the search reports are the measured ones.
        assert_eq!(sad_from_pre(&pre, (0, 0)), 64 * 300);
        // Outside the picture nothing is judged.
        assert_eq!(JudgedSads::of(&pre, (8, 8)).sad(), 0);
    }
}
