//! AV1 inter prediction for one unscaled, single-reference block
//! (AV1 §7.11.3.3 motion vector scaling with scale factor 1, and §7.11.3.4
//! block inter prediction).
//!
//! The frame header fixes `interpolation_filter = EIGHTTAP` (regular); the
//! filtering itself is nc-dsp's `Filter::Av1` kernel (8-tap, or the 4-tap
//! variant for 4-sample dimensions; 8-bit non-compound rounding). This
//! module positions its reference window. Reference samples outside the
//! picture repeat the nearest edge sample (the spec's `Clip3` of reference
//! coordinates): reconstructions carry edge-extended borders, and vectors
//! that reach past them use a clamped copy of the window.

use nc_common::{Plane, PlaneView, PlaneViewMut};
use nc_dsp::{BlockSize, Dsp, Filter};

use crate::modeinfo::Av1Mv;

/// Sub-sample positions per sample (`1 << SUBPEL_BITS`).
const SUBPEL_SHIFTS: i32 = 16;

/// Predict the `size`x`size` block at (`x`, `y`) of `reference` (a plane of
/// the previous reconstruction, borders extended), displaced by `mv`, into
/// `dst`. `subsampled` is true for the 4:2:0 chroma planes, whose vector is
/// the luma vector at half the sample density.
pub fn predict(
    dsp: &Dsp,
    reference: &Plane,
    x: usize,
    y: usize,
    size: usize,
    mv: Av1Mv,
    subsampled: bool,
    dst: &mut PlaneViewMut<'_>,
) {
    // Position in 1/16 samples of this plane (`(2 * mv) >> subX`).
    let shift = u32::from(subsampled);
    let pos_x = ((x as i32) << 4) + ((2 * i32::from(mv.col)) >> shift);
    let pos_y = ((y as i32) << 4) + ((2 * i32::from(mv.row)) >> shift);
    let frac_x = (pos_x & (SUBPEL_SHIFTS - 1)) as usize;
    let frac_y = (pos_y & (SUBPEL_SHIFTS - 1)) as usize;
    let before = Filter::Av1.before() as isize;
    let span = size + Filter::Av1.taps() - 1;
    let x0 = (pos_x >> 4) as isize - before;
    let y0 = (pos_y >> 4) as isize - before;
    let block = BlockSize::new(size, size).expect("square AV1 block size");

    if let Some(window) = reference.region(x0, y0, span, span) {
        dsp.predict(Filter::Av1, block, &window, frac_x, frac_y, dst);
        return;
    }
    // The window leaves the extended border: gather it with clamped
    // coordinates (as decoders do).
    let view = reference.view();
    let (last_x, last_y) = (view.width() as isize - 1, view.height() as isize - 1);
    let mut gathered = vec![0u8; span * span];
    for (r, row) in gathered.chunks_exact_mut(span).enumerate() {
        let src = view.row((y0 + r as isize).clamp(0, last_y) as usize);
        for (c, v) in row.iter_mut().enumerate() {
            *v = src[(x0 + c as isize).clamp(0, last_x) as usize];
        }
    }
    let window = PlaneView::new(&gathered, span, span, span).expect("window covers its samples");
    dsp.predict(Filter::Av1, block, &window, frac_x, frac_y, dst);
}
