//! Analyzer tests that read its private state: the HME vectors it keeps as the next
//! frame's seed (`MotionAnalysis::hme`, not part of the public result).

use nc_common::{Picture, PlaneIndex};
use nc_dsp::Dsp;

use crate::{Analyzer, FrameLink, Grid, Mv, NO_REFERENCE_PICTURES, NoTimer};

const WIDTH: usize = 640;
const HEIGHT: usize = 360;

/// A textured picture shifted by (`dx`, `dy`): low-frequency structure the
/// quarter-resolution search can follow plus hashed detail that makes the
/// full-resolution match unique.
fn picture(dx: f64, dy: f64) -> Picture {
    let texture = |x: f64, y: f64| {
        let smooth = 128.0
            + 40.0 * (0.131 * x + 0.071 * y).sin()
            + 30.0 * (0.053 * x - 0.113 * y + 1.0).sin()
            + 25.0 * (0.217 * x + 0.171 * y + 2.0).sin();
        let (hx, hy) = (x as i64 as u64, y as i64 as u64);
        let mut h = hx.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ hy.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
        h ^= h >> 29;
        h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h ^= h >> 32;
        0.7 * smooth + 0.3 * (h % 256) as f64
    };
    let mut p = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    let mut luma = p.plane_mut(PlaneIndex::Y).view_mut();
    for y in 0..HEIGHT {
        for (x, s) in luma.row_mut(y).iter_mut().enumerate() {
            *s = texture(x as f64 + dx, y as f64 + dy)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
    }
    for plane in [PlaneIndex::U, PlaneIndex::V] {
        p.plane_mut(plane).view_mut().fill(128);
    }
    p
}

#[test]
fn an_hme_seed_past_the_search_reach_is_held_within_it() {
    // A seed rescaled past the HME's reach (a larger layer, a longer distance) centres the
    // window at the reach, not past the full-pel limit where every position clamps to one.
    let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    crate::analyze_picture(
        &mut analyzer,
        &picture(0.0, 0.0),
        FrameLink::PREVIOUS,
        &NO_REFERENCE_PICTURES,
        &mut NoTimer,
    );
    analyzer.reconstruction_refreshed(FrameLink::PREVIOUS.refresh);
    // The first frame's own picture stands for its reconstruction.
    let first = picture(0.0, 0.0);
    let mut reference = Picture::new(WIDTH, HEIGHT, 64).unwrap();
    for plane in PlaneIndex::ALL {
        reference
            .plane_mut(plane)
            .view_mut()
            .copy_from(&first.plane(plane).view());
    }
    reference.extend_borders();
    let mut refs = NO_REFERENCE_PICTURES;
    refs[0] = Some(&reference);
    let moved = picture(12.0, 4.0);
    let seeds = Grid::filled(WIDTH.div_ceil(64), HEIGHT.div_ceil(64), Mv::new(400, -400));
    analyzer.begin_input();
    crate::with_picture_input(&Dsp::new(), &moved, |cur| {
        analyzer.analyze_source_spatial(
            cur,
            FrameLink::PREVIOUS,
            &refs,
            Some(&seeds),
            true,
            &mut NoTimer,
        );
    });
    let analysis = analyzer.analysis().expect("just analysed");
    let motion = analysis.motion.as_ref().expect("an inter frame");
    for centre in motion.hme.cells() {
        assert!(centre.x.abs() <= 128 && centre.y.abs() <= 128, "{centre:?}");
    }
}
