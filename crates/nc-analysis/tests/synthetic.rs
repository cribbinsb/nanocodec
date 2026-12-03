//! End-to-end checks of the analysis pipeline on synthetic sequences whose
//! true motion is known exactly.

use nc_analysis::motion::{GateCell, SearchConfig};
use nc_analysis::{Analyzer, FrameAnalysis, Mv};
use nc_common::{Picture, PlaneIndex};
use nc_dsp::Dsp;

const WIDTH: usize = 640;
const HEIGHT: usize = 360;

/// A picture whose luma at (x, y) is `f(x, y)` and whose chroma is flat.
fn picture(f: impl Fn(f64, f64) -> f64) -> Picture {
    let mut p = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    let mut luma = p.plane_mut(PlaneIndex::Y).view_mut();
    for y in 0..HEIGHT {
        for (x, s) in luma.row_mut(y).iter_mut().enumerate() {
            *s = f(x as f64, y as f64).round().clamp(0.0, 255.0) as u8;
        }
    }
    for plane in [PlaneIndex::U, PlaneIndex::V] {
        p.plane_mut(plane).view_mut().fill(128);
    }
    p
}

/// Deterministic white noise on integer positions.
fn noise(x: f64, y: f64) -> f64 {
    let (x, y) = (x as i64 as u64, y as i64 as u64);
    let mut h = x.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ y.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    h ^= h >> 29;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 32;
    (h % 256) as f64
}

/// Natural-image-like texture: low-frequency structure (which the coarse,
/// quarter-resolution search can follow) plus fine detail (which makes the
/// full-resolution match unique).
fn detailed(x: f64, y: f64) -> f64 {
    0.7 * smooth(x, y) + 0.3 * noise(x, y)
}

/// Smooth, non-repeating texture that survives sub-sample resampling.
fn smooth(x: f64, y: f64) -> f64 {
    128.0
        + 40.0 * (0.131 * x + 0.071 * y).sin()
        + 30.0 * (0.053 * x - 0.113 * y + 1.0).sin()
        + 25.0 * (0.217 * x + 0.171 * y + 2.0).sin()
        + 15.0 * (0.019 * x + 0.029 * y + 0.5).sin()
}

fn analyze_pair(first: &Picture, second: &Picture) -> FrameAnalysis {
    let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    analyzer.analyze(first);
    analyzer.analyze(second).clone()
}

/// Fraction of interior 8x8 blocks with exactly `expected` as vector and a
/// perfect match. Interior: the block's whole 64x64 superblock (its part
/// inside the picture) has its match inside the picture. The search works
/// per superblock (SVT-AV1 style), so where part of a superblock's match
/// leaves the picture, its other blocks are not guaranteed the exact vector.
fn exact_fraction(analysis: &FrameAnalysis, expected: Mv) -> f64 {
    let fine = &analysis.motion.as_ref().unwrap().fine;
    let matched_inside = |x: i64, y: i64, w: i64, h: i64| {
        let (rx, ry) = (x + i64::from(expected.x), y + i64::from(expected.y));
        rx >= 0 && ry >= 0 && rx + w <= WIDTH as i64 && ry + h <= HEIGHT as i64
    };
    let (mut interior, mut exact) = (0, 0);
    for (col, row) in fine.positions() {
        let (sb_x, sb_y) = ((col / 8 * 64) as i64, (row / 8 * 64) as i64);
        let sb_h = 64.min(HEIGHT as i64 - sb_y);
        let sb_w = 64.min(WIDTH as i64 - sb_x);
        if !matched_inside(sb_x, sb_y, sb_w, sb_h) {
            continue;
        }
        interior += 1;
        let b = fine.get(col, row);
        if b.mv == expected && b.sad == 0 {
            exact += 1;
        }
    }
    f64::from(exact) / f64::from(interior)
}

#[test]
fn finds_exact_integer_translations() {
    // Small, medium and large (the hierarchical window reaches ±64 x ±16
    // luma samples from a standing start).
    for (dx, dy) in [(5, -3), (37, 12), (-60, 15)] {
        let first = picture(detailed);
        let second = picture(|x, y| detailed(x + f64::from(dx), y + f64::from(dy)));
        let analysis = analyze_pair(&first, &second);
        let fraction = exact_fraction(&analysis, Mv::new(dx, dy));
        assert!(
            fraction > 0.99,
            "translation ({dx}, {dy}): only {fraction:.3} exact"
        );
    }
}

