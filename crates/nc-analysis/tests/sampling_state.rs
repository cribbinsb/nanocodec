//! The analyzer's state between frames against the reconstruction: the
//! scene's change on short pictures and across a resize, and the row marks
//! frame hold's exact repeat test reads, on either path.

use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::{
    Analyzer, FrameAnalysis, FrameLink, NO_REFERENCE_PICTURES, NoTimer, ReferenceLink,
    ReferenceSource, SlotMask,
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

/// An analyzer matching against the reconstruction.
fn recon_analyzer(width: usize, height: usize) -> Analyzer {
    let mut analyzer = Analyzer::new(width, height, Dsp::new()).unwrap();
    analyzer
        .set_reference_source(ReferenceSource::Reconstruction)
        .unwrap();
    analyzer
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
    analyzer.write_next(frame);
    let analysis = analyzer
        .analyze_written_against(FrameLink::PREVIOUS, &refs, &mut NoTimer)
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
        analyzer
            .set_reference_source(ReferenceSource::Reconstruction)
            .unwrap();
        analyze_against(&mut analyzer, &grey, None);
        for frame in 1..=8 {
            let analysis = analyze_against(&mut analyzer, &grey, Some(&reconstruction));
            assert!(
                analysis.pre.scene_sads.is_some(),
                "{rows} rows, frame {frame}"
            );
            assert_eq!(
                analysis.pre.static_fraction, 1.0,
                "{rows} rows, frame {frame}"
            );
        }
    }
}

/// A coded-size switch between two shapes of the same area (128x256 and
/// 256x128 blocks: 512 cells each): no slot holds its source's half level
/// at the new size, so the first frame after it measures no scene change
/// and none of its blocks is static, though it equals its reference (a
/// change not measured counts as a change); the frames after it read the
/// level that frame left, on the new grid.
#[test]
fn the_frame_after_a_resize_has_no_scene_grid_and_no_static_block() {
    let texture = |x: usize, y: usize| ((x * 7 + y * 13) % 251) as u8;
    let (tall, wide) = ((128, 256), (256, 128));
    let mut analyzer = recon_analyzer(tall.0, tall.1);
    let frame = picture(tall.0, tall.1, texture);
    let reconstruction = as_reconstruction(&frame);
    analyze_against(&mut analyzer, &frame, None);
    for _ in 0..6 {
        let analysis = analyze_against(&mut analyzer, &frame, Some(&reconstruction));
        assert_eq!(analysis.pre.static_fraction, 1.0);
    }
    analyzer.resize(wide.0, wide.1).unwrap();
    let frame = picture(wide.0, wide.1, texture);
    let reconstruction = as_reconstruction(&frame);
    for index in 0..6 {
        let analysis = analyze_against(&mut analyzer, &frame, Some(&reconstruction));
        let pre = &analysis.pre;
        let statics = pre.blocks.cells().iter().filter(|b| b.is_static()).count();
        if index == 0 {
            assert!(pre.scene_sads.is_none(), "a level of the old size was read");
            assert_eq!((statics, pre.static_fraction), (0, 0.0));
            assert!(pre.blocks.cells().iter().all(|b| b.sad_prev() == Some(0)));
            assert_eq!(analysis.still.static_runs.cells().iter().max(), Some(&0));
        } else {
            let cells = pre.blocks.cells().len();
            assert_eq!(pre.blocks.cols(), wide.0 / 8, "frame {index}");
            assert!((0..cells).all(|cell| pre.scene_sad(cell) == Some(0)));
            assert_eq!(
                (statics, pre.static_fraction),
                (cells, 1.0),
                "frame {index}"
            );
        }
    }
}

/// Frame hold's exact repeat test reads the row marks, on either path: an
/// input equal to the last analysed frame has its marks; one whose blocks
/// only permute (equal sums and spreads) has not; without the marks asked
/// for there are none.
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
        let rows = 0..last.blocks.rows();
        next.row_marks
            .as_ref()
            .zip(last.row_marks.as_ref())
            .is_some_and(|(next, last)| next.equal_over(last, rows))
    };
    let same_statistics = |next: &PreAnalysis, last: &PreAnalysis| {
        let (next, last) = (next.blocks.cells(), last.blocks.cells());
        next.iter()
            .zip(last)
            .all(|(a, b)| (a.sum, a.sum_sq_dev) == (b.sum, b.sum_sq_dev))
    };
    for source in [ReferenceSource::Source, ReferenceSource::Reconstruction] {
        for enabled in [false, true] {
            let mut analyzer = Analyzer::new(width, height, Dsp::new()).unwrap();
            analyzer.set_reference_source(source).unwrap();
            analyzer.set_row_marks(enabled);
            analyzer.analyze(&stripes(false));
            let last = analyzer
                .analyze_linked(&stripes(true), top_layer)
                .pre
                .clone();
            assert_eq!(last.row_marks.is_some(), enabled, "{source:?}");
            analyzer.write_next(&stripes(true));
            analyzer.pre_analyze_next(top_layer);
            let repeat = analyzer.next_pre().unwrap();
            assert!(same_statistics(repeat, &last));
            assert_eq!(same_marks(repeat, &last), enabled, "{source:?} {enabled}");
            analyzer.write_next(&stripes(false));
            analyzer.pre_analyze_next(top_layer);
            let permuted = analyzer.next_pre().unwrap();
            assert!(same_statistics(permuted, &last));
            assert!(!same_marks(permuted, &last), "{source:?} {enabled}");
        }
    }
}
