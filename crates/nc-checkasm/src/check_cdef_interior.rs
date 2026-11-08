//! Exhaustive strength/direction checks on minimum-size interior CDEF windows.
//! Odd strides, byte offsets and exact final-row lengths exercise short row
//! loads; full-buffer comparisons also protect padding and untouched pixels.

use nc_common::{PlaneView, PlaneViewMut};
use nc_dsp::{CDEF_PADDING, CdefSource, Dsp};

use crate::check::CheckReport;
use crate::check_codec::record;

const GUARD: u8 = 0xA5;
const PATTERNS: usize = 6;
const DAMPING: [u8; 4] = [0, 2, 4, 8];

pub(crate) fn check(candidate: &Dsp, reference: &Dsp, report: &mut CheckReport) {
    for side in [4, 8] {
        let extent = side + 2 * CDEF_PADDING;
        for extra_stride in [0, 3] {
            let stride = extent + extra_stride;
            let len = (extent - 1) * stride + extent;
            for pattern in 0..PATTERNS {
                let mut input = vec![GUARD; len + 2];
                for row in 0..extent {
                    for col in 0..extent {
                        input[1 + row * stride + col] = pixel(row, col, pattern);
                    }
                }
                let src = PlaneView::new(&input[1..=len], stride, extent, extent).expect("source");
                let mut padded = CdefSource::new();
                padded.fill_from(&src);
                for primary in 0..=15 {
                    for secondary in [0, 1, 2, 4] {
                        for direction in 0..8 {
                            for damping in DAMPING {
                                let mut actual = vec![GUARD; len + 2];
                                let mut expected = actual.clone();
                                let at = (CDEF_PADDING, CDEF_PADDING);
                                let strengths = (primary, secondary);
                                let mut dst =
                                    PlaneViewMut::new(&mut actual[1..=len], stride, extent, extent)
                                        .expect("output");
                                candidate.cdef_filter_interior(
                                    side, &src, at, strengths, direction, damping, &mut dst,
                                );
                                let mut dst = PlaneViewMut::new(
                                    &mut expected[1..=len],
                                    stride,
                                    extent,
                                    extent,
                                )
                                .expect("oracle");
                                reference.cdef_filter(
                                    side, &padded, at, strengths, direction, damping, &mut dst,
                                );
                                record(report, candidate.isa(), actual == expected, || {
                                    format!(
                                        "cdef interior exact window {side} stride {stride} pattern {pattern} pri {primary} sec {secondary} dir {direction} damping {damping}"
                                    )
                                });
                            }
                        }
                    }
                }
            }
        }
    }
}

fn pixel(row: usize, col: usize, pattern: usize) -> u8 {
    match pattern {
        0 => (row * 137 + col * 71 + row * col * 17) as u8,
        1 => 120 + ((row * 7 + col * 11) % 16) as u8,
        2 => {
            if (row + col).is_multiple_of(2) {
                0
            } else {
                255
            }
        }
        3 => 255,
        4 => 0,
        _ => {
            let near_edge = ((row + 3 * col) % 16) as u8;
            if col.is_multiple_of(2) {
                near_edge
            } else {
                255 - near_edge
            }
        }
    }
}