#[test]
fn lighter_search_still_finds_small_translations() {
    let first = picture(detailed);
    let second = picture(|x, y| detailed(x + 5.0, y - 3.0));
    let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    // A narrower window still bridges the half-resolution refinement's
    // last sample; without level 1 a quarter-resolution vector (steps of
    // four) would need the full window.
    analyzer.set_search_config(SearchConfig {
        window_half_width: 2,
        window_half_height: 1,
        mixed_motion: false,
        ..SearchConfig::default()
    });
    analyzer.analyze(&first);
    let light = analyzer.analyze(&second).clone();
    let fraction = exact_fraction(&light, Mv::new(5, -3));
    assert!(fraction > 0.99, "light search: only {fraction:.3} exact");
}

/// Analyse `frames` in order and return the last frame's analysis.
fn analyze_sequence(frames: &[Picture]) -> FrameAnalysis {
    let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    for frame in &frames[..frames.len() - 1] {
        analyzer.analyze(frame);
    }
    analyzer.analyze(&frames[frames.len() - 1]).clone()
}

#[test]
fn large_motion_after_a_still_period_is_found() {
    // After several identical frames every temporal candidate is zero and
    // the zero-vector gates have bypassed the search; then the scene jumps
    // by (-50, 14). The jump fails the gates, so the full search runs.
    let (dx, dy) = (-50, 14);
    let still = picture(detailed);
    let moved = picture(|x, y| detailed(x + f64::from(dx), y + f64::from(dy)));
    let mut frames = vec![still; 5];
    frames.push(moved);
    let analysis = analyze_sequence(&frames);
    let fraction = exact_fraction(&analysis, Mv::new(dx, dy));
    assert!(
        fraction > 0.99,
        "only {fraction:.3} exact after the still period"
    );
}

#[test]
fn accelerating_motion_is_tracked_beyond_the_window() {
    // Steadily accelerating pan, 50 to 80 samples per frame: the last two
    // steps are beyond the hierarchical window around zero (±64), reachable
    // only because last frame's vector seeds the window centre.
    let offsets = [0.0, 50.0, 110.0, 180.0, 260.0];
    let frames: Vec<Picture> = offsets
        .iter()
        .map(|&o| picture(move |x, y| detailed(x + o, y)))
        .collect();
    let analysis = analyze_sequence(&frames);
    let fraction = exact_fraction(&analysis, Mv::new(80, 0));
    assert!(fraction > 0.99, "only {fraction:.3} exact");
}

#[test]
fn static_sequence_is_static_with_zero_motion() {
    let frame = picture(smooth);
    let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    for i in 0..3 {
        let a = analyzer.analyze(&frame);
        if i == 0 {
            assert!(a.motion.is_none());
            continue;
        }
        assert!((a.pre.static_fraction - 1.0).abs() < f32::EPSILON);
        let motion = a.motion.as_ref().unwrap();
        assert!(
            motion
                .fine
                .cells()
                .iter()
                .all(|b| b.mv == Mv::ZERO && b.sad == 0)
        );
    }
}

#[test]
fn global_motion_recovers_a_pan() {
    let (tx, ty) = (-20.0, 8.0);
    let first = picture(smooth);
    let second = picture(|x, y| smooth(x + tx, y + ty));
    let global = analyze_pair(&first, &second).motion.unwrap().global;
    assert!((f64::from(global.tx) - tx).abs() < 1.0, "{global:?}");
    assert!((f64::from(global.ty) - ty).abs() < 1.0, "{global:?}");
    assert!(global.zoom.abs() < 0.005, "{global:?}");
}

#[test]
fn global_motion_recovers_pan_and_zoom() {
    let (tx, ty, zoom) = (6.0, -4.0, 0.03);
    let (cx, cy) = (WIDTH as f64 / 2.0, HEIGHT as f64 / 2.0);
    let first = picture(smooth);
    let second = picture(|x, y| smooth(x + tx + zoom * (x - cx), y + ty + zoom * (y - cy)));
    let global = analyze_pair(&first, &second).motion.unwrap().global;
    assert!((f64::from(global.tx) - tx).abs() < 1.0, "{global:?}");
    assert!((f64::from(global.ty) - ty).abs() < 1.0, "{global:?}");
    assert!((f64::from(global.zoom) - zoom).abs() < 0.005, "{global:?}");
}

