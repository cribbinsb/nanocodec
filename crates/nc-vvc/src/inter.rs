//! H.266 §8.5.6.3 sixteenth-luma / 1/32-chroma interpolation of one-vector
//! blocks, and the window placement shared with affine sub-blocks.
//!
//! Vectors are in sixteenth luma samples (`motion::Mv16`); a 4:2:0 chroma
//! block reads the same vector as 1/32 chroma samples. On the quarter
//! (luma) or eighth (chroma) grid VVC's taps and 8-bit rounding equal
//! HEVC's, so those vectors use the HEVC kernels; finer ones (merged from
//! an affine neighbour) use the VVC tables. The alternate half-sample
//! filter is not enabled.
use crate::motion::{Motion, Mv16};
use nc_common::{Picture, Plane, PlaneIndex, PlaneView, PlaneViewMut};
use nc_dsp::{BlockSize, Dsp, Filter};
use nc_encoder::Block;

/// Fractional bits of a luma vector.
const LUMA_FRAC_BITS: u32 = 4;
/// Fractional bits of the same vector read at 4:2:0 chroma resolution.
const CHROMA_FRAC_BITS: u32 = 5;
/// Sixteenths per HEVC luma quarter, 1/32 per HEVC chroma eighth.
const HEVC_PHASE_STEP: i32 = 4;

/// The inter prediction of `plane` of CU `cu` at `motion` from
/// `reference`: the CU's samples of that plane, row-major.
pub(crate) fn predict_cu(
    dsp: &Dsp,
    reference: &Picture,
    plane: PlaneIndex,
    cu: &Block,
    motion: &Motion,
) -> Vec<u8> {
    let shift = usize::from(plane != PlaneIndex::Y);
    let (x, y) = (cu.x >> shift, cu.y >> shift);
    let (w, h) = (cu.width() >> shift, cu.height() >> shift);
    let mut prediction = vec![0; w * h];
    let reference = reference.plane(plane);
    match motion {
        Motion::Vector(mv) if plane == PlaneIndex::Y => {
            predict_luma(dsp, reference, (x, y), (w, h), *mv, &mut prediction);
        }
        Motion::Vector(mv) => {
            predict_chroma(dsp, reference, (x, y), (w, h), *mv, &mut prediction);
        }
        Motion::Affine(model) => {
            let field = model.field(cu.width(), cu.height());
            crate::affine::predict(dsp, reference, plane, cu, &field, &mut prediction);
        }
    }
    prediction
}

/// Predict the `w`x`h` luma block at `(x, y)` from `reference` displaced by
/// `mv`, writing `w * h` samples row-major into `out`.
pub(crate) fn predict_luma(
    dsp: &Dsp,
    reference: &Plane,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    mv: Mv16,
    out: &mut [u8],
) {
    let filter = if on_hevc_grid(mv) {
        Filter::HevcLuma
    } else {
        Filter::VvcLuma
    };
    predict_with(dsp, filter, reference, (x, y), (w, h), mv, out);
}

/// Predict the `w`x`h` chroma block at chroma position `(x, y)` displaced
/// by the luma vector `mv` (§8.5.6.3.4: 1/32 chroma samples for 4:2:0).
pub(crate) fn predict_chroma(
    dsp: &Dsp,
    reference: &Plane,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    mv: Mv16,
    out: &mut [u8],
) {
    let filter = if on_hevc_grid(mv) {
        Filter::HevcChroma
    } else {
        Filter::VvcChroma
    };
    predict_with(dsp, filter, reference, (x, y), (w, h), mv, out);
}

/// Whether `mv` lies on the HEVC filters' phase grid (quarter luma,
/// eighth chroma samples): both are four phases of the VVC tables.
fn on_hevc_grid(mv: Mv16) -> bool {
    mv.x % HEVC_PHASE_STEP == 0 && mv.y % HEVC_PHASE_STEP == 0
}

/// Predict the `w`x`h` block at `(x, y)` of `reference` displaced by `mv`
/// with `filter`, whose positions set the vector's fractional bits (an
/// HEVC filter reads `mv` at its coarser phases).
pub(crate) fn predict_with(
    dsp: &Dsp,
    filter: Filter,
    reference: &Plane,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    mv: Mv16,
    out: &mut [u8],
) {
    let (frac_bits, phase_shift) = match filter {
        Filter::HevcLuma => (LUMA_FRAC_BITS, 2),
        Filter::HevcChroma => (CHROMA_FRAC_BITS, 2),
        Filter::VvcChroma => (CHROMA_FRAC_BITS, 0),
        _ => (LUMA_FRAC_BITS, 0),
    };
    let (int_x, frac_x) = split(mv.x, frac_bits);
    let (int_y, frac_y) = split(mv.y, frac_bits);
    let (frac_x, frac_y) = (frac_x >> phase_shift, frac_y >> phase_shift);
    let before = filter.before() as i32;
    let (wx, wy) = (x as i32 + int_x - before, y as i32 + int_y - before);
    let (ww, wh) = (w + filter.taps() - 1, h + filter.taps() - 1);
    let size = BlockSize::new(w, h).expect("prediction blocks are 4..64 a side");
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
/// coded picture edges (H.266 §8.5.6.3.2).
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
