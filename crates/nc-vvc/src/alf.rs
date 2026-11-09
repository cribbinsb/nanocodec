//! H.266 §8.8.5 adaptive loop filter (ALF), luma, with the 16 fixed filter
//! sets (no adaptation parameter sets): each 4x4 block is classified by its
//! local Laplacian activity and direction (§8.8.5.3) into one of 25 classes
//! and filtered with a 7x7 diamond (12 symmetric taps, §8.8.5.2) from its
//! CTB's fixed set, transposed by the block's direction. Every CTB chooses a
//! set or none. At the ALF virtual boundary four luma rows above each CTU
//! row's bottom, rows across it are not read (symmetric padding).
//!
//! Tables and arithmetic follow `VVenC` `AdaptiveLoopFilter` (BSD-3-Clause-Clear;
//! `THIRD_PARTY.md`).
use crate::{coeff::Bins, contexts::Contexts};
use nc_common::{Picture, PlaneIndex, PlaneView, decode::Result};

/// Fixed filter sets a CTB may choose (`alf_luma_fixed_filter_idx`, 4 bypass bits).
pub(crate) const FIXED_SETS: usize = 16;
const FIXED_SET_BITS: u32 = 4;
const FIXED_FILTER_COUNT: usize = 64;
/// Luma classes: 5 activities times 5 direction classes.
const CLASSES: usize = 25;
/// Taps of the 7x7 diamond besides the centre, each applied to a symmetric pair.
const TAPS: usize = 12;
/// Classification and filter-switching block side.
const BLOCK: usize = 4;
/// The virtual boundary lies this many luma rows above each CTU row's bottom.
const VIRTUAL_BOUNDARY_ABOVE: usize = 4;
/// Coefficient precision (`AlfNumBits` 8, sum scaled by 2^7) and, on the two
/// rows next to the virtual boundary, three more bits of attenuation.
const SHIFT: u32 = 7;
const BOUNDARY_SHIFT: u32 = 10;
/// Activity quantisation (§8.8.5.3: `ac`), 8-bit `BitDepth + 4` shift.
const ACTIVITY_SHIFT: u32 = 12;
const ACTIVITY_SCALE: i32 = 64;
const BOUNDARY_ACTIVITY_SCALE: i32 = 96;
const MAX_ACTIVITY: i32 = 15;
const ACTIVITY_CLASS: [u8; 16] = [0, 1, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 4];

/// (dx, dy) of each tap's first sample; the second is its mirror.
const TAP_OFFSETS: [(isize, isize); TAPS] = [
    (0, 3),
    (1, 2),
    (0, 2),
    (-1, 2),
    (2, 1),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-2, 1),
    (3, 0),
    (2, 0),
    (1, 0),
];
/// Coefficient order of the transposed filters (transpose index 1..3).
const TRANSPOSES: [[usize; TAPS]; 4] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
    [9, 4, 10, 8, 1, 5, 11, 7, 3, 0, 2, 6],
    [0, 3, 2, 1, 8, 7, 6, 5, 4, 9, 10, 11],
    [9, 8, 10, 4, 3, 7, 11, 5, 1, 0, 2, 6],
];

