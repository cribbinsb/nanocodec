//! The direction gate of key-frame rectangular shapes
//! (`planner.key_rd_shape_gradient`): which cut directions of a node the
//! key RD search codes as trials.
//!
//! Why: a shape trial codes the full mode decision of each part, and the
//! VVC key search with every shape cost 2.3x the key's CPU of the quadtree
//! search for J -2.0 % (docs/handoff/vvc.md "Intra multi-type tree"). A
//! horizontal cut (stacked parts) separates rows, so it pays where the
//! content changes from row to row more than along them; a vertical cut the
//! other way. `VVenC` skips split directions the same way from the block's
//! gradients (its content-based fast QTBT, `EncModeCtrl`).
//!
//! How: the source luma's sums of absolute differences between vertical
//! neighbours (`rows`, change down the block) and horizontal neighbours
//! (`columns`, change along it). Horizontal shapes are tried where
//! `rows >= ratio * columns`, vertical ones where `columns >= ratio * rows`:
//! ratio 0 tries every shape, 1 only the dominant direction (both on a tie),
//! above 1 only clearly directional content. A continuous threshold, so the
//! speed rungs differ only in its value.

use nc_common::{PlaneIndex, Source};

use crate::partition::Block;
use crate::shape::PartitionShape;

/// The luma activity of a node across its rows and its columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DirectionalActivity {
    /// Sum of |s(x, y + 1) − s(x, y)|: change from row to row.
    rows: u32,
    /// Sum of |s(x + 1, y) − s(x, y)|: change along the rows.
    columns: u32,
}

impl DirectionalActivity {
    /// The activity of `node` (inside the picture) in `source`'s luma. A
    /// 64x64 node sums at most 64 · 63 differences of at most 255, inside
    /// `u32`.
    pub(crate) fn of(source: &Source<'_>, node: &Block) -> Self {
        let view = source.plane(PlaneIndex::Y).view();
        let (x, w, h) = (node.x, node.width(), node.height());
        let mut activity = Self {
            rows: 0,
            columns: 0,
        };
        let mut above: Option<&[u8]> = None;
        for y in node.y..node.y + h {
            let row = &view.row(y)[x..x + w];
            activity.columns += row
                .windows(2)
                .map(|pair| u32::from(pair[0].abs_diff(pair[1])))
                .sum::<u32>();
            if let Some(above) = above {
                activity.rows += row
                    .iter()
                    .zip(above)
                    .map(|(&a, &b)| u32::from(a.abs_diff(b)))
                    .sum::<u32>();
            }
            above = Some(row);
        }
        activity
    }

    /// Whether `shape` is worth a trial at direction ratio `ratio`.
    pub(crate) fn allows(self, shape: PartitionShape, ratio: f32) -> bool {
        let (across, along) = if shape.is_horizontal() {
            (self.rows, self.columns)
        } else {
            (self.columns, self.rows)
        };
        across as f32 >= ratio * along as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::Picture;

    #[test]
    fn horizontal_stripes_allow_only_horizontal_cuts() {
        let mut picture = Picture::new(32, 32, 0).unwrap();
        let mut view = picture.plane_mut(PlaneIndex::Y).view_mut();
        for y in 0..32 {
            view.row_mut(y).fill(if y % 8 < 4 { 30 } else { 200 });
        }
        let activity = DirectionalActivity::of(&Source::from(&picture), &Block::square(0, 0, 5));
        for shape in PartitionShape::ALL {
            assert_eq!(activity.allows(shape, 1.0), shape.is_horizontal());
            assert!(activity.allows(shape, 0.0));
        }
    }
}
