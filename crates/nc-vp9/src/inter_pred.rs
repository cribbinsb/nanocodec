//! VP9 inter prediction of a whole block, one plane at a time (VP9 §8.5.2;
//! libvpx `vp9_decodeframe.c` `dec_build_inter_predictors`, BSD-3-Clause,
//! see `THIRD_PARTY.md`).
//!
//! The vector is first clamped so that the block stays within a margin of
//! the frame (`clamp_mv_to_umv_border_sb`); the reference is read with edge
//! replication. Interpolation is VP9's `BILINEAR` filter.

use nc_common::{Picture, PlaneIndex};

use crate::motion;
use crate::types::{MI_SIZE, Mv};

/// Samples of filter support kept around the block (`VP9_INTERP_EXTEND`).
const INTERP_EXTEND: i32 = 4;
/// Sub-sample bits of the 1/16-sample plane positions (`SUBPEL_BITS`).
const SUBPEL_BITS: u32 = 4;

/// Position of a block inside the frame, in 8x8 units, for the clamps.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BlockPosition {
    /// Top-left 8x8 unit of the block.
    pub row: usize,
    pub col: usize,
    /// Block side in 8x8 units.
    pub size: usize,
    /// Frame size in 8x8 units.
    pub rows: usize,
    pub cols: usize,
}

impl BlockPosition {
    /// Distances from the block to the frame edges, in 1/8 luma samples
    /// (`mb_to_left_edge` .. `mb_to_bottom_edge`; right/bottom are negative
    /// once the block passes the edge).
    pub(crate) fn edges(&self) -> [i32; 4] {
        let eighths = |units: isize| (units * MI_SIZE as isize * 8) as i32;
        [
            -eighths(self.col as isize),
            eighths(self.cols as isize - self.size as isize - self.col as isize),
            -eighths(self.row as isize),
            eighths(self.rows as isize - self.size as isize - self.row as isize),
        ]
    }
}

/// The vector of one plane in 1/16 plane samples, clamped as the decoder does.
fn clamped_plane_mv(mv: Mv, position: &BlockPosition, subsampling: u32, side: i32) -> (i32, i32) {
    let [left, right, top, bottom] = position.edges();
    let scale = 1 << (1 - subsampling);
    let spel_left = (INTERP_EXTEND + side) << SUBPEL_BITS;
    let spel_right = spel_left - (1 << SUBPEL_BITS);
    let row = (mv.row * scale).clamp(top * scale - spel_left, bottom * scale + spel_right);
    let col = (mv.col * scale).clamp(left * scale - spel_left, right * scale + spel_right);
    (row, col)
}

/// Predict `plane` of the block at `position` from `reference` into `out`
/// (row stride = plane block side).
pub(crate) fn predict(
    reference: &Picture,
    plane: PlaneIndex,
    position: &BlockPosition,
    mv: Mv,
    out: &mut [u8],
) {
    let subsampling = u32::from(plane != PlaneIndex::Y);
    let side = (position.size * MI_SIZE) >> subsampling;
    let (row, col) = clamped_plane_mv(mv, position, subsampling, side as i32);
    let x = ((position.col * MI_SIZE) >> subsampling) as i32;
    let y = ((position.row * MI_SIZE) >> subsampling) as i32;
    motion::predict_sixteenths(reference.plane(plane), x, y, row, col, side, side, out);
}