#[test]
fn layered_links_search_against_the_named_slot() {
    // A steady pan of (3, -2) per frame, analysed as L1T3 positions 0..=4:
    // each frame must find the motion over its own reference distance.
    use nc_analysis::{FrameLink, ReferenceLink, SlotMask};
    let (dx, dy) = (3.0, -2.0);
    let frames: Vec<Picture> = (0..5)
        .map(|i| picture(|x, y| detailed(x + dx * f64::from(i), y + dy * f64::from(i))))
        .collect();
    let link = |slot, distance, refresh| FrameLink {
        reference: ReferenceLink { slot, distance },
        refresh,
    };
    let structure = [
        link(0, 1, SlotMask::ALL),
        link(0, 1, SlotMask::NONE),
        link(0, 2, SlotMask::only(1)),
        link(1, 1, SlotMask::NONE),
        link(0, 4, SlotMask::only(0)),
    ];
    let mut analyzer = Analyzer::with_reference_slots(WIDTH, HEIGHT, Dsp::new(), 2).unwrap();
    for (i, (frame, link)) in frames.iter().zip(structure).enumerate() {
        let analysis = analyzer.analyze_linked(frame, link);
        if i == 0 {
            assert!(analysis.motion.is_none());
            continue;
        }
        let d = link.reference.distance as i16;
        let fraction = exact_fraction(analysis, Mv::new(3 * d, -2 * d));
        assert!(fraction > 0.99, "frame {i}: only {fraction:.3} exact");
    }
}

#[test]
fn seeded_disposable_frames_track_a_pan_and_can_become_references() {
    // L1T2 with `hme_from_seed`: the disposable T1 frames centre their
    // window on the T0 frame's HME vectors, halved, and build no pyramid.
    // Frame 3 is then refreshed as a reference (a scene cut coded as a key),
    // and frame 4 turns sharply: only an HME search against frame 3's own
    // levels finds that.
    use nc_analysis::{FrameLink, ReferenceLink, SlotMask};
    let positions = [(0, 0), (12, 4), (24, 8), (36, 12), (-4, 24)];
    let frames: Vec<Picture> = positions
        .iter()
        .map(|&(px, py)| picture(|x, y| detailed(x + f64::from(px), y + f64::from(py))))
        .collect();
    let link = |distance, refresh| FrameLink {
        reference: ReferenceLink { slot: 0, distance },
        refresh,
    };
    let structure = [
        link(1, SlotMask::ALL),
        link(1, SlotMask::NONE),
        link(2, SlotMask::ALL),
        link(1, SlotMask::NONE),
        link(1, SlotMask::ALL),
    ];
    let references = [0, 0, 0, 2, 3];
    let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    for (i, (frame, link)) in frames.iter().zip(structure).enumerate() {
        analyzer.set_search_config(SearchConfig {
            hme_from_seed: link.refresh == SlotMask::NONE,
            ..SearchConfig::default()
        });
        let analysis = analyzer.analyze_linked(frame, link);
        if i > 0 {
            let (r, c) = (positions[references[i]], positions[i]);
            let expected = Mv::new((c.0 - r.0) as i16, (c.1 - r.1) as i16);
            let fraction = exact_fraction(analysis, expected);
            assert!(fraction > 0.99, "frame {i}: only {fraction:.3} exact");
        }
        if i == 3 {
            analyzer.refresh_current(SlotMask::ALL);
        }
    }
}

#[test]
fn a_small_mover_on_a_still_background_is_searched() {
    // A faint 16x16 patch moves 3 samples right over a still textured picture:
    // its superblock's average zero-vector SAD per sample stays under the
    // gates (1.0-2.0), its worst cell does not, so with the cell gates the
    // patch's blocks are searched and found (motion.rs, step 1).
    const SIZE: f64 = 16.0;
    let mover = |left: f64| {
        move |x: f64, y: f64| {
            let inside = (left..left + SIZE).contains(&x) && (200.0..200.0 + SIZE).contains(&y);
            if inside {
                120.0 + 0.1 * noise(x - left, y)
            } else {
                smooth(x, y)
            }
        }
    };
    let (first, second) = (picture(mover(197.0)), picture(mover(200.0)));
    // The 8x8 blocks wholly inside the patch at its new place (x 200..216, y 200..216).
    let patch = [(25, 25), (26, 25), (25, 26), (26, 26)];
    for cell in [GateCell::Block8, GateCell::Block16, GateCell::Noise] {
        let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
        let mut search = SearchConfig::default();
        search.gates.cell = cell;
        analyzer.set_search_config(search);
        analyzer.analyze(&first);
        let analysis = analyzer.analyze(&second).clone();
        let fine = &analysis.motion.as_ref().unwrap().fine;
        for (col, row) in patch {
            let block = fine.get(col, row);
            assert_eq!(
                (block.mv, block.sad),
                (Mv::new(-3, 0), 0),
                "{cell:?} block ({col}, {row})"
            );
        }
    }
    // The superblock average (the default) misses it: the zero vector, unsearched.
    let analysis = analyze_pair(&first, &second);
    let fine = &analysis.motion.as_ref().unwrap().fine;
    assert!(
        patch
            .iter()
            .all(|&(col, row)| fine.get(col, row).mv == Mv::ZERO)
    );
}

