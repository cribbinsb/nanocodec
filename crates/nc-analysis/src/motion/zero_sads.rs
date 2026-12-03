//! A superblock's zero-vector SADs from pre-analysis, and the SADs the
//! search gates judge it by.
//!
//! The gates (`ZeroVectorGates`: static, one position, skip HME) ask
//! whether the scene moved, in SAD per pixel of the source's own change.
//! Against a source reference the zero-vector SAD is that change. Against
//! the reconstruction ([`crate::ReferenceSource::Reconstruction`]) it also
//! holds the reference's coding error, several times the change of a still
//! block on an already-compressed source (MEVA school, H.264 veryfast at
//! 283 kbps: change 0.33 SAD per pixel, zero-vector SAD against the
//! reconstruction 4.5-5.0), so every gate stayed shut: static superblocks
//! 92.8 % -> 2.6 %, hierarchical 0.9 % -> 74.6 %. The gates therefore judge
//! the scene's own change where pre-analysis measured it
//! ([`PreAnalysis::scene_sads`]: each 8x8 block against the reference's
//! source at the half level, in luma SAD units); larger cells sum their 8x8
//! blocks. The SADs the search reports stay the measured ones: they are
//! what a block predicted from this reference at the zero vector pays.

use nc_dsp::{GRID_BLOCKS, GRID_LARGE_BLOCKS, GRID_SMALL_BLOCKS, GridBest};

use super::{AT_16, AT_32, AT_64, BLOCKS_PER_SB, SbBest, pack};
use crate::mv::Mv;
use crate::preanalysis::PreAnalysis;

/// 8x8 blocks of an SB.
const CELLS: usize = BLOCKS_PER_SB * BLOCKS_PER_SB;

/// The zero-vector change of each 8x8 block of an SB as the gates judge
/// it against a reconstruction: the scene's own (row-major; 0 outside the
/// picture).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct JudgedSads([u16; CELLS]);

impl JudgedSads {
    /// Those of the SB whose first block is (`c0`, `r0`) on `pre`'s grid;
    /// `None` where pre-analysis measured no scene change (against a source
    /// reference, or a reference whose half level is not its source's), so
    /// those searches judge the SADs they measured.
    pub(super) fn of(pre: &PreAnalysis, first: (usize, usize)) -> Option<Self> {
        let scene = pre.scene_sads.as_ref()?;
        let (cols, rows) = (pre.blocks.cols(), pre.blocks.rows());
        let (c0, r0) = first;
        let width = BLOCKS_PER_SB.min(cols.saturating_sub(c0));
        let mut cells = [0u16; CELLS];
        for (r, out) in cells
            .as_chunks_mut::<BLOCKS_PER_SB>()
            .0
            .iter_mut()
            .enumerate()
            .take(rows.saturating_sub(r0))
        {
            // A frame with a reference measured every block against it.
            let start = (r0 + r) * cols + c0;
            out[..width].copy_from_slice(&scene[start..start + width]);
        }
        Some(Self(cells))
    }

    /// The SB's zero-vector SAD as the gates judge it.
    pub(super) fn sad(&self) -> u32 {
        self.0.iter().map(|&sad| u32::from(sad)).sum()
    }

