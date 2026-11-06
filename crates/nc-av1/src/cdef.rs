//! CDEF, the constrained directional enhancement filter (AV1 §7.15), and the
//! encoder's choice of its strengths.
//!
//! The filter must match decoders bit-exactly. The direction search and
//! strength adjustment here are ported from libaom
//! (`av1/common/cdef_block.c`: `cdef_find_dir_c`, `adjust_strength`;
//! `av1/common/cdef.c`; BSD-2-Clause, Alliance for Open Media); the block
//! filter itself is `nc_dsp::Dsp::cdef_filter` (SIMD, same libaom
//! semantics), reading a padded 16-bit copy of the unfiltered plane.
//! Directions come from the unfiltered luma and are computed once per call,
//! for every plane.
//!
//! Frames carry one strength set (`cdef_bits = 0`, so no per-block syntax);
//! 8x8 blocks whose four 4x4 units are all `skip` are left unfiltered.
//!
//! Strength choice follows SVT-AV1's real-time level 9
//! (`docs/reference/svt-av1-m12-rtc.md` §4): chroma strength from the
//! quantiser model `svt_pick_cdef_from_qp`; luma strength searched over
//! {off, the quantiser model's choice} on "base" frames only, measuring
//! distortion on every 4th row, and reused on the other frames; damping
//! `3 + (base_q_idx >> 6)`.

use nc_common::{Picture, PlaneIndex, PlaneView, PlaneViewMut};
use nc_dsp::{CdefSource, Dsp};

use crate::modeinfo::ModeInfoGrid;

/// `1 / n` scaled by 840 for the direction search's line averages.
const DIV_TABLE: [i32; 9] = [0, 840, 420, 280, 210, 168, 140, 120, 105];
/// Every 4th row is measured when choosing the luma strength (SVT
/// `subsampling_factor 4`).
const SEARCH_ROW_STEP: usize = 4;
/// Frames whose luma strength is searched: every 4th frame (SVT's
/// pseudo-layer "base" frames in flat IPP); the others reuse it.
pub const SEARCH_PERIOD: u64 = 4;

/// One frame's CDEF parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CdefParams {
    /// `CdefDamping - 3` (0..3).
    pub damping_minus_3: u8,
    /// Luma primary strength (0..15).
    pub y_pri: u8,
    /// Luma secondary strength as coded (0..3; 3 means 4).
    pub y_sec: u8,
    /// Chroma primary strength (0..15).
    pub uv_pri: u8,
    /// Chroma secondary strength as coded (0..3; 3 means 4).
    pub uv_sec: u8,
}

/// Secondary strength from its coded value (AV1: 3 means 4).
fn secondary(coded: u8) -> i32 {
    i32::from(coded) + i32::from(coded == 3)
}

impl CdefParams {
    /// Write `cdef_params()` (AV1 §5.9.19) with `cdef_bits = 0`.
    pub fn write(self, w: &mut nc_common::BitWriter) {
        w.put_bits(u32::from(self.damping_minus_3), 2); // cdef_damping_minus_3
        w.put_bits(0, 2); // cdef_bits: one strength set for the frame
        w.put_bits(u32::from(self.y_pri), 4); // cdef_y_pri_strength[0]
        w.put_bits(u32::from(self.y_sec), 2); // cdef_y_sec_strength[0]
        w.put_bits(u32::from(self.uv_pri), 4); // cdef_uv_pri_strength[0]
        w.put_bits(u32::from(self.uv_sec), 2); // cdef_uv_sec_strength[0]
    }

    fn luma_off(self) -> bool {
        self.y_pri == 0 && self.y_sec == 0
    }

    fn chroma_off(self) -> bool {
        self.uv_pri == 0 && self.uv_sec == 0
    }
}

/// The quantiser model of SVT-AV1 (`svt_pick_cdef_from_qp`, camera content):
/// (primary, coded secondary) for luma and chroma from the AC step `q`.
#[must_use]
pub fn strengths_from_q(q: f32, intra: bool) -> ((u8, u8), (u8, u8)) {
    let poly = |a: f32, b: f32, c: f32| (q * q * a + q * b + c).round();
    let (y1, y2, uv1, uv2) = if intra {
        (
            poly(0.000_003_373_197_4, 0.008_070_594, 0.018_763_4),
            poly(0.000_002_916_734_3, 0.002_779_862_4, 0.007_940_5),
            poly(-0.000_013_079_1, 0.012_892_405, -0.007_483_88),
            poly(0.000_003_265_178_3, 0.000_355_201_83, 0.002_280_92),
        )
    } else {
        (
            poly(-0.000_002_359_394_6, 0.006_861_518_6, 0.027_098_86),
            poly(-0.000_000_576_297_34, 0.001_399_334_5, 0.038_310_67),
            poly(-0.000_000_709_506_9, 0.003_462_884_6, 0.008_870_99),
            poly(0.000_000_238_740_85, 0.000_282_235_85, 0.055_763_07),
        )
    };
    let pri = |v: f32| v.clamp(0.0, 15.0) as u8;
    let sec = |v: f32| v.clamp(0.0, 3.0) as u8;
    ((pri(y1), sec(y2)), (pri(uv1), sec(uv2)))
}

