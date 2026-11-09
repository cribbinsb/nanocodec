//! H.266 §8.8 deblocking control through the shared engine's frame-filter hook.
//! Threshold tables/strength rules checked against `VVenC` (BSD-3-Clause-Clear;
//! `THIRD_PARTY.md`). Pixel arithmetic lives in `nc-dsp`.
use crate::headers::CTU_SIZE;
use crate::motion::MotionGrid;
use nc_common::{Picture, PlaneIndex};

/// §8.8.3 (maxFilterLengthP/Q): a side of at least 32 luma samples uses the long (7-sample) filter,
/// except the P side at a horizontal CTU boundary (line-buffer limit).
const LARGE_BLOCK: usize = 32;
const LONG_REACH: usize = 7;
/// Edge segment length: luma decisions are made per 4 lines (§8.8.3).
const SEGMENT: usize = 4;
/// Smallest CU side (the minimum quadtree node).
const MIN_CU: usize = 8;
const SHORT_REACH: usize = 3;
const TC: [i32; 66] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 4, 4, 4, 4, 5, 5, 5, 5, 7, 7, 8, 9,
    10, 10, 11, 13, 14, 15, 17, 19, 21, 24, 25, 29, 33, 36, 41, 45, 51, 57, 64, 71, 80, 89, 100,
    112, 125, 141, 157, 177, 198, 222, 250, 280, 314, 352, 395,
];
const BETA: [i32; 64] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
    20, 22, 24, 26, 28, 30, 32, 34, 36, 38, 40, 42, 44, 46, 48, 50, 52, 54, 56, 58, 60, 62, 64, 66,
    68, 70, 72, 74, 76, 78, 80, 82, 84, 86, 88,
];

/// Deblock `picture`. `qp` holds the luma QP and the chroma QP (§8.8.3.6.5:
/// with one slice QP both sides of every chroma edge share the mapped chroma
/// QP, which therefore indexes the chroma thresholds).
pub(crate) fn apply(dsp: &nc_dsp::Dsp, picture: &mut Picture, grid: &MotionGrid, qp: [u32; 2]) {
    for horizontal in [false, true] {
        // Edges lie on CU (= TU) boundaries, and CUs are at least 8x8, so
        // only every second 4-sample column (vertical edges) or row
        // (horizontal edges) can hold one. Along each line of positions the
        // walk jumps from one coded block to the next: a vertical edge is a
        // block's left side, a horizontal one its top side, so the positions
        // inside a block are never visited.
        // Lines go in pairs of segments: both halves of an 8-line run lie
        // between the same two coded blocks.
        for y in (0..picture.height()).step_by(MIN_CU) {
            let mut x = 0;
            while x < picture.width() {
                let Some(side) = grid.block_side(x, y) else {
                    x += MIN_CU;
                    continue;
                };
                let block_end = x - x % side + side;
                let segments = if !horizontal {
                    x..x + 1
                } else if y.is_multiple_of(side) {
                    x..block_end.min(picture.width())
                } else {
                    x..x
                };
                for x in segments.step_by(MIN_CU) {
                    edge(dsp, picture, grid, qp, (x, y), horizontal);
                }
                x = block_end;
            }
        }
    }
}

/// Filter the planes across the 8 luma lines (two segments) from `(x, y)`
/// and their chroma counterparts, when a coded block edge with non-zero
/// strength lies there.
fn edge(
    dsp: &nc_dsp::Dsp,
    picture: &mut Picture,
    grid: &MotionGrid,
    qp: [u32; 2],
    (x, y): (usize, usize),
    horizontal: bool,
) {
    let Some((sizes, strength)) = grid.deblocking_edge(x, y, horizontal) else {
        return;
    };
    let boundary = horizontal && y.is_multiple_of(CTU_SIZE);
    for plane in PlaneIndex::ALL {
        let bs = strength[plane as usize];
        if bs == 0 {
            continue;
        }
        let qp = qp[usize::from(plane != PlaneIndex::Y)] as usize;
        let tc = (TC[qp + 2 * (usize::from(bs) - 1)] + 2) >> 2;
        let beta = BETA[qp];
        if plane == PlaneIndex::Y {
            let lengths = [
                if sizes[0] >= LARGE_BLOCK && !boundary {
                    LONG_REACH
                } else {
                    SHORT_REACH
                },
                if sizes[1] >= LARGE_BLOCK {
                    LONG_REACH
                } else {
                    SHORT_REACH
                },
            ];
            let mut view = picture.plane_mut(plane).view_mut();
            dsp.vvc_deblock_luma_edge(&mut view, (x, y), !horizontal, beta, tc, lengths);
        } else {
            let perp = if horizontal { y } else { x };
            let large = sizes.iter().all(|&s| s >= 16);
            if !perp.is_multiple_of(16) || (bs == 1 && !large) {
                continue;
            }
            for segment in [0, SEGMENT] {
                let (x, y) = if horizontal {
                    (x / 2 + segment / 2, y / 2)
                } else {
                    (x / 2, y / 2 + segment / 2)
                };
                let mut samples = gather::<2, 8>(picture, plane, x, y, horizontal);
                dsp.vvc_deblock_chroma(&mut samples, beta, tc, large, boundary);
                store(picture, plane, x, y, horizontal, &samples);
            }
        }
    }
}

/// The `L` lines of `W` samples across the edge at `(x, y)`, line by line.
/// Each picture row is fetched once (a horizontal edge's lines are columns).
fn gather<const L: usize, const W: usize>(
    picture: &Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    horizontal: bool,
) -> [[u8; W]; L] {
    let view = picture.plane(plane).view();
    let mut samples = [[0; W]; L];
    if horizontal {
        for i in 0..W {
            let row = &view.row(y + i - W / 2)[x..x + L];
            for (line, &value) in samples.iter_mut().zip(row) {
                line[i] = value;
            }
        }
    } else {
        for (line, samples) in samples.iter_mut().enumerate() {
            samples.copy_from_slice(&view.row(y + line)[x - W / 2..x + W / 2]);
        }
    }
    samples
}

/// Write back what [`gather`] read.
fn store<const L: usize, const W: usize>(
    picture: &mut Picture,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    horizontal: bool,
    samples: &[[u8; W]; L],
) {
    let mut view = picture.plane_mut(plane).view_mut();
    if horizontal {
        for i in 0..W {
            let row = &mut view.row_mut(y + i - W / 2)[x..x + L];
            for (value, line) in row.iter_mut().zip(samples) {
                *value = line[i];
            }
        }
    } else {
        for (line, samples) in samples.iter().enumerate() {
            view.row_mut(y + line)[x - W / 2..x + W / 2].copy_from_slice(samples);
        }
    }
}