    /// The SB's zero-vector grid as the gates judge it.
    pub(super) fn grid(&self) -> SbBest {
        from_cells(self.0)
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

/// The SB's zero-vector grid from the same SADs; larger blocks sum their
/// 8x8 blocks.
pub(super) fn grid_from_pre(pre: &PreAnalysis, (c0, r0): (usize, usize)) -> SbBest {
    let mut cells = [0u16; CELLS];
    for (r, out) in cells
        .as_chunks_mut::<BLOCKS_PER_SB>()
        .0
        .iter_mut()
        .enumerate()
    {
        for (sad, block) in out
            .iter_mut()
            .zip(pre.blocks.row_run(c0, r0 + r, BLOCKS_PER_SB))
        {
            *sad = block.sad_prev().unwrap_or(0);
        }
    }
    from_cells(cells)
}

/// The zero-vector grid whose 8x8 SADs are `cells`: 16x16 (at most four
/// 8x8 SADs: u16), 32x32 and 64x64 blocks sum theirs, row-major within
/// each size.
fn from_cells(cells: [u16; CELLS]) -> SbBest {
    let mut grid = GridBest {
        small: [0; GRID_SMALL_BLOCKS],
        large: [0; GRID_LARGE_BLOCKS],
        tag: [pack(Mv::ZERO); GRID_BLOCKS],
    };
    grid.small[..AT_16].copy_from_slice(&cells);
    for i in 0..AT_32 - AT_16 {
        let (c, r) = (2 * (i % 4), 2 * (i / 4));
        grid.small[AT_16 + i] = [(c, r), (c + 1, r), (c, r + 1), (c + 1, r + 1)]
            .iter()
            .map(|&(c, r)| grid.small[r * BLOCKS_PER_SB + c])
            .sum();
    }
    for i in 0..AT_64 - AT_32 {
        let (c, r) = (2 * (i % 2), 2 * (i / 2));
        grid.large[i] = [(c, r), (c + 1, r), (c, r + 1), (c + 1, r + 1)]
            .iter()
            .map(|&(c, r)| u32::from(grid.small[AT_16 + r * 4 + c]))
            .sum();
    }
    grid.large[AT_64 - AT_32] = grid.large[..AT_64 - AT_32].iter().sum();
    SbBest(grid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::Grid;
    use crate::preanalysis::BlockStats;
    use crate::row_sample::RowSample;

    /// A 10x9-block picture (an SB and a partial one each way) whose blocks
    /// read `measured` against the reference, `scene` as the scene's change.
    fn pre(measured: u16, scene: Option<Vec<u16>>) -> PreAnalysis {
        let stats = BlockStats::new(0, 0, Some(measured), false);
        let blocks = Grid::filled(10, 9, stats);
        PreAnalysis {
            macroblock_energy: crate::preanalysis::macroblock_energies(&blocks),
            blocks,
            static_fraction: 0.0,
            sample: RowSample::ALL,
            row_marks: None,
            scene_sads: scene,
            scene_scale: None,
        }
    }

    #[test]
    fn larger_blocks_sum_their_cells() {
        let mut cells = [1u16; CELLS];
        cells[0] = 100; // 16x16 block 0, 32x32 block 0
        cells[63] = 50; // 16x16 block 15, 32x32 block 3
        let grid = from_cells(cells);
        assert_eq!(grid.0.small[AT_16], 103);
        assert_eq!(grid.0.small[AT_16 + 15], 53);
        assert_eq!(grid.0.small[AT_16 + 1], 4);
        assert_eq!(grid.0.sad(AT_32), 115);
        assert_eq!(grid.0.sad(AT_32 + 3), 65);
        assert_eq!(grid.0.sad(AT_64), 62 + 150);
    }

    #[test]
    fn a_source_reference_is_judged_as_measured() {
        let pre = pre(300, None);
        assert!(JudgedSads::of(&pre, (0, 0)).is_none());
        assert_eq!(sad_from_pre(&pre, (0, 0)), 64 * 300);
        // The partial SB: 2 columns, 8 rows; then 8 columns, 1 row.
        assert_eq!(sad_from_pre(&pre, (8, 0)), 16 * 300);
        assert_eq!(sad_from_pre(&pre, (0, 8)), 8 * 300);
    }

    #[test]
    fn a_still_block_on_a_coarse_reference_is_judged_still() {
        // Every block reads 300 against the reconstruction, all of it the
        // reference's own error, but block (1, 1), which also moved.
        let mut scene = vec![0u16; 90];
        scene[11] = 200;
        let pre = pre(300, Some(scene));
        let judged = JudgedSads::of(&pre, (0, 0)).expect("a measured scene");
        assert_eq!(judged.sad(), 200);
        let grid = judged.grid();
        assert_eq!(grid.0.small[9], 200);
        assert_eq!(grid.0.small[AT_16], 200); // the 16x16 holding it
        assert_eq!(grid.0.small[AT_16 + 1], 0);
        assert_eq!(grid.0.sad(AT_64), 200);
        // The SADs the search reports are the measured ones.
        assert_eq!(grid_from_pre(&pre, (0, 0)).0.small[0], 300);
        assert_eq!(sad_from_pre(&pre, (0, 0)), 64 * 300);
        // Outside the picture nothing is judged.
        assert_eq!(
            JudgedSads::of(&pre, (8, 8))
                .expect("a measured scene")
                .sad(),
            0
        );
    }
}
