//! The analyzer's state between frames: the scene's change on short
//! pictures and across a resize, and the row marks frame hold's exact
//! repeat test reads.

use nc_analysis::SceneSad;
use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::{
    Analyzer, FrameAnalysis, FrameLink, NO_REFERENCE_PICTURES, NoTimer, ReferenceLink, SlotMask,
};
use nc_common::{Picture, PlaneIndex};
use nc_dsp::Dsp;

/// A `width` x `height` picture of luma `f(x, y)` and flat chroma.
fn picture(width: usize, height: usize, f: impl Fn(usize, usize) -> u8) -> Picture {
    let mut p = Picture::new(width, height, 0).unwrap();
    let mut luma = p.plane_mut(PlaneIndex::Y).view_mut();
    for y in 0..height {
        for (x, s) in luma.row_mut(y).iter_mut().enumerate() {
            *s = f(x, y);
        }
    }
    for plane in [PlaneIndex::U, PlaneIndex::V] {
        p.plane_mut(plane).view_mut().fill(128);
    }
    p
}

/// `frame` as the encoder keeps a reconstruction, borders extended.
fn as_reconstruction(frame: &Picture) -> Picture {
    let mut coded = Picture::new(frame.width(), frame.height(), 64).unwrap();
    for plane in PlaneIndex::ALL {
        let src = frame.plane(plane).view();
        let mut dst = coded.plane_mut(plane).view_mut();
        for y in 0..dst.height() {
            dst.row_mut(y).copy_from_slice(src.row(y));
        }
    }
    coded.extend_borders();
    coded
}

/// Analyse `frame` against the reconstruction `reference` (none for the
/// first frame), then refresh every slot with it.
fn analyze_against(
    analyzer: &mut Analyzer,
    frame: &Picture,
    reference: Option<&Picture>,
) -> FrameAnalysis {
    let mut refs = NO_REFERENCE_PICTURES;
    refs[0] = reference;
    let analysis =
        nc_analysis::analyze_picture(analyzer, frame, FrameLink::PREVIOUS, &refs, &mut NoTimer)
            .clone();
    analyzer.reconstruction_refreshed(SlotMask::ALL);
    analysis
}

/// A still picture of one, two or three block rows reads as still on every
/// frame: its half level holds fewer lines than a strip of the scene pass
/// (the kept rows this replaced read 128x16 static shares 1, 0, 0, 1, ...;
/// review 2026-12-02).
#[test]
fn short_still_pictures_read_still_on_every_frame() {
    for rows in 1..=3 {
        let (width, height) = (128, 8 * rows);
        let grey = picture(width, height, |_, _| 128);
        let reconstruction = as_reconstruction(&grey);
        let Ok(mut analyzer) = Analyzer::new(width, height, Dsp::new()) else {
            // Below the analysis pyramid's smallest picture: the encoder
            // codes such a picture without an analyzer.
            continue;
        };
        analyze_against(&mut analyzer, &grey, None);
        for frame in 1..=8 {
            let analysis = analyze_against(&mut analyzer, &grey, Some(&reconstruction));
            assert!(
                analysis.scene().change(0).is_some(),
                "{rows} rows, frame {frame}"
            );
            assert_eq!(
                analysis.scene().static_share(),
                Some(1.0),
                "{rows} rows, frame {frame}"
            );
        }
    }
}