#[rustfmt::skip]
const FIXED_FILTERS: [[i8; TAPS]; FIXED_FILTER_COUNT] = [
    [0, 0, 2, -3, 1, -4, 1, 7, -1, 1, -1, 5],
    [0, 0, 0, 0, 0, -1, 0, 1, 0, 0, -1, 2],
    [0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, -1, 1],
    [2, 2, -7, -3, 0, -5, 13, 22, 12, -3, -3, 17],
    [-1, 0, 6, -8, 1, -5, 1, 23, 0, 2, -5, 10],
    [0, 0, -1, -1, 0, -1, 2, 1, 0, 0, -1, 4],
    [0, 0, 3, -11, 1, 0, -1, 35, 5, 2, -9, 9],
    [0, 0, 8, -8, -2, -7, 4, 4, 2, 1, -1, 25],
    [0, 0, 1, -1, 0, -3, 1, 3, -1, 1, -1, 3],
    [0, 0, 3, -3, 0, -6, 5, -1, 2, 1, -4, 21],
    [-7, 1, 5, 4, -3, 5, 11, 13, 12, -8, 11, 12],
    [-5, -3, 6, -2, -3, 8, 14, 15, 2, -7, 11, 16],
    [2, -1, -6, -5, -2, -2, 20, 14, -4, 0, -3, 25],
    [3, 1, -8, -4, 0, -8, 22, 5, -3, 2, -10, 29],
    [2, 1, -7, -1, 2, -11, 23, -5, 0, 2, -10, 29],
    [-6, -3, 8, 9, -4, 8, 9, 7, 14, -2, 8, 9],
    [2, 1, -4, -7, 0, -8, 17, 22, 1, -1, -4, 23],
    [3, 0, -5, -7, 0, -7, 15, 18, -5, 0, -5, 27],
    [2, 0, 0, -7, 1, -10, 13, 13, -4, 2, -7, 24],
    [3, 3, -13, 4, -2, -5, 9, 21, 25, -2, -3, 12],
    [-5, -2, 7, -3, -7, 9, 8, 9, 16, -2, 15, 12],
    [0, -1, 0, -7, -5, 4, 11, 11, 8, -6, 12, 21],
    [3, -2, -3, -8, -4, -1, 16, 15, -2, -3, 3, 26],
    [2, 1, -5, -4, -1, -8, 16, 4, -2, 1, -7, 33],
    [2, 1, -4, -2, 1, -10, 17, -2, 0, 2, -11, 33],
    [1, -2, 7, -15, -16, 10, 8, 8, 20, 11, 14, 11],
    [2, 2, 3, -13, -13, 4, 8, 12, 2, -3, 16, 24],
    [1, 4, 0, -7, -8, -4, 9, 9, -2, -2, 8, 29],
    [1, 1, 2, -4, -1, -6, 6, 3, -1, -1, -3, 30],
    [-7, 3, 2, 10, -2, 3, 7, 11, 19, -7, 8, 10],
    [0, -2, -5, -3, -2, 4, 20, 15, -1, -3, -1, 22],
    [3, -1, -8, -4, -1, -4, 22, 8, -4, 2, -8, 28],
    [0, 3, -14, 3, 0, 1, 19, 17, 8, -3, -7, 20],
    [0, 2, -1, -8, 3, -6, 5, 21, 1, 1, -9, 13],
    [-4, -2, 8, 20, -2, 2, 3, 5, 21, 4, 6, 1],
    [2, -2, -3, -9, -4, 2, 14, 16, 3, -6, 8, 24],
    [2, 1, 5, -16, -7, 2, 3, 11, 15, -3, 11, 22],
    [1, 2, 3, -11, -2, -5, 4, 8, 9, -3, -2, 26],
    [0, -1, 10, -9, -1, -8, 2, 3, 4, 0, 0, 29],
    [1, 2, 0, -5, 1, -9, 9, 3, 0, 1, -7, 20],
    [-2, 8, -6, -4, 3, -9, -8, 45, 14, 2, -13, 7],
    [1, -1, 16, -19, -8, -4, -3, 2, 19, 0, 4, 30],
    [1, 1, -3, 0, 2, -11, 15, -5, 1, 2, -9, 24],
    [0, 1, -2, 0, 1, -4, 4, 0, 0, 1, -4, 7],
    [0, 1, 2, -5, 1, -6, 4, 10, -2, 1, -4, 10],
    [3, 0, -3, -6, -2, -6, 14, 8, -1, -1, -3, 31],
    [0, 1, 0, -2, 1, -6, 5, 1, 0, 1, -5, 13],
    [3, 1, 9, -19, -21, 9, 7, 6, 13, 5, 15, 21],
    [2, 4, 3, -12, -13, 1, 7, 8, 3, 0, 12, 26],
    [3, 1, -8, -2, 0, -6, 18, 2, -2, 3, -10, 23],
    [1, 1, -4, -1, 1, -5, 8, 1, -1, 2, -5, 10],
    [0, 1, -1, 0, 0, -2, 2, 0, 0, 1, -2, 3],
    [1, 1, -2, -7, 1, -7, 14, 18, 0, 0, -7, 21],
    [0, 1, 0, -2, 0, -7, 8, 1, -2, 0, -3, 24],
    [0, 1, 1, -2, 2, -10, 10, 0, -2, 1, -7, 23],
    [0, 2, 2, -11, 2, -4, -3, 39, 7, 1, -10, 9],
    [1, 0, 13, -16, -5, -6, -1, 8, 6, 0, 6, 29],
    [1, 3, 1, -6, -4, -7, 9, 6, -3, -2, 3, 33],
    [4, 0, -17, -1, -1, 5, 26, 8, -2, 3, -15, 30],
    [0, 1, -2, 0, 2, -8, 12, -6, 1, 1, -6, 16],
    [0, 0, 0, -1, 1, -4, 4, 0, 0, 0, -3, 11],
    [0, 1, 2, -8, 2, -6, 5, 15, 0, 2, -7, 9],
    [1, -1, 12, -15, -7, -2, 3, 6, 6, -1, 7, 30],
];
#[rustfmt::skip]
const CLASS_TO_FILTER: [[u8; CLASSES]; FIXED_SETS] = [
    [8, 2, 2, 2, 3, 4, 53, 9, 9, 52, 4, 4, 5, 9, 2, 8, 10, 9, 1, 3, 39, 39, 10, 9, 52],
    [11, 12, 13, 14, 15, 30, 11, 17, 18, 19, 16, 20, 20, 4, 53, 21, 22, 23, 14, 25, 26, 26, 27, 28, 10],
    [16, 12, 31, 32, 14, 16, 30, 33, 53, 34, 35, 16, 20, 4, 7, 16, 21, 36, 18, 19, 21, 26, 37, 38, 39],
    [35, 11, 13, 14, 43, 35, 16, 4, 34, 62, 35, 35, 30, 56, 7, 35, 21, 38, 24, 40, 16, 21, 48, 57, 39],
    [11, 31, 32, 43, 44, 16, 4, 17, 34, 45, 30, 20, 20, 7, 5, 21, 22, 46, 40, 47, 26, 48, 63, 58, 10],
    [12, 13, 50, 51, 52, 11, 17, 53, 45, 9, 30, 4, 53, 19, 0, 22, 23, 25, 43, 44, 37, 27, 28, 10, 55],
    [30, 33, 62, 51, 44, 20, 41, 56, 34, 45, 20, 41, 41, 56, 5, 30, 56, 38, 40, 47, 11, 37, 42, 57, 8],
    [35, 11, 23, 32, 14, 35, 20, 4, 17, 18, 21, 20, 20, 20, 4, 16, 21, 36, 46, 25, 41, 26, 48, 49, 58],
    [12, 31, 59, 59, 3, 33, 33, 59, 59, 52, 4, 33, 17, 59, 55, 22, 36, 59, 59, 60, 22, 36, 59, 25, 55],
    [31, 25, 15, 60, 60, 22, 17, 19, 55, 55, 20, 20, 53, 19, 55, 22, 46, 25, 43, 60, 37, 28, 10, 55, 52],
    [12, 31, 32, 50, 51, 11, 33, 53, 19, 45, 16, 4, 4, 53, 5, 22, 36, 18, 25, 43, 26, 27, 27, 28, 10],
    [5, 2, 44, 52, 3, 4, 53, 45, 9, 3, 4, 56, 5, 0, 2, 5, 10, 47, 52, 3, 63, 39, 10, 9, 52],
    [12, 34, 44, 44, 3, 56, 56, 62, 45, 9, 56, 56, 7, 5, 0, 22, 38, 40, 47, 52, 48, 57, 39, 10, 9],
    [35, 11, 23, 14, 51, 35, 20, 41, 56, 62, 16, 20, 41, 56, 7, 16, 21, 38, 24, 40, 26, 26, 42, 57, 39],
    [33, 34, 51, 51, 52, 41, 41, 34, 62, 0, 41, 41, 56, 7, 5, 56, 38, 38, 40, 44, 37, 42, 57, 39, 10],
    [16, 31, 32, 15, 60, 30, 4, 17, 19, 25, 22, 20, 4, 53, 19, 21, 22, 46, 25, 55, 26, 48, 63, 58, 55],
];
/// The transpose index of a block by its main and secondary directions.
const TRANSPOSE: [u8; 8] = [0, 1, 0, 2, 2, 3, 1, 3];

