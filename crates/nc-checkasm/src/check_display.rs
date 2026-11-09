//! Display conversion (I420 to RGBA, the browser demo's canvas path) against
//! the scalar kernel: odd sizes, strides and both clamps.
use crate::check::{CheckReport, MAX_EXTRA_STRIDE};
use crate::rng::Rng;
use nc_common::PlaneView;
use nc_dsp::Dsp;

pub(crate) fn check(
    candidate: &Dsp,
    reference: &Dsp,
    iterations: usize,
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    for _ in 0..iterations {
        check_i420_to_rgba(candidate, reference, rng, report);
    }
}

/// Largest I420 to RGBA width tried: several 16-pixel iterations plus every
/// tail length, odd widths included.
const MAX_RGBA_WIDTH: usize = 70;
/// Largest I420 to RGBA height tried (odd heights share the last chroma row).
const MAX_RGBA_HEIGHT: usize = 5;

/// A random sample, a quarter of them at the 0 and 255 extremes, which
/// drive every channel into both clamps.
fn extreme_byte(rng: &mut Rng) -> u8 {
    match rng.below(8) {
        0 => 0,
        1 => 255,
        _ => rng.byte(),
    }
}

fn check_i420_to_rgba(candidate: &Dsp, reference: &Dsp, rng: &mut Rng, report: &mut CheckReport) {
    let (w, h) = (
        1 + rng.below(MAX_RGBA_WIDTH),
        1 + rng.below(MAX_RGBA_HEIGHT),
    );
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let stride = w + rng.below(MAX_EXTRA_STRIDE + 1);
    let chroma_stride = cw + rng.below(MAX_EXTRA_STRIDE + 1);
    let mut plane = |len: usize| (0..len).map(|_| extreme_byte(rng)).collect::<Vec<u8>>();
    let (luma, cb, cr) = (
        plane((h - 1) * stride + w),
        plane((ch - 1) * chroma_stride + cw),
        plane((ch - 1) * chroma_stride + cw),
    );
    let view = |data, stride, w, h| PlaneView::new(data, stride, w, h).expect("buffer fits");
    let (luma, cb, cr) = (
        view(&luma, stride, w, h),
        view(&cb, chroma_stride, cw, ch),
        view(&cr, chroma_stride, cw, ch),
    );
    let run = |dsp: &Dsp| {
        let mut rgba = vec![0xA5u8; 4 * w * h];
        dsp.i420_to_rgba(&luma, &cb, &cr, &mut rgba);
        rgba
    };
    report.cases += 1;
    if run(candidate) != run(reference) {
        report.failures.push(format!(
            "{} i420_to_rgba {w}x{h} stride={stride} chroma_stride={chroma_stride}: outputs differ",
            candidate.isa()
        ));
    }
}
