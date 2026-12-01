//! The 8x8 SATD of a sparse prediction from the source's own transform
//! (the SATD family: the same natural-order Walsh-Hadamard transform as
//! [`super::scalar`]'s `hadamard_abs_sum`, and the same per-tile
//! normalisation).
//!
//! The Hadamard transform is linear, so `T(S − P) = T(S) − T(P)`. The
//! transforms of the cheapest intra predictions are sparse:
//!
//! - **vertical** (every row the same 8 samples `a`): only the first
//!   transformed row is non-zero, `T(P)[0][c] = 8 · W(a)[c]`;
//! - **horizontal** (every column the same 8 samples `l`): only the first
//!   column, `T(P)[r][0] = 8 · W(l)[r]`;
//! - **DC** (one value `d`): only `T(P)[0][0] = 64 d`;
//! - **quadrant DC** (one value per 4x4 quadrant, H.264 chroma DC): only
//!   `(0, 0)`, `(0, 4)`, `(4, 0)` and `(4, 4)`, each sixteen times a sum or
//!   difference of the four values.
//!
//! where `W` is the 8-point transform and `[r][c]` the vertical and
//! horizontal frequency. So a mode decision transforms each source tile once
//! ([`HadamardTile8x8`], the kernel) and costs each such mode exactly from
//! it: the tile's absolute sum, less the absolute values of the touched
//! coefficients, plus those of their differences
//! ([`HadamardTile8x8::satd_vertical`] and its siblings). The result is the
//! tile's 8x8 SATD bit for bit (`Dsp::satd` of the predicted block), at a
//! few scalar terms per mode instead of a transform per mode.
//!
//! Users: H.264 `Intra_16x16` and chroma mode choice (V, H, DC; the plane
//! mode is not sparse and keeps its SATD). `docs/analysis/encode-kernel-sharing.md`
//! lists where else the family applies.
//!
//! A tile keeps only what those patches read: its absolute sum, its first
//! transformed row and column and `T[4][4]`, each with every sign and
//! position exactly the scalar reference's (unlike the SATD kernels, whose
//! butterflies may permute coefficients, a patch reads individual ones, so
//! their order is part of the contract, `nc-checkasm`). Every touched
//! coefficient and prediction term is at most `64 · 255` in magnitude, so a
//! line's patch is eight `i16` differences, one vector on every ISA.

use super::normalise_satd_8x8;

/// Tile side.
const SIDE: usize = 8;
/// Coefficients per tile.
const AREA: usize = SIDE * SIDE;
/// `T(P)` of a constant edge (V, H) is the edge's transform times the
/// side (the other direction's DC gain).
const EDGE_GAIN: i16 = SIDE as i16;
/// `T(P)[0][0]` of a constant tile is its value times the area.
const DC_GAIN: i32 = AREA as i32;
/// A quadrant-constant tile's four coefficients are its values' sums and
/// differences times the quadrant area.
const QUADRANT_GAIN: i32 = (AREA / 4) as i32;
/// Index of the quadrants' frequency (`r` or `c` = 4).
const HALF: usize = SIDE / 2;

/// The transform of one 8x8 source tile, as far as sparse predictions read
/// it (module docs).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HadamardTile8x8 {
    /// `T[0][c]`, c = 0..8.
    pub(crate) first_row: [i16; SIDE],
    /// `T[r][0]`, r = 0..8.
    pub(crate) first_column: [i16; SIDE],
    /// `T[4][4]`.
    pub(crate) far_corner: i16,
    /// `Σ |T|` over all 64, unnormalised (at most `8 · 64 · 255`: the L1
    /// norm of an orthogonal transform's output is at most `√64` times its
    /// L2 norm).
    pub(crate) abs_sum: u32,
}

/// The transform `EDGE_GAIN · W(e)` of 8 edge samples `e`: the non-zero
/// line of a vertical (above) or horizontal (left) prediction's transform
/// (each at most `8 · 8 · 255`, an `i16`). Computed once per edge and
/// shared by every tile the edge predicts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HadamardEdge([i16; SIDE]);

impl HadamardEdge {
    /// The transform of the edge samples `edge`.
    #[inline]
    #[must_use]
    pub fn new(edge: &[u8; SIDE]) -> Self {
        let mut values = edge.map(|s| EDGE_GAIN * i16::from(s));
        walsh_hadamard_8(&mut values);
        Self(values)
    }
}

