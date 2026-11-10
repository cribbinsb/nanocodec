//! Intra prediction with explicit neighbour availability (slices and
//! `constrained_intra_pred_flag` make it more than "inside the picture"):
//! `Intra_4x4` (§8.3.1.2), `Intra_8x8` with reference sample filtering
//! (§8.3.2.2), `Intra_16x16` (§8.3.3) and 4:2:0 chroma (§8.3.4).
//!
//! The neighbouring samples are gathered into an [`Edge`] first; the
//! prediction is then written over the block in the picture, where the
//! residual is added.

use nc_common::Plane;

use super::{DecodeError, Result};

/// Prediction value when no neighbour is available (`1 << (BitDepth - 1)`).
const NO_NEIGHBOUR: i32 = 128;
/// Largest block side with directional modes (`Intra_8x8`) and of any
/// prediction (`Intra_16x16`).
const MAX_DIRECTIONAL: usize = 8;
const MAX_SIDE: usize = 16;

/// `Intra4x4PredMode` / `Intra8x8PredMode` values (Tables 8-2, 8-3).
const VERTICAL: u8 = 0;
const HORIZONTAL: u8 = 1;
const DC: u8 = 2;
const DIAGONAL_DOWN_LEFT: u8 = 3;
const DIAGONAL_DOWN_RIGHT: u8 = 4;
const VERTICAL_RIGHT: u8 = 5;
const HORIZONTAL_DOWN: u8 = 6;
const VERTICAL_LEFT: u8 = 7;
const HORIZONTAL_UP: u8 = 8;
/// `Intra16x16PredMode` (Table 8-4) and `intra_chroma_pred_mode` (Table 8-5).
const I16_VERTICAL: u8 = 0;
const I16_HORIZONTAL: u8 = 1;
const I16_DC: u8 = 2;
const CHROMA_DC: u8 = 0;
const CHROMA_HORIZONTAL: u8 = 1;
const CHROMA_VERTICAL: u8 = 2;

/// Which neighbouring samples of a block may be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one availability per neighbouring sample group"
)]
pub(super) struct Avail {
    pub left: bool,
    pub top: bool,
    pub top_right: bool,
    pub top_left: bool,
}

/// The neighbouring samples of an `n` x `n` block: `top[i]` = p[i, -1] for
/// `i` in `0..2n` (the top-right half substituted when unavailable),
/// `left[j]` = p[-1, j], `corner` = p[-1, -1].
struct Edge {
    n: usize,
    top: [i32; 2 * MAX_SIDE],
    left: [i32; MAX_SIDE],
    corner: i32,
    avail: Avail,
}

impl Edge {
    fn gather(plane: &Plane, x: usize, y: usize, n: usize, avail: Avail) -> Self {
        let view = plane.view();
        let mut edge = Self {
            n,
            top: [0; 2 * MAX_SIDE],
            left: [0; MAX_SIDE],
            corner: 0,
            avail,
        };
        if avail.top {
            let row = view.row(y - 1);
            let width = if avail.top_right { 2 * n } else { n };
            for (i, t) in edge.top[..width].iter_mut().enumerate() {
                *t = i32::from(row[x + i]);
            }
            // §8.3.1.2 / §8.3.2.2: a missing top-right repeats p[n-1, -1].
            if !avail.top_right {
                let last = edge.top[n - 1];
                edge.top[n..2 * n].fill(last);
            }
        }
        if avail.left {
            for (j, l) in edge.left[..n].iter_mut().enumerate() {
                *l = i32::from(view.row(y + j)[x - 1]);
            }
        }
        if avail.top_left {
            edge.corner = i32::from(view.row(y - 1)[x - 1]);
        }
        edge
    }

    /// p[i, -1] for `i >= -1`.
    fn t(&self, i: isize) -> i32 {
        if i < 0 {
            self.corner
        } else {
            self.top[i as usize]
        }
    }

    /// p[-1, j] for `j >= -1`.
    fn l(&self, j: isize) -> i32 {
        if j < 0 {
            self.corner
        } else {
            self.left[j as usize]
        }
    }