/// One CTB's luma ALF: off, or a fixed filter set.
pub(crate) type CtbAlf = Option<u8>;

/// A 4x4 block's class (0..25) and transpose index (0..4).
#[derive(Debug, Clone, Copy, Default)]
struct Class {
    index: u8,
    transpose: u8,
}

/// Samples beyond each picture edge that classification (three before a
/// block, six after) and the filter (three) read, replicated from the edge
/// (§8.8.5.2 clamps sample positions to the picture).
const PAD: usize = 8;
/// Sampling steps (rows, columns) of the encoder's filter statistics.
const STATS_ROW_STEP: usize = 2;
const STATS_COLUMN_STEP: usize = 4;

/// The deblocked, SAO-filtered luma of a picture, edge-padded, and the
/// class of each of its 4x4 blocks: what filtering and the encoder's
/// decision read.
pub(crate) struct Analysis {
    width: usize,
    height: usize,
    stride: usize,
    samples: Vec<u8>,
    ctu: usize,
    block_columns: usize,
    classes: Vec<Class>,
}

impl Analysis {
    /// Analyse the luma of `picture` (`ctu`-sample CTUs).
    pub(crate) fn new(picture: &Picture, ctu: usize) -> Self {
        let view = picture.plane(PlaneIndex::Y).view();
        let (width, height) = (view.width(), view.height());
        let stride = width + 2 * PAD;
        let mut samples = vec![0; stride * (height + 2 * PAD)];
        for (y, row) in samples.chunks_exact_mut(stride).enumerate() {
            let source = view.row(y.saturating_sub(PAD).min(height - 1));
            row[PAD..PAD + width].copy_from_slice(source);
            let (first, last) = (source[0], source[width - 1]);
            row[..PAD].fill(first);
            row[PAD + width..].fill(last);
        }
        let block_columns = width.div_ceil(BLOCK);
        let mut analysis = Self {
            width,
            height,
            stride,
            samples,
            ctu,
            block_columns,
            classes: Vec::new(),
        };
        analysis.classes = analysis.classify_all();
        analysis
    }