/// `Σ |t − q| − |t|` over a line of coefficients `t` and the prediction's
/// transform `q` there. Both are at most `64 · 255` in magnitude, so each
/// difference fits `i16`; written lane-wise so it vectorises.
#[inline]
fn line_delta(t: &[i16; SIDE], q: &[i16; SIDE]) -> i32 {
    let mut delta = [0i32; SIDE];
    for k in 0..SIDE {
        delta[k] =
            i32::from(t[k].wrapping_sub(q[k]).unsigned_abs()) - i32::from(t[k].unsigned_abs());
    }
    delta.iter().sum()
}

/// `|t − q| − |t|` of one coefficient.
#[inline]
fn term_delta(t: i16, q: i32) -> i32 {
    let t = i32::from(t);
    (t - q).abs() - t.abs()
}

impl HadamardTile8x8 {
    /// The normalised SATD of the tile less a prediction whose transform
    /// changes the absolute sum by `delta` (the patched terms).
    #[inline]
    fn patched(&self, delta: i32) -> u32 {
        // The patched sum is the absolute sum of `T(S) − T(P)`: non-negative
        // and, with the tile's bound, a `u32`.
        normalise_satd_8x8(self.abs_sum.wrapping_add_signed(delta))
    }

    /// SATD against the vertical prediction from the row above (its
    /// transform `above`): the first transformed row.
    #[inline]
    #[must_use]
    pub fn satd_vertical(&self, above: &HadamardEdge) -> u32 {
        self.patched(line_delta(&self.first_row, &above.0))
    }

    /// SATD against the horizontal prediction from the column to the left
    /// (its transform `left`): the first transformed column.
    #[inline]
    #[must_use]
    pub fn satd_horizontal(&self, left: &HadamardEdge) -> u32 {
        self.patched(line_delta(&self.first_column, &left.0))
    }

    /// SATD against the constant prediction `dc`.
    #[inline]
    #[must_use]
    pub fn satd_dc(&self, dc: u8) -> u32 {
        self.patched(term_delta(self.first_row[0], DC_GAIN * i32::from(dc)))
    }

    /// SATD against one value per 4x4 quadrant, `dc` in raster order
    /// (top-left, top-right, bottom-left, bottom-right).
    #[inline]
    #[must_use]
    pub fn satd_quadrant_dc(&self, dc: [u8; 4]) -> u32 {
        let [tl, tr, bl, br] = dc.map(i32::from);
        let gain = QUADRANT_GAIN;
        self.patched(
            term_delta(self.first_row[0], gain * (tl + tr + bl + br))
                // r = 0, c = 4: left against right.
                + term_delta(self.first_row[HALF], gain * (tl - tr + bl - br))
                // r = 4, c = 0: top against bottom.
                + term_delta(self.first_column[HALF], gain * (tl + tr - bl - br))
                + term_delta(self.far_corner, gain * (tl - tr - bl + br)),
        )
    }
}

/// The natural-order 8-point Walsh-Hadamard transform in place (the
/// butterflies of `hadamard_abs_sum`).
fn walsh_hadamard_8<T: Copy + core::ops::Add<Output = T> + core::ops::Sub<Output = T>>(
    v: &mut [T; SIDE],
) {
    let mut half = 1;
    while half < SIDE {
        for start in (0..SIDE).step_by(2 * half) {
            for i in start..start + half {
                let (a, b) = (v[i], v[i + half]);
                v[i] = a + b;
                v[i + half] = a - b;
            }
        }
        half *= 2;
    }
}

/// The scalar reference kernel: each 8x8 tile of the `w` x `h` block at
/// `src`, in raster order, into `out` (one entry per tile).
pub(super) fn hadamard_8x8_tiles(
    src: &[u8],
    stride: usize,
    w: usize,
    _h: usize,
    out: &mut [HadamardTile8x8],
) {
    let columns = w / SIDE;
    for (i, tile) in out.iter_mut().enumerate() {
        let origin = (i / columns) * SIDE * stride + (i % columns) * SIDE;
        let mut t = [[0i32; SIDE]; SIDE];
        for (y, row) in t.iter_mut().enumerate() {
            for (x, value) in row.iter_mut().enumerate() {
                *value = i32::from(src[origin + y * stride + x]);
            }
            walsh_hadamard_8(row);
        }
        // The column transform, on the transpose's rows.
        let mut transposed: [[i32; SIDE]; SIDE] = core::array::from_fn(|c| t.map(|row| row[c]));
        transposed.iter_mut().for_each(walsh_hadamard_8);
        let t: [[i32; SIDE]; SIDE] = core::array::from_fn(|r| transposed.map(|column| column[r]));
        // Coefficients of 8-bit samples are at most 64 · 255 (`i16`).
        tile.first_row = t[0].map(|value| value as i16);
        tile.first_column = core::array::from_fn(|r| t[r][0] as i16);
        tile.far_corner = t[HALF][HALF] as i16;
        tile.abs_sum = t.iter().flatten().map(|v| v.unsigned_abs()).sum();
    }
}