#[test]
fn each_superblock_reports_the_shifted_exit_it_was_judged_against() {
    let first = picture(detailed);
    let second = picture(|x, y| detailed(x + 2.0, y));
    let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    let mut search = SearchConfig::default();
    let configured = search.gates.one_position_per_pixel;
    // A bias of +0.5 scales every zero-vector gate by 1.5 (no features).
    search.zero_gate_shift = nc_analysis::linear_threshold::LinearThreshold::new(0.5, [0.0; 2]);
    analyzer.set_search_config(search);
    analyzer.analyze(&first);
    let analysis = analyzer.analyze(&second).clone();
    let motion = analysis.motion.as_ref().unwrap();
    for stats in motion.sb.cells() {
        assert!((stats.one_position_gate - 1.5 * configured).abs() < 1e-6);
    }
}

#[test]
fn zero_sads_from_pre_analysis_are_per_visible_pixel_at_the_edge() {
    // 360 rows: the bottom superblock row shows 40 of its 64. Pre-analysis sums only those
    // rows' SADs; per pixel they must match the measured SAD's average, not 40/64 of it.
    use nc_analysis::motion::{GateCell, ZeroSads, ZeroVectorGates};
    let first = picture(detailed);
    let second = picture(|x, y| detailed(x + 3.0, y + 2.0));
    let gated = |zero_sads| {
        let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
        analyzer.set_search_config(SearchConfig {
            zero_sads,
            gates: ZeroVectorGates {
                cell: GateCell::Superblock,
                ..ZeroVectorGates::default()
            },
            ..SearchConfig::default()
        });
        analyzer.analyze(&first);
        let analysis = analyzer.analyze(&second);
        let sb = &analysis.motion.as_ref().expect("an inter frame").sb;
        let bottom = sb.rows() - 1;
        (0..sb.cols())
            .map(|col| sb.get(col, bottom).gated_per_pixel)
            .sum::<f32>()
    };
    let ratio = gated(ZeroSads::PreAnalysis) / gated(ZeroSads::Measured);
    assert!((0.8..1.25).contains(&ratio), "{ratio}");
}

/// Matched against a reconstruction that equals the previous source (a
/// lossless coding, here coded at a padded size), the analysis is the one
/// against the source frame: the same changes, stillness and vectors.
#[test]
fn a_lossless_reconstruction_matches_like_the_source() {
    use nc_analysis::{ReferenceSource, SlotMask};
    let shift = |dx: f64| picture(move |x, y| detailed(x - dx, y));
    let frames = [shift(0.0), shift(3.0), shift(6.0)];
    let mut source = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    let mut recon = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    recon
        .set_reference_source(ReferenceSource::Reconstruction)
        .unwrap();
    let mut reference: Option<Picture> = None;
    for frame in &frames {
        let expected = source.analyze(frame).clone();
        let mut refs = nc_analysis::NO_REFERENCE_PICTURES;
        refs[0] = reference.as_ref();
        recon.write_next(frame);
        let got = recon
            .analyze_written_against(
                nc_analysis::FrameLink::PREVIOUS,
                &refs,
                &mut nc_analysis::NoTimer,
            )
            .clone();
        // The same statistics and changes; the static flags are the scene
        // test's (the level's 4x4 and quarters, no chroma), which agrees
        // with the full-resolution test on nearly every block.
        let (ours, theirs) = (got.pre.blocks.cells(), expected.pre.blocks.cells());
        assert!(ours.iter().zip(theirs).all(|(a, b)| {
            (a.sum, a.sum_sq_dev, a.sad_prev()) == (b.sum, b.sum_sq_dev, b.sad_prev())
        }));
        let agreeing = ours
            .iter()
            .zip(theirs)
            .filter(|(a, b)| a.is_static() == b.is_static());
        assert!(agreeing.count() * 100 >= ours.len() * 95);
        // The same search, vectors and reported SADs. The SAD the gates
        // judged is the scene's own, measured at the half level
        // (`motion/zero_sads.rs`): near the full-resolution one.
        assert_eq!(got.motion.is_some(), expected.motion.is_some());
        if let (Some(ours), Some(theirs)) = (&got.motion, &expected.motion) {
            assert_eq!(
                (&ours.fine, &ours.aggregated),
                (&theirs.fine, &theirs.aggregated)
            );
            for (a, b) in ours.sb.cells().iter().zip(theirs.sb.cells()) {
                assert_eq!(
                    (a.zz_sad, a.search, a.me_dist),
                    (b.zz_sad, b.search, b.me_dist)
                );
                let ratio = a.gated_per_pixel / b.gated_per_pixel.max(f32::MIN_POSITIVE);
                assert!((0.5..2.0).contains(&ratio), "{ratio}");
            }
        }
        assert_eq!(got.reconstruction_slot, reference.as_ref().map(|_| 0));
        recon.reconstruction_refreshed(SlotMask::ALL);
        // The encoder's reconstruction: coded 16 samples larger.
        let coded = as_reconstruction(frame, 16);
        reference = Some(coded);
    }
}

