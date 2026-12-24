//! Unit tests of the [`Dsp`](super::Dsp) dispatch layer: argument checks and kernel routing.

use nc_common::PlaneView;

use super::Dsp;
use crate::{BlockSize, Isa};

/// `average_compound_for` reconstructs what each codec's decoder does:
/// HEVC's fused default bi-prediction, AV1's compound average, VP9's average of
/// two 8-bit predictions.
#[test]
fn compound_average_follows_the_filter_family() {
    const W: usize = 16;
    const H: usize = 8;
    let size = BlockSize::new(W, H).unwrap();
    let dsp = Dsp::new();
    for (filter, fracs) in [
        (crate::Filter::HevcLuma, [(1, 2), (3, 0)]),
        (crate::Filter::HevcChroma, [(5, 7), (0, 3)]),
        (crate::Filter::Av1, [(4, 9), (12, 0)]),
        (crate::Filter::Vp9, [(4, 9), (12, 0)]),
        (crate::Filter::Vp9Sharp, [(0, 0), (3, 14)]),
    ] {
        let span = (W + filter.taps() - 1, H + filter.taps() - 1);
        let windows: Vec<Vec<u8>> = (0..2u32)
            .map(|k| {
                (0..span.0 * span.1)
                    .map(|i| ((i as u32 * (37 + 54 * k) + 11 * k) % 256) as u8)
                    .collect()
            })
            .collect();
        let view = |k: usize| PlaneView::new(&windows[k], span.0, span.0, span.1).unwrap();
        let mut preds = [vec![0i16; W * H], vec![0i16; W * H]];
        for (k, pred) in preds.iter_mut().enumerate() {
            dsp.predict_compound(filter, size, &view(k), fracs[k], pred, W);
        }
        let mut got = vec![0u8; W * H];
        dsp.average_compound_for(
            filter,
            size,
            (&preds[0], &preds[1]),
            W,
            &mut nc_common::PlaneViewMut::new(&mut got, W, W, H).unwrap(),
        );
        let mut want = vec![0u8; W * H];
        let mut want_view = nc_common::PlaneViewMut::new(&mut want, W, W, H).unwrap();
        let vp9 = match filter {
            crate::Filter::Vp9 => Some(crate::Vp9Filter::Regular),
            crate::Filter::Vp9Sharp => Some(crate::Vp9Filter::Sharp),
            _ => None,
        };
        if let Some(vp9) = vp9 {
            let predict = |k: usize| {
                let mut out = vec![0; W * H];
                dsp.vp9_convolve(vp9, &windows[k], span.0, fracs[k], (W, H), &mut out);
                out
            };
            for (out, (a, b)) in want.iter_mut().zip(predict(0).into_iter().zip(predict(1))) {
                *out = (u16::from(a) + u16::from(b)).div_ceil(2) as u8;
            }
        } else if filter == crate::Filter::Av1 {
            dsp.average_compound(size, (&preds[0], &preds[1]), W, &mut want_view);
        } else {
            dsp.hevc_predict_bi(
                filter,
                size,
                &view(1),
                fracs[1],
                (&preds[0], W),
                &mut want_view,
            );
        }
        assert_eq!(got, want, "{filter:?}");
    }
}

#[test]
fn prediction_buffers_reject_overflowing_final_rows() {
    let size = BlockSize::new(4, 4).unwrap();
    assert!(!super::sample_buffers_cover(
        crate::Filter::H264Chroma,
        size,
        (1, usize::MAX / 4),
        (0, 0),
        (16, 4)
    ));
    assert!(!super::sample_buffers_cover(
        crate::Filter::H264Chroma,
        size,
        (25, 5),
        (0, 0),
        (3, usize::MAX / 3)
    ));
    assert!(super::sample_buffers_cover(
        crate::Filter::H264Chroma,
        size,
        (25, 5),
        (0, 0),
        (16, 4)
    ));
    assert!(
        std::panic::catch_unwind(|| {
            super::check_covers_i16(size, 3, usize::MAX / 3, "compound");
        })
        .is_err()
    );
}

#[test]
#[should_panic(expected = "does not cover 16x16")]
fn av2_forward_rejects_overflowing_row_span() {
    super::Dsp::new().av2_forward(
        crate::txfm::av2::Av2TxSize::Tx16,
        &[0; 16 * 16],
        usize::MAX,
        &mut [0; 16 * 16],
    );
}

