//! Bit-exactness checks of the loop-filter kernels (AV1 CDEF) against
//! scalar.
//!
//! Each case filters every block of a small plane (so frame edges, where the
//! padding is unavailable, are exercised on every side) with random
//! strengths, direction and damping, and compares the whole output plane.

use nc_common::{PlaneView, PlaneViewMut};
use nc_dsp::{CdefSource, Dsp};

use crate::check::CheckReport;
use crate::check_codec::record;
use crate::rng::Rng;

/// Planes of 24x16 samples: three 8x8 luma blocks across, two down.
const PLANE_W: usize = 24;
const PLANE_H: usize = 16;

pub(crate) fn check_filters(
    candidate: &Dsp,
    reference: &Dsp,
    iterations: usize,
    rng: &mut Rng,
    report: &mut CheckReport,
) {
    for _ in 0..iterations * 8 {
        check_cdef(candidate, reference, rng, report);
    }
}

fn check_cdef(candidate: &Dsp, reference: &Dsp, rng: &mut Rng, report: &mut CheckReport) {
    let mut samples = vec![0u8; PLANE_W * PLANE_H];
    match rng.below(4) {
        0 => rng.fill(&mut samples),
        // Small noise around a level: exercises the constraint's clipping.
        1 => {
            let level = rng.byte();
            for s in &mut samples {
                *s = level.saturating_add(rng.byte() % 8).saturating_sub(4);
            }
        }
        2 => samples.fill(if rng.below(2) == 0 { 0 } else { 255 }),
        _ => {
            for (i, s) in samples.iter_mut().enumerate() {
                *s = if (i / PLANE_W + i % PLANE_W).is_multiple_of(2) {
                    0
                } else {
                    255
                };
            }
        }
    }
    let view = PlaneView::new(&samples, PLANE_W, PLANE_W, PLANE_H).expect("plane");
    let mut source = CdefSource::new();
    source.fill_from(&view);
    let size = if rng.below(2) == 0 { 8 } else { 4 };
    let pri = rng.below(16) as u8;
    let sec = [0u8, 1, 2, 4][rng.below(4)];
    let dir = rng.below(8) as u8;
    let damping = 2 + rng.below(5) as u8;
    let mut outputs = [samples.clone(), samples.clone()];
    for (dsp, out) in [candidate, reference].into_iter().zip(&mut outputs) {
        let mut dst = PlaneViewMut::new(out, PLANE_W, PLANE_W, PLANE_H).expect("plane");
        for y in (0..PLANE_H).step_by(size) {
            for x in (0..PLANE_W).step_by(size) {
                dsp.cdef_filter(size, &source, (x, y), (pri, sec), dir, damping, &mut dst);
            }
        }
    }
    record(report, candidate.isa(), outputs[0] == outputs[1], || {
        format!("cdef {size}x{size} pri {pri} sec {sec} dir {dir} damping {damping}")
    });
}
