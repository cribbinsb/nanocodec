//! H.266 §8.5.6.3 sixteenth-luma / 1/32-chroma interpolation of one-vector
//! blocks, and the window placement shared with affine sub-blocks.
//!
//! Vectors are in sixteenth luma samples (`motion::Mv16`); a 4:2:0 chroma
//! block reads the same vector as 1/32 chroma samples. On the quarter
//! (luma) or eighth (chroma) grid VVC's taps and 8-bit rounding equal
//! HEVC's, so those vectors use the HEVC kernels; finer ones (merged from
//! an affine neighbour) use the VVC tables. The alternate half-sample
//! filter is not enabled.
//!
//! The one-vector helpers are generic over the sample type (the general
//! decoder's Main 10 pictures, H.266 §8.5.6.3.2 at any depth); the encoder
//! and our own streams call them at `u8`.
use crate::motion::{Motion, Mv16};
use nc_common::{BitDepth, Picture, Plane, PlaneIndex, PlaneView, PlaneViewMut, Sample};
use nc_dsp::{BlockSize, DepthKernels, Dsp, Filter, Pixel};
use nc_encoder::Block;

/// Fractional bits of a luma vector.
const LUMA_FRAC_BITS: u32 = 4;
/// Fractional bits of the same vector read at 4:2:0 chroma resolution.
const CHROMA_FRAC_BITS: u32 = 5;
/// Sixteenths per HEVC luma quarter, 1/32 per HEVC chroma eighth.
const HEVC_PHASE_STEP: i32 = 4;

/// A `w`x`h` block's prediction buffer, row-major, as a view to predict into.
pub(crate) fn packed<T: Sample>(out: &mut [T], (w, h): (usize, usize)) -> PlaneViewMut<'_, T> {
    PlaneViewMut::new(out, w, w, h).expect("the prediction buffer covers the block")
}

/// The inter prediction of `plane` of CU `cu` at `motion` from `reference`
/// into `prediction`, resized to the CU's samples (row-major): the encoder
/// predicts several times per CU and keeps the buffer, so no allocation or
/// zeroing is repeated.
pub(crate) fn predict_cu_into(
    dsp: &Dsp,
    reference: &Picture,
    plane: PlaneIndex,
    cu: &Block,
    motion: &Motion,
    prediction: &mut Vec<u8>,
) {
    let shift = usize::from(plane != PlaneIndex::Y);
    let size = (cu.width() >> shift, cu.height() >> shift);
    // Every sample is written below; only a longer buffer's tail is zeroed.
    prediction.resize(size.0 * size.1, 0);
    predict_cu_view(
        dsp,
        reference,
        plane,
        cu,
        motion,
        &mut packed(prediction, size),
    );
}

/// [`predict_cu_into`] into `dst`, at least the CU's samples of `plane`:
/// the decoder predicts straight into the picture it reconstructs.
pub(crate) fn predict_cu_view(
    dsp: &Dsp,
    reference: &Picture,
    plane: PlaneIndex,
    cu: &Block,
    motion: &Motion,
    prediction: &mut PlaneViewMut<'_>,
) {
    let shift = usize::from(plane != PlaneIndex::Y);
    let (x, y) = (cu.x >> shift, cu.y >> shift);
    let (w, h) = (cu.width() >> shift, cu.height() >> shift);
    let reference = reference.plane(plane);
    let kernels = dsp.at(BitDepth::EIGHT);
    match motion {
        Motion::Vector(mv) if plane == PlaneIndex::Y => {
            predict_luma(kernels, reference, (x, y), (w, h), *mv, prediction);
        }
        Motion::Vector(mv) => {
            predict_chroma(kernels, reference, (x, y), (w, h), *mv, prediction);
        }
        Motion::Affine(model) => {
            let field = model.field(cu.width(), cu.height());
            crate::affine::predict(dsp, reference, plane, cu, &field, prediction);
        }
        Motion::Pair(_) => unreachable!("a pair predicts from two pictures (predict_pair_into)"),
    }
}