// Exercise only the checked resolver: invalid coordinates must never
// reach an unsafe filter, even when release arithmetic would wrap.
fn resolve_h264_edge(position: (usize, usize), vertical: bool) {
    let mut data = [0u8; 32 * 32];
    let view = nc_common::PlaneViewMut::new(&mut data, 32, 32, 32).unwrap();
    let _ = super::deblock_edge(&view, position, vertical, 4, 16, [1; 4], [1; 4], (20, 10));
}

#[test]
#[should_panic(expected = "deblocking edge reads outside the plane")]
fn h264_vertical_edge_rejects_overflowing_x() {
    resolve_h264_edge((usize::MAX - 1, 4), true);
}

#[test]
#[should_panic(expected = "deblocking edge reads outside the plane")]
fn h264_vertical_edge_rejects_overflowing_y() {
    resolve_h264_edge((4, usize::MAX - 7), true);
}

#[test]
#[should_panic(expected = "deblocking edge reads outside the plane")]
fn h264_horizontal_edge_rejects_overflowing_x() {
    resolve_h264_edge((usize::MAX - 7, 4), false);
}

#[test]
#[should_panic(expected = "deblocking edge reads outside the plane")]
fn h264_horizontal_edge_rejects_overflowing_y() {
    resolve_h264_edge((4, usize::MAX - 1), false);
}

#[test]
fn av2_edges_keep_the_sides_asked() {
    const SIDE: usize = 32;
    const EDGE: usize = 16;
    // A step across column EDGE with a gentle slope: filtered on both
    // sides.
    let source: Vec<u8> = (0..SIDE * SIDE)
        .map(|i| {
            let x = i % SIDE;
            (if x < EDGE { 60 } else { 90 } + x) as u8
        })
        .collect();
    let filter = crate::Av2EdgeFilter {
        length_neg: 8,
        length_pos: 8,
        q_threshold: 40,
        side_threshold: 40,
    };
    let dsp = Dsp::new();
    let run = |keep: Option<(bool, bool)>| {
        let mut data = source.clone();
        let mut view = nc_common::PlaneViewMut::new(&mut data, SIDE, SIDE, SIDE).unwrap();
        match keep {
            Some(keep) => {
                dsp.av2_deblock_edge_keeping(&mut view, (EDGE, 4), true, filter, keep);
            }
            None => dsp.av2_deblock_edge(&mut view, (EDGE, 4), true, filter),
        }
        data
    };
    let full = run(None);
    assert_ne!(full, source);
    assert_eq!(run(Some((false, false))), full);
    assert_eq!(run(Some((true, true))), source);
    let p_kept = run(Some((true, false)));
    let q_kept = run(Some((false, true)));
    for i in 0..SIDE * SIDE {
        let (p, q) = if i % SIDE < EDGE {
            (source[i], full[i])
        } else {
            (full[i], source[i])
        };
        assert_eq!((p_kept[i], q_kept[i]), (p, q), "sample {i}");
    }
}

#[test]
fn h264_edge_accepts_exact_footprint_boundaries() {
    resolve_h264_edge((4, 0), true);
    resolve_h264_edge((28, 16), true);
    resolve_h264_edge((0, 4), false);
    resolve_h264_edge((16, 28), false);
}

#[test]
fn best_isa_matches_scalar_on_a_simple_block() {
    let src: Vec<u8> = (0..64 * 64).map(|i| (i * 7 % 251) as u8).collect();
    let rf: Vec<u8> = (0..64 * 64).map(|i| (i * 13 % 241) as u8).collect();
    let s = PlaneView::new(&src, 64, 64, 64).unwrap();
    let r = PlaneView::new(&rf, 64, 64, 64).unwrap();
    let scalar = Dsp::with_isa(Isa::Scalar).unwrap();
    let best = Dsp::new();
    for size in BlockSize::all() {
        assert_eq!(
            best.sad(size, &s, &r),
            scalar.sad(size, &s, &r),
            "sad {size:?}"
        );
        assert_eq!(
            best.satd(size, &s, &r),
            scalar.satd(size, &s, &r),
            "satd {size:?}"
        );
    }
}

