//! CDEF, the constrained directional enhancement filter (AV1 §7.15), and the
//! encoder's choice of its strengths.
//!
//! The filter must match decoders bit-exactly: it is ported from libaom
//! (`av1/common/cdef_block.c`: `cdef_find_dir_c`, `adjust_strength`,
//! `cdef_filter_block_internal`; `av1/common/cdef.c`; BSD-2-Clause, Alliance
//! for Open Media). Samples outside the frame are "unavailable" and take no
//! part (libaom pads them with `CDEF_VERY_LARGE`, which every constraint and
//! clamp ignores; skipping them is identical).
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

use nc_common::{Picture, PlaneIndex};

use crate::modeinfo::ModeInfoGrid;

/// Filter directions (AV1 `Cdef_Directions`): (row, column) steps of the
/// two primary taps for each of the 8 directions.
const DIRECTIONS: [[(i32, i32); 2]; 8] = [
    [(-1, 1), (-2, 2)],
    [(0, 1), (-1, 2)],
    [(0, 1), (0, 2)],
    [(0, 1), (1, 2)],
    [(1, 1), (2, 2)],
    [(1, 0), (2, 1)],
    [(1, 0), (2, 0)],
    [(1, 0), (2, -1)],
];
/// Primary taps by the parity of the (adjusted) primary strength.
const PRI_TAPS: [[i32; 2]; 2] = [[4, 2], [3, 3]];
/// Secondary taps.
const SEC_TAPS: [i32; 2] = [2, 1];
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
    let src = source.plane(PlaneIndex::Y).view();
    let unfiltered = PlaneCopy::of(recon, PlaneIndex::Y);
    let mut filtered = unfiltered.samples.clone();
    let trial = CdefParams {
        y_pri: candidate.0,
        y_sec: candidate.1,
        ..params
    };
    filter_plane(
        &unfiltered,
        &mut filtered,
        &unfiltered,
        skips,
        trial,
        PlaneIndex::Y,
    );
    let sse = |samples: &[u8]| -> u64 {
        (0..unfiltered.height)
            .step_by(SEARCH_ROW_STEP)
            .map(|r| {
                let row = &samples[r * unfiltered.width..(r + 1) * unfiltered.width];
                row.iter()
                    .zip(src.row(r))
                    .map(|(&a, &b)| {
                        let d = i64::from(a) - i64::from(b);
                        (d * d) as u64
                    })
                    .sum::<u64>()
            })
            .sum()
    };
    if sse(&filtered) < sse(&unfiltered.samples) {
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
    // Directions come from the unfiltered luma, even when only chroma is
    // filtered.
    let luma = PlaneCopy::of(recon, PlaneIndex::Y);
    for plane in PlaneIndex::ALL {
        let off = if plane == PlaneIndex::Y {
            params.luma_off()
        } else {
            params.chroma_off()
        };
        if off {
            continue;
        }
        let unfiltered = PlaneCopy::of(recon, plane);
        let mut filtered = unfiltered.samples.clone();
        filter_plane(&unfiltered, &mut filtered, &luma, skips, params, plane);
        let mut out = recon.plane_mut(plane).view_mut();
        for r in 0..unfiltered.height {
            out.row_mut(r)
                .copy_from_slice(&filtered[r * unfiltered.width..(r + 1) * unfiltered.width]);
        }
    }
}

/// A plane's visible samples, copied out (the unfiltered input).
struct PlaneCopy {
    samples: Vec<u8>,
    width: usize,
    height: usize,
}

impl PlaneCopy {
    fn of(picture: &Picture, plane: PlaneIndex) -> Self {
        let view = picture.plane(plane).view();
        let (width, height) = (view.width(), view.height());
        let mut samples = Vec::with_capacity(width * height);
        for r in 0..height {
            samples.extend_from_slice(view.row(r));
        }
        Self {
            samples,
            width,
            height,
        }
    }

    fn at(&self, r: i32, c: i32) -> Option<i32> {
        (r >= 0 && c >= 0 && (r as usize) < self.height && (c as usize) < self.width)
            .then(|| i32::from(self.samples[r as usize * self.width + c as usize]))
    }
}