    /// The `Intra_8x8` reference sample filter (§8.3.2.2.1).
    fn filter_8x8(&self) -> Self {
        let n = self.n;
        let mut out = Self { ..*self };
        let avail = self.avail;
        if avail.top {
            let first = if avail.top_left {
                self.corner
            } else {
                self.top[0]
            };
            out.top[0] = (first + 2 * self.top[0] + self.top[1] + 2) >> 2;
            for i in 1..2 * n - 1 {
                out.top[i] = (self.top[i - 1] + 2 * self.top[i] + self.top[i + 1] + 2) >> 2;
            }
            out.top[2 * n - 1] = (self.top[2 * n - 2] + 3 * self.top[2 * n - 1] + 2) >> 2;
        }
        if avail.top_left {
            out.corner = match (avail.top, avail.left) {
                (true, true) => (self.top[0] + 2 * self.corner + self.left[0] + 2) >> 2,
                (true, false) => (3 * self.corner + self.top[0] + 2) >> 2,
                (false, true) => (3 * self.corner + self.left[0] + 2) >> 2,
                (false, false) => self.corner,
            };
        }
        if avail.left {
            let first = if avail.top_left {
                self.corner
            } else {
                self.left[0]
            };
            out.left[0] = (first + 2 * self.left[0] + self.left[1] + 2) >> 2;
            for j in 1..n - 1 {
                out.left[j] = (self.left[j - 1] + 2 * self.left[j] + self.left[j + 1] + 2) >> 2;
            }
            out.left[n - 1] = (self.left[n - 2] + 3 * self.left[n - 1] + 2) >> 2;
        }
        out
    }

    /// DC of `count` samples of the top row and/or left column.
    fn dc(&self, top: bool, left: bool) -> i32 {
        let n = self.n as i32;
        let sum_top: i32 = self.top[..self.n].iter().sum();
        let sum_left: i32 = self.left[..self.n].iter().sum();
        let shift = n.trailing_zeros() as i32;
        match (top, left) {
            (true, true) => (sum_top + sum_left + n) >> (shift + 1),
            (true, false) => (sum_top + n / 2) >> shift,
            (false, true) => (sum_left + n / 2) >> shift,
            (false, false) => NO_NEIGHBOUR,
        }
    }
}

/// Write `pred(x, y)` over the `n` x `n` block at (`x0`, `y0`).
fn fill(plane: &mut Plane, x0: usize, y0: usize, n: usize, pred: impl Fn(usize, usize) -> i32) {
    let mut block = plane
        .region_mut(x0 as isize, y0 as isize, n, n)
        .expect("intra blocks lie inside the picture");
    for y in 0..n {
        for (x, sample) in block.row_mut(y).iter_mut().enumerate() {
            *sample = pred(x, y).clamp(0, 255) as u8;
        }
    }
}

/// Whether `mode` (`Intra_4x4` / `Intra_8x8`) has the samples it reads.
fn directional_allowed(mode: u8, avail: Avail) -> bool {
    match mode {
        VERTICAL | DIAGONAL_DOWN_LEFT | VERTICAL_LEFT => avail.top,
        HORIZONTAL | HORIZONTAL_UP => avail.left,
        DC => true,
        DIAGONAL_DOWN_RIGHT | VERTICAL_RIGHT | HORIZONTAL_DOWN => {
            avail.top && avail.left && avail.top_left
        }
        _ => false,
    }
}

/// `Intra_4x4` (`n` 4) or `Intra_8x8` (`n` 8) prediction of the block at
/// (`x0`, `y0`) in `mode` (§8.3.1.2.1..9, §8.3.2.2.2..10: the same
/// formulas at two sizes).
pub(super) fn predict_nxn(
    plane: &mut Plane,
    x0: usize,
    y0: usize,
    n: usize,
    mode: u8,
    avail: Avail,
) -> Result<()> {
    debug_assert!(n == 4 || n == MAX_DIRECTIONAL);
    if !directional_allowed(mode, avail) {
        return Err(DecodeError::Malformed(
            "intra mode needs unavailable samples",
        ));
    }
    let raw = Edge::gather(plane, x0, y0, n, avail);
    let edge = if n == MAX_DIRECTIONAL {
        raw.filter_8x8()
    } else {
        raw
    };
    match mode {
        VERTICAL => fill(plane, x0, y0, n, |x, _| edge.top[x]),
        HORIZONTAL => fill(plane, x0, y0, n, |_, y| edge.left[y]),
        DC => {
            let dc = edge.dc(avail.top, avail.left);
            fill(plane, x0, y0, n, |_, _| dc);
        }
        _ => fill(plane, x0, y0, n, |x, y| {
            diagonal_sample(&edge, mode, x as isize, y as isize)
        }),
    }
    Ok(())
}