    /// Padded row `y`, starting [`PAD`] samples left of the picture.
    fn row(&self, y: isize) -> &[u8] {
        let start = (y + PAD as isize) as usize * self.stride;
        &self.samples[start..start + self.stride]
    }

    /// The row position within its CTU row relative to the virtual boundary.
    fn boundary_row(&self, y: usize) -> isize {
        (y % self.ctu) as isize - (self.ctu - VIRTUAL_BOUNDARY_ABOVE) as isize
    }

    /// Laplacians (vertical, horizontal, two diagonals) at (`x`, `y`) and
    /// (`x + 1`, `y + 1`), the subsampled pair of §8.8.5.3, for every grid
    /// point `x = 2i − 2` of row `y`; rows across the virtual boundary are
    /// replaced by the nearest on the row's side.
    fn laplacian_row(&self, y: isize, out: &mut [[i32; 4]]) {
        let boundary = if y > 0 {
            self.boundary_row(y as usize)
        } else {
            isize::MIN
        };
        let row = |dy: isize| {
            self.row(match (boundary, dy) {
                (-2, 2) => y + 1,
                (0, -1) => y,
                _ => y + dy,
            })
        };
        let rows = [row(-1), row(0), row(1), row(2)];
        for (i, out) in out.iter_mut().enumerate() {
            // Columns x − 1 .. x + 2 of the four rows (x = 2i − 2, padded).
            let px = 2 * i + PAD - 2;
            let [up, centre, down, down2]: [&[u8; 4]; 4] =
                rows.map(|r| r[px - 1..px + 3].try_into().expect("four samples"));
            let at = |r: &[u8; 4], dx: usize| i32::from(r[dx]);
            // The pair's two centres (offsets 1 and 2 of the windows), doubled.
            let first = 2 * at(centre, 1);
            let second = 2 * at(down, 2);
            *out = [
                (first - at(up, 1) - at(down, 1)).abs()
                    + (second - at(centre, 2) - at(down2, 2)).abs(),
                (first - at(centre, 2) - at(centre, 0)).abs()
                    + (second - at(down, 3) - at(down, 1)).abs(),
                (first - at(up, 0) - at(down, 2)).abs()
                    + (second - at(centre, 1) - at(down2, 3)).abs(),
                (first - at(down, 0) - at(up, 2)).abs()
                    + (second - at(down2, 1) - at(centre, 3)).abs(),
            ];
        }
    }

