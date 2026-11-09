//! VP9 inter prediction of a whole block, one plane at a time (VP9 §8.5.2;
//! libvpx `vp9_decodeframe.c` `dec_build_inter_predictors`, BSD-3-Clause,
//! see `THIRD_PARTY.md`).
//!
//! The vector is first clamped so that the block stays within a margin of
//! the frame (`clamp_mv_to_umv_border_sb`); the reference is read with edge
//! replication beyond the visible frame size (which need not be a
//! multiple of 8; the planes cover whole 8x8 units). Interpolation uses the frame's filter.

use nc_common::{Picture, PlaneIndex};

use crate::types::{MI_SIZE, Mv};

/// Window side for the largest block: 64 plus the filter support.
const MAX_WINDOW: usize = 64 + nc_dsp::VP9_TAPS - 1;
/// Samples of one block's edge-replicated reference window (the
/// `window` scratch of [`predict`]).
pub(crate) const WINDOW_SAMPLES: usize = MAX_WINDOW * MAX_WINDOW;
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
    /// Visible frame size in luma samples (`frame_width`, `frame_height`):
    /// reference samples beyond it replicate its edge.
    pub width: usize,
    pub height: usize,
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
/// (row stride = plane block side); `window` (at least
/// [`WINDOW_SAMPLES`]) is scratch for blocks near the frame edge.
pub(crate) fn predict(
    dsp: &nc_dsp::Dsp,
    reference: &Picture,
    plane: PlaneIndex,
    position: &BlockPosition,
    mv: Mv,
    filter: nc_dsp::Vp9Filter,
    window: &mut [u8],
    out: &mut [u8],
) {
    let subsampling = u32::from(plane != PlaneIndex::Y);
    let side = (position.size * MI_SIZE) >> subsampling;
    let (row, col) = clamped_plane_mv(mv, position, subsampling, side as i32);
    let x = ((position.col * MI_SIZE) >> subsampling) as i32;
    let y = ((position.row * MI_SIZE) >> subsampling) as i32;
    let (x16, y16) = (x * 16 + col, y * 16 + row);
    let (ix, iy) = (x16.div_euclid(16), y16.div_euclid(16));
    let frac = (x16.rem_euclid(16) as usize, y16.rem_euclid(16) as usize);
    // The window, with samples beyond the plane replicating its edges.
    let plane = reference.plane(plane);
    let view = plane.view();
    // The reference as VP9 decoders read it: the visible picture with its
    // edges replicated (libvpx extends borders from the crop size).
    let visible = |size: usize| ((size + subsampling as usize) >> subsampling) as i32;
    let (width, height) = (visible(position.width), visible(position.height));
    let before = nc_dsp::VP9_TAPS_BEFORE as i32;
    let span = side + nc_dsp::VP9_TAPS - 1;
    let (left, top) = (ix - before, iy - before);
    if left >= 0 && top >= 0 && left + span as i32 <= width && top + span as i32 <= height {
        // The whole window is inside the plane: read it in place.
        let start = top as usize * view.stride() + left as usize;
        dsp.vp9_convolve(
            filter,
            &view.data()[start..],
            view.stride(),
            frac,
            (side, side),
            out,
        );
        return;
    }
    // Otherwise build it (in the caller's scratch, not zeroed per block)
    // with the reference's edge replication.
    let window = &mut window[..span * span];
    // Columns of the window inside the plane; the rest repeat its edge.
    let first = left.clamp(0, width) as usize;
    let end = (left + span as i32).clamp(0, width) as usize;
    let before_plane = (-left).clamp(0, span as i32) as usize;
    let inside = end - first;
    for (wy, line) in window.chunks_exact_mut(span).enumerate() {
        let source = &view.row((top + wy as i32).clamp(0, height - 1) as usize)[..width as usize];
        let (head, rest) = line.split_at_mut(before_plane);
        head.fill(source[0]);
        let (middle, tail) = rest.split_at_mut(inside);
        middle.copy_from_slice(&source[first..end]);
        tail.fill(source[width as usize - 1]);
    }
    dsp.vp9_convolve(filter, window, span, frac, (side, side), out);
}