/// One sample of a diagonal mode (3..=8) at (`x`, `y`), from the edge `e`.
#[allow(
    clippy::many_single_char_names,
    reason = "x, y, z and the edge accessors follow the standard's formulas"
)]
fn diagonal_sample(e: &Edge, mode: u8, x: isize, y: isize) -> i32 {
    let avg2 = |a: i32, b: i32| (a + b + 1) >> 1;
    let avg3 = |a: i32, b: i32, c: i32| (a + 2 * b + c + 2) >> 2;
    let last = e.n as isize - 1;
    match mode {
        DIAGONAL_DOWN_LEFT => {
            if x == last && y == last {
                (e.t(2 * last) + 3 * e.t(2 * last + 1) + 2) >> 2
            } else {
                avg3(e.t(x + y), e.t(x + y + 1), e.t(x + y + 2))
            }
        }
        DIAGONAL_DOWN_RIGHT => match x.cmp(&y) {
            std::cmp::Ordering::Greater => avg3(e.t(x - y - 2), e.t(x - y - 1), e.t(x - y)),
            std::cmp::Ordering::Less => avg3(e.l(y - x - 2), e.l(y - x - 1), e.l(y - x)),
            std::cmp::Ordering::Equal => avg3(e.t(0), e.corner, e.l(0)),
        },
        VERTICAL_RIGHT => {
            let z = 2 * x - y;
            let k = x - (y >> 1);
            if z >= 0 && z % 2 == 0 {
                avg2(e.t(k - 1), e.t(k))
            } else if z > 0 {
                avg3(e.t(k - 2), e.t(k - 1), e.t(k))
            } else if z == -1 {
                avg3(e.l(0), e.corner, e.t(0))
            } else {
                avg3(e.l(y - 2 * x - 1), e.l(y - 2 * x - 2), e.l(y - 2 * x - 3))
            }
        }
        HORIZONTAL_DOWN => {
            let z = 2 * y - x;
            let k = y - (x >> 1);
            if z >= 0 && z % 2 == 0 {
                avg2(e.l(k - 1), e.l(k))
            } else if z > 0 {
                avg3(e.l(k - 2), e.l(k - 1), e.l(k))
            } else if z == -1 {
                avg3(e.l(0), e.corner, e.t(0))
            } else {
                avg3(e.t(x - 2 * y - 1), e.t(x - 2 * y - 2), e.t(x - 2 * y - 3))
            }
        }
        VERTICAL_LEFT => {
            let k = x + (y >> 1);
            if y % 2 == 0 {
                avg2(e.t(k), e.t(k + 1))
            } else {
                avg3(e.t(k), e.t(k + 1), e.t(k + 2))
            }
        }
        _ => {
            // HORIZONTAL_UP: zHU = x + 2y against 2n - 3.
            let z = x + 2 * y;
            let limit = 2 * last - 1;
            let k = y + (x >> 1);
            if z > limit {
                e.l(last)
            } else if z == limit {
                (e.l(last - 1) + 3 * e.l(last) + 2) >> 2
            } else if z % 2 == 0 {
                avg2(e.l(k), e.l(k + 1))
            } else {
                avg3(e.l(k), e.l(k + 1), e.l(k + 2))
            }
        }
    }
}