/// The average of `references` (list 0's picture, then list 1's) at the
/// quarter-sample vectors `mvs` over `plane` of CU `cu`, into `prediction`
/// as [`predict_cu_into`] (H.266 §8.5.6.6.2, default weights). `first` is
/// scratch: list 0's samples, kept between CUs.
///
/// On the quarter-sample grid both the filters and the average are HEVC's
/// (eq. 8-251), so its two-list kernels do the work.
pub(crate) fn predict_pair_into(
    dsp: &Dsp,
    references: [&Picture; 2],
    plane: PlaneIndex,
    cu: &Block,
    mvs: [Mv16; 2],
    (first, prediction): (&mut Vec<i16>, &mut Vec<u8>),
) {
    debug_assert!(mvs.into_iter().all(on_hevc_grid));
    let shift = usize::from(plane != PlaneIndex::Y);
    let at = (cu.x >> shift, cu.y >> shift);
    let (w, h) = (cu.width() >> shift, cu.height() >> shift);
    let filter = if plane == PlaneIndex::Y {
        Filter::HevcLuma
    } else {
        Filter::HevcChroma
    };
    let size = BlockSize::new(w, h).expect("prediction blocks are 4..64 a side");
    if first.len() < w * h {
        first.resize(w * h, 0);
    }
    let first = &mut first[..w * h];
    prediction.resize(w * h, 0);
    let [preceding, following] = references.map(|picture| picture.plane(plane));
    with_window(filter, preceding, at, (w, h), mvs[0], |window, frac| {
        dsp.predict_compound(filter, size, window, frac, first, w);
    });
    let mut out = packed(prediction, (w, h));
    with_window(filter, following, at, (w, h), mvs[1], |window, frac| {
        dsp.hevc_predict_bi(filter, size, window, frac, (first, w), &mut out);
    });
}