/// A key frame's refresh names every slot; later refreshes of one slot
/// still find a free pyramid.
#[test]
fn reconstruction_slots_follow_key_and_inter_refreshes() {
    use nc_analysis::{FrameLink, NoTimer, ReferenceSource, SlotMask};
    let frame = picture(detailed);
    let reconstruction = as_reconstruction(&frame, 0);
    let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    analyzer
        .set_reference_source(ReferenceSource::Reconstruction)
        .unwrap();
    let mut refs = nc_analysis::NO_REFERENCE_PICTURES;
    refs[0] = Some(&reconstruction);
    for refresh in [
        SlotMask::ALL,
        SlotMask::only(0),
        SlotMask::only(0),
        SlotMask::ALL,
    ] {
        analyzer.write_next(&frame);
        analyzer.analyze_written_against(FrameLink::PREVIOUS, &refs, &mut NoTimer);
        analyzer.reconstruction_refreshed(refresh);
    }
}

/// Against the reconstruction, a still source reads no change from its
/// first frame with a reference on, though that reference (a poor key)
/// differs: every block's scene change is 0 and every block static, also
/// for an input held after its pre-analysis and for one pre-analysed twice.
#[test]
fn scene_change_against_the_reconstruction_is_the_sources_own() {
    use nc_analysis::{FrameLink, NoTimer, ReferenceSource, SlotMask};
    let frame = picture(detailed);
    let poor_key = as_reconstruction(&picture(|x, y| detailed(x - 3.0, y)), 0);
    let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    analyzer
        .set_reference_source(ReferenceSource::Reconstruction)
        .unwrap();
    let mut refs = nc_analysis::NO_REFERENCE_PICTURES;
    analyzer.write_next(&frame);
    analyzer.analyze_written_against(FrameLink::PREVIOUS, &refs, &mut NoTimer);
    analyzer.reconstruction_refreshed(SlotMask::ALL);
    refs[0] = Some(&poor_key);
    let still = |pre: &nc_analysis::preanalysis::PreAnalysis| {
        let blocks = pre.blocks.cells();
        assert!((0..blocks.len()).all(|cell| pre.scene_change(cell) == Some(0)));
        assert!(
            blocks
                .iter()
                .all(nc_analysis::preanalysis::BlockStats::is_static)
        );
        assert_eq!(pre.static_fraction, 1.0);
        // The reconstruction itself is far from the input.
        assert!(blocks.iter().any(|b| b.sad_prev() > Some(0)));
    };
    for _ in 1..=6 {
        analyzer.write_next(&frame);
        // An input held after its pre-analysis, then pre-analysed again.
        analyzer.pre_analyze_next_against(FrameLink::PREVIOUS, &refs);
        still(analyzer.next_pre().unwrap());
        analyzer.pre_analyze_next_against(FrameLink::PREVIOUS, &refs);
        still(analyzer.next_pre().unwrap());
        analyzer.write_next(&frame);
        let analysis = analyzer.analyze_written_against(FrameLink::PREVIOUS, &refs, &mut NoTimer);
        still(&analysis.pre);
        analyzer.reconstruction_refreshed(SlotMask::NONE);
    }
}

/// A panning camera's noise reads the same against the reconstruction as
/// against the source: on flat blocks the source's change at the zero
/// vector holds the pan (here 1.8 per sample over a ramp), which the best
/// match takes out, so the estimate must not follow the zero vector alone.
#[test]
fn a_pans_noise_estimate_against_the_reconstruction_is_the_sources() {
    use nc_analysis::{FrameLink, NoTimer, ReferenceSource, SlotMask};
    // A ramp (flat blocks, never saturated) moving 12 samples a frame
    // under noise of +-2.
    let frames: Vec<Picture> = (0..10)
        .map(|i| {
            let shift = f64::from(12 * i);
            picture(|x, y| {
                let grain = noise(x + 17.0 * f64::from(i), y + 31.0 * f64::from(i)) % 5.0 - 2.0;
                40.0 + 0.15 * (x + shift) + 0.1 * y + grain
            })
        })
        .collect();
    let on_source = analyze_sequence(&frames).noise_sigma;

    let reconstructions: Vec<Picture> = frames.iter().map(|f| as_reconstruction(f, 0)).collect();
    let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    analyzer
        .set_reference_source(ReferenceSource::Reconstruction)
        .unwrap();
    let mut refs = nc_analysis::NO_REFERENCE_PICTURES;
    let mut on_reconstruction = 0.0;
    for (frame, reconstruction) in frames.iter().zip(&reconstructions) {
        analyzer.write_next(frame);
        on_reconstruction = analyzer
            .analyze_written_against(FrameLink::PREVIOUS, &refs, &mut NoTimer)
            .noise_sigma;
        analyzer.reconstruction_refreshed(SlotMask::ALL);
        refs[0] = Some(reconstruction);
    }
    assert!(on_source > 0.5 && on_source < 2.5, "source {on_source}");
    assert!(
        (on_reconstruction - on_source).abs() < 0.25 * on_source,
        "reconstruction {on_reconstruction}, source {on_source}"
    );
}