/// Plane prediction (§8.3.3.4 luma `n` 16, §8.3.4.4 4:2:0 chroma `n` 8).
#[allow(
    clippy::many_single_char_names,
    reason = "a, b, c, H and V are the standard's names"
)]
fn plane_prediction(e: &Edge) -> impl Fn(usize, usize) -> i32 + '_ {
    let n = e.n as isize;
    let half = n / 2;
    let (mut h, mut v) = (0i32, 0i32);
    for k in 0..half {
        h += (k as i32 + 1) * (e.t(half + k) - e.t(half - 2 - k));
        v += (k as i32 + 1) * (e.l(half + k) - e.l(half - 2 - k));
    }
    // Luma: b = (5H + 32) >> 6; 4:2:0 chroma: b = (34H + 32) >> 6.
    let scale = if n == 16 { 5 } else { 34 };
    let a = 16 * (e.l(n - 1) + e.t(n - 1));
    let b = (scale * h + 32) >> 6;
    let c = (scale * v + 32) >> 6;
    let centre = half as i32 - 1;
    move |x, y| (a + b * (x as i32 - centre) + c * (y as i32 - centre) + 16) >> 5
}

/// `Intra_16x16` prediction of the macroblock at (`x0`, `y0`) (§8.3.3).
pub(super) fn predict_16x16(
    plane: &mut Plane,
    x0: usize,
    y0: usize,
    mode: u8,
    avail: Avail,
) -> Result<()> {
    let needed = match mode {
        I16_VERTICAL => avail.top,
        I16_HORIZONTAL => avail.left,
        I16_DC => true,
        _ => avail.top && avail.left && avail.top_left,
    };
    if !needed {
        return Err(DecodeError::Malformed(
            "Intra_16x16 mode needs unavailable samples",
        ));
    }
    let avail = Avail {
        top_right: false,
        ..avail
    };
    let e = Edge::gather(plane, x0, y0, MAX_SIDE, avail);
    match mode {
        I16_VERTICAL => fill(plane, x0, y0, MAX_SIDE, |x, _| e.top[x]),
        I16_HORIZONTAL => fill(plane, x0, y0, MAX_SIDE, |_, y| e.left[y]),
        I16_DC => {
            let dc = e.dc(avail.top, avail.left);
            fill(plane, x0, y0, MAX_SIDE, |_, _| dc);
        }
        _ => fill(plane, x0, y0, MAX_SIDE, plane_prediction(&e)),
    }
    Ok(())
}