/// Filter every non-skipped 8x8 (luma) unit of one plane from `input` into
/// `output`. `luma` supplies the direction search input.
fn filter_plane(
    input: &PlaneCopy,
    output: &mut [u8],
    luma: &PlaneCopy,
    skips: &ModeInfoGrid,
    params: CdefParams,
    plane: PlaneIndex,
) {
    let chroma = plane != PlaneIndex::Y;
    let shift = usize::from(chroma);
    let size = 8 >> shift;
    let damping = 3 + i32::from(params.damping_minus_3) - i32::from(chroma);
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
            let (y, x) = (mi_row * 4, mi_col * 4);
            let (dir, var) = find_direction(luma, y, x);
            let adjusted = if chroma {
                pri
            } else {
                adjust_strength(pri, var)
            };
            let dir = if pri == 0 { 0 } else { dir };
            filter_block(
                input,
                output,
                (y >> shift, x >> shift),
                size,
                adjusted,
                sec,
                dir,
                damping,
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
fn find_direction(luma: &PlaneCopy, y: usize, x: usize) -> (usize, i32) {
    let mut partial = [[0i32; 15]; 8];
    for i in 0..8 {
        for j in 0..8 {
            let v = i32::from(luma.samples[(y + i) * luma.width + x + j]) - 128;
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
    (best_dir, var)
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

/// libaom `constrain`.
fn constrain(diff: i32, threshold: i32, damping: i32) -> i32 {
    if threshold == 0 {
        return 0;
    }
    let msb = 31 - threshold.leading_zeros() as i32;
    let shift = (damping - msb).max(0);
    let magnitude = diff.abs().min((threshold - (diff.abs() >> shift)).max(0));
    if diff < 0 { -magnitude } else { magnitude }
}

/// libaom `cdef_filter_block_internal` for one `size`x`size` block at
/// (`y0`, `x0`) of the plane.
fn filter_block(
    input: &PlaneCopy,
    output: &mut [u8],
    (y0, x0): (usize, usize),
    size: usize,
    pri: i32,
    sec: i32,
    dir: usize,
    damping: i32,
) {
    let (use_pri, use_sec) = (pri != 0, sec != 0);
    if !use_pri && !use_sec {
        return; // output already holds the unfiltered samples
    }
    let clip = use_pri && use_sec;
    let pri_taps = PRI_TAPS[(pri & 1) as usize];
    for i in 0..size {
        for j in 0..size {
            let (r, c) = ((y0 + i) as i32, (x0 + j) as i32);
            let x = input.at(r, c).expect("block lies inside the plane");
            let (mut sum, mut lo, mut hi) = (0i32, x, x);
            let mut take = |dr: i32, dc: i32, taps: i32, strength: i32, sum: &mut i32| {
                for sign in [1, -1] {
                    if let Some(p) = input.at(r + sign * dr, c + sign * dc) {
                        *sum += taps * constrain(p - x, strength, damping);
                        lo = lo.min(p);
                        hi = hi.max(p);
                    }
                }
            };
            for k in 0..2 {
                if use_pri {
                    let (dr, dc) = DIRECTIONS[dir][k];
                    take(dr, dc, pri_taps[k], pri, &mut sum);
                }
                if use_sec {
                    for d in [(dir + 2) & 7, (dir + 6) & 7] {
                        let (dr, dc) = DIRECTIONS[d][k];
                        take(dr, dc, SEC_TAPS[k], sec, &mut sum);
                    }
                }
            }
            let mut y = x + ((8 + sum - i32::from(sum < 0)) >> 4);
            if clip {
                y = y.clamp(lo, hi);
            }
            output[(y0 + i) * input.width + x0 + j] = y as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constrain_matches_libaom() {
        assert_eq!(constrain(10, 0, 3), 0);
        // damping 3, threshold 4 (msb 2): shift 1; min(10, max(0, 4 - 5)) = 0.
        assert_eq!(constrain(10, 4, 3), 0);
        assert_eq!(constrain(-3, 4, 3), -3);
        assert_eq!(constrain(5, 8, 6), 5);
    }

    #[test]
    fn horizontal_stripes_are_direction_2() {
        let mut samples = vec![0u8; 64];
        for (i, s) in samples.iter_mut().enumerate() {
            *s = if (i / 8) % 2 == 0 { 200 } else { 50 };
        }
        let plane = PlaneCopy {
            samples,
            width: 8,
            height: 8,
        };
        assert_eq!(find_direction(&plane, 0, 0).0, 2);
    }
}
