//! H.266 §8.5.6 quarter-luma/eighth-chroma interpolation for 32x32 CUs.
//!
//! At these phases VVC's 8-tap/4-tap coefficients and 8-bit rounding equal
//! the existing HEVC DSP kernels. Window placement follows our HEVC wrapper;
//! there is no codec-crate dependency and no new SIMD implementation.
//! Sixteenth-luma motion and the alternate half-pel filter are not enabled.
use nc_common::{Plane, PlaneView, PlaneViewMut};
use nc_dsp::{BlockSize, Dsp, Filter};
use nc_encoder::Mv;

/// Predict the `w`x`h` luma block at `(x, y)` from `reference` displaced by
/// `mv` (quarter samples), writing `w * h` samples row-major into `out`.
pub(crate) fn predict_luma(
    dsp: &Dsp,
    reference: &Plane,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    mv: Mv,
    out: &mut [u8],
) {
    predict(dsp, Filter::HevcLuma, 2, reference, x, y, w, h, mv, out);
}

/// Predict the `w`x`h` chroma block at chroma position `(x, y)`: the luma
/// vector `mv` in quarter luma samples is an eighth-sample chroma vector
/// for 4:2:0 (H.266 §8.5.6).
pub(crate) fn predict_chroma(
    dsp: &Dsp,
    reference: &Plane,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    mv: Mv,
    out: &mut [u8],
) {
    predict(dsp, Filter::HevcChroma, 3, reference, x, y, w, h, mv, out);
}

/// Shared body: `frac_bits` fractional bits per vector component.
fn predict(
    dsp: &Dsp,
    filter: Filter,
    frac_bits: u32,
    reference: &Plane,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    mv: Mv,
    out: &mut [u8],
) {
    let (int_x, frac_x) = split(i32::from(mv.x), frac_bits);
    let (int_y, frac_y) = split(i32::from(mv.y), frac_bits);
    let before = filter.before() as i32;
    let (wx, wy) = (x as i32 + int_x - before, y as i32 + int_y - before);
    let (ww, wh) = (w + filter.taps() - 1, h + filter.taps() - 1);
    let size = BlockSize::new(w, h).expect("prediction blocks are 4..64 square");
    let mut dst = PlaneViewMut::new(out, w, w, h).expect("output covers the block");
    if let Some(window) = reference.region(wx as isize, wy as isize, ww, wh) {
        dsp.predict(filter, size, &window, frac_x, frac_y, &mut dst);
    } else {
        let samples = gather(reference, wx, wy, ww, wh);
        let window = PlaneView::new(&samples, ww, ww, wh).expect("gathered window");
        dsp.predict(filter, size, &window, frac_x, frac_y, &mut dst);
    }
}

/// Integer and fractional parts of a vector component with `frac_bits`
/// fractional bits.
fn split(v: i32, frac_bits: u32) -> (i32, usize) {
    (v >> frac_bits, (v & ((1 << frac_bits) - 1)) as usize)
}

/// The `w`x`h` reference window at `(x, y)` with coordinates clamped to the
/// coded picture edges (H.266 §8.5.6).
fn gather(reference: &Plane, x: i32, y: i32, w: usize, h: usize) -> Vec<u8> {
    let view = reference.view();
    let max_x = reference.width() as i32 - 1;
    let max_y = reference.height() as i32 - 1;
    let mut window = vec![0u8; w * h];
    for (r, dst) in window.chunks_exact_mut(w).enumerate() {
        let row = view.row((y + r as i32).clamp(0, max_y) as usize);
        for (c, d) in dst.iter_mut().enumerate() {
            *d = row[(x + c as i32).clamp(0, max_x) as usize];
        }
    }
    window
}