/// 4:2:0 chroma prediction of the 8x8 block at (`x0`, `y0`) (§8.3.4).
pub(super) fn predict_chroma(
    plane: &mut Plane,
    x0: usize,
    y0: usize,
    mode: u8,
    avail: Avail,
) -> Result<()> {
    const SIDE: usize = 8;
    const SUB: usize = 4;
    let needed = match mode {
        CHROMA_DC => true,
        CHROMA_HORIZONTAL => avail.left,
        CHROMA_VERTICAL => avail.top,
        _ => avail.top && avail.left && avail.top_left,
    };
    if !needed {
        return Err(DecodeError::Malformed(
            "chroma intra mode needs unavailable samples",
        ));
    }
    let avail = Avail {
        top_right: false,
        ..avail
    };
    let e = Edge::gather(plane, x0, y0, SIDE, avail);
    match mode {
        CHROMA_DC => {
            // §8.3.4.1..3: each 4x4 block averages the samples beside it;
            // the top-right block prefers those above, the bottom-left the
            // ones to its left.
            let mut dc = [NO_NEIGHBOUR; 4];
            for (blk, value) in dc.iter_mut().enumerate() {
                let (bx, by) = (blk % 2, blk / 2);
                let sum_top: i32 = e.top[bx * SUB..bx * SUB + SUB].iter().sum();
                let sum_left: i32 = e.left[by * SUB..by * SUB + SUB].iter().sum();
                let both = (sum_top + sum_left + 4) >> 3;
                let top = (sum_top + 2) >> 2;
                let left = (sum_left + 2) >> 2;
                *value = match (blk, avail.top, avail.left) {
                    (0 | 3, true, true) => both,
                    (1, true, _) | (0 | 2 | 3, true, false) => top,
                    (2, _, true) | (0 | 1 | 3, false, true) => left,
                    _ => NO_NEIGHBOUR,
                };
            }
            fill(plane, x0, y0, SIDE, |x, y| dc[(y / SUB) * 2 + x / SUB]);
        }
        CHROMA_HORIZONTAL => fill(plane, x0, y0, SIDE, |_, y| e.left[y]),
        CHROMA_VERTICAL => fill(plane, x0, y0, SIDE, |x, _| e.top[x]),
        _ => fill(plane, x0, y0, SIDE, plane_prediction(&e)),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp_plane() -> Plane {
        let mut plane = Plane::new(32, 32, 0).unwrap();
        let mut view = plane.view_mut();
        for y in 0..32 {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                *v = (20 + 2 * x + y) as u8;
            }
        }
        plane
    }

    const ALL: Avail = Avail {
        left: true,
        top: true,
        top_right: true,
        top_left: true,
    };

    #[test]
    fn plane_mode_follows_a_ramp() {
        let mut plane = ramp_plane();
        predict_16x16(&mut plane, 16, 16, 3, ALL).unwrap();
        let view = plane.view();
        for y in 0..16 {
            for x in 0..16 {
                let want = 20 + 2 * (16 + x) + 16 + y;
                assert!((i32::from(view.row(16 + y)[16 + x]) - want as i32).abs() <= 1);
            }
        }
    }

    #[test]
    fn missing_samples_are_rejected_and_dc_defaults() {
        let mut plane = ramp_plane();
        let none = Avail {
            left: false,
            top: false,
            top_right: false,
            top_left: false,
        };
        assert!(predict_nxn(&mut plane, 0, 0, 4, VERTICAL, none).is_err());
        predict_nxn(&mut plane, 0, 0, 8, DC, none).unwrap();
        assert_eq!(plane.view().row(7)[7], 128);
    }

    /// The encoder predicts `Intra_8x8` with `nc_dsp`'s kernels, this
    /// decoder with its own transcription of §8.3.2.2: both must agree for
    /// every mode and availability.
    #[test]
    fn intra_8x8_matches_the_dsp_kernels() {
        use nc_dsp::{Dsp, H264Intra8x8Edges};
        let dsp = Dsp::new();
        let mut seed = 0x9E37_79B9_u32;
        let mut noise = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 24) as u8
        };
        for flags in 0..16u8 {
            let avail = Avail {
                top: flags & 1 != 0,
                top_right: flags & 2 != 0,
                left: flags & 4 != 0,
                top_left: flags & 8 != 0,
            };
            for _ in 0..8 {
                let mut source = Plane::new(32, 32, 0).unwrap();
                for y in 0..32 {
                    for v in source.view_mut().row_mut(y) {
                        *v = noise();
                    }
                }
                let (x0, y0) = (8, 8);
                let view = source.view();
                let edges = H264Intra8x8Edges {
                    top: core::array::from_fn(|i| view.row(y0 - 1)[x0 + i]),
                    left: core::array::from_fn(|j| view.row(y0 + j)[x0 - 1]),
                    corner: view.row(y0 - 1)[x0 - 1],
                    has_top: avail.top,
                    has_top_right: avail.top_right,
                    has_left: avail.left,
                    has_corner: avail.top_left,
                };
                let refs = edges.filtered();
                for mode in (0..9).filter(|&m| directional_allowed(m, avail)) {
                    let mut decoded = source.clone();
                    predict_nxn(&mut decoded, x0, y0, 8, mode, avail).unwrap();
                    let mut kernel = [0u8; 64];
                    dsp.h264_intra_8x8(&refs, mode, &mut kernel);
                    let decoded = decoded.view();
                    for (i, &k) in kernel.iter().enumerate() {
                        assert_eq!(
                            decoded.row(y0 + i / 8)[x0 + i % 8],
                            k,
                            "mode {mode} flags {flags:#06b} sample {i}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn vertical_copies_the_filtered_row_for_8x8() {
        let mut plane = ramp_plane();
        predict_nxn(&mut plane, 8, 8, 8, VERTICAL, ALL).unwrap();
        // A linear row is unchanged by the [1 2 1] filter.
        assert_eq!(plane.view().row(12)[10], (20 + 2 * 10 + 7) as u8);
    }
}
