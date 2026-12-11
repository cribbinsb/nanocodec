//! Analyzer tests that read its private state: the HME vectors it keeps as the next
//! frame's seed (`MotionAnalysis::hme`, not part of the public result), and the
//! source levels a slot keeps, dropped to show that a reconstruction alone is a
//! reference (searched, its scene evidence unknown).

use nc_common::detmath::DetMath;
use nc_common::{Picture, PlaneIndex};
use nc_dsp::Dsp;

use crate::motion::{SbSearch, SearchConfig};
use crate::{
    Analyzer, FrameAnalysis, FrameLink, Grid, Mv, NO_REFERENCE_PICTURES, NoTimer, ReferenceLink,
    SlotMask, analyze_picture, pre_analyze_picture,
};

const WIDTH: usize = 640;
const HEIGHT: usize = 360;

/// A textured picture shifted by (`dx`, `dy`): low-frequency structure the
/// quarter-resolution search can follow plus hashed detail that makes the
/// full-resolution match unique.
fn picture(dx: f64, dy: f64) -> Picture {
    picture_sized((WIDTH, HEIGHT), dx, dy)
}

/// [`picture`] at `width` x `height`.
fn picture_sized((width, height): (usize, usize), dx: f64, dy: f64) -> Picture {
    let texture = |x: f64, y: f64| {
        let smooth = 128.0
            + 40.0 * (0.131 * x + 0.071 * y).det_sin()
            + 30.0 * (0.053 * x - 0.113 * y + 1.0).det_sin()
            + 25.0 * (0.217 * x + 0.171 * y + 2.0).det_sin();
        let (hx, hy) = (x as i64 as u64, y as i64 as u64);
        let mut h = hx.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ hy.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
        h ^= h >> 29;
        h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h ^= h >> 32;
        0.7 * smooth + 0.3 * (h % 256) as f64
    };
    let mut p = Picture::new(width, height, 0).unwrap();
    let mut luma = p.plane_mut(PlaneIndex::Y).view_mut();
    for y in 0..height {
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
    // A seed scaled to a larger layer, past the HME's reach, centres the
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
    let reference = reconstruction(&picture(0.0, 0.0));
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

/// `picture` as the encoder keeps a reconstruction: bordered.
fn reconstruction(picture: &Picture) -> Picture {
    let mut reference = Picture::new(picture.width(), picture.height(), 64).unwrap();
    for plane in PlaneIndex::ALL {
        reference
            .plane_mut(plane)
            .view_mut()
            .copy_from(&picture.plane(plane).view());
    }
    reference.extend_borders();
    reference
}

/// Drop the source levels `slot` keeps, leaving the slot's reconstruction a
/// reference: a stream that keeps no source history.
fn forget_source_levels(analyzer: &mut Analyzer, slot: usize) {
    if let Some(index) = analyzer.levels.slots[slot] {
        analyzer.levels.pyramids[index].invalidate();
    }
    assert!(analyzer.levels.of(slot).is_none());
}

/// The link of a frame predicted from, and refreshing, `slot`.
fn link_to(slot: usize) -> FrameLink {
    FrameLink {
        reference: ReferenceLink { slot, distance: 1 },
        refresh: SlotMask::only(slot),
    }
}

/// An analyzer of `size` frames, its search at the default gates (each
/// positive: a scene change read as 0 would pass every one), that has
/// analysed `first` and holds its reconstruction in every slot it refreshes.
fn analyzer_after(size: (usize, usize), slots: usize, first: &Picture) -> Analyzer {
    let mut analyzer = Analyzer::with_reference_slots(size.0, size.1, Dsp::new(), slots).unwrap();
    let gates = SearchConfig::default().gates;
    assert!(gates.static_per_sample > 0.0 && gates.skip_hme_per_sample > 0.0);
    let key = FrameLink {
        refresh: SlotMask::ALL,
        ..FrameLink::PREVIOUS
    };
    analyze_picture(
        &mut analyzer,
        first,
        key,
        &NO_REFERENCE_PICTURES,
        &mut NoTimer,
    );
    analyzer.reconstruction_refreshed(SlotMask::ALL);
    analyzer
}

/// Analyse `cur` against `reference` in `link`'s slot; with `pre_first` its
/// pre-analysis is measured first ([`Analyzer::pre_analyze_source_against`]),
/// so its search runs after it rather than row by row behind it.
fn analyse(
    analyzer: &mut Analyzer,
    (cur, link): (&Picture, FrameLink),
    reference: &Picture,
    pre_first: bool,
) -> FrameAnalysis {
    let mut refs = NO_REFERENCE_PICTURES;
    refs[link.reference.slot] = Some(reference);
    if pre_first {
        pre_analyze_picture(analyzer, cur, link, &refs, &mut NoTimer);
        assert!(analyzer.next_pre().is_some(), "pre-analysis measured whole");
        with_input(analyzer, cur, link, &refs);
    } else {
        analyze_picture(analyzer, cur, link, &refs, &mut NoTimer);
    }
    analyzer.analysis().unwrap().clone()
}

/// The input's analysis after its pre-analysis (`begin_input` already called).
fn with_input(
    analyzer: &mut Analyzer,
    cur: &Picture,
    link: FrameLink,
    refs: &crate::ReferencePictures<'_>,
) {
    crate::with_picture_input(&Dsp::new(), cur, |fetch| {
        analyzer.analyze_source_against(fetch, link, refs, &mut NoTimer);
    });
}

/// The 8x8 luma SAD of `cur` against `reference` at the zero vector, block
/// (`col`, `row`), wholly inside the picture.
fn zero_vector_sad(cur: &Picture, reference: &Picture, (col, row): (usize, usize)) -> u32 {
    let (a, b) = (
        cur.plane(PlaneIndex::Y).view(),
        reference.plane(PlaneIndex::Y).view(),
    );
    let (x0, y0) = (col * 8, row * 8);
    (y0..y0 + 8)
        .map(|y| {
            let (ra, rb) = (a.row(y), b.row(y));
            (x0..x0 + 8)
                .map(|x| u32::from(ra[x].abs_diff(rb[x])))
                .sum::<u32>()
        })
        .sum()
}

/// `analysis` was matched against `reference` in `slot` with no scene
/// evidence: the slot is the reconstruction's, the zero-vector SADs are the
/// real pixels', every superblock judged no gate and was searched, and every
/// reader of the scene's change sees it unknown. Where the input is `cur`
/// translated, the search finds a nonzero match better than zero.
fn assert_searched_without_scene(
    analysis: &FrameAnalysis,
    (cur, reference, slot): (&Picture, &Picture, usize),
    translated: bool,
) {
    assert_eq!(analysis.reconstruction_slot, Some(slot));
    let scene = analysis.scene();
    assert!(analysis.pre.scene_sads.is_none());
    assert_eq!(scene.static_share(), None);
    assert_eq!(scene.change(0), None);
    assert_eq!(scene.compensable_share(), None);
    assert!(scene.still().is_none());
    let residual = analysis.residual();
    let cols = cur.width().div_ceil(8);
    let last_whole = (cur.width() / 8 - 1, cur.height() / 8 - 1);
    for (col, row) in [(0, 0), (cols / 2, 3), last_whole] {
        let sad = residual.zero_sad(row * cols + col).unwrap().luma();
        assert_eq!(
            sad,
            zero_vector_sad(cur, reference, (col, row)),
            "block {col},{row}"
        );
    }
    let superblocks = residual.superblocks().expect("a motion field");
    let (sb_cols, sb_rows) = (superblocks.cols(), superblocks.rows());
    for stats in superblocks.cells() {
        assert_eq!(stats.search, SbSearch::Hierarchical);
        assert_eq!(stats.gated_per_sample, None);
    }
    if translated {
        let (col, row) = (sb_cols / 2, sb_rows / 2);
        let stats = superblocks.get(col, row);
        assert!(stats.me_dist()[3] < stats.zz_sad(), "{stats:?}");
        let block = (8 * col as isize + 4, 8 * row as isize + 4);
        let mv = residual
            .vector(3, block.0, block.1)
            .expect("a searched block");
        assert_ne!(mv, Mv::ZERO);
    }
}

#[test]
fn a_reconstruction_without_source_levels_is_searched_with_its_scene_unknown() {
    let (first, moved) = (picture(0.0, 0.0), picture(8.0, 4.0));
    let reference = reconstruction(&first);
    for pre_first in [false, true] {
        let mut analyzer = analyzer_after((WIDTH, HEIGHT), 1, &first);
        forget_source_levels(&mut analyzer, 0);
        let link = FrameLink::PREVIOUS;
        let analysis = analyse(&mut analyzer, (&moved, link), &reference, pre_first);
        assert_searched_without_scene(&analysis, (&moved, &reference, 0), true);
    }
}

#[test]
fn a_slot_with_both_has_the_scene_and_judges_its_gates() {
    let (first, moved) = (picture(0.0, 0.0), picture(8.0, 4.0));
    let reference = reconstruction(&first);
    for pre_first in [false, true] {
        let mut analyzer = analyzer_after((WIDTH, HEIGHT), 1, &first);
        let link = FrameLink::PREVIOUS;
        let analysis = analyse(&mut analyzer, (&moved, link), &reference, pre_first);
        assert_eq!(analysis.reconstruction_slot, Some(0));
        assert!(analysis.scene().static_share().is_some());
        let superblocks = analysis.residual().superblocks().unwrap();
        assert!(
            superblocks
                .cells()
                .iter()
                .all(|s| s.gated_per_sample.is_some())
        );
        assert!(
            analyzer.levels.reconstruction.is_none(),
            "no second pyramid built"
        );
    }
}

#[test]
fn an_empty_slot_is_no_reference() {
    let mut analyzer = analyzer_after((WIDTH, HEIGHT), 1, &picture(0.0, 0.0));
    forget_source_levels(&mut analyzer, 0);
    let link = FrameLink::PREVIOUS;
    let analysis = analyze_picture(
        &mut analyzer,
        &picture(8.0, 4.0),
        link,
        &NO_REFERENCE_PICTURES,
        &mut NoTimer,
    );
    assert_eq!(analysis.reconstruction_slot, None);
    assert!(analysis.motion.is_none());
    assert!(analysis.pre.scene_sads.is_none());
}

#[test]
fn source_levels_absent_at_a_partial_border() {
    // Neither side a whole superblock or 8x8 block multiple.
    let size = (601, 347);
    let (first, moved) = (picture_sized(size, 0.0, 0.0), picture_sized(size, 8.0, 4.0));
    let reference = reconstruction(&first);
    let mut analyzer = analyzer_after(size, 1, &first);
    forget_source_levels(&mut analyzer, 0);
    let analysis = analyse(
        &mut analyzer,
        (&moved, FrameLink::PREVIOUS),
        &reference,
        false,
    );
    assert_searched_without_scene(&analysis, (&moved, &reference, 0), true);
}

#[test]
fn source_levels_absent_on_a_held_frame_and_a_retry() {
    // A held frame is analysed and not coded (no refresh): the next input is
    // matched against the same reconstruction. A retry analyses one input
    // again. Each builds the reconstruction's levels again.
    let first = picture(0.0, 0.0);
    let reference = reconstruction(&first);
    let mut analyzer = analyzer_after((WIDTH, HEIGHT), 1, &first);
    forget_source_levels(&mut analyzer, 0);
    let link = FrameLink::PREVIOUS;
    let held = picture(4.0, 2.0);
    let analysed = analyse(&mut analyzer, (&held, link), &reference, false);
    assert_searched_without_scene(&analysed, (&held, &reference, 0), true);
    let next = picture(8.0, 4.0);
    let once = analyse(&mut analyzer, (&next, link), &reference, false);
    assert_searched_without_scene(&once, (&next, &reference, 0), true);
    let again = analyse(&mut analyzer, (&next, link), &reference, true);
    assert_searched_without_scene(&again, (&next, &reference, 0), true);
}

#[test]
fn source_levels_absent_after_a_resize() {
    let first = picture(0.0, 0.0);
    let mut analyzer = analyzer_after((WIDTH, HEIGHT), 1, &first);
    let size = (480, 272);
    analyzer.resize(size.0, size.1).unwrap();
    forget_source_levels(&mut analyzer, 0);
    // The encoder resamples its reconstruction; a picture at the new size
    // stands for it.
    let reference = reconstruction(&picture_sized(size, 0.0, 0.0));
    let moved = picture_sized(size, 8.0, 4.0);
    let analysis = analyse(
        &mut analyzer,
        (&moved, FrameLink::PREVIOUS),
        &reference,
        false,
    );
    assert_searched_without_scene(&analysis, (&moved, &reference, 0), true);
}

#[test]
fn source_levels_absent_after_a_periodic_key_and_in_interleaved_slots() {
    // A key refreshes both slots, and the next frame slot 0 alone; slot 1
    // then loses its source levels while slot 0 keeps its own. Frames
    // alternate between the slots: each slot reads its own levels, the
    // reconstruction's built only for slot 1.
    let first = picture(0.0, 0.0);
    let key = reconstruction(&first);
    let mut analyzer = analyzer_after((WIDTH, HEIGHT), 2, &first);
    let second = picture(2.0, 1.0);
    analyse(&mut analyzer, (&second, link_to(0)), &key, false);
    analyzer.reconstruction_refreshed(SlotMask::only(0));
    let on_slot_0 = reconstruction(&second);
    forget_source_levels(&mut analyzer, 1);
    let moved = picture(8.0, 4.0);
    for round in 0..2 {
        let on_0 = analyse(&mut analyzer, (&moved, link_to(0)), &on_slot_0, false);
        assert!(on_0.pre.scene_sads.is_some(), "round {round}");
        assert_eq!(on_0.reconstruction_slot, Some(0));
        assert!(
            analyzer
                .levels
                .reconstruction
                .as_ref()
                .is_none_or(|levels| !levels.holds_half()),
            "slot 0 reads its source's levels"
        );
        let on_1 = analyse(&mut analyzer, (&moved, link_to(1)), &key, round == 1);
        assert_searched_without_scene(&on_1, (&moved, &key, 1), true);
    }
}

#[test]
fn source_levels_absent_in_a_spatial_layer() {
    // An upper spatial layer's frames take a lower layer's vectors as HME
    // seeds, or code from the upsampled lower layer without a search.
    let first = picture(0.0, 0.0);
    let reference = reconstruction(&first);
    let mut analyzer = analyzer_after((WIDTH, HEIGHT), 1, &first);
    analyzer.set_external_hme_seeded(true);
    forget_source_levels(&mut analyzer, 0);
    let mut refs = NO_REFERENCE_PICTURES;
    refs[0] = Some(&reference);
    let moved = picture(8.0, 4.0);
    let seeds = Grid::filled(WIDTH.div_ceil(64), HEIGHT.div_ceil(64), Mv::new(-8, -4));
    for (seeded, run_motion) in [(true, true), (false, false)] {
        analyzer.begin_input();
        crate::with_picture_input(&Dsp::new(), &moved, |cur| {
            analyzer.analyze_source_spatial(
                cur,
                FrameLink::PREVIOUS,
                &refs,
                seeded.then_some(&seeds),
                run_motion,
                &mut NoTimer,
            );
        });
        let analysis = analyzer.analysis().unwrap();
        assert_eq!(analysis.reconstruction_slot, Some(0));
        assert!(analysis.pre.scene_sads.is_none());
        assert_eq!(analysis.motion.is_some(), run_motion);
        if run_motion {
            assert_searched_without_scene(analysis, (&moved, &reference, 0), false);
        }
    }
}

#[test]
fn a_first_frame_has_no_reference_with_source_levels_absent() {
    // The encoder hands its slot buffers over before any coded frame has
    // filled them: a picture no frame refreshed is no reference.
    let unfilled = reconstruction(&picture(0.0, 0.0));
    let mut refs = NO_REFERENCE_PICTURES;
    refs[0] = Some(&unfilled);
    for pre_first in [false, true] {
        let mut analyzer = Analyzer::new(WIDTH, HEIGHT, Dsp::new()).unwrap();
        forget_source_levels(&mut analyzer, 0);
        let cur = picture(8.0, 4.0);
        if pre_first {
            pre_analyze_picture(
                &mut analyzer,
                &cur,
                FrameLink::PREVIOUS,
                &refs,
                &mut NoTimer,
            );
            with_input(&mut analyzer, &cur, FrameLink::PREVIOUS, &refs);
        } else {
            analyze_picture(
                &mut analyzer,
                &cur,
                FrameLink::PREVIOUS,
                &refs,
                &mut NoTimer,
            );
        }
        let analysis = analyzer.analysis().unwrap();
        assert_eq!(analysis.reconstruction_slot, None);
        assert!(analysis.motion.is_none());
        assert!(analysis.residual().zero_sad(0).is_none());
        assert!(analyzer.levels.reconstruction.is_none());
    }
}

#[test]
fn a_frame_without_the_scene_publishes_no_still_map_and_breaks_the_runs() {
    // A still scene builds still runs; one frame against a reference
    // without source levels observes nothing (no map); observation resumes
    // the next frame with every run started again.
    let still_picture = picture(0.0, 0.0);
    let reference = reconstruction(&still_picture);
    let mut analyzer = analyzer_after((WIDTH, HEIGHT), 1, &still_picture);
    analyzer.set_still_config(crate::still::StillConfig {
        min_run: 2,
        guard: 0,
    });
    let link = FrameLink::PREVIOUS;
    let observe = |analyzer: &mut Analyzer, forget: bool| {
        if forget {
            forget_source_levels(analyzer, 0);
        }
        let analysis = analyse(analyzer, (&still_picture, link), &reference, false);
        analyzer.reconstruction_refreshed(link.refresh);
        analysis.scene().still().map(|still| still.fraction)
    };
    assert_eq!(observe(&mut analyzer, false), Some(0.0), "a run of 1");
    assert_eq!(observe(&mut analyzer, false), Some(1.0), "a run of 2");
    assert_eq!(observe(&mut analyzer, true), None, "unknown");
    assert_eq!(
        observe(&mut analyzer, false),
        Some(0.0),
        "the runs start again"
    );
    assert_eq!(observe(&mut analyzer, false), Some(1.0));
}

#[test]
fn an_undone_analysis_leaves_the_next_as_if_its_input_never_came() {
    let (first, coded, dropped, next) = (
        picture(0.0, 0.0),
        picture(2.0, 1.0),
        picture(9.0, -5.0),
        picture(4.0, 2.0),
    );
    let link = FrameLink::PREVIOUS;
    let run = |drop_one: bool| {
        let mut analyzer = analyzer_after((WIDTH, HEIGHT), 1, &first);
        analyse(
            &mut analyzer,
            (&coded, link),
            &reconstruction(&first),
            false,
        );
        analyzer.reconstruction_refreshed(SlotMask::ALL);
        let reference = reconstruction(&coded);
        if drop_one {
            analyzer.set_keeps_undo(true);
            analyse(&mut analyzer, (&dropped, link), &reference, false);
            analyzer.set_keeps_undo(false);
            analyzer.undo_analysis();
        }
        let analysis = analyse(&mut analyzer, (&next, link), &reference, false);
        (
            analysis,
            analyzer.serial,
            analyzer.last_distance,
            analyzer.still.clone(),
        )
    };
    let (with_drop, without) = (run(true), run(false));
    assert_eq!(with_drop.0, without.0);
    assert_eq!((with_drop.1, with_drop.2), (without.1, without.2));
    assert_eq!(format!("{:?}", with_drop.3), format!("{:?}", without.3));
}

/// `picture(0, 0)` on the left half and `picture(dx, dy)` on the right: a
/// still half the gates bypass beside a moving half the search runs on.
fn half_moved(dx: f64, dy: f64) -> Picture {
    let mut out = picture(0.0, 0.0);
    let moved = picture(dx, dy);
    let mut luma = out.plane_mut(PlaneIndex::Y).view_mut();
    let source = moved.plane(PlaneIndex::Y).view();
    for y in 0..HEIGHT {
        luma.row_mut(y)[WIDTH / 2..].copy_from_slice(&source.row(y)[WIDTH / 2..]);
    }
    out
}

#[test]
fn the_kept_mc_sad_total_is_the_superblocks_sum() {
    let first = picture(0.0, 0.0);
    let reference = reconstruction(&first);
    for pre_first in [false, true] {
        let mut analyzer = analyzer_after((WIDTH, HEIGHT), 1, &first);
        let key = analyzer.analysis().unwrap().residual();
        assert!(key.superblocks().is_none());
        assert_eq!(key.mc_sad_total(), None, "no search, no total");
        let analysis = analyse(
            &mut analyzer,
            (&half_moved(8.0, 4.0), FrameLink::PREVIOUS),
            &reference,
            pre_first,
        );
        let superblocks = analysis.residual().superblocks().unwrap();
        let searches = || superblocks.cells().iter().map(|s| s.search);
        assert!(searches().any(SbSearch::is_bypass), "a bypassed superblock");
        assert!(searches().any(|s| s == SbSearch::Hierarchical));
        let summed: u64 = superblocks
            .cells()
            .iter()
            .map(|sb| u64::from(sb.me_dist()[0].luma()))
            .sum();
        assert_eq!(analysis.residual().mc_sad_total(), Some(summed));
        assert!(summed > 0);
    }
}
