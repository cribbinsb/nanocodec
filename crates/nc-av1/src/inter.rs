//! AV1 inter prediction for one single-reference block: unscaled ([`predict`],
//! AV1 §7.11.3.3 motion vector scaling with scale factor 1) or scaled
//! ([`predict_scaled`], §7.11.3.3 arbitrary reference scaling), followed by
//! §7.11.3.4 block inter prediction.
//!
//! A single-reference block predicts with its own filter family (regular
//! unless the frame switches filters, `backend/interp_filter.rs`); compound
//! blocks use `EIGHTTAP` regular. The filtering itself is nc-dsp's AV1
//! kernels (8-tap, or the 4-tap variant for 4-sample dimensions; 8-bit
//! non-compound rounding). This
//! module positions its reference window. Reference samples outside the
//! picture repeat the nearest edge sample (the spec's `Clip3` of reference
//! coordinates): reconstructions carry edge-extended borders, and vectors
//! that reach past them use a clamped copy of the window.
//!
//! A reference of another size than the frame (superres frames, whose
//! references keep the upscaled width, and frame size switches) goes
//! through [`predict_scaled`]: §7.11.3.3 scaled positions and steps.

use nc_common::{Plane, PlaneView, PlaneViewMut};
use nc_dsp::mc::av1::filter::{Av1Filter, Av1Filters};
use nc_dsp::mc::av1::scale::Av1ScaleSizes;
use nc_dsp::{BlockSize, Dsp, Filter};

use crate::modeinfo::Av1Mv;
use crate::scaled_reference::scaled_window;

/// Sub-sample positions per sample (`1 << SUBPEL_BITS`).
const SUBPEL_SHIFTS: i32 = 16;

/// The nc-dsp kernel of an 8-tap filter family (the kernels pick the
/// family's 4-tap variant for 4-sample edges themselves).
#[must_use]
pub fn kernel(filter: Av1Filter) -> Filter {
    match filter {
        Av1Filter::Regular => Filter::Av1,
        Av1Filter::Smooth => Filter::Av1Smooth,
        Av1Filter::Sharp => Filter::Av1Sharp,
        Av1Filter::Bilinear => unreachable!("the encoder never codes bilinear"),
    }
}

/// Predict the `size`x`size` block at (`x`, `y`) of `reference` (a plane of
/// the previous reconstruction, borders extended), displaced by `mv`, into
/// `dst` with `filter`. `subsampled` is true for the 4:2:0 chroma planes,
/// whose vector is the luma vector at half the sample density.
pub fn predict(
    dsp: &Dsp,
    reference: &Plane,
    x: usize,
    y: usize,
    size: usize,
    mv: Av1Mv,
    subsampled: bool,
    filter: Av1Filter,
    dst: &mut PlaneViewMut<'_>,
) {
    let kernel = kernel(filter);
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
        dsp.predict(kernel, block, &window, frac_x, frac_y, dst);
        return;
    }
    // The window leaves the extended border: gather it with clamped
    // coordinates (as decoders do).
    let view = reference.view();
    let last = (view.width() as isize - 1, view.height() as isize - 1);
    with_clamped_window(&view, (x0, y0), (span, span), last, |window| {
        dsp.predict(kernel, block, window, frac_x, frac_y, dst);
    });
}

/// Stack buffers for boundary-clamped windows, smallest first, so a small
/// window zeroes only a small buffer: up to `32x32` samples (`16x16` blocks
/// unscaled or at any `S0 -> S1` upscale ratio); up to `72x72`, every
/// unscaled window (`64 + 7` samples a side) and every `S0 -> S1` upscale
/// window; up to `128x128`, `64x64` downscales up to `step <= 1792`
/// (`1.75x`). Larger downscale windows gather on the heap.
const STACK_WINDOW_SAMPLES: [usize; 3] = [32 * 32, 72 * 72, 128 * 128];

/// Run `use_window` on the `span` window of `view` at `origin`, its
/// coordinates clamped to `last` (the spec's `Clip3` of reference
/// positions), gathered into the smallest buffer that holds it.
fn with_clamped_window<R>(
    view: &PlaneView<'_>,
    origin: (isize, isize),
    span: (usize, usize),
    last: (isize, isize),
    use_window: impl FnOnce(&PlaneView<'_>) -> R,
) -> R {
    let window = (origin, span, last);
    let total = span.0 * span.1;
    let [small, medium, large] = STACK_WINDOW_SAMPLES;
    if total <= small {
        use_window(&gather_clamped(
            view,
            window,
            &mut [0; STACK_WINDOW_SAMPLES[0]][..total],
        ))
    } else if total <= medium {
        use_window(&gather_clamped(
            view,
            window,
            &mut [0; STACK_WINDOW_SAMPLES[1]][..total],
        ))
    } else if total <= large {
        use_window(&gather_clamped(
            view,
            window,
            &mut [0; STACK_WINDOW_SAMPLES[2]][..total],
        ))
    } else {
        use_window(&gather_clamped(view, window, &mut vec![0; total]))
    }
}

/// The window `(origin, span, last)` of [`with_clamped_window`], gathered
/// into `gathered` (`span.0 * span.1` samples) by the shared
/// [`nc_dsp::emulate_edges`] (AV2's prediction windows use it too).
fn gather_clamped<'a>(
    view: &PlaneView<'_>,
    (origin, span, last): ((isize, isize), (usize, usize), (isize, isize)),
    gathered: &'a mut [u8],
) -> PlaneView<'a> {
    let visible = ((last.0 + 1) as usize, (last.1 + 1) as usize);
    nc_dsp::emulate_edges(
        (view.data(), view.stride()),
        visible,
        origin,
        span,
        (&mut *gathered, span.0),
    );
    PlaneView::new(gathered, span.0, span.0, span.1).expect("window covers its samples")
}

