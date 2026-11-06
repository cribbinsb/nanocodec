//! Inter prediction sample interpolation (H.264 §8.4.2.2) through the
//! nc-dsp kernels (`Dsp::predict` with `Filter::H264Luma` / `H264Chroma`).
//!
//! Luma: the 6-tap filter (1, −5, 20, 20, −5, 1) for half samples and
//! averages for quarter samples (§8.4.2.2.1). Chroma (4:2:0): bilinear at
//! 1/8 sample (§8.4.2.2.2). The decoder clamps reference coordinates to the
//! picture (eq. 8-228..8-231). The reference picture's border is an edge
//! extension of the (deblocked) picture, so reading inside the border is the
//! same as clamping; windows reaching beyond it are copied with explicit
//! clamping instead.

#[cfg(test)]
mod reference;

use nc_common::{Plane, PlaneView, PlaneViewMut};
use nc_dsp::{BlockSize, Dsp, Filter};
use nc_encoder::Mv;

/// Luma macroblock size.
const MB: usize = 16;
/// Chroma block size of a macroblock (4:2:0).
const MB_CHROMA: usize = 8;
/// Fractional bits of a luma vector (quarter samples) and of the same vector
/// read as a 4:2:0 chroma vector (eighth samples).
const LUMA_FRAC_BITS: i32 = 2;
const CHROMA_FRAC_BITS: i32 = 3;

/// The largest window a macroblock's prediction reads: luma, 16 + 6 - 1.
const LUMA_WINDOW: usize = MB + 5;
const LUMA_WINDOW_AREA: usize = LUMA_WINDOW * LUMA_WINDOW;

/// Predict the 16x16 luma block at `(x, y)` of `reference` displaced by `mv`
/// (quarter samples), into `out` (raster).
pub fn predict_luma_16x16(
    dsp: &Dsp,
    reference: &Plane,
    x: usize,
    y: usize,
    mv: Mv,
    out: &mut [u8; 256],
) {
    predict(
        dsp,
        Filter::H264Luma,
        MB,
        LUMA_FRAC_BITS,
        reference,
        (x, y),
        mv,
        out,
    );
}

/// Predict the 8x8 chroma block at chroma position `(x, y)` with the luma
/// vector `mv`, into `out` (raster).
pub fn predict_chroma_8x8(
    dsp: &Dsp,
    reference: &Plane,
    x: usize,
    y: usize,
    mv: Mv,
    out: &mut [u8; 64],
) {
    predict(
        dsp,
        Filter::H264Chroma,
        MB_CHROMA,
        CHROMA_FRAC_BITS,
        reference,
        (x, y),
        mv,
        out,
    );
}

/// Predict the `size` x `size` luma block (`size` 8 or 16) at `(x, y)` of
/// `reference` displaced by `mv` (quarter samples), into `out` (raster,
/// stride `size`).
pub fn predict_luma(
    dsp: &Dsp,
    reference: &Plane,
    (x, y): (usize, usize),
    size: usize,
    mv: Mv,
    out: &mut [u8],
) {
    predict(
        dsp,
        Filter::H264Luma,
        size,
        LUMA_FRAC_BITS,
        reference,
        (x, y),
        mv,
        out,
    );
}

/// Predict the `size` x `size` chroma block (`size` 4 or 8) at chroma
/// position `(x, y)` with the luma vector `mv`, into `out` (raster).
pub fn predict_chroma(
    dsp: &Dsp,
    reference: &Plane,
    (x, y): (usize, usize),
    size: usize,
    mv: Mv,
    out: &mut [u8],
) {
    predict(
        dsp,
        Filter::H264Chroma,
        size,
        CHROMA_FRAC_BITS,
        reference,
        (x, y),
        mv,
        out,
    );
}