#[test]
fn prediction_variance_rejects_invalid_coordinates() {
    let reference_data = [0; 17 * 17];
    let source_data = [0; 8 * 8];
    let reference = PlaneView::new(&reference_data, 17, 17, 17).unwrap();
    let source = PlaneView::new(&source_data, 8, 8, 8).unwrap();
    let block = BlockSize::new(8, 8).unwrap();
    let dsp = Dsp::new();
    assert_eq!(
        dsp.prediction_variance(block, &reference, 8, 8, 0, 0, &source),
        crate::Variance::default()
    );
    for (x, y) in [(9, 0), (0, 9), (usize::MAX, 0), (0, usize::MAX)] {
        assert!(
            std::panic::catch_unwind(|| {
                dsp.prediction_variance(block, &reference, x, y, 0, 0, &source)
            })
            .is_err(),
            "accepted invalid prediction coordinates ({x}, {y})"
        );
    }
}

#[test]
fn variance_8x8_row_matches_per_block_variance() {
    let (stride, height) = (70, 9);
    let src: Vec<u8> = (0..stride * height).map(|i| (i * 7 % 251) as u8).collect();
    let pred: Vec<u8> = (0..stride * height).map(|i| (i * 13 % 241) as u8).collect();
    let block = BlockSize::new(8, 8).unwrap();
    let dsp = Dsp::new();
    for blocks in [1, 2, 4, 8] {
        let width = 8 * blocks;
        let s = PlaneView::new(&src[1..], stride, width, 8).unwrap();
        let p = PlaneView::new(&pred[3..], stride, width, 8).unwrap();
        let mut row = vec![crate::Variance::default(); blocks];
        dsp.variance_8x8_row(&s, &p, &mut row);
        for (i, stats) in row.iter().enumerate() {
            let s8 = s.sub_view(8 * i, 0, 8, 8).unwrap();
            let p8 = p.sub_view(8 * i, 0, 8, 8).unwrap();
            assert_eq!(
                *stats,
                dsp.variance(block, &s8, &p8),
                "{blocks} blocks, {i}"
            );
        }
    }
}

#[test]
#[should_panic(expected = "smaller than")]
fn undersized_view_panics() {
    let data = [0u8; 16];
    let v = PlaneView::new(&data, 4, 4, 4).unwrap();
    let _ = Dsp::new().sad(BlockSize::new(8, 8).unwrap(), &v, &v);
}

/// The best of a scanned region is what a raster scan of every candidate
/// with a strict `<` finds, from no start or from a candidate already
/// measured, on every ISA (a periodic reference makes ties common).
#[test]
fn scan_best_matches_a_raster_scan() {
    const COLUMNS: usize = 16;
    const ROWS: usize = 9;
    let (width, height) = (16 + COLUMNS - 1, 16 + ROWS - 1);
    let src: Vec<u8> = (0..16 * 16).map(|i| (i * 7 % 251) as u8).collect();
    let source = PlaneView::new(&src, 16, 16, 16).unwrap();
    for period in [3, 4, 251] {
        let rf: Vec<u8> = (0..width * height)
            .map(|i| ((i % width % period) * 29 + (i / width % period) * 31) as u8)
            .collect();
        let reference = PlaneView::new(&rf, width, width, height).unwrap();
        for dsp in Isa::ALL.into_iter().filter_map(Dsp::with_isa) {
            let mut sads = [[0u32; COLUMNS]; ROWS];
            for (row, out) in sads.iter_mut().enumerate() {
                dsp.sad_scan_16x16_even_rows_at(&source, &reference, (0, row), out);
            }
            let raster = |start: super::ScanBest| {
                let mut best = start;
                for (row, out) in sads.iter().enumerate() {
                    for (column, &sad) in out.iter().enumerate() {
                        if (sad, row, column) < (best.sad, best.row, best.column) {
                            best = super::ScanBest { sad, column, row };
                        }
                    }
                }
                best
            };
            let starts = [
                super::ScanBest::NONE,
                super::ScanBest {
                    sad: sads[4][8],
                    column: 8,
                    row: 4,
                },
            ];
            for start in starts {
                let mut out = [0u32; COLUMNS];
                let (best, _) =
                    dsp.sad_scan_best_16x16_at(&source, &reference, (0, 0), &mut out, ROWS, start);
                assert_eq!(best, raster(start), "period {period}, {start:?}");
            }
        }
    }
}