    /// Every block's class, from the Laplacians on the 2x2 grid computed
    /// once: point (i, j) is at (2i − 2, 2j − 2), and the block at (x, y)
    /// sums the 4x4 points from (x/2, y/2).
    fn classify_all(&self) -> Vec<Class> {
        let (grid_width, grid_height) = (self.width / 2 + 2, self.height / 2 + 2);
        let mut grid = vec![[0; 4]; grid_width * grid_height];
        for (j, row) in grid.chunks_exact_mut(grid_width).enumerate() {
            self.laplacian_row(2 * j as isize - 2, row);
        }
        let block_rows = self.height.div_ceil(BLOCK);
        let mut classes = Vec::with_capacity(block_rows * self.block_columns);
        for by in 0..block_rows {
            let y = by * BLOCK;
            // Laplacian rows y − 2 .. y + 4; next to the virtual boundary
            // the three on the block's side.
            let rows = match self.boundary_row(y) {
                -4 => 0..3,
                0 => 1..4,
                _ => 0..4,
            };
            for bx in 0..self.block_columns {
                let mut sums = [0; 4];
                for j in rows.clone() {
                    let start = (y / 2 + j) * grid_width + bx * BLOCK / 2;
                    for point in &grid[start..start + 4] {
                        for (sum, l) in sums.iter_mut().zip(point) {
                            *sum += l;
                        }
                    }
                }
                classes.push(classify(sums, rows.len() == 3));
            }
        }
        classes
    }
}

/// A block's class from its Laplacian sums (vertical, horizontal, two
/// diagonals); `boundary`: three Laplacian rows next to the virtual boundary.
fn classify(sums: [i32; 4], boundary: bool) -> Class {
    let [vertical, horizontal, diagonal0, diagonal1] = sums;
    let scale = if boundary {
        BOUNDARY_ACTIVITY_SCALE
    } else {
        ACTIVITY_SCALE
    };
    let activity = (((vertical + horizontal) * scale) >> ACTIVITY_SHIFT).clamp(0, MAX_ACTIVITY);
    let mut index = ACTIVITY_CLASS[activity as usize];
    let (hv1, hv0, hv_direction) = if vertical > horizontal {
        (vertical, horizontal, 1)
    } else {
        (horizontal, vertical, 3)
    };
    let (d1, d0, d_direction) = if diagonal0 > diagonal1 {
        (diagonal0, diagonal1, 0)
    } else {
        (diagonal1, diagonal0, 2)
    };
    let diagonal_wins = d1 as u32 * hv0 as u32 > hv1 as u32 * d0 as u32;
    let (strong, weak, main, secondary) = if diagonal_wins {
        (d1, d0, d_direction, hv_direction)
    } else {
        (hv1, hv0, hv_direction, d_direction)
    };
    let strength = if strong * 2 > 9 * weak {
        2
    } else {
        u8::from(strong > 2 * weak)
    };
    if strength > 0 {
        index += (((main & 1) << 1) + strength) * 5;
    }
    Class {
        index,
        transpose: TRANSPOSE[usize::from(main * 2 + (secondary >> 1))],
    }
}

impl Analysis {
    fn class(&self, x: usize, y: usize) -> Class {
        self.classes[y / BLOCK * self.block_columns + x / BLOCK]
    }

    /// How far row `y`'s taps may reach vertically: rows across the virtual
    /// boundary are not read (a tap's pair is mirrored at the nearer edge).
    fn reach(&self, y: usize) -> isize {
        match self.boundary_row(y) {
            b @ -4..=-1 => -b - 1,
            b @ 0..=3 => b,
            _ => 3,
        }
    }

    /// The tap rows of row `y` (for dy -3..=3) and its rounding shift.
    fn tap_rows(&self, y: usize) -> ([&[u8]; 7], u32) {
        let reach = self.reach(y);
        let rows =
            std::array::from_fn(|i| self.row(y as isize + (i as isize - 3).clamp(-reach, reach)));
        (rows, if reach == 0 { BOUNDARY_SHIFT } else { SHIFT })
    }

