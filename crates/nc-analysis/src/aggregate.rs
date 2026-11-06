//! Motion costs for 32x32 and 64x64 blocks, aggregated from the 16x16
//! field (which the full-resolution search produces directly).
//!
//! For each block (built from four children of the next size down):
//!
//! - `split_sad`: the sum of the children's whole-block SADs, i.e. the cost
//!   if each child keeps its own vector;
//! - `whole_sad` / `mv`: the best SAD of the whole block using one vector,
//!   chosen among the children's vectors.
//!
//! `whole_sad` close to `split_sad` means the area moves as one, a strong
//! hint for the encoder to use the large block (SVT-AV1 builds its
//! partition decision on the same idea). When all children share a vector,
//! no search is needed: SAD is additive, so `whole_sad == split_sad`.
//! Blocks overhanging the picture edge compare against padded samples, and
//! their `split_sad` covers only the children inside the grid.

use nc_common::Plane;
use nc_dsp::{BlockSize, Dsp};

use crate::grid::Grid;
use crate::mv::Mv;
use crate::search::Window;

/// One aggregated block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AggregatedBlock {
    /// Best single vector for the whole block.
    pub mv: Mv,
    /// SAD of the whole block at `mv`.
    pub whole_sad: u32,
    /// Sum of the children's best SADs.
    pub split_sad: u32,
}

/// One aggregated level.
#[derive(Debug, Clone, PartialEq)]
pub struct AggregatedField {
    /// Block edge in luma samples (16, 32 or 64).
    pub size: usize,
    /// Per-block results.
    pub blocks: Grid<AggregatedBlock>,
}

/// The 32x32 and 64x64 levels above `level_16`.
#[must_use]
pub fn aggregate(
    dsp: &Dsp,
    cur: &Plane,
    prev: &Plane,
    level_16: &AggregatedField,
) -> [AggregatedField; 2] {
    let level_32 = aggregate_level(dsp, cur, prev, level_16);
    let level_64 = aggregate_level(dsp, cur, prev, &level_32);
    [level_32, level_64]
}

/// One level from the level below it.
fn aggregate_level(
    dsp: &Dsp,
    cur: &Plane,
    prev: &Plane,
    below: &AggregatedField,
) -> AggregatedField {
    let size = 2 * below.size;
    let cols = below.blocks.cols().div_ceil(2);
    let rows = below.blocks.rows().div_ceil(2);
    let block_size = BlockSize::new(size, size).expect("aggregation sizes are valid");
    let window = Window::new(prev);
    let mut cells = Vec::with_capacity(cols * rows);
    for row in 0..rows {
        for col in 0..cols {
            let mut kids = [(Mv::ZERO, 0u32); 4];
            let mut count = 0;
            for (dc, dr) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let pos = ((2 * col + dc) as isize, (2 * row + dr) as isize);
                if let Some(kid) = below.blocks.try_get(pos.0, pos.1) {
                    kids[count] = (kid.mv, kid.whole_sad);
                    count += 1;
                }
            }
            let kids = &kids[..count];
            let split_sad = kids.iter().map(|k| k.1).sum();
            if kids.iter().all(|k| k.0 == kids[0].0) {
                cells.push(AggregatedBlock {
                    mv: kids[0].0,
                    whole_sad: split_sad,
                    split_sad,
                });
                continue;
            }
            let (x, y) = ((col * size) as isize, (row * size) as isize);
            let src = cur
                .region(x, y, size, size)
                .expect("block inside padded plane");
            // Four candidates; missing children repeat the first vector.
            let mvs = [0, 1, 2, 3].map(|i| kids[if i < count { i } else { 0 }].0);
            let positions = mvs.map(|mv| window.position(x, y, mv));
            let sads = dsp.sad_x4_at(block_size, &src, &window.view, positions);
            let best = (0..4).min_by_key(|&i| sads[i]).expect("four candidates");
            cells.push(AggregatedBlock {
                mv: mvs[best],
                whole_sad: sads[best],
                split_sad,
            });
        }
    }
    AggregatedField {
        size,
        blocks: Grid::from_cells(cols, rows, cells),
    }
}
