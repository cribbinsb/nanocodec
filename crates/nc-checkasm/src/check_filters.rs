//! Bit-exactness checks of the loop-filter kernels (AV1 CDEF, HEVC SAO edge
//! offset, H.264 deblocking) against scalar.
//!
//! CDEF cases filter every block of a small plane (so frame edges, where the
//! padding is unavailable, are exercised on every side) with random
//! strengths, direction and damping, and compare the whole output plane. SAO
//! cases use random rectangles (any width, so the scalar row tails run too)
//! and random classes and offsets.

use nc_common::{PlaneView, PlaneViewMut};
use nc_dsp::{CdefSource, Dsp, SAO_EO_NEIGHBOURS};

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
        check_sao(candidate, reference, rng, report);
        check_h264_deblock(candidate, reference, rng, report);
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

/// SAO planes: wide enough for several vector steps per row.
const SAO_W: usize = 70;
const SAO_H: usize = 20;

fn check_sao(candidate: &Dsp, reference: &Dsp, rng: &mut Rng, report: &mut CheckReport) {
    let mut rec = vec![0u8; SAO_W * SAO_H];
    let mut src = vec![0u8; SAO_W * SAO_H];
    if rng.below(2) == 0 {
        rng.fill(&mut rec);
    } else {
        // Few levels: many equal neighbours, so every category occurs.
        for r in &mut rec {
            *r = 120 + (rng.byte() % 3) * 4;
        }
    }
    rng.fill(&mut src);
    let class = rng.below(4) as u8;
    let [(ax, ay), (bx, by)] = SAO_EO_NEIGHBOURS[usize::from(class)];
    let (left, right) = (usize::from(ax < 0 || bx < 0), usize::from(ax > 0 || bx > 0));
    let (top, bottom) = (usize::from(ay < 0 || by < 0), usize::from(ay > 0 || by > 0));
    let x0 = left + rng.below(8);
    let x1 = (x0 + rng.below(SAO_W)).min(SAO_W - right);
    let y0 = top + rng.below(4);
    let y1 = (y0 + 1 + rng.below(SAO_H)).min(SAO_H - bottom);
    let rect = (x0, y0, x1, y1);
    let offsets = [
        (rng.below(8)) as i8,
        (rng.below(8)) as i8,
        -(rng.below(8) as i8),
        -(rng.below(8) as i8),
    ];
    let rec_view = PlaneView::new(&rec, SAO_W, SAO_W, SAO_H).expect("plane");
    let src_view = PlaneView::new(&src, SAO_W, SAO_W, SAO_H).expect("plane");
    let stats = [candidate, reference].map(|d| d.sao_edge_stats(class, &src_view, &rec_view, rect));
    record(report, candidate.isa(), stats[0] == stats[1], || {
        format!("sao stats class {class} rect {rect:?}")
    });
    let mut outputs = [rec.clone(), rec.clone()];
    for (dsp, out) in [candidate, reference].into_iter().zip(&mut outputs) {
        let mut dst = PlaneViewMut::new(out, SAO_W, SAO_W, SAO_H).expect("plane");
        dsp.sao_edge_apply(class, offsets, &rec_view, &mut dst, rect);
    }
    record(report, candidate.isa(), outputs[0] == outputs[1], || {
        format!("sao apply class {class} offsets {offsets:?} rect {rect:?}")
    });
}

/// H.264 deblocking planes: room for an edge of 16 lines with 4 samples on
/// each side, in either direction.
const DB_W: usize = 24;
const DB_H: usize = 24;

fn check_h264_deblock(candidate: &Dsp, reference: &Dsp, rng: &mut Rng, report: &mut CheckReport) {
    let mut plane = vec![0u8; DB_W * DB_H];
    // Smooth content with small steps, so the filter conditions often hold.
    let level = rng.byte();
    let spread = 1 + rng.below(40) as u8;
    for s in &mut plane {
        *s = level.saturating_add(rng.byte() % spread);
    }
    if rng.below(2) == 0 {
        // A step across the middle: exercises the strong filter.
        let step = rng.byte() % 24;
        for (i, s) in plane.iter_mut().enumerate() {
            if i % DB_W >= DB_W / 2 {
                *s = s.saturating_add(step);
            }
        }
    }
    let luma = rng.below(2) == 0;
    let vertical = rng.below(2) == 0;
    let bs: [u8; 4] = core::array::from_fn(|_| rng.below(5) as u8);
    let tc0: [u8; 4] = core::array::from_fn(|_| rng.below(26) as u8);
    let alpha = rng.below(256) as u8;
    let beta = rng.below(19) as u8;
    let pos = if vertical {
        (DB_W / 2, 4)
    } else {
        (4, DB_H / 2)
    };
    let mut outputs = [plane.clone(), plane.clone()];
    for (dsp, out) in [candidate, reference].into_iter().zip(&mut outputs) {
        let mut dst = PlaneViewMut::new(out, DB_W, DB_W, DB_H).expect("plane");
        if luma {
            dsp.h264_deblock_luma_edge(&mut dst, pos, vertical, bs, tc0, (alpha, beta));
        } else {
            dsp.h264_deblock_chroma_edge(&mut dst, pos, vertical, bs, tc0, (alpha, beta));
        }
    }
    record(report, candidate.isa(), outputs[0] == outputs[1], || {
        format!(
            "h264 deblock luma {luma} vertical {vertical} bs {bs:?} tc0 {tc0:?} alpha {alpha} beta {beta}"
        )
    });
}