    /// The symmetric tap sums (each pair minus twice the centre) at padded
    /// column `px` of tap rows `rows`, in canonical tap order.
    fn tap_sums(rows: &[&[u8]; 7], px: usize) -> [i32; TAPS] {
        // Seven-sample windows: one bounds check per row, constant indices after.
        let windows: [&[u8; 7]; 7] =
            std::array::from_fn(|i| rows[i][px - 3..px + 4].try_into().expect("seven samples"));
        let centre = i32::from(windows[3][3]);
        TAP_OFFSETS.map(|(dx, dy)| {
            let a = windows[(3 + dy) as usize][(3 + dx) as usize];
            let b = windows[(3 - dy) as usize][(3 - dx) as usize];
            i32::from(a) + i32::from(b) - 2 * centre
        })
    }

    /// Filter CTB `ctb` with fixed `set` into `output`.
    fn filter_ctb(&self, (x0, y0, w, h): Ctb, set: u8, output: &mut nc_common::PlaneViewMut<'_>) {
        for y in y0..y0 + h {
            let (rows, shift) = self.tap_rows(y);
            let out = &mut output.row_mut(y)[x0..x0 + w];
            for (block, out) in out.chunks_mut(BLOCK).enumerate() {
                let bx = x0 + block * BLOCK;
                let coefficients = coefficients(set, self.class(bx, y));
                for (i, out) in out.iter_mut().enumerate() {
                    let px = bx + i + PAD;
                    let sums = Self::tap_sums(&rows, px);
                    let sum: i32 = sums.iter().zip(&coefficients).map(|(s, c)| s * c).sum();
                    let centre = i32::from(rows[3][px]);
                    *out = (centre + ((sum + (1 << (shift - 1))) >> shift)).clamp(0, 255) as u8;
                }
            }
        }
    }

    /// Apply each CTB's decision (raster order) to the luma of `picture`.
    pub(crate) fn apply(&self, picture: &mut Picture, decisions: &[CtbAlf]) {
        let mut output = picture.plane_mut(PlaneIndex::Y).view_mut();
        for (ctb, decision) in ctbs(self.width, self.height, self.ctu).zip(decisions) {
            if let Some(set) = *decision {
                self.filter_ctb(ctb, set, &mut output);
            }
        }
    }

    /// Choose each CTB's fixed set (or none) by luma squared error against
    /// `source` plus `lambda` times the signalling bits. The error change
    /// of every set is estimated from per-class statistics of the tap sums
    /// (sampled every [`STATS_ROW_STEP`] rows and [`STATS_COLUMN_STEP`] columns), as a quadratic in
    /// the coefficients: filtering is linear in them, so one pass serves
    /// all 16 sets.
    pub(crate) fn decide(&self, source: &Picture, lambda: f32, contexts: &Contexts) -> Vec<CtbAlf> {
        let original = source.plane(PlaneIndex::Y).view();
        let columns = self.width.div_ceil(self.ctu);
        let on_bits = contexts
            .alf_ctb
            .map(|c| c.bits(true) + FIXED_SET_BITS as f32);
        let off_bits = contexts.alf_ctb.map(|c| c.bits(false));
        let mut decisions: Vec<CtbAlf> = Vec::new();
        for ctb in ctbs(self.width, self.height, self.ctu) {
            let stats = self.statistics(ctb, &original);
            let index = decisions.len();
            let left = (ctb.0 > 0).then(|| decisions[index - 1]);
            let up = (ctb.1 > 0).then(|| decisions[index - columns]);
            let context = flag_context(left, up);
            let mut best = (None, lambda * off_bits[context]);
            for set in 0..FIXED_SETS as u8 {
                let change: f64 = stats
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.count > 0)
                    .map(|(class, s)| {
                        s.change(
                            &FIXED_FILTERS[usize::from(CLASS_TO_FILTER[usize::from(set)][class])],
                        )
                    })
                    .sum();
                let cost = change as f32 * (STATS_ROW_STEP * STATS_COLUMN_STEP) as f32
                    + lambda * on_bits[context];
                if cost < best.1 {
                    best = (Some(set), cost);
                }
            }
            decisions.push(best.0);
        }
        decisions
    }

    /// Per-class tap-sum statistics of CTB `ctb` against `original`.
    fn statistics(&self, (x0, y0, w, h): Ctb, original: &PlaneView<'_>) -> Vec<ClassStatistics> {
        let mut stats = vec![ClassStatistics::default(); CLASSES];
        for y in (y0..y0 + h).step_by(STATS_ROW_STEP) {
            let (rows, _) = self.tap_rows(y);
            let source = original.row(y);
            // Staggered by row pair, so every block column is sampled.
            let stagger = y / STATS_ROW_STEP % 2 * STATS_ROW_STEP + y / (2 * STATS_ROW_STEP) % 2;
            for x in (x0 + stagger..x0 + w).step_by(STATS_COLUMN_STEP) {
                let class = self.class(x, y);
                let sums = Self::tap_sums(&rows, x + PAD);
                let error = i64::from(rows[3][x + PAD]) - i64::from(source[x]);
                // Into the order of the untransposed coefficients.
                let mut canonical = [0i64; TAPS];
                for (k, &j) in TRANSPOSES[usize::from(class.transpose)].iter().enumerate() {
                    canonical[j] = i64::from(sums[k]);
                }
                stats[usize::from(class.index)].add(&canonical, error);
            }
        }
        stats
    }
}