/// Choose the luma strength of a base frame: off or `candidate`, whichever
/// leaves less squared error against `source` (every 4th row measured).
/// `recon` is the unfiltered frame; it is not modified.
#[must_use]
pub fn choose_luma(
    source: &Picture,
    recon: &Picture,
    skips: &ModeInfoGrid,
    params: CdefParams,
    candidate: (u8, u8),
) -> (u8, u8) {
    if candidate == (0, 0) {
        return candidate;
    }
    let dsp = Dsp::new();
    let src = source.plane(PlaneIndex::Y).view();
    let unfiltered = recon.plane(PlaneIndex::Y).view();
    let (width, height) = (unfiltered.width(), unfiltered.height());
    let directions = Directions::of(&unfiltered, skips);
    let mut input = CdefSource::new();
    input.fill_from(&unfiltered);
    let mut filtered: Vec<u8> = unfiltered.rows().flatten().copied().collect();
    let trial = CdefParams {
        y_pri: candidate.0,
        y_sec: candidate.1,
        ..params
    };
    let mut out = PlaneViewMut::new(&mut filtered, width, width, height)
        .expect("a buffer of the plane's size");
    filter_plane(
        &dsp,
        &input,
        &mut out,
        &directions,
        skips,
        trial,
        PlaneIndex::Y,
    );
    let filtered = PlaneView::new(&filtered, width, width, height).expect("same buffer");
    let sse = |plane: &PlaneView<'_>| -> u64 {
        (0..height)
            .step_by(SEARCH_ROW_STEP)
            .map(|r| {
                plane
                    .row(r)
                    .iter()
                    .zip(src.row(r))
                    .map(|(&a, &b)| {
                        let d = i64::from(a) - i64::from(b);
                        (d * d) as u64
                    })
                    .sum::<u64>()
            })
            .sum()
    };
    if sse(&filtered) < sse(&unfiltered) {
        candidate
    } else {
        (0, 0)
    }
}

/// Apply CDEF to `recon` in place (AV1 §7.15).
pub fn apply(recon: &mut Picture, skips: &ModeInfoGrid, params: CdefParams) {
    if params.luma_off() && params.chroma_off() {
        return;
    }
    let dsp = Dsp::new();
    // Directions come from the unfiltered luma, even when only chroma is
    // filtered, so they are found before any plane changes.
    let directions = Directions::of(&recon.plane(PlaneIndex::Y).view(), skips);
    let mut input = CdefSource::new();
    for plane in PlaneIndex::ALL {
        let off = if plane == PlaneIndex::Y {
            params.luma_off()
        } else {
            params.chroma_off()
        };
        if off {
            continue;
        }
        input.fill_from(&recon.plane(plane).view());
        let mut out = recon.plane_mut(plane).view_mut();
        filter_plane(&dsp, &input, &mut out, &directions, skips, params, plane);
    }
}

/// Direction and directional contrast of every non-skipped 8x8 luma unit,
/// from the unfiltered luma (skipped units are never read).
struct Directions {
    units: Vec<(u8, i32)>,
    cols: usize,
}

impl Directions {
    fn of(luma: &PlaneView<'_>, skips: &ModeInfoGrid) -> Self {
        let cols = skips.mi_cols.div_ceil(2);
        let rows = skips.mi_rows.div_ceil(2);
        let mut units = vec![(0, 0); cols * rows];
        for mi_row in (0..skips.mi_rows).step_by(2) {
            for mi_col in (0..skips.mi_cols).step_by(2) {
                if !is_skip_8x8(skips, mi_row, mi_col) {
                    units[(mi_row / 2) * cols + mi_col / 2] =
                        find_direction(luma, mi_row * 4, mi_col * 4);
                }
            }
        }
        Self { units, cols }
    }

    fn at(&self, mi_row: usize, mi_col: usize) -> (u8, i32) {
        self.units[(mi_row / 2) * self.cols + mi_col / 2]
    }
}