#[cfg(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
#[allow(unsafe_code)]
pub(super) mod lanes {
    use crate::simd::I16FilterLanes;

    /// One radix-2 stage of the transform across `rows` (pairs `HALF`
    /// apart).
    #[allow(clippy::inline_always, reason = "eight rows fold to fixed butterflies")]
    #[inline(always)]
    fn stage<const HALF: usize, V: I16FilterLanes>(rows: &mut [V; 8]) {
        for start in (0..8).step_by(2 * HALF) {
            for i in start..start + HALF {
                let (a, b) = (rows[i], rows[i + HALF]);
                rows[i] = a.add(b);
                rows[i + HALF] = a.sub(b);
            }
        }
    }

    /// The transform of each 8x8 tile held in an 8-lane group of `rows`
    /// (row `y` of every tile in `rows[y]`): returns `out[c]` with lane `r`
    /// of each group `T[r][c]` of that group's tile (column-major, module
    /// docs). The stages commute, so any order gives the natural order;
    /// the coefficients of 8-bit samples fit `i16` (at most `64 · 255`).
    #[allow(
        clippy::inline_always,
        reason = "keep the transform and its transpose in registers"
    )]
    #[inline(always)]
    pub(in crate::pixel) fn transform_groups<V: I16FilterLanes>(mut rows: [V; 8]) -> [V; 8] {
        stage::<1, V>(&mut rows);
        stage::<2, V>(&mut rows);
        stage::<4, V>(&mut rows);
        let mut columns = V::transpose_groups8(rows);
        stage::<1, V>(&mut columns);
        stage::<2, V>(&mut columns);
        stage::<4, V>(&mut columns);
        columns
    }

    /// Store the lines a patch reads of each group's tile from
    /// `columns` ([`transform_groups`]) into `out` (one tile per group, in
    /// lane order); the absolute sums are the caller's. The first row is
    /// lane 0 of every column, a transpose of which only the rows used
    /// (0 and 4) are kept.
    #[allow(clippy::inline_always, reason = "per tile group in the kernels")]
    #[inline(always)]
    pub(in crate::pixel) fn store_lines<V: I16FilterLanes>(
        columns: &[V; 8],
        out: &mut [super::HadamardTile8x8],
    ) {
        use crate::simd::MAX_I16_LANES;
        let rows = V::transpose_groups8(*columns);
        let mut lines = [[0i16; MAX_I16_LANES]; 3];
        columns[0].store(&mut lines[0]);
        rows[0].store(&mut lines[1]);
        rows[super::HALF].store(&mut lines[2]);
        for (g, tile) in out.iter_mut().enumerate() {
            let group = 8 * g..8 * g + 8;
            tile.first_column.copy_from_slice(&lines[0][group.clone()]);
            tile.first_row.copy_from_slice(&lines[1][group]);
            tile.far_corner = lines[2][8 * g + super::HALF];
        }
    }

    /// One tile (an 8-lane `V`).
    #[allow(clippy::inline_always, reason = "per tile in the kernels")]
    #[inline(always)]
    pub(in crate::pixel) fn single_tile<V: I16FilterLanes>(
        rows: [V; 8],
        tile: &mut super::HadamardTile8x8,
    ) {
        debug_assert_eq!(V::LANES, 8);
        let columns = transform_groups(rows);
        let mut acc = V::acc_zero();
        for column in columns {
            acc = V::acc_add(acc, column.abs());
        }
        // A sum of 64 magnitudes of at most 64 · 255 each.
        tile.abs_sum = V::acc_sum(acc) as u32;
        store_lines(&columns, core::slice::from_mut(tile));
    }

    /// The kernel for an ISA whose vectors hold one tile (8 words): each
    /// 8x8 tile of the `w`-wide block at `src` in raster order.
    ///
    /// # Safety
    ///
    /// The kernel contract (`pixel` module docs), and `V`'s ISA is
    /// enabled in the caller.
    #[cfg(any(
        target_arch = "aarch64",
        all(target_arch = "wasm32", target_feature = "simd128")
    ))]
    #[allow(clippy::inline_always, reason = "instantiated by each ISA's kernel")]
    #[inline(always)]
    pub(in crate::pixel) unsafe fn tiles_one_at_a_time<V: I16FilterLanes>(
        src: &[u8],
        stride: usize,
        w: usize,
        out: &mut [super::HadamardTile8x8],
    ) {
        let columns = w / 8;
        for (ty, row) in out.chunks_exact_mut(columns).enumerate() {
            for (tx, tile) in row.iter_mut().enumerate() {
                let origin = ty * 8 * stride + tx * 8;
                let rows = core::array::from_fn(|y| {
                    // SAFETY: row y of the tile is inside the block (caller
                    // contract).
                    unsafe { V::load_u8_at(src.as_ptr().add(origin + y * stride)) }
                });
                single_tile(rows, tile);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HadamardEdge, HadamardTile8x8, hadamard_8x8_tiles};

    /// The 8x8 SATD of `src` against `pred` (both 8x8, stride 8).
    fn satd(src: &[u8; 64], pred: &[u8; 64]) -> u32 {
        crate::pixel::scalar::satd_tiled::<8>(src, 8, pred, 8, 8, 8)
    }

    fn source(seed: u32) -> [u8; 64] {
        core::array::from_fn(|i| {
            let x = (i as u32).wrapping_mul(2_654_435_761).wrapping_add(seed);
            (x >> 13) as u8
        })
    }

    fn tile_of(samples: &[u8; 64]) -> HadamardTile8x8 {
        let mut tile = [HadamardTile8x8::default()];
        hadamard_8x8_tiles(samples, 8, 8, 8, &mut tile);
        tile[0]
    }

    #[test]
    fn sparse_predictions_match_the_satd() {
        for seed in 0..64 {
            let src = source(seed);
            let edge = source(seed + 1000);
            let above: [u8; 8] = edge[..8].try_into().unwrap();
            let left: [u8; 8] = edge[8..16].try_into().unwrap();
            let quads = [edge[16], edge[17], edge[18], edge[19]];
            let tile = tile_of(&src);
            let vertical: [u8; 64] = core::array::from_fn(|i| above[i % 8]);
            let horizontal: [u8; 64] = core::array::from_fn(|i| left[i / 8]);
            let dc = [edge[20]; 64];
            let quadrant: [u8; 64] = core::array::from_fn(|i| quads[(i / 32) * 2 + (i % 8) / 4]);
            assert_eq!(
                tile.satd_vertical(&HadamardEdge::new(&above)),
                satd(&src, &vertical)
            );
            assert_eq!(
                tile.satd_horizontal(&HadamardEdge::new(&left)),
                satd(&src, &horizontal)
            );
            assert_eq!(tile.satd_dc(edge[20]), satd(&src, &dc));
            assert_eq!(tile.satd_quadrant_dc(quads), satd(&src, &quadrant));
        }
    }

    #[test]
    fn extremes_match_the_satd() {
        let white = [255u8; 64];
        let black = [0u8; 64];
        let checker: [u8; 64] = core::array::from_fn(|i| {
            if (i / 8 + i).is_multiple_of(2) {
                255
            } else {
                0
            }
        });
        for src in [white, black, checker] {
            let tile = tile_of(&src);
            for edge in [[0u8; 8], [255; 8], [0, 255, 0, 255, 0, 255, 0, 255]] {
                let edge_t = HadamardEdge::new(&edge);
                let vertical: [u8; 64] = core::array::from_fn(|i| edge[i % 8]);
                let horizontal: [u8; 64] = core::array::from_fn(|i| edge[i / 8]);
                assert_eq!(tile.satd_vertical(&edge_t), satd(&src, &vertical));
                assert_eq!(tile.satd_horizontal(&edge_t), satd(&src, &horizontal));
            }
            for quads in [[0, 255, 255, 0], [255, 0, 0, 255], [0; 4], [255; 4]] {
                let quadrant: [u8; 64] =
                    core::array::from_fn(|i| quads[(i / 32) * 2 + (i % 8) / 4]);
                assert_eq!(tile.satd_quadrant_dc(quads), satd(&src, &quadrant));
            }
        }
    }
}