/// The scan validator never forms a sum that could wrap: overflowing
/// counts and positions are refused, a window one row or one column past
/// the plane is refused, and one ending exactly at both edges is accepted.
#[test]
fn scan_fits_checks_every_candidate_without_wrapping() {
    use super::metrics::scan_fits;
    let (width, height) = (40, 30);
    // The last of 25 x 15 candidates at (0, 0) ends at both edges.
    assert!(scan_fits((width, height), (0, 0), 25, 15));
    assert!(scan_fits((width, height), (4, 2), 21, 13));
    assert!(
        !scan_fits((width, height), (0, 0), 25, 16),
        "one row past the bottom"
    );
    assert!(
        !scan_fits((width, height), (0, 0), 26, 15),
        "one column past the right"
    );
    assert!(
        !scan_fits((width, height), (0, 15), 1, 1),
        "first candidate overhangs"
    );
    for (columns, rows) in [(usize::MAX, 1), (1, usize::MAX), (usize::MAX, usize::MAX)] {
        assert!(!scan_fits((width, height), (0, 0), columns, rows));
    }
    assert!(!scan_fits((width, height), (usize::MAX, 0), 1, 1));
    assert!(!scan_fits((width, height), (0, usize::MAX), 1, 1));
    assert!(!scan_fits(
        (usize::MAX, usize::MAX),
        (usize::MAX - 15, 1),
        2,
        1
    ));
}

/// A scan of no rows or no columns reads nothing (not even the views'
/// extents) and returns its start.
#[test]
fn scan_best_of_nothing_returns_its_start() {
    let samples = [0u8; 16 * 16];
    let block = PlaneView::new(&samples, 16, 16, 16).unwrap();
    let tiny = PlaneView::new(&samples[..1], 1, 1, 1).unwrap();
    let dsp = Dsp::new();
    let start = super::ScanBest {
        sad: 7,
        column: 1,
        row: 2,
    };
    let mut out = [0u32; 4];
    assert_eq!(
        dsp.sad_scan_best_16x16_at(&block, &tiny, (9, 9), &mut out, 0, start),
        (start, 0)
    );
    assert_eq!(
        dsp.sad_scan_best_16x16_at(&block, &tiny, (9, 9), &mut [], 3, start),
        (start, 0)
    );
}

/// A seed with SAD zero stops the scan after its own row: later rows can
/// only tie, and a tie there loses.
#[test]
fn scan_best_stops_after_a_zero_seed_row() {
    const COLUMNS: usize = 16;
    const ROWS: usize = 9;
    let (width, height) = (16 + COLUMNS - 1, 16 + ROWS - 1);
    let (column, row) = (5, 3);
    let mut rf: Vec<u8> = (0..width * height).map(|i| (i * 37 % 253) as u8).collect();
    let src: Vec<u8> = (0..16 * 16).map(|i| (i * 11 % 241) as u8).collect();
    for y in 0..16 {
        let at = (row + y) * width + column;
        rf[at..at + 16].copy_from_slice(&src[y * 16..y * 16 + 16]);
    }
    let source = PlaneView::new(&src, 16, 16, 16).unwrap();
    let reference = PlaneView::new(&rf, width, width, height).unwrap();
    let seed = super::ScanBest {
        sad: 0,
        column,
        row,
    };
    for dsp in Isa::ALL.into_iter().filter_map(Dsp::with_isa) {
        let mut out = [0u32; COLUMNS];
        let (best, scanned) =
            dsp.sad_scan_best_16x16_at(&source, &reference, (0, 0), &mut out, ROWS, seed);
        assert_eq!((best, scanned), (seed, row + 1));
    }
}

/// A row count past the plane is refused before any kernel runs, however
/// large (the extent is never formed, so it cannot wrap into range).
#[test]
#[should_panic(expected = "leaves the")]
fn scan_best_refuses_rows_past_the_plane() {
    let samples = [0u8; 32 * 32];
    let view = PlaneView::new(&samples, 32, 32, 32).unwrap();
    let mut out = [0u32; 4];
    Dsp::new().sad_scan_best_16x16_at(
        &view,
        &view,
        (0, 0),
        &mut out,
        usize::MAX,
        super::ScanBest::NONE,
    );
}