/// Rate control's temporal hint (`PreAnalysis::scene_change_sum`) on a
/// layered stream reads the change against each frame's own reference,
/// two and four inputs back on the base frames, as against the source: not
/// one input's change, and not the reconstruction's error.
#[test]
fn the_temporal_hint_of_a_layered_stream_is_against_each_frames_reference() {
    use nc_analysis::{NoTimer, ReferenceSource};
    let grain = |i: u32, x: f64, y: f64| noise(x + 17.0 * f64::from(i), y + 31.0 * f64::from(i));
    let scene = |i: u32, x: f64, y: f64| {
        smooth(x + 3.0 * f64::from(i), y - 2.0 * f64::from(i)) + grain(i, x, y) % 5.0 - 2.0
    };
    let sources: Vec<Picture> = (0..9).map(|i| picture(|x, y| scene(i, x, y))).collect();
    let coded: Vec<Picture> = (0..9)
        .map(|i| {
            let poor = picture(|x, y| scene(i, x, y) + grain(i + 100, x, y) % 13.0 - 6.0);
            as_reconstruction(&poor, 0)
        })
        .collect();
    let hint = |pre: &nc_analysis::preanalysis::PreAnalysis| {
        pre.scene_change_sum(|sad| 1.0 + f64::from(sad).sqrt())
    };
    let layered = &tagged_structures()[1].1;
    let mut on_source = Analyzer::with_reference_slots(WIDTH, HEIGHT, Dsp::new(), 2).unwrap();
    let mut on_recon = Analyzer::with_reference_slots(WIDTH, HEIGHT, Dsp::new(), 2).unwrap();
    on_recon
        .set_reference_source(ReferenceSource::Reconstruction)
        .unwrap();
    let mut refs = nc_analysis::NO_REFERENCE_PICTURES;
    let mut far = 0;
    for (i, &(link, _, _)) in layered.iter().enumerate() {
        let adjacent = link.reference.distance == 1;
        let expected = hint(&on_source.analyze_linked(&sources[i], link).pre);
        on_recon.write_next(&sources[i]);
        let got = hint(
            &on_recon
                .analyze_written_against(link, &refs, &mut NoTimer)
                .pre,
        );
        on_recon.reconstruction_refreshed(link.refresh);
        for (slot, held) in refs.iter_mut().enumerate().take(2) {
            if link.refresh.contains(slot) {
                *held = Some(&coded[i]);
            }
        }
        if i >= 2 {
            let ratio = got / expected;
            assert!(
                (0.85..1.2).contains(&ratio),
                "frame {i} (distance {}): {got:.0} against the source's {expected:.0}",
                link.reference.distance
            );
            far += usize::from(!adjacent);
        }
    }
    assert!(far >= 3, "base frames checked: {far}");
}

/// A flat picture of luma `value`.
fn flat(value: u8) -> Picture {
    picture(|_, _| f64::from(value))
}

/// One frame of a tagged structure: its link, the input its reference
/// slot holds, and whether it is analysed without building its search
/// levels (its HME seeds reused).
type TaggedFrame = (nc_analysis::FrameLink, usize, bool);