/// Predict the `w`x`h` luma block at `(x, y)` from `reference` displaced by
/// `mv` into `out`.
pub(crate) fn predict_luma<T: Pixel>(
    dsp: DepthKernels<'_>,
    reference: &Plane<T>,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    mv: Mv16,
    out: &mut PlaneViewMut<'_, T>,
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
pub(crate) fn predict_chroma<T: Pixel>(
    dsp: DepthKernels<'_>,
    reference: &Plane<T>,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    mv: Mv16,
    out: &mut PlaneViewMut<'_, T>,
) {
    let filter = if on_hevc_grid(mv) {
        Filter::HevcChroma
    } else {
        Filter::VvcChroma
    };
    predict_with(dsp, filter, reference, (x, y), (w, h), mv, out);
}

/// Whether `mv` lies on the HEVC filters' phase grid (quarter luma,
/// eighth chroma samples): both are four phases of the VVC tables, with the
/// same shifts at every depth (HEVC §8.5.3.3.3, H.266 §8.5.6.3.2).
fn on_hevc_grid(mv: Mv16) -> bool {
    mv.x % HEVC_PHASE_STEP == 0 && mv.y % HEVC_PHASE_STEP == 0
}

/// Predict the `w`x`h` block at `(x, y)` of `reference` displaced by `mv`
/// with `filter`, whose positions set the vector's fractional bits (an
/// HEVC filter reads `mv` at its coarser phases).
pub(crate) fn predict_with<T: Pixel>(
    dsp: DepthKernels<'_>,
    filter: Filter,
    reference: &Plane<T>,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    mv: Mv16,
    out: &mut PlaneViewMut<'_, T>,
) {
    let size = BlockSize::new(w, h).expect("prediction blocks are 4..64 a side");
    with_window(filter, reference, (x, y), (w, h), mv, |window, frac| {
        dsp.predict(filter, size, window, frac, out);
    });
}

/// `run` on the `filter` window of the `w`x`h` block at `(x, y)` of
/// `reference` displaced by `mv`, clamped to the picture past its padding,
/// and the vector's sub-sample parts.
#[inline]
fn with_window<T: Pixel>(
    filter: Filter,
    reference: &Plane<T>,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    mv: Mv16,
    run: impl FnOnce(&PlaneView<'_, T>, (usize, usize)),
) {
    let ((wx, wy), frac) = window_of(filter, (x, y), mv);
    let (ww, wh) = (w + filter.taps() - 1, h + filter.taps() - 1);
    if let Some(window) = reference.region(wx as isize, wy as isize, ww, wh) {
        run(&window, frac);
    } else {
        let samples = gather(reference, wx, wy, ww, wh);
        run(
            &PlaneView::new(&samples, ww, ww, wh).expect("gathered window"),
            frac,
        );
    }
}

/// `measure` of the `w`x`h` luma block at `(x, y)` of `reference` displaced
/// by whole-sample `mv`: what [`predict_luma`] would copy, in place unless it
/// reaches past the reference's padding.
pub(crate) fn with_whole_sample_block<R>(
    reference: &Plane,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    mv: Mv16,
    measure: impl FnOnce(&PlaneView<'_>) -> R,
) -> R {
    let ((left, frac_x), (top, frac_y)) =
        (split(mv.x, LUMA_FRAC_BITS), split(mv.y, LUMA_FRAC_BITS));
    debug_assert_eq!((frac_x, frac_y), (0, 0), "a whole-sample vector");
    let (left, top) = (x as i32 + left, y as i32 + top);
    if let Some(block) = reference.region(left as isize, top as isize, w, h) {
        measure(&block)
    } else {
        let samples = gather(reference, left, top, w, h);
        measure(&PlaneView::new(&samples, w, w, h).expect("gathered block"))
    }
}

/// Where the `filter` window of the block at `(x, y)` displaced by `mv`
/// starts in the reference (it may lie outside the picture), and the
/// vector's sub-sample parts in the filter's units (an HEVC filter reads
/// `mv` at its coarser phases).
fn window_of(filter: Filter, (x, y): (usize, usize), mv: Mv16) -> ((i32, i32), (usize, usize)) {
    let (frac_bits, phase_shift) = match filter {
        Filter::HevcLuma => (LUMA_FRAC_BITS, 2),
        Filter::HevcChroma => (CHROMA_FRAC_BITS, 2),
        Filter::VvcChroma => (CHROMA_FRAC_BITS, 0),
        _ => (LUMA_FRAC_BITS, 0),
    };
    let (int_x, frac_x) = split(mv.x, frac_bits);
    let (int_y, frac_y) = split(mv.y, frac_bits);
    let before = filter.before() as i32;
    (
        (x as i32 + int_x - before, y as i32 + int_y - before),
        (frac_x >> phase_shift, frac_y >> phase_shift),
    )
}

/// Most sub-blocks of one batch: a 64x64 CU's 4x4 luma sub-blocks.
pub(crate) const MAX_SUB_BLOCKS: usize = 256;

/// Predict the block `w` samples wide at `(x, y)` of `reference` in
/// `side`-sample sub-blocks, sub-block `i` (raster order) displaced by
/// `vectors[i]` with `filter`, into `out`: one
/// `Dsp::predict_sub_blocks` batch where every sub-block's window lies
/// inside the padded reference, else sub-block by sub-block with windows
/// clamped to the picture (§8.5.6.3.2).
pub(crate) fn predict_sub_blocks(
    dsp: &Dsp,
    filter: Filter,
    reference: &Plane,
    (x, y): (usize, usize),
    w: usize,
    side: usize,
    vectors: &[Mv16],
    out: &mut PlaneViewMut<'_>,
) {
    let per_row = w / side;
    let extra = filter.taps() - 1;
    let mut motion = [nc_dsp::SubBlockMotion::default(); MAX_SUB_BLOCKS];
    let mut origins = [(0i32, 0i32); MAX_SUB_BLOCKS];
    let (mut low, mut high) = ((i32::MAX, i32::MAX), (i32::MIN, i32::MIN));
    for (i, &mv) in vectors.iter().enumerate() {
        let at = (x + side * (i % per_row), y + side * (i / per_row));
        let (origin, (frac_x, frac_y)) = window_of(filter, at, mv);
        origins[i] = origin;
        motion[i].frac_x = frac_x as u8;
        motion[i].frac_y = frac_y as u8;
        low = (low.0.min(origin.0), low.1.min(origin.1));
        high = (high.0.max(origin.0), high.1.max(origin.1));
    }
    let span = |from: i32, to: i32| (to - from) as usize + side + extra;
    let window = reference.region(
        low.0 as isize,
        low.1 as isize,
        span(low.0, high.0),
        span(low.1, high.1),
    );
    let Some(window) = window else {
        let mut block = [0u8; 8 * 8];
        let block = &mut block[..side * side];
        for (i, &mv) in vectors.iter().enumerate() {
            let (col, row) = (side * (i % per_row), side * (i / per_row));
            predict_with(
                dsp.at(BitDepth::EIGHT),
                filter,
                reference,
                (x + col, y + row),
                (side, side),
                mv,
                &mut packed(block, (side, side)),
            );
            for (r, line) in block.chunks_exact(side).enumerate() {
                out.row_mut(row + r)[col..col + side].copy_from_slice(line);
            }
        }
        return;
    };
    for (m, origin) in motion.iter_mut().zip(&origins).take(vectors.len()) {
        m.x = (origin.0 - low.0) as u16;
        m.y = (origin.1 - low.1) as u16;
    }
    let size = BlockSize::new(side, side).expect("sub-blocks are 4 or 8 a side");
    dsp.predict_sub_blocks(
        filter,
        size,
        &window,
        &motion[..vectors.len()],
        per_row,
        out,
    );
}

/// Integer and fractional parts of a vector component with `frac_bits`
/// fractional bits.
fn split(v: i32, frac_bits: u32) -> (i32, usize) {
    (v >> frac_bits, (v & ((1 << frac_bits) - 1)) as usize)
}

/// The `w`x`h` reference window at `(x, y)` with coordinates clamped to the
/// coded picture edges (H.266 §8.5.6.3.2), through the shared
/// [`nc_dsp::emulate_edges`].
fn gather<T: Sample>(reference: &Plane<T>, x: i32, y: i32, w: usize, h: usize) -> Vec<T> {
    let view = reference.view();
    let mut window = vec![T::default(); w * h];
    nc_dsp::emulate_edges(
        (view.data(), view.stride()),
        (reference.width(), reference.height()),
        (x as isize, y as isize),
        (w, h),
        (&mut window, w),
    );
    window
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole-sample block measured in place is the block the prediction
    /// copies, inside the picture, in its padding and beyond it.
    #[test]
    fn a_whole_sample_block_is_its_prediction() {
        let mut reference = Plane::<u8>::new(64, 48, 32).expect("plane");
        for y in 0..48 {
            for (x, sample) in reference.view_mut().row_mut(y).iter_mut().enumerate() {
                *sample = (x * 37 + y * 91 + x * y) as u8;
            }
        }
        reference.extend_borders();
        let dsp = nc_dsp::Dsp::new();
        let size = (16, 8);
        for (x, y) in [(0, 0), (5, -3), (-20, 9), (30, 40), (-400, 0), (90, 300)] {
            let mv = Mv16 {
                x: x << LUMA_FRAC_BITS,
                y: y << LUMA_FRAC_BITS,
            };
            let mut predicted = vec![0; size.0 * size.1];
            predict_luma(
                dsp.at(BitDepth::EIGHT),
                &reference,
                (16, 16),
                size,
                mv,
                &mut packed(&mut predicted, size),
            );
            let in_place = with_whole_sample_block(&reference, (16, 16), size, mv, |block| {
                (0..size.1)
                    .flat_map(|y| block.row(y).to_vec())
                    .collect::<Vec<u8>>()
            });
            assert_eq!(in_place, predicted, "{mv:?}");
        }
    }
}
