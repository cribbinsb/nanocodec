//! The analyzer's state between frames: the source-change sample against
//! the reconstruction (its period on short pictures, its layout across a
//! resize) and the kept rows frame hold's exact repeat test reads.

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
/// frame of the source-change cycle: no phase samples past the last row
/// (128x16 read static shares 1, 0, 0, 1, ...; review 2026-12-02).
#[test]
fn short_still_pictures_read_still_on_every_phase() {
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
        // Two full cycles of the longest period.
        for frame in 1..=8 {
            let analysis = analyze_against(&mut analyzer, &grey, Some(&reconstruction));
            let sampled = analysis.pre.sampled.as_ref();
            assert!(
                sampled.is_none_or(|s| !s.sads.is_empty()),
                "{rows} rows, frame {frame}: an empty sample"
            );
            assert_eq!(
                analysis.pre.static_fraction, 1.0,
                "{rows} rows, frame {frame}"
            );
        }
    }
}

/// A coded-size switch between two shapes of the same area (128x256 and
/// 256x128 blocks: 512 cells each) restarts the source-change measurement
/// on the new grid instead of reading the old rows at the new width.
#[test]
fn a_resize_to_another_shape_restarts_source_change() {
    let texture = |x: usize, y: usize| ((x * 7 + y * 13) % 251) as u8;
    let (tall, wide) = ((128, 256), (256, 128));
    let mut analyzer = recon_analyzer(tall.0, tall.1);
    let frame = picture(tall.0, tall.1, texture);
    let reconstruction = as_reconstruction(&frame);
    analyze_against(&mut analyzer, &frame, None);
    for _ in 0..6 {
        analyze_against(&mut analyzer, &frame, Some(&reconstruction));
    }
    analyzer.resize(wide.0, wide.1).unwrap();
    let frame = picture(wide.0, wide.1, texture);
    let reconstruction = as_reconstruction(&frame);
    for index in 0..6 {
        let analysis = analyze_against(&mut analyzer, &frame, Some(&reconstruction));
        if let Some(sampled) = analysis.pre.sampled.as_ref() {
            assert_eq!(sampled.cols, wide.0 / 8, "frame {index} after the switch");
            assert_eq!(analysis.pre.static_fraction, 1.0, "frame {index}");
        }
        // The warm-up restarts: the new grid's rows are not all measured
        // in the switch's first frames.
        if index < 2 {
            assert!(!analysis.pre.source_change_complete(), "frame {index}");
        }
    }
}

/// Frame hold's repeat test reads the kept rows of the input before, on
/// either path: an input equal to the one before repeats it; one whose
/// blocks only permute does not; without the test enabled nothing repeats.
#[test]
fn the_repeat_test_reads_the_kept_rows_of_the_input_before() {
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
    for source in [ReferenceSource::Source, ReferenceSource::Reconstruction] {
        for enabled in [false, true] {
            let mut analyzer = Analyzer::new(width, height, Dsp::new()).unwrap();
            analyzer.set_reference_source(source).unwrap();
            analyzer.set_repeat_test(enabled);
            analyzer.analyze(&stripes(false));
            analyzer.analyze_linked(&stripes(true), top_layer);
            analyzer.write_next(&stripes(true));
            analyzer.pre_analyze_next(top_layer);
            assert_eq!(
                analyzer.next_repeats_last(),
                enabled,
                "{source:?} {enabled}"
            );
            analyzer.write_next(&stripes(false));
            analyzer.pre_analyze_next(top_layer);
            assert!(!analyzer.next_repeats_last(), "{source:?} {enabled}");
        }
    }
}