/// Sums over a class's samples of the tap-sum products and of the tap sums
/// times the reconstruction error: the squared-error change of filtering
/// with `c` is `2 c·b / 2^7 + cᵀ A c / 2^14` (rounding and clipping aside).
#[derive(Clone, Copy)]
struct ClassStatistics {
    count: u32,
    products: [[i64; TAPS]; TAPS],
    errors: [i64; TAPS],
}

impl Default for ClassStatistics {
    fn default() -> Self {
        Self {
            count: 0,
            products: [[0; TAPS]; TAPS],
            errors: [0; TAPS],
        }
    }
}

impl ClassStatistics {
    fn add(&mut self, sums: &[i64; TAPS], error: i64) {
        self.count += 1;
        for i in 0..TAPS {
            self.errors[i] += sums[i] * error;
            for j in i..TAPS {
                self.products[i][j] += sums[i] * sums[j];
            }
        }
    }

    fn change(&self, filter: &[i8; TAPS]) -> f64 {
        let c = filter.map(f64::from);
        let mut linear = 0.;
        let mut quadratic = 0.;
        for i in 0..TAPS {
            linear += c[i] * self.errors[i] as f64;
            quadratic += c[i] * c[i] * self.products[i][i] as f64;
            for j in i + 1..TAPS {
                quadratic += 2. * c[i] * c[j] * self.products[i][j] as f64;
            }
        }
        2. * linear / f64::from(1 << SHIFT) + quadratic / f64::from(1 << (2 * SHIFT))
    }
}

/// A CTB as a luma rectangle (x, y, width, height).
type Ctb = (usize, usize, usize, usize);

/// The transposed coefficients of fixed set `set` for `class`.
fn coefficients(set: u8, class: Class) -> [i32; TAPS] {
    let filter =
        &FIXED_FILTERS[usize::from(CLASS_TO_FILTER[usize::from(set)][usize::from(class.index)])];
    TRANSPOSES[usize::from(class.transpose)].map(|i| i32::from(filter[i]))
}

/// The CTB grid of a `width` x `height` luma plane with `ctu`-sample CTUs,
/// in raster order.
fn ctbs(width: usize, height: usize, ctu: usize) -> impl Iterator<Item = Ctb> {
    (0..height).step_by(ctu).flat_map(move |y| {
        (0..width)
            .step_by(ctu)
            .map(move |x| (x, y, ctu.min(width - x), ctu.min(height - y)))
    })
}

/// The `alf_ctb_flag` context of a CTB whose left and upper CTBs (where
/// they exist) chose `left` and `up` (§9.3.4.2.2: the count of enabled ones).
fn flag_context(left: Option<CtbAlf>, up: Option<CtbAlf>) -> usize {
    usize::from(left.flatten().is_some()) + usize::from(up.flatten().is_some())
}

/// One CTB's luma ALF syntax (§7.3.11.3): `alf_ctb_flag`, then (no APS in
/// the slice) `alf_luma_fixed_filter_idx`. Returns the decision as coded.
pub(crate) fn code(
    io: &mut impl Bins,
    c: &mut Contexts,
    decision: CtbAlf,
    left: Option<CtbAlf>,
    up: Option<CtbAlf>,
) -> Result<CtbAlf> {
    if !io.bin(&mut c.alf_ctb[flag_context(left, up)], decision.is_some())? {
        return Ok(None);
    }
    let set = io.bypass(u32::from(decision.unwrap_or(0)), FIXED_SET_BITS)?;
    Ok(Some(set as u8))
}
