//! End-to-end checks of the analysis pipeline on synthetic sequences whose
//! true motion is known exactly.

#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_analysis::SceneSad;
use nc_analysis::motion::{EvidenceLattice, GateCell, MotionBlock, SearchConfig};
use nc_analysis::{Analyzer, FrameAnalysis, Grid, Mv, SourceChain, StillEvidence};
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

/// A chain of pictures with no encoder: each stands for its own
/// reconstruction (`SourceChain`), over `slots` reference slots.
fn chain(slots: usize) -> SourceChain {
    SourceChain::new(Analyzer::with_reference_slots(WIDTH, HEIGHT, Dsp::new(), slots).unwrap())
}

fn analyze_pair(first: &Picture, second: &Picture) -> FrameAnalysis {
    let mut analyzer = chain(1);
    analyzer.analyze(first).unwrap();
    analyzer.analyze(second).unwrap().clone()
}

/// `analysis`' 8x8 field: each block's best vector and match SAD.
fn fine(analysis: &FrameAnalysis) -> Grid<MotionBlock> {
    let residual = analysis.residual();
    let (cols, rows) = residual.field_size().expect("searched");
    let blocks = residual.block_rows().expect("searched").flatten();
    Grid::from_cells(cols, rows, blocks.collect())
}

/// Fraction of interior 8x8 blocks with exactly `expected` as vector and a
/// perfect match. Interior: the block's whole 64x64 superblock (its part
/// inside the picture) has its match inside the picture. The search works
/// per superblock (SVT-AV1 style), so where part of a superblock's match
/// leaves the picture, its other blocks are not guaranteed the exact vector.
fn exact_fraction(analysis: &FrameAnalysis, expected: Mv) -> f64 {
    let fine = fine(analysis);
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
        if b.mv == expected && b.sad().luma() == 0 {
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
    let mut analyzer = chain(1);
    // A narrower window still bridges the half-resolution refinement's
    // last sample; without level 1 a quarter-resolution vector (steps of
    // four) would need the full window.
    analyzer.analyzer_mut().set_search_config(SearchConfig {
        window_half_width: 2,
        window_half_height: 1,
        mixed_motion: false,
        ..SearchConfig::default()
    });
    analyzer.analyze(&first).unwrap();
    let light = analyzer.analyze(&second).unwrap().clone();
    let fraction = exact_fraction(&light, Mv::new(5, -3));
    assert!(fraction > 0.99, "light search: only {fraction:.3} exact");
}

/// Analyse `frames` in order and return the last frame's analysis.
fn analyze_sequence(frames: &[Picture]) -> FrameAnalysis {
    let mut analyzer = chain(1);
    for frame in &frames[..frames.len() - 1] {
        analyzer.analyze(frame).unwrap();
    }
    analyzer.analyze(&frames[frames.len() - 1]).unwrap().clone()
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
    let mut analyzer = chain(1);
    for i in 0..3 {
        let a = analyzer.analyze(&frame).unwrap();
        if i == 0 {
            assert!(a.motion().is_none());
            continue;
        }
        assert!((a.scene().static_share().unwrap() - 1.0).abs() < f32::EPSILON);
        assert!(a.motion().is_some());
        assert!(
            fine(a)
                .cells()
                .iter()
                .all(|b| b.mv == Mv::ZERO && b.sad().luma() == 0)
        );
    }
}

#[test]
fn global_motion_recovers_a_pan() {
    let (tx, ty) = (-20.0, 8.0);
    let first = picture(smooth);
    let second = picture(|x, y| smooth(x + tx, y + ty));
    let global = analyze_pair(&first, &second)
        .scene()
        .camera_motion()
        .unwrap();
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
    let global = analyze_pair(&first, &second)
        .scene()
        .camera_motion()
        .unwrap();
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
    let mut analyzer = chain(2);
    for (i, (frame, link)) in frames.iter().zip(structure).enumerate() {
        let analysis = analyzer.analyze_linked(frame, link).unwrap();
        if i == 0 {
            assert!(analysis.motion().is_none());
            continue;
        }
        let d = link.reference.distance as i16;
        let fraction = exact_fraction(analysis, Mv::new(3 * d, -2 * d));
        assert!(fraction > 0.99, "frame {i}: only {fraction:.3} exact");
    }
}

#[test]
fn a_small_mover_on_a_still_background_is_searched() {
    // A faint 16x16 patch moves 3 samples right over a still textured picture:
    // its superblock's average zero-vector level SAD per level sample stays
    // under the gates (0.5-1.5), its worst cell does not, so with the cell gates the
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
        let mut analyzer = chain(1);
        let mut search = SearchConfig::default();
        search.gates.cell = cell;
        analyzer.analyzer_mut().set_search_config(search);
        analyzer.analyze(&first).unwrap();
        let analysis = analyzer.analyze(&second).unwrap().clone();
        let fine = fine(&analysis);
        for (col, row) in patch {
            let block = fine.get(col, row);
            assert_eq!(
                (block.mv, block.sad().luma()),
                (Mv::new(-3, 0), 0),
                "{cell:?} block ({col}, {row})"
            );
        }
    }
    // The superblock average (the default) misses it: the zero vector, unsearched.
    let analysis = analyze_pair(&first, &second);
    let fine = fine(&analysis);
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
    let mut analyzer = chain(1);
    let mut search = SearchConfig::default();
    let configured = search.gates.one_position_per_sample;
    // A bias of +0.5 scales every zero-vector gate by 1.5 (no features).
    search.zero_gate_shift = nc_analysis::linear_threshold::LinearThreshold::new(0.5, [0.0; 2]);
    analyzer.analyzer_mut().set_search_config(search);
    analyzer.analyze(&first).unwrap();
    let analysis = analyzer.analyze(&second).unwrap().clone();
    let motion = analysis.motion().unwrap();
    for stats in motion.residual().superblocks().unwrap().cells() {
        assert!((stats.one_position_gate - 1.5 * configured).abs() < 1e-6);
    }
}