/// [`predict`] from a reference scaled by `sizes` (luma sizes: the
/// reference's upscaled size and the frame's coded size; AV1 §7.11.3.3).
/// `reference_size` is the size of this plane of the reference: positions
/// are clamped to it, not to the coded area beyond it.
pub fn predict_scaled(
    dsp: &Dsp,
    reference: &Plane,
    reference_size: (usize, usize),
    sizes: Av1ScaleSizes,
    (x, y): (usize, usize),
    size: usize,
    mv: Av1Mv,
    subsampled: bool,
    filter: Av1Filter,
    dst: &mut PlaneViewMut<'_>,
) {
    let (origin, axes) = scaled_window(sizes, (x, y), mv, (subsampled, subsampled));
    let span = (axes.0.span(size), axes.1.span(size));
    let filters = Av1Filters::both(filter);
    let (last_x, last_y) = (reference_size.0 as isize - 1, reference_size.1 as isize - 1);
    let inside = origin.0 >= 0
        && origin.1 >= 0
        && origin.0 + span.0 as isize - 1 <= last_x
        && origin.1 + span.1 as isize - 1 <= last_y;
    if inside && let Some(window) = reference.region(origin.0, origin.1, span.0, span.1) {
        dsp.av1_predict(filters, &window, (size, size), axes, dst);
        return;
    }
    with_clamped_window(
        &reference.view(),
        origin,
        span,
        (last_x, last_y),
        |window| {
            dsp.av1_predict(filters, window, (size, size), axes, dst);
        },
    );
}

/// Compound `InterRound1 = 7` unscaled prediction of the `size`x`size` block at
/// (`x`, `y`) of `reference` displaced by `mv` into `dst` (`size * size`
/// unclipped `i16` samples, stride `size`; `AV1 §7.11.3.4`).
pub fn predict_compound(
    dsp: &Dsp,
    reference: &Plane,
    x: usize,
    y: usize,
    size: usize,
    mv: Av1Mv,
    subsampled: bool,
    dst: &mut [i16],
) {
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
        dsp.predict_compound(Filter::Av1, block, &window, (frac_x, frac_y), dst, size);
        return;
    }
    let view = reference.view();
    let last = (view.width() as isize - 1, view.height() as isize - 1);
    with_clamped_window(&view, (x0, y0), (span, span), last, |window| {
        dsp.predict_compound(Filter::Av1, block, window, (frac_x, frac_y), dst, size);
    });
}

/// Compound `InterRound1 = 7` scaled prediction of the `size`x`size` block at
/// (`x`, `y`) of `reference` displaced by `mv` into `dst` (`size * size`
/// unclipped `i16` samples, stride `size`; `AV1 §7.11.3.3`, `§7.11.3.4`).
pub fn predict_scaled_compound(
    dsp: &Dsp,
    reference: &Plane,
    reference_size: (usize, usize),
    sizes: Av1ScaleSizes,
    (x, y): (usize, usize),
    size: usize,
    mv: Av1Mv,
    subsampled: bool,
    dst: &mut [i16],
) {
    let (origin, axes) = scaled_window(sizes, (x, y), mv, (subsampled, subsampled));
    let span = (axes.0.span(size), axes.1.span(size));
    let filters = Av1Filters::both(Av1Filter::Regular);
    let (last_x, last_y) = (reference_size.0 as isize - 1, reference_size.1 as isize - 1);
    let inside = origin.0 >= 0
        && origin.1 >= 0
        && origin.0 + span.0 as isize - 1 <= last_x
        && origin.1 + span.1 as isize - 1 <= last_y;
    if inside && let Some(window) = reference.region(origin.0, origin.1, span.0, span.1) {
        dsp.av1_predict_compound(filters, &window, (size, size), axes, dst, size);
        return;
    }
    with_clamped_window(
        &reference.view(),
        origin,
        span,
        (last_x, last_y),
        |window| {
            dsp.av1_predict_compound(filters, window, (size, size), axes, dst, size);
        },
    );
}
