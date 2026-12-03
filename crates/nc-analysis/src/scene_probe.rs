//! The scene's change per 8x8 block at the half level, with its quarters,
//! for the label dump only (`nc_encoder::labels`, `--label-scene-cells`):
//! the record a static rule on the level is fitted on offline
//! (`tools/dev/fit_gate.py --decision scene`). A scalar pass over two whole
//! levels, never part of an encode without the dump. It measures the same
//! two levels on either analysis path (against a source frame the
//! reference's own level; against a reconstruction the level of the
//! reference's source kept in its slot), so a dump with source analysis
//! holds each block's level SADs beside the source analysis flag they are
//! to reproduce.

use nc_common::Plane;

use crate::preanalysis::BLOCK;

/// Edge of a luma 8x8 block at the half level.
const LEVEL_BLOCK: usize = BLOCK / 2;
/// Edge of a quarter of that block.
const QUARTER: usize = LEVEL_BLOCK / 2;

/// Whether an analyzer measures the probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probing {
    /// No (every encode without a label dump of the cells).
    Off,
    /// Every frame analysed against a reference.
    Measured,
}

/// One block's change at the half level.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SceneCell {
    /// SAD of the block's 4x4 level samples (at most 16 * 255).
    pub level_sad: u16,
    /// SADs of its four 2x2 quarters (the luma block's 4x4 quarters), in
    /// raster order.
    pub quarters: [u16; 4],
}

/// A frame's [`SceneCell`]s and what its static flags were decided with.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneProbe {
    /// Every block, raster on the pre-analysis grid; a block the levels do
    /// not wholly hold reads the samples they have.
    pub cells: Vec<SceneCell>,
    /// The frame's static limit of a luma 8x8 SAD, from the source's noise
    /// alone.
    pub block_limit: u32,
    /// Inputs between the frame and its reference.
    pub reference_distance: u32,
}

/// The cells of a `cols` x `rows` block grid between two half levels.
#[must_use]
pub fn measure(current: &Plane, reference: &Plane, cols: usize, rows: usize) -> Vec<SceneCell> {
    let (width, height) = (
        current.width().min(reference.width()),
        current.height().min(reference.height()),
    );
    let (current, reference) = (current.view(), reference.view());
    let mut cells = vec![SceneCell::default(); cols * rows];
    for (index, cell) in cells.iter_mut().enumerate() {
        let (left, top) = (index % cols * LEVEL_BLOCK, index / cols * LEVEL_BLOCK);
        for y in top..(top + LEVEL_BLOCK).min(height) {
            let (ours, theirs) = (current.row(y), reference.row(y));
            for x in left..(left + LEVEL_BLOCK).min(width) {
                let quarter = (y - top) / QUARTER * 2 + (x - left) / QUARTER;
                cell.quarters[quarter] += u16::from(ours[x].abs_diff(theirs[x]));
            }
        }
        cell.level_sad = cell.quarters.iter().sum();
    }
    cells
}

#[cfg(test)]
mod tests {
    use super::{SceneCell, measure};
    use nc_common::Plane;

    #[test]
    fn cells_hold_each_quarter_and_partial_blocks_what_the_levels_have() {
        // 6 x 4 levels: a whole block and a block of two columns.
        let mut current = Plane::new(6, 4, 0).expect("a plane");
        let reference = Plane::new(6, 4, 0).expect("a plane");
        current.view_mut().row_mut(0)[0] = 3; // block 0, quarter 0
        current.view_mut().row_mut(1)[3] = 5; // block 0, quarter 1
        current.view_mut().row_mut(3)[1] = 7; // block 0, quarter 2
        current.view_mut().row_mut(2)[5] = 9; // block 1, quarter 2
        let cells = measure(&current, &reference, 2, 1);
        assert_eq!(
            cells,
            [
                SceneCell {
                    level_sad: 15,
                    quarters: [3, 5, 7, 0]
                },
                SceneCell {
                    level_sad: 9,
                    quarters: [0, 0, 9, 0]
                },
            ]
        );
    }
}