/// The temporal structures of
/// [`scene_readers_measure_against_the_source_in_the_reference_slot`], nine
/// frames each.
fn tagged_structures() -> Vec<(&'static str, Vec<TaggedFrame>)> {
    use nc_analysis::{FrameLink, ReferenceLink, SlotMask};
    let link = |slot, distance, refresh| FrameLink {
        reference: ReferenceLink { slot, distance },
        refresh,
    };
    let (none, both) = (SlotMask::NONE, SlotMask::ALL);
    // (link, the input its reference slot holds, analysed without levels).
    let flat_chain: Vec<_> = (0..9)
        .map(|i: usize| (FrameLink::PREVIOUS, i.saturating_sub(1), false))
        .collect();
    // L1T3 over two slots, twice, then a base frame two inputs on.
    let layered = vec![
        (link(0, 1, both), 0, false),
        (link(0, 1, none), 0, false),
        (link(0, 2, SlotMask::only(1)), 0, false),
        (link(1, 1, none), 2, false),
        (link(0, 4, SlotMask::only(0)), 0, false),
        (link(0, 1, none), 4, false),
        (link(0, 2, SlotMask::only(1)), 4, false),
        (link(1, 1, none), 6, false),
        (link(0, 4, SlotMask::only(0)), 4, false),
    ];
    // A chain switching to layers and back, with a second slot read late.
    let switching = vec![
        (FrameLink::PREVIOUS, 0, false),
        (FrameLink::PREVIOUS, 0, false),
        (link(0, 1, SlotMask::only(1)), 1, false),
        (link(0, 2, none), 1, false),
        (link(1, 2, SlotMask::only(0)), 2, false),
        (FrameLink::PREVIOUS, 4, false),
        (link(1, 4, none), 2, false),
        (FrameLink::PREVIOUS, 5, false),
        (FrameLink::PREVIOUS, 7, false),
    ];
    // A chain where input 4 is analysed as a disposable frame, its HME
    // seeds reused (no search levels), and is then coded into the slot
    // after all (a scene cut coded as a key): its pre-analysis filled its
    // half level from the input all the same, so it measures its own scene
    // change and input 5 measures against it.
    let unbuilt: Vec<_> = (0..9)
        .map(|i: usize| match i {
            4 => (link(0, 1, none), 3, true),
            _ => (FrameLink::PREVIOUS, i.saturating_sub(1), false),
        })
        .collect();
    vec![
        ("flat", flat_chain),
        ("layered", layered),
        ("switching", switching),
        ("unbuilt", unbuilt),
    ]
}

/// The scene readers of every temporal structure measure against the
/// SOURCE of the frame their reference slot was coded from, never against
/// a reconstruction or another frame's source. Each input is a flat picture
/// with its own level (a tag) and each reconstruction is 100 brighter than
/// its source, so each block's change names the two pictures it was
/// measured between: `|tag - reference tag|` a level sample; two inputs
/// share a tag, and only they are still. A frame analysed without building
/// its search levels is no exception, nor is the frame predicted from it:
/// every frame's pre-analysis fills its half level from its input.
#[test]
fn scene_readers_measure_against_the_source_in_the_reference_slot() {
    use nc_analysis::preanalysis::static_block_limit;
    use nc_analysis::pyramid::Downsample;
    use nc_analysis::scene_change::LevelSad;
    use nc_analysis::{NoTimer, ReferenceSource, SlotMask};
    const TAGS: [u8; 9] = [20, 23, 28, 28, 50, 70, 29, 60, 95];
    let sources: Vec<Picture> = TAGS.iter().map(|&tag| flat(tag)).collect();
    let coded: Vec<Picture> = TAGS
        .iter()
        .map(|&tag| as_reconstruction(&flat(tag + 100), 0))
        .collect();
    for (name, structure) in tagged_structures() {
        let mut analyzer = Analyzer::with_reference_slots(WIDTH, HEIGHT, Dsp::new(), 2).unwrap();
        analyzer
            .set_reference_source(ReferenceSource::Reconstruction)
            .unwrap();
        let mut refs = nc_analysis::NO_REFERENCE_PICTURES;
        let (mut sigma, mut stills) = (0.0, 0);
        for (i, &(link, reference, without_levels)) in structure.iter().enumerate() {
            analyzer.set_search_config(SearchConfig {
                hme_from_seed: without_levels,
                ..SearchConfig::default()
            });
            analyzer.write_next(&sources[i]);
            let analysis = analyzer.analyze_written_against(link, &refs, &mut NoTimer);
            let pre = &analysis.pre;
            if i >= 1 {
                // 16 level samples a block, on the luma scale.
                let apart = u32::from(TAGS[i].abs_diff(TAGS[reference]));
                let scale = LevelSad::new(Downsample::Filtered, static_block_limit(sigma));
                let expected = scale.luma(16 * apart, 1) as u16;
                let cells = pre.blocks.cells().len();
                assert!(
                    (0..cells).all(|cell| pre.scene_sad(cell) == Some(expected)),
                    "{name} frame {i}: not against input {reference} ({expected}): {:?}",
                    pre.scene_sad(0)
                );
                // Still exactly when that change is within the limit of the
                // source's noise (the tags' jumps read as noise here),
                // whatever the reconstruction between the two looks like:
                // against it every block would differ by 100 a sample.
                let still = 16 * apart <= scale.static_limit();
                let flagged = pre.blocks.cells().iter().filter(|b| b.is_static()).count();
                assert_eq!(
                    flagged,
                    if still { cells } else { 0 },
                    "{name} frame {i}: static flags not the source's ({expected} at noise {sigma})"
                );
                assert_eq!(pre.static_fraction, f32::from(u8::from(still)));
                stills += usize::from(still);
            }
            sigma = analysis.noise_sigma;
            let refresh = if without_levels {
                SlotMask::ALL
            } else {
                link.refresh
            };
            analyzer.reconstruction_refreshed(refresh);
            for (slot, held) in refs.iter_mut().enumerate().take(2) {
                if refresh.contains(slot) {
                    *held = Some(&coded[i]);
                }
            }
        }
        assert!(stills > 0, "{name}: no still frame checked");
    }
}