#[test]
fn a_16x16_cell_across_the_bottom_edge_is_judged_on_its_blocks_inside() {
    // 360 rows: the last SB row holds 5 block rows, so its third row of
    // 16x16 cells has one block row inside. Only that row (y 352..360)
    // brightens by 6: its cells change 6 per level sample, and the cell
    // gate must read 6 there, not 3 (on f4eff38a2 it divided the block
    // row's change by all four blocks of the cell).
    const CHANGE: f64 = 6.0;
    let first = picture(detailed);
    let second = picture(|x, y| detailed(x, y) + if y >= 352.0 { CHANGE } else { 0.0 });
    let mut analyzer = chain(1);
    let mut search = SearchConfig::default();
    search.gates.cell = GateCell::Block16;
    // Every SB is judged by its cells (an SB's average past this is not).
    search.gates.skip_hme_per_sample = 7.5;
    analyzer.analyzer_mut().set_search_config(search);
    analyzer.analyze(&first).unwrap();
    let analysis = analyzer.analyze(&second).unwrap().clone();
    let superblocks = analysis.motion().unwrap().residual().superblocks().unwrap();
    for col in 0..WIDTH / 64 {
        let gated = superblocks
            .get(col, HEIGHT / 64)
            .gated_per_sample
            .expect("the scene's change is measured");
        assert!((gated - CHANGE as f32).abs() < 0.01, "SB {col}: {gated}");
    }
}

/// A key frame's refresh names every slot; later refreshes of one slot
/// still find a free pyramid.
#[test]
fn reconstruction_slots_follow_key_and_inter_refreshes() {
    use nc_analysis::{FrameLink, NoTimer, SlotMask};
    let frame = picture(detailed);
    let reconstruction = as_reconstruction(&frame, 0);
    let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    let mut refs = nc_analysis::NO_REFERENCE_PICTURES;
    refs[0] = Some(&reconstruction);
    for refresh in [
        SlotMask::ALL,
        SlotMask::only(0),
        SlotMask::only(0),
        SlotMask::ALL,
    ] {
        nc_analysis::analyze_picture(
            &mut analyzer,
            &frame,
            FrameLink::PREVIOUS,
            &refs,
            &mut NoTimer,
        );
        analyzer.reconstruction_refreshed(refresh);
    }
}