/// Filter every non-skipped 8x8 (luma) unit of one plane from `input` into
/// `output`.
fn filter_plane(
    dsp: &Dsp,
    input: &CdefSource,
    output: &mut PlaneViewMut<'_>,
    directions: &Directions,
    skips: &ModeInfoGrid,
    params: CdefParams,
    plane: PlaneIndex,
) {
    let chroma = plane != PlaneIndex::Y;
    let shift = usize::from(chroma);
    let size = 8 >> shift;
    let damping = 3 + params.damping_minus_3 - u8::from(chroma);
    let (pri, sec) = if chroma {
        (i32::from(params.uv_pri), secondary(params.uv_sec))
    } else {
        (i32::from(params.y_pri), secondary(params.y_sec))
    };
    for mi_row in (0..skips.mi_rows).step_by(2) {
        for mi_col in (0..skips.mi_cols).step_by(2) {
            if is_skip_8x8(skips, mi_row, mi_col) {
                continue;
            }
            let (dir, var) = directions.at(mi_row, mi_col);
            let adjusted = if chroma {
                pri
            } else {
                adjust_strength(pri, var)
            };
            if adjusted == 0 && sec == 0 {
                continue; // the output already holds the unfiltered samples
            }
            let dir = if pri == 0 { 0 } else { dir };
            dsp.cdef_filter(
                size,
                input,
                ((mi_col * 4) >> shift, (mi_row * 4) >> shift),
                (adjusted as u8, sec as u8),
                dir,
                damping,
                output,
            );
        }
    }
}

/// libaom `is_8x8_block_skip`: all four 4x4 units of the 8x8 are `skip`.
fn is_skip_8x8(skips: &ModeInfoGrid, mi_row: usize, mi_col: usize) -> bool {
    (mi_row..(mi_row + 2).min(skips.mi_rows))
        .all(|r| (mi_col..(mi_col + 2).min(skips.mi_cols)).all(|c| skips.at(r, c).skip))
}

/// libaom `cdef_find_dir_c` on the 8x8 luma block at (`y`, `x`): the
/// dominant direction and the directional contrast. The index arithmetic
/// mirrors libaom line for line, so it stays checkable against it.
#[allow(clippy::needless_range_loop)]
fn find_direction(luma: &PlaneView<'_>, y: usize, x: usize) -> (u8, i32) {
    let mut partial = [[0i32; 15]; 8];
    for i in 0..8 {
        let row = &luma.row(y + i)[x..x + 8];
        for j in 0..8 {
            let v = i32::from(row[j]) - 128;
            partial[0][i + j] += v;
            partial[1][i + j / 2] += v;
            partial[2][i] += v;
            partial[3][3 + i - j / 2] += v;
            partial[4][7 + i - j] += v;
            partial[5][3 - i / 2 + j] += v;
            partial[6][j] += v;
            partial[7][i / 2 + j] += v;
        }
    }
    let mut cost = [0i32; 8];
    for i in 0..8 {
        cost[2] += partial[2][i] * partial[2][i];
        cost[6] += partial[6][i] * partial[6][i];
    }
    cost[2] *= DIV_TABLE[8];
    cost[6] *= DIV_TABLE[8];
    for i in 0..7 {
        cost[0] += (partial[0][i] * partial[0][i] + partial[0][14 - i] * partial[0][14 - i])
            * DIV_TABLE[i + 1];
        cost[4] += (partial[4][i] * partial[4][i] + partial[4][14 - i] * partial[4][14 - i])
            * DIV_TABLE[i + 1];
    }
    cost[0] += partial[0][7] * partial[0][7] * DIV_TABLE[8];
    cost[4] += partial[4][7] * partial[4][7] * DIV_TABLE[8];
    for i in (1..8).step_by(2) {
        for j in 0..5 {
            cost[i] += partial[i][3 + j] * partial[i][3 + j];
        }
        cost[i] *= DIV_TABLE[8];
        for j in 0..3 {
            cost[i] += (partial[i][j] * partial[i][j] + partial[i][10 - j] * partial[i][10 - j])
                * DIV_TABLE[2 * j + 2];
        }
    }
    let (mut best_dir, mut best_cost) = (0, 0);
    for (d, &c) in cost.iter().enumerate() {
        if c > best_cost {
            best_cost = c;
            best_dir = d;
        }
    }
    let var = (best_cost - cost[(best_dir + 4) & 7]) >> 10;
    (best_dir as u8, var)
}

/// libaom `adjust_strength`: scale the luma primary strength by the block's
/// directional contrast.
fn adjust_strength(strength: i32, var: i32) -> i32 {
    if var == 0 {
        return 0;
    }
    let i = if var >> 6 != 0 {
        (31 - (var >> 6).leading_zeros() as i32).min(12)
    } else {
        0
    };
    (strength * (4 + i) + 8) >> 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_stripes_are_direction_2() {
        let mut samples = vec![0u8; 64];
        for (i, s) in samples.iter_mut().enumerate() {
            *s = if (i / 8) % 2 == 0 { 200 } else { 50 };
        }
        let plane = PlaneView::new(&samples, 8, 8, 8).expect("8x8 plane");
        assert_eq!(find_direction(&plane, 0, 0).0, 2);
    }
}