/// A coded-size switch between two shapes of the same area (128x256 and
/// 256x128 blocks: 512 cells each): each slot's source half level is
/// resampled to the new size, so the first frame after it measures its
/// scene change like any other, on the new grid. A still flat scene stays
/// wholly static across the switch; a textured one is measured (whatever
/// the resampled level makes of it), never skipped.
#[test]
fn the_frame_after_a_resize_measures_its_scene_change() {
    let texture = |x: usize, y: usize| ((x * 7 + y * 13) % 251) as u8;
    let flat = |_: usize, _: usize| 128u8;
    let (tall, wide) = ((128, 256), (256, 128));
    for (still, f) in [
        (true, &flat as &dyn Fn(usize, usize) -> u8),
        (false, &texture),
    ] {
        let mut analyzer = Analyzer::new(tall.0, tall.1, Dsp::new()).unwrap();
        let frame = picture(tall.0, tall.1, f);
        let reconstruction = as_reconstruction(&frame);
        analyze_against(&mut analyzer, &frame, None);
        for _ in 0..6 {
            let analysis = analyze_against(&mut analyzer, &frame, Some(&reconstruction));
            assert_eq!(analysis.scene().static_share(), Some(1.0));
        }
        analyzer.resize(wide.0, wide.1).unwrap();
        let frame = picture(wide.0, wide.1, f);
        let reconstruction = as_reconstruction(&frame);
        for index in 0..6 {
            let analysis = analyze_against(&mut analyzer, &frame, Some(&reconstruction));
            let pre = analysis.pre();
            let cells = pre.block_count();
            assert_eq!(pre.cols(), wide.0 / 8, "frame {index}");
            assert!(pre.scene().change(cells - 1).is_some(), "frame {index}");
            assert!(analysis.motion().is_some(), "frame {index}");
            if still || index > 0 {
                assert!(
                    (0..cells).all(|cell| pre.scene().change(cell).map(SceneSad::level) == Some(0))
                );
                assert_eq!(pre.scene().static_share(), Some(1.0), "frame {index}");
            }
        }
    }
}

/// Frame hold's exact repeat test reads the row marks: an input equal to
/// the last analysed frame has its marks; one whose blocks only permute
/// (equal sums and spreads) has not; without the marks asked for there are
/// none.
#[test]
fn row_marks_tell_a_repeat_from_a_permutation_within_blocks() {
    let (width, height) = (128, 64);
    let stripes = |swap: bool| {
        picture(width, height, move |x, _| {
            if (x / 4 % 2 == 0) == swap { 32 } else { 220 }
        })
    };
    let top_layer = FrameLink {
        reference: ReferenceLink {
            slot: 0,
            distance: 2,
        },
        refresh: SlotMask::NONE,
    };
    let same_marks = |next: &PreAnalysis, last: &PreAnalysis| {
        let rows = 0..last.rows();
        next.row_marks
            .as_ref()
            .zip(last.row_marks.as_ref())
            .is_some_and(|(next, last)| next.equal_over(last, rows))
    };
    let same_statistics =
        |next: &PreAnalysis, last: &PreAnalysis| next.block_moments().eq(last.block_moments());
    for enabled in [false, true] {
        let mut analyzer = Analyzer::new(width, height, Dsp::new()).unwrap();
        analyzer.set_row_marks(enabled);
        let base = stripes(false);
        let reconstruction = as_reconstruction(&base);
        analyze_against(&mut analyzer, &base, None);
        let mut refs = NO_REFERENCE_PICTURES;
        refs[0] = Some(&reconstruction);
        // A top-layer frame: it refreshes nothing.
        let last = nc_analysis::analyze_picture(
            &mut analyzer,
            &stripes(true),
            top_layer,
            &refs,
            &mut NoTimer,
        )
        .pre()
        .clone();
        assert_eq!(last.row_marks.is_some(), enabled);
        nc_analysis::pre_analyze_picture(
            &mut analyzer,
            &stripes(true),
            top_layer,
            &refs,
            &mut nc_analysis::NoTimer,
        );
        let repeat = analyzer.next_pre().unwrap();
        assert!(same_statistics(repeat, &last));
        assert_eq!(same_marks(repeat, &last), enabled, "{enabled}");
        nc_analysis::pre_analyze_picture(
            &mut analyzer,
            &stripes(false),
            top_layer,
            &refs,
            &mut nc_analysis::NoTimer,
        );
        let permuted = analyzer.next_pre().unwrap();
        assert!(same_statistics(permuted, &last));
        assert!(!same_marks(permuted, &last), "{enabled}");
    }
}