/// A still source reads no change from its first frame with a reference
/// on, though that reference's reconstruction (a poor key, coded at a
/// padded size) differs: every block's scene change is 0 and every block
/// static, also for an input held after its pre-analysis and for one
/// pre-analysed twice.
#[test]
fn the_scene_change_is_the_sources_own_whatever_the_reconstruction() {
    use nc_analysis::{FrameLink, NoTimer, SlotMask};
    let frame = picture(detailed);
    let poor_key = as_reconstruction(&picture(|x, y| detailed(x - 3.0, y)), 16);
    let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
    let mut refs = nc_analysis::NO_REFERENCE_PICTURES;
    nc_analysis::analyze_picture(
        &mut analyzer,
        &frame,
        FrameLink::PREVIOUS,
        &refs,
        &mut NoTimer,
    );
    analyzer.reconstruction_refreshed(SlotMask::ALL);
    refs[0] = Some(&poor_key);
    let still = |pre: &nc_analysis::preanalysis::PreAnalysis| {
        let cells = pre.block_count();
        assert!((0..cells).all(|cell| pre.scene().change(cell).map(SceneSad::level) == Some(0)));
        assert!(pre.scene().all_static(0, 0, pre.cols(), pre.rows()));
        // The coding side's static decision reads the reconstruction: the
        // poor key is not refined.
        let limit = pre.residual().refined_limit_at(0.0);
        let refined = pre.residual().refined_cells(limit.without_drift());
        let (cols, rows) = refined.size();
        assert!(!(0..rows).all(|r| refined.row(r).all(0..cols)));
        assert_eq!(pre.scene().static_share(), Some(1.0));
        // The reconstruction itself is far from the input.
        assert!(
            pre.residual()
                .zero_sads()
                .any(|sad| sad.is_some_and(|sad| sad.luma() > 0))
        );
    };
    for _ in 1..=6 {
        // An input held after its pre-analysis, then pre-analysed again.
        nc_analysis::pre_analyze_picture(
            &mut analyzer,
            &frame,
            FrameLink::PREVIOUS,
            &refs,
            &mut nc_analysis::NoTimer,
        );
        still(analyzer.next_pre().unwrap());
        nc_analysis::pre_analyze_picture(
            &mut analyzer,
            &frame,
            FrameLink::PREVIOUS,
            &refs,
            &mut nc_analysis::NoTimer,
        );
        still(analyzer.next_pre().unwrap());
        let analysis = nc_analysis::analyze_picture(
            &mut analyzer,
            &frame,
            FrameLink::PREVIOUS,
            &refs,
            &mut NoTimer,
        );
        still(analysis.pre());
        analyzer.reconstruction_refreshed(SlotMask::NONE);
    }
}

/// A panning camera's motion never reads as noise: on flat blocks the
/// source's change at the zero vector holds the pan (here 1.8 per luma
/// sample over a ramp), and the estimate measures only where the search
/// accepted the zero vector. Every superblock of this pan is searched, so
/// no frame measures: the first frame's spatial guess (about the level's
/// noise sigma) decays instead of standing (`noise::update`), and the
/// estimate never rises to the pan's change.
#[test]
fn a_pans_motion_is_not_read_as_noise() {
    // A ramp (flat blocks, never saturated) moving 12 samples a frame
    // under noise of +-2 (sigma 1.4 on the luma, 0.7 at the level).
    let frames: Vec<Picture> = (0..10)
        .map(|i| {
            let shift = f64::from(12 * i);
            picture(|x, y| {
                let grain = noise(x + 17.0 * f64::from(i), y + 31.0 * f64::from(i)) % 5.0 - 2.0;
                40.0 + 0.15 * (x + shift) + 0.1 * y + grain
            })
        })
        .collect();
    let first = analyze_sequence(&frames[..1])
        .scene()
        .noise_sigma()
        .unwrap();
    assert!(first > 0.35 && first < 1.25, "{first}");
    let sigma = analyze_sequence(&frames).scene().noise_sigma().unwrap();
    assert!(sigma < first, "{sigma} after a first guess of {first}");
}

/// A noisy still's noise estimate is the LEVEL's sigma: the scene is
/// measured at the half level, whose samples (the mean of four luma
/// samples with independent noise) carry half the luma noise's sigma, and
/// nothing converts the estimate to luma units.
#[test]
fn a_noisy_stills_noise_estimate_is_the_level_sigma() {
    // A flat picture under white noise uniform on -3..=3: sigma 2 on the
    // luma, so 1 at the level (a little more with the level's rounding).
    const LUMA_SIGMA: f32 = 2.0;
    let frames: Vec<Picture> = (0..10)
        .map(|i| {
            picture(|x, y| {
                let grain = noise(x + 17.0 * f64::from(i), y + 31.0 * f64::from(i)) % 7.0 - 3.0;
                100.0 + grain
            })
        })
        .collect();
    let sigma = analyze_sequence(&frames).scene().noise_sigma().unwrap();
    let ratio = sigma / (LUMA_SIGMA / 2.0);
    assert!((0.85..1.25).contains(&ratio), "{sigma}");
}