/// One square `size` prediction with `filter`; `frac_bits` fractional bits
/// in each vector component.
fn predict(
    dsp: &Dsp,
    filter: Filter,
    size: usize,
    frac_bits: i32,
    reference: &Plane,
    (x, y): (usize, usize),
    mv: Mv,
    out: &mut [u8],
) {
    let (mvx, mvy) = (i32::from(mv.x), i32::from(mv.y));
    let frac_mask = (1 << frac_bits) - 1;
    let side = size + filter.taps() - 1;
    let left = x as isize + (mvx >> frac_bits) as isize - filter.before() as isize;
    let top = y as isize + (mvy >> frac_bits) as isize - filter.before() as isize;
    let block = BlockSize::new(size, size).expect("macroblock sizes are kernel sizes");
    let mut dst = PlaneViewMut::new(out, size, size, size).expect("output covers the block");
    let (frac_x, frac_y) = ((mvx & frac_mask) as usize, (mvy & frac_mask) as usize);
    if let Some(window) = reference.region(left, top, side, side) {
        dsp.predict(filter, block, &window, frac_x, frac_y, &mut dst);
    } else {
        let mut buf = [0u8; LUMA_WINDOW_AREA];
        let window = clamped_window(reference, left, top, side, &mut buf);
        dsp.predict(filter, block, &window, frac_x, frac_y, &mut dst);
    }
}

/// Copy the `side` x `side` window at `(left, top)` of `reference` into
/// `buf`, clamping coordinates to the picture (for vectors reaching past the
/// padded border).
fn clamped_window<'a>(
    reference: &Plane,
    left: isize,
    top: isize,
    side: usize,
    buf: &'a mut [u8],
) -> PlaneView<'a> {
    let picture = reference.view();
    let (w, h) = (picture.width() as isize, picture.height() as isize);
    for (r, row) in buf.chunks_exact_mut(side).take(side).enumerate() {
        let src = picture.row((top + r as isize).clamp(0, h - 1) as usize);
        for (c, v) in row.iter_mut().enumerate() {
            *v = src[(left + c as isize).clamp(0, w - 1) as usize];
        }
    }
    PlaneView::new(&buf[..side * side], side, side, side).expect("window fits the buffer")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plane with a padded border filled by edge extension, as the
    /// engine's reference pictures are.
    fn noisy_plane(w: usize, h: usize, border: usize, seed: u32) -> Plane {
        let mut plane = Plane::new(w, h, border).unwrap();
        let mut state = seed;
        let mut view = plane.view_mut();
        for y in 0..h {
            for v in view.row_mut(y) {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *v = (state >> 24) as u8;
            }
        }
        plane.extend_borders();
        plane
    }

    /// The nc-dsp kernels match the per-sample reference at every fraction,
    /// inside the border and far outside the picture.
    #[test]
    fn kernels_match_reference() {
        let dsp = Dsp::new();
        let luma = noisy_plane(64, 48, 32, 7);
        let chroma = noisy_plane(32, 24, 16, 11);
        let vectors = [(0, 0), (5, -3), (-70, 9), (13, 22), (-300, -260), (401, 77)];
        for (vx, vy) in vectors {
            for fx in 0..4 {
                for fy in 0..4 {
                    let mv = Mv {
                        x: vx * 4 + fx,
                        y: vy * 4 + fy,
                    };
                    let (mut got, mut want) = ([0u8; 256], [0u8; 256]);
                    predict_luma_16x16(&dsp, &luma, 16, 16, mv, &mut got);
                    reference::predict_luma_16x16(&luma.view(), 16, 16, mv, &mut want);
                    assert_eq!(got, want, "luma mv {mv:?}");
                    let (mut got, mut want) = ([0u8; 64], [0u8; 64]);
                    let cmv = Mv {
                        x: mv.x * 2 + 1,
                        y: mv.y,
                    };
                    predict_chroma_8x8(&dsp, &chroma, 8, 8, cmv, &mut got);
                    reference::predict_chroma_8x8(&chroma.view(), 8, 8, cmv, &mut want);
                    assert_eq!(got, want, "chroma mv {cmv:?}");
                }
            }
        }
    }
}