/// The scene's blocks against the reconstruction
/// (`MotionAnalysis::scene_blocks`) are the source's own. A still textured
/// scene whose reference is a poor reconstruction (here displaced, so the
/// field holds a vector or a residual on every block) reads still with no change; a
/// scene that moved by an odd vector keeps its vectors, matched exactly.
/// Without the matches (no reader asked) the field is read as it is.
#[test]
fn scene_blocks_against_the_reconstruction_are_the_sources_own() {
    use nc_analysis::{FrameLink, NoTimer, ReferenceSource, SlotMask};
    let still = picture(detailed);
    let pan = picture(|x, y| detailed(x - 3.0, y));
    let poor_key = as_reconstruction(&pan, 0);
    let exact_key = as_reconstruction(&still, 0);
    let analysed = |second: &Picture, key: &Picture, matches: bool| {
        let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
        analyzer
            .set_reference_source(ReferenceSource::Reconstruction)
            .unwrap();
        let mut refs = nc_analysis::NO_REFERENCE_PICTURES;
        analyzer.write_next(&still);
        analyzer.analyze_written_against(FrameLink::PREVIOUS, &refs, &mut NoTimer);
        analyzer.reconstruction_refreshed(SlotMask::ALL);
        refs[0] = Some(key);
        analyzer.set_scene_matches(matches);
        analyzer.write_next(second);
        analyzer
            .analyze_written_against(FrameLink::PREVIOUS, &refs, &mut NoTimer)
            .clone()
    };

    // Still, against a key that lost its place: the field holds the key's
    // error, as a vector or as residual.
    let analysis = analysed(&still, &poor_key, true);
    let motion = analysis.motion.as_ref().expect("searched");
    let cells = motion.fine.cells().len();
    let wrong = |b: &&nc_analysis::motion::MotionBlock| b.mv != Mv::ZERO || b.sad > 0;
    assert!(motion.fine.cells().iter().filter(wrong).count() * 2 > cells);
    let scene = motion.scene_blocks(&analysis.pre);
    assert_eq!(scene.len(), cells);
    assert!(scene.iter().all(|b| b.mv == Mv::ZERO && b.sad == 0));

    // The fallback: no matches, the field as it is.
    let analysis = analysed(&still, &poor_key, false);
    let motion = analysis.motion.as_ref().expect("searched");
    assert_eq!(motion.scene_matches, None);
    let scene = motion.scene_blocks(&analysis.pre);
    assert!(scene.iter().eq(motion.fine.cells().iter().copied()));

    // A pan of 3 against an exact key: every block the search matched
    // exactly keeps its odd vector and reads no residual on the levels.
    let analysis = analysed(&pan, &exact_key, true);
    let motion = analysis.motion.as_ref().expect("searched");
    let scene = motion.scene_blocks(&analysis.pre);
    let exact = |b: &nc_analysis::motion::MotionBlock| b.sad == 0 && b.mv.x % 2 != 0;
    let matched = motion.fine.cells().iter().filter(|b| exact(b)).count();
    assert!(matched * 2 > cells, "{matched} of {cells} matched exactly");
    for (block, read) in motion.fine.cells().iter().zip(scene.iter()) {
        if exact(block) {
            assert_eq!(read, *block);
        }
    }
}

/// `frame` as the encoder keeps a reconstruction: coded `pad` samples
/// larger (the edge replicated), with extended borders.
fn as_reconstruction(frame: &Picture, pad: usize) -> Picture {
    let mut coded = Picture::new(WIDTH + pad, HEIGHT + pad, 64).unwrap();
    for plane in PlaneIndex::ALL {
        let (w, h) = (frame.plane(plane).width(), frame.plane(plane).height());
        let src = frame.plane(plane).view();
        let mut dst = coded.plane_mut(plane).view_mut();
        for y in 0..dst.height() {
            let row = src.row(y.min(h - 1));
            for (x, s) in dst.row_mut(y).iter_mut().enumerate() {
                *s = row[x.min(w - 1)];
            }
        }
    }
    coded.extend_borders();
    coded
}