/// Rate control's temporal hint (`PreAnalysis::scene_change_sum`) on a
/// layered stream reads the change against each frame's own reference,
/// two and four inputs back on the base frames: the same sum over the
/// plain level SADs between the two SOURCES' half levels, not one input's
/// change, and not the reconstruction's error.
#[test]
fn the_temporal_hint_of_a_layered_stream_is_against_each_frames_reference() {
    use nc_analysis::NoTimer;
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
    let per_sad = |sad: f64| 1.0 + sad.sqrt();
    // The hint summed over the level SADs between two sources: each 8x8
    // block's 4x4 of half-level samples (the rounded mean of a 2x2 box).
    let between = |a: &Picture, b: &Picture| -> f64 {
        let (a, b) = (a.plane(PlaneIndex::Y).view(), b.plane(PlaneIndex::Y).view());
        let level = |p: &nc_common::PlaneView<'_>, x: usize, y: usize| {
            let (upper, lower) = (&p.row(2 * y)[2 * x..2 * x + 2], &p.row(2 * y + 1)[2 * x..]);
            let sum: u32 = [upper[0], upper[1], lower[0], lower[1]]
                .iter()
                .map(|&sample| u32::from(sample))
                .sum();
            (sum + 2) / 4
        };
        let block = |col: usize, row: usize| -> f64 {
            let samples = (0..16).map(|i| (4 * col + i % 4, 4 * row + i / 4));
            let sad: u32 = samples
                .map(|(x, y)| level(&a, x, y).abs_diff(level(&b, x, y)))
                .sum();
            per_sad(f64::from(sad))
        };
        (0..HEIGHT / 8)
            .flat_map(|row| (0..WIDTH / 8).map(move |col| (col, row)))
            .map(|(col, row)| block(col, row))
            .sum()
    };
    let layered = &tagged_structures()[1].1;
    let mut analyzer = Analyzer::with_reference_slots(WIDTH, HEIGHT, Dsp::new(), 2).unwrap();
    let mut refs = nc_analysis::NO_REFERENCE_PICTURES;
    let mut far = 0;
    for (i, &(link, reference, _)) in layered.iter().enumerate() {
        let adjacent = link.reference.distance == 1;
        let analysis =
            nc_analysis::analyze_picture(&mut analyzer, &sources[i], link, &refs, &mut NoTimer);
        let got = analysis
            .pre()
            .scene()
            .temporal_change(|sad| per_sad(sad.level() as f64))
            .unwrap_or(0.0);
        analyzer.reconstruction_refreshed(link.refresh);
        for (slot, held) in refs.iter_mut().enumerate().take(2) {
            if link.refresh.contains(slot) {
                *held = Some(&coded[i]);
            }
        }
        if i >= 2 {
            let expected = between(&sources[i], &sources[reference]);
            assert!(
                (got - expected).abs() <= 1e-9 * expected,
                "frame {i} (distance {}): {got:.0} against the sources' {expected:.0}",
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
/// slot holds, and whether it is coded into every slot after all, whatever
/// its link planned (a scene cut coded as a key).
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
    // (link, the input its reference slot holds, coded as a key after all).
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
    // A chain where input 4 is analysed as a disposable frame and is then
    // coded into the slot after all (a scene cut coded as a key): it
    // measures its own scene change and input 5 measures against it.
    let rekeyed: Vec<_> = (0..9)
        .map(|i: usize| match i {
            4 => (link(0, 1, none), 3, true),
            _ => (FrameLink::PREVIOUS, i.saturating_sub(1), false),
        })
        .collect();
    vec![
        ("flat", flat_chain),
        ("layered", layered),
        ("switching", switching),
        ("rekeyed", rekeyed),
    ]
}

/// The scene readers of every temporal structure measure against the
/// SOURCE of the frame their reference slot was coded from, never against
/// a reconstruction or another frame's source. Each input is a flat picture
/// with its own level (a tag) and each reconstruction is 100 brighter than
/// its source, so each block's change names the two pictures it was
/// measured between: `|tag - reference tag|` a level sample; two inputs
/// share a tag, and only they are still. A frame planned as disposable and
/// then coded as a key is no exception, nor is the frame predicted from it.
#[test]
fn scene_readers_measure_against_the_source_in_the_reference_slot() {
    use nc_analysis::scene_change::static_level_limit;
    use nc_analysis::{NoTimer, SlotMask};
    const TAGS: [u8; 9] = [20, 23, 28, 28, 50, 70, 29, 60, 95];
    let sources: Vec<Picture> = TAGS.iter().map(|&tag| flat(tag)).collect();
    let coded: Vec<Picture> = TAGS
        .iter()
        .map(|&tag| as_reconstruction(&flat(tag + 100), 0))
        .collect();
    for (name, structure) in tagged_structures() {
        let mut analyzer = Analyzer::with_reference_slots(WIDTH, HEIGHT, Dsp::new(), 2).unwrap();
        let mut refs = nc_analysis::NO_REFERENCE_PICTURES;
        let (mut sigma, mut stills) = (0.0, 0);
        for (i, &(link, reference, keyed_after_all)) in structure.iter().enumerate() {
            let analysis =
                nc_analysis::analyze_picture(&mut analyzer, &sources[i], link, &refs, &mut NoTimer);
            let pre = analysis.pre();
            if i >= 1 {
                // The plain level SAD: 16 level samples a block.
                let apart = u32::from(TAGS[i].abs_diff(TAGS[reference]));
                let expected = 16 * apart;
                let cells = pre.block_count();
                assert!(
                    (0..cells).all(|cell| pre.scene().change(cell).map(SceneSad::level)
                        == Some(u64::from(expected))),
                    "{name} frame {i}: not against input {reference} ({expected}): {:?}",
                    pre.scene().change(0).map(SceneSad::level)
                );
                // Still exactly when that change is within the limit of the
                // source's noise (the tags' jumps read as noise here),
                // whatever the reconstruction between the two looks like:
                // against it every block would differ by 100 a sample.
                let still = expected <= static_level_limit(sigma);
                let scene = pre.scene();
                let flagged = (0..pre.rows())
                    .flat_map(|row| (0..pre.cols()).map(move |col| (col, row)))
                    .filter(|&(col, row)| scene.is_static(col, row))
                    .count();
                assert_eq!(
                    flagged,
                    if still { cells } else { 0 },
                    "{name} frame {i}: static flags not the source's ({expected} at noise {sigma})"
                );
                assert_eq!(pre.scene().static_share(), Some(f32::from(u8::from(still))));
                stills += usize::from(still);
            }
            sigma = analysis.scene().noise_sigma().unwrap();
            let refresh = if keyed_after_all {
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

/// The scene's blocks (`MotionAnalysis::scene_blocks`) are the source's
/// own, read from the superblocks' search: a still textured scene whose
/// reference is a poor reconstruction (here displaced, so the field holds
/// a vector or a residual on every block) reads still with no change; a
/// panning scene against an exact key reads moved blocks, each by its
/// superblock's vector and with less change than at the zero vector.
#[test]
fn scene_blocks_are_the_sources_own_whatever_the_reconstruction() {
    use nc_analysis::{FrameLink, NoTimer, SlotMask};
    let still = picture(detailed);
    let pan = picture(|x, y| detailed(x - 3.0, y));
    let poor_key = as_reconstruction(&pan, 0);
    let exact_key = as_reconstruction(&still, 0);
    let analysed = |second: &Picture, key: &Picture| {
        let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
        let mut refs = nc_analysis::NO_REFERENCE_PICTURES;
        nc_analysis::analyze_picture(
            &mut analyzer,
            &still,
            FrameLink::PREVIOUS,
            &refs,
            &mut NoTimer,
        );
        analyzer.reconstruction_refreshed(SlotMask::ALL);
        refs[0] = Some(key);
        nc_analysis::analyze_picture(
            &mut analyzer,
            second,
            FrameLink::PREVIOUS,
            &refs,
            &mut NoTimer,
        )
        .clone()
    };

    // Still, against a key that lost its place: the field holds the key's
    // error, as a vector or as residual.
    let analysis = analysed(&still, &poor_key);
    let found = fine(&analysis);
    let cells = found.cells().len();
    let wrong = |b: &&MotionBlock| b.mv != Mv::ZERO || b.sad().luma() > 0;
    assert!(found.cells().iter().filter(wrong).count() * 2 > cells);
    let scene = analysis.scene().blocks().unwrap();
    assert_eq!(scene.len(), cells);
    assert!(
        scene
            .iter()
            .all(|b| b.mv == Mv::ZERO && b.sad().level() == 0)
    );

    // A pan of 3 against an exact key: most blocks move, by a vector
    // within a sample of the pan, each with less change than its zero term.
    let analysis = analysed(&pan, &exact_key);
    let scene = analysis.scene().blocks().unwrap();
    let zero = analysis.scene();
    let moved = scene
        .iter()
        .enumerate()
        .filter(|(cell, b)| {
            (b.mv.x + 3).abs() <= 1
                && b.mv.y.abs() <= 1
                && zero
                    .change(*cell)
                    .is_some_and(|z| b.sad().level() < z.level())
        })
        .count();
    let mut vectors = std::collections::BTreeMap::<(i16, i16), usize>::new();
    for b in scene.iter() {
        *vectors.entry((b.mv.x, b.mv.y)).or_default() += 1;
    }
    assert!(
        moved * 2 > cells,
        "{moved} of {cells} moved with the pan: {vectors:?}"
    );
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

/// `frames` analysed in a chain whose search counts its still evidence
/// (`SearchConfig::motion_evidence`), as the encoder asks for it on
/// adjacent frames of an adaptive structure with the noisy-still gate,
/// with the search settings `search`.
fn still_evidence_with(frames: &[Picture], search: SearchConfig) -> StillEvidence {
    still_evidence_and_field(frames, search, 0).0
}

/// [`still_evidence_with`] on the lattice of observation `sample`, with the
/// last frame's 8x8 field.
fn still_evidence_and_field(
    frames: &[Picture],
    search: SearchConfig,
    sample: u32,
) -> (StillEvidence, Grid<MotionBlock>) {
    let mut analyzer = chain(1);
    analyzer.analyzer_mut().set_search_config(search);
    for frame in &frames[..frames.len() - 1] {
        analyzer.analyze(frame).unwrap();
    }
    analyzer
        .analyzer_mut()
        .set_motion_evidence(Some(EvidenceLattice::new(sample)));
    let analysis = analyzer.analyze(&frames[frames.len() - 1]).unwrap();
    let evidence = analysis.scene().still_evidence().expect("evidence counted");
    (evidence, fine(analysis))
}

fn still_evidence_of(frames: &[Picture]) -> StillEvidence {
    still_evidence_with(frames, SearchConfig::default())
}

/// A camera panning 2 samples a frame over texture: the search follows it
/// and the blocks move coherently, so the noisy-still gate (motion under
/// 0.01 of the blocks) cannot hold the stream flat.
#[test]
fn a_two_sample_pan_over_texture_moves_coherently() {
    let frames: Vec<Picture> = (0..4)
        .map(|i| picture(|x, y| detailed(x + f64::from(2 * i), y)))
        .collect();
    let evidence = still_evidence_of(&frames);
    assert!(evidence.moving > 0.3, "{evidence:?}");
}

/// A slow pan (1 sample a frame) over a smooth gradient with textured
/// landmarks: the gradient alone matches about as well at every vector and
/// abstains, the landmarks move coherently, so the gate does not read the
/// scene as still.
#[test]
fn a_slow_pan_over_a_gradient_is_not_a_still_scene() {
    let landmark = |x: f64, y: f64| {
        let (cx, cy) = ((x / 96.0).floor(), (y / 96.0).floor());
        let inside = (x - 96.0 * cx - 48.0).abs() < 20.0 && (y - 96.0 * cy - 48.0).abs() < 20.0;
        if inside {
            0.5 * (noise(x, y) - 128.0)
        } else {
            0.0
        }
    };
    let frames: Vec<Picture> = (0..4)
        .map(|i| {
            picture(|x, y| {
                let (x, y) = (x + f64::from(i), y);
                20.0 + 0.3 * x + 0.05 * y + landmark(x, y)
            })
        })
        .collect();
    let evidence = still_evidence_of(&frames);
    assert!(evidence.moving >= 0.01, "{evidence:?}");
}

/// A uniformly smooth gradient under the same pan has no textured block:
/// every block abstains and the evidence is unavailable, never "still".
#[test]
fn a_featureless_pan_abstains() {
    let frames: Vec<Picture> = (0..4)
        .map(|i| picture(|x, y| 20.0 + 0.3 * (x + f64::from(i)) + 0.05 * y))
        .collect();
    let evidence = still_evidence_of(&frames);
    assert!(evidence.supported_motion().is_none(), "{evidence:?}");
    assert!(evidence.moving < 0.01, "{evidence:?}");
}

/// How a noisy still's grain changes from frame to frame.
#[derive(Debug, Clone, Copy)]
enum Grain {
    /// An independent realisation every frame (sensor noise): frame `i`
    /// hashes coordinates no other frame uses.
    Independent,
    /// One realisation translated by (17, 31) a frame: a moving random
    /// texture over the still scene, whose grain the previous frame holds
    /// exactly at that displacement (external review 2026-12-04, finding 1).
    Translated,
}

/// Grain of amplitude `amplitude` (`grain`) on the still scene `base`.
fn noisy_still_frames(base: fn(f64, f64) -> f64, amplitude: f64, grain: Grain) -> Vec<Picture> {
    (0..4)
        .map(|i| {
            let i = f64::from(i);
            picture(|x, y| {
                let (gx, gy) = match grain {
                    // Columns 10000 apart: wider than any picture here.
                    Grain::Independent => (x + 10_000.0 * i, y),
                    Grain::Translated => (x + 17.0 * i, y + 31.0 * i),
                };
                let uniform = noise(gx, gy) / 255.0;
                base(x, y) + amplitude * (2.0 * uniform - 1.0)
            })
        })
        .collect()
}

/// Strong grain (±30) on a detailed still scene changes every block by
/// more than the zero-vector gates let through, so the search runs; its
/// noise matches are isolated and never corroborated, the zero vector wins
/// or stays competitive, and the frame is a measured still scene (broad
/// support, no motion) on every lattice phase: the observation that holds
/// the noisy-still veto. Independent grain (sensor noise) and one grain
/// translated frame to frame (a moving random texture) read alike.
///
/// Not asserted, a known limit (2026-12-04): on the smoother `smooth()`
/// scene the same ±30-45 grain, independent or translated, reads a moving
/// share of 0.02-0.045 at support 0.15-0.25, above the gate's 0.01: the
/// noise winners there sit within one sample of zero in every direction, so
/// neighbours agree within `COHERENT_TOLERANCE` by chance
/// (`docs/handoff/noisy-still-evidence.md`).
#[test]
fn a_searched_noisy_still_is_measured_still() {
    for grain in [Grain::Independent, Grain::Translated] {
        for sample in 0..4 {
            let frames = noisy_still_frames(detailed, 30.0, grain);
            let (evidence, _) = still_evidence_and_field(&frames, SearchConfig::default(), sample);
            assert!(evidence.support > 0.5, "{grain:?} {sample}: {evidence:?}");
            assert!(
                evidence
                    .supported_motion()
                    .is_some_and(|motion| motion < 0.01),
                "{grain:?} {sample}: {evidence:?}"
            );
        }
    }
}

/// Light grain (±6) on a still scene stays under the zero-vector gates:
/// every superblock is bypassed, nothing is searched, so the frame holds no
/// stationary support and no motion. Its observation is unavailable
/// (`nc_encoder` `StillObservation::Unavailable`), and the noisy-still gate
/// then does not veto: the bypass gates already took the frame as still and
/// the other structure gates decide. A real noisy still is searched, not
/// bypassed: `static_otw_homes390` (H.264 veryfast, medium and slower, 400
/// and 800 kbps) is a measured still and the noisy-still veto alone keeps it
/// flat (every other gate off: flat; that gate off: 221 of 300 frames
/// layered; `docs/handoff/noisy-still-evidence.md`).
#[test]
fn a_bypassed_noisy_still_is_unavailable_never_motion() {
    let evidence = still_evidence_of(&noisy_still_frames(smooth, 6.0, Grain::Independent));
    assert!(evidence.moving < 0.01, "{evidence:?}");
    assert!(evidence.support < 0.1, "{evidence:?}");
    assert!(evidence.supported_motion().is_none(), "{evidence:?}");
}
