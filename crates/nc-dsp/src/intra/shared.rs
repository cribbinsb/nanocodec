//! Shared DC, axis-aligned, AV1 smooth and Paeth intra prediction, and the
//! edges every AV1 predictor reads. AV1's directional modes at any angle are
//! in [`directional`], its recursive filter intra in [`filter`]; the
//! decoder's predictions of every block shape, with the edge filter,
//! upsampling and chroma from luma, in [`av1_block`]. The AV2
//! kernels (all modes, AVM edge rules) are in [`av2`].
//!
//! Prediction formulas, edge defaults and smooth weights follow libaom
//! `aom_dsp/intrapred.c`, `intrapred_common.h` and `av1/common/reconintra.c`
//! (BSD-2-Clause, Copyright (c) 2016, Alliance for Open Media;
//! see `THIRD_PARTY.md`).

pub mod av1_block;
pub mod av2;
pub mod directional;
pub mod filter;
#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
pub(crate) mod paeth_word_x86;
mod row_fill;
#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
pub(crate) mod smooth_avx2;

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
pub(crate) mod smooth_word_x86;
#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
mod word_rows_x86;

#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
pub(crate) mod smooth_word_neon;

pub use filter::FilterIntraMode;
pub use row_fill::fill_left_16x16;

use nc_common::{BitDepth, Plane, PlaneView, PlaneViewMut, Sample};

/// Base value when no neighbours are available: `1 << (BitDepth - 1)`.
const DC_NO_NEIGHBOURS: u8 = 128;
/// Largest square AV1 intra block in our subset.
const MAX_INTRA_SIZE: usize = 64;
/// Edge samples kept per side: the block's own and as many beyond it
/// (above-right, below-left), which directional prediction reads.
const EDGE_LEN: usize = 2 * MAX_INTRA_SIZE;
/// Smooth weights have eight fractional bits (AV1 §7.11.2).
pub(crate) const SMOOTH_SHIFT: u32 = 8;
pub(crate) const SMOOTH_SCALE: u32 = 1 << SMOOTH_SHIFT;

/// The DC prediction value of the `size`×`size` block at `(x, y)` of
/// `plane`, from the already-reconstructed row above and column to the
/// left. `have_above` / `have_left` say whether those neighbours exist
/// (they do not at the top or left edge of the tile).
#[must_use]
pub fn dc_value(
    plane: &Plane,
    x: usize,
    y: usize,
    size: usize,
    have_above: bool,
    have_left: bool,
) -> u8 {
    // One window of the plane: the block with the row above and the column
    // to the left that exist, so the bounds are checked once for both edges
    // (with the edge sums below: 215 -> 183 instructions a call, AV1
    // veryfast key frame -0.7 %, x86 callgrind 2026-11-25; streams
    // identical).
    let (left, above) = (usize::from(have_left), usize::from(have_above));
    let window = plane
        .region(
            (x - left) as isize,
            (y - above) as isize,
            size + left,
            size + above,
        )
        .expect("the block and its edges lie inside the plane");
    dc_value_of_window(&window, size, have_above, have_left)
}

/// [`dc_value`] from `window`: the block with the row above it and the
/// column to its left where those exist (`have_above` / `have_left`), for a
/// caller that reads the window itself (e.g. from a `Source`).
#[inline]
#[must_use]
pub fn dc_value_of_window(
    window: &PlaneView<'_>,
    size: usize,
    have_above: bool,
    have_left: bool,
) -> u8 {
    let (left, above) = (usize::from(have_left), usize::from(have_above));
    let (data, stride) = (window.data(), window.stride());
    let above_sum = || -> u32 { row_sum(&data[left..left + size]) };
    let left_sum = || -> u32 { column_sum(&data[above * stride..], stride, size) };
    rounded_dc(size, (have_above, have_left), (above_sum, left_sum)) as u8
}

/// [`dc_value`] from the edges as separate views: the row above the block
/// (`above`, `size`×1) and the column to its left (`left`, 1×`size`), each
/// `None` where that neighbour does not exist. For a picture read by block
/// (`nc_common::Source`), where the block and its left column may lie in
/// different stretches of samples (one in place, one in an edge strip).
#[must_use]
pub fn dc_value_of_edges(
    above: Option<PlaneView<'_>>,
    left: Option<PlaneView<'_>>,
    size: usize,
) -> u8 {
    let above_sum = || -> u32 { above.map_or(0, |row| row_sum(&row.row(0)[..size])) };
    let left_sum =
        || -> u32 { left.map_or(0, |column| column_sum(column.data(), column.stride(), size)) };
    rounded_dc(
        size,
        (above.is_some(), left.is_some()),
        (above_sum, left_sum),
    ) as u8
}

/// [`dc_value_of_edges`] of the `size`-square block at `(x, y)` of a source
/// plane: the row above where `y > 0`, the column to the left where `x > 0`.
/// The DC prediction from source neighbours that key-frame planners price
/// before any reconstruction exists (AV2, HEVC, VP9).
#[must_use]
pub fn source_dc_value(plane: &nc_common::SourcePlane<'_>, x: usize, y: usize, size: usize) -> u8 {
    dc_value_of_edges(
        (y > 0).then(|| plane.block(x, y - 1, size, 1)),
        (x > 0).then(|| plane.block(x - 1, y, 1, size)),
        size,
    )
}

/// Average the available edge samples with the square-block rounding.
#[inline]
fn rounded_dc(
    size: usize,
    (have_above, have_left): (bool, bool),
    (above_sum, left_sum): (impl FnOnce() -> u32, impl FnOnce() -> u32),
) -> u32 {
    let log2 = size.trailing_zeros();
    let half = (size / 2) as u32;
    match (have_above, have_left) {
        // (w + h) = 2 * size, so the spec's division is an exact shift here.
        (true, true) => (above_sum() + left_sum() + size as u32) >> (log2 + 1),
        (true, false) => (above_sum() + half) >> log2,
        (false, true) => (left_sum() + half) >> log2,
        (false, false) => u32::from(DC_NO_NEIGHBOURS),
    }
}

/// The sum of a row of edge samples. The AV1 block sides each get a loop of
/// constant length (a few vector operations): the key-frame planner asks for
/// the DC of every node of every plane, mostly 4 to 16 samples a side, where
/// a loop of unknown length spends more on its set-up than on the sum.
fn row_sum(row: &[u8]) -> u32 {
    fn fixed<const N: usize>(row: &[u8]) -> u32 {
        row.first_chunk::<N>()
            .map_or(0, |row| row.iter().map(|&v| u32::from(v)).sum())
    }
    match row.len() {
        4 => fixed::<4>(row),
        8 => fixed::<8>(row),
        16 => fixed::<16>(row),
        32 => fixed::<32>(row),
        64 => fixed::<64>(row),
        _ => row.iter().map(|&v| u32::from(v)).sum(),
    }
}

/// The sum of the `size` samples of a column: every `stride`th sample of
/// `data` from its first. One length check covers the walk.
fn column_sum(data: &[u8], stride: usize, size: usize) -> u32 {
    let column = &data[..=(size - 1) * stride];
    let (mut sum, mut at) = (0, 0);
    while at < column.len() {
        sum += u32::from(column[at]);
        at += stride;
    }
    sum
}

/// The supported AV1 luma intra modes, with their standard symbol values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum IntraMode {
    /// Mean of the available above/left edges.
    #[default]
    Dc = 0,
    /// Copy the above edge down each column (90 degrees).
    Vertical = 1,
    /// Copy the left edge across each row (180 degrees).
    Horizontal = 2,
    /// Directional, 45 degrees (from the above-right).
    D45 = 3,
    /// Directional, 135 degrees (from the above-left).
    D135 = 4,
    /// Directional, 113 degrees.
    D113 = 5,
    /// Directional, 157 degrees.
    D157 = 6,
    /// Directional, 203 degrees (from the below-left).
    D203 = 7,
    /// Directional, 67 degrees.
    D67 = 8,
    /// Blend both edges toward the opposite corner estimates.
    Smooth = 9,
    /// Smooth interpolation down each column.
    SmoothVertical = 10,
    /// Smooth interpolation across each row.
    SmoothHorizontal = 11,
    /// Choose the edge sample nearest a planar extrapolation.
    Paeth = 12,
}

impl IntraMode {
    /// Modes requiring no directional-angle syntax.
    pub const NON_DIRECTIONAL: [Self; 5] = [
        Self::Dc,
        Self::Smooth,
        Self::SmoothVertical,
        Self::SmoothHorizontal,
        Self::Paeth,
    ];
    /// The non-directional set plus vertical and horizontal prediction.
    pub const EXTENDED: [Self; 7] = [
        Self::Dc,
        Self::Vertical,
        Self::Horizontal,
        Self::Smooth,
        Self::SmoothVertical,
        Self::SmoothHorizontal,
        Self::Paeth,
    ];

    /// The six directional modes that are neither vertical nor horizontal.
    pub const OBLIQUE: [Self; 6] = [
        Self::D45,
        Self::D135,
        Self::D113,
        Self::D157,
        Self::D203,
        Self::D67,
    ];
    /// Every mode, in symbol order.
    pub const ALL: [Self; 13] = [
        Self::Dc,
        Self::Vertical,
        Self::Horizontal,
        Self::D45,
        Self::D135,
        Self::D113,
        Self::D157,
        Self::D203,
        Self::D67,
        Self::Smooth,
        Self::SmoothVertical,
        Self::SmoothHorizontal,
        Self::Paeth,
    ];

    /// The mode's `YMode` symbol.
    #[must_use]
    pub const fn symbol(self) -> usize {
        self as usize
    }

    /// The mode with `YMode` symbol `symbol`, if it is one.
    #[must_use]
    pub fn from_symbol(symbol: usize) -> Option<Self> {
        Self::ALL.get(symbol).copied()
    }

    /// The nominal angle in degrees of a directional mode (AV1
    /// `Mode_To_Angle`).
    #[must_use]
    pub const fn nominal_angle(self) -> Option<u16> {
        match self {
            Self::Vertical => Some(90),
            Self::Horizontal => Some(180),
            Self::D45 => Some(45),
            Self::D135 => Some(135),
            Self::D113 => Some(113),
            Self::D157 => Some(157),
            Self::D203 => Some(203),
            Self::D67 => Some(67),
            _ => None,
        }
    }

    /// The `angle_delta_y` CDF index of a directional mode
    /// (`YMode - V_PRED`), or `None` for modes without an angle.
    #[must_use]
    pub const fn angle_context(self) -> Option<usize> {
        match self.nominal_angle() {
            Some(_) => Some(self.symbol() - Self::Vertical.symbol()),
            None => None,
        }
    }
}

/// Which edge samples beyond the block's own side are available (AV1
/// §5.11.35 `haveAboveRt` / `haveBelowLft`). Unavailable ones repeat the
/// last available sample.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EdgeExtension {
    /// The row above continues to the right of the block.
    pub above_right: bool,
    /// The column to the left continues below the block.
    pub below_left: bool,
}

/// Reconstructed neighbours for a square prediction, extended exactly as
/// AV1 specifies when the above or left tile edge is missing. Samples of
/// any depth (`T`); the encoder's constructors are 8-bit.
#[derive(Debug)]
pub struct IntraEdges<T: Sample = u8> {
    /// `AboveRow[0..2n]`, clamped to the picture as AV1 §7.11.2 reads it.
    above: [T; EDGE_LEN],
    /// `LeftCol[0..2n]`.
    left: [T; EDGE_LEN],
    corner: T,
    dc: IntraDc<T>,
    size: usize,
}

#[derive(Debug, Clone, Copy)]
enum IntraDc<T> {
    Constant(T),
    Gathered { above: bool, left: bool },
}

/// `1 << (BitDepth − 1)` (`base` of AV1 §7.11.2 when no neighbour is
/// available) as a sample, with the `AboveRow` (`− 1`) and `LeftCol`
/// (`+ 1`) defaults.
pub(crate) fn no_neighbour_values<T: Sample>(depth: BitDepth) -> (T, T, T) {
    let mid = depth.mid();
    (T::from_i32(mid), T::from_i32(mid - 1), T::from_i32(mid + 1))
}

impl IntraEdges {
    /// Read the available neighbours of the square at `(x, y)`, with no
    /// samples beyond its own side (enough for every non-directional mode
    /// and for vertical and horizontal).
    ///
    /// # Panics
    ///
    /// If `size` is not 4/8/16/32/64 or the block lies outside `plane`.
    #[must_use]
    pub fn new(plane: &Plane, x: usize, y: usize, size: usize) -> Self {
        Self::extended(plane, x, y, size, EdgeExtension::default())
    }

    /// Read the neighbours of the square at `(x, y)` as AV1 §7.11.2 forms
    /// `AboveRow` and `LeftCol`: `2 * size` samples each, the part beyond
    /// the block read only where `extension` says it is decoded, and every
    /// read clamped to the picture (whose size is the coded `MiCols` /
    /// `MiRows` area).
    ///
    /// # Panics
    ///
    /// If `size` is not 4/8/16/32/64 or the block lies outside `plane`.
    #[must_use]
    pub fn extended(
        plane: &Plane,
        x: usize,
        y: usize,
        size: usize,
        extension: EdgeExtension,
    ) -> Self {
        assert!([4, 8, 16, 32, 64].contains(&size));
        let view = plane.view();
        assert!(x + size <= view.width() && y + size <= view.height());
        let (have_above, have_left) = (y > 0, x > 0);
        let mut edges = Self {
            above: [0; EDGE_LEN],
            left: [0; EDGE_LEN],
            corner: DC_NO_NEIGHBOURS,
            // Directional and smooth predictors never read the DC value.
            dc: IntraDc::Gathered {
                above: have_above,
                left: have_left,
            },
            size,
        };
        let edge_len = 2 * size;
        let reach = |extended: bool| if extended { edge_len } else { size };
        let data = view.data();
        let stride = view.stride();
        if have_above {
            let row = (y - 1) * stride;
            let limit = (x + reach(extension.above_right) - 1).min(view.width() - 1);
            // The row up to `limit`, then its last sample repeated: a copy
            // and a fill rather than a clamp per sample (the clamped loop
            // was ~0.2% of AV1 Default's instructions, crowd 720p).
            let (inside, beyond) = edges.above[..edge_len].split_at_mut(limit + 1 - x);
            inside.copy_from_slice(&data[row + x..=row + limit]);
            beyond.fill(data[row + limit]);
        } else {
            let fill = if have_left {
                data[y * stride + (x - 1)]
            } else {
                DC_NO_NEIGHBOURS - 1
            };
            edges.above[..edge_len].fill(fill);
        }
        if have_left {
            let limit = (y + reach(extension.below_left) - 1).min(view.height() - 1);
            let count = limit + 1 - y;
            let (inside, beyond) = edges.left[..edge_len].split_at_mut(count);
            // Single slice walk over rows y..=limit at column x - 1, then
            // repeat the last sample.
            let first = y * stride + (x - 1);
            let last = limit * stride + (x - 1);
            let col = &data[first..=last];
            let mut at = 0;
            for sample in inside {
                *sample = col[at];
                at += stride;
            }
            beyond.fill(data[last]);
        } else {
            let fill = if have_above {
                data[(y - 1) * stride + x]
            } else {
                DC_NO_NEIGHBOURS + 1
            };
            edges.left[..edge_len].fill(fill);
        }
        edges.corner = match (have_above, have_left) {
            (true, true) => data[(y - 1) * stride + (x - 1)],
            (true, false) => data[(y - 1) * stride + x],
            (false, true) => data[y * stride + (x - 1)],
            (false, false) => DC_NO_NEIGHBOURS,
        };
        edges
    }
}

#[cfg(target_arch = "x86_64")]
impl IntraEdges {
    /// The caller selects a basic prediction on a checked AVX2 or Ice Lake table.
    #[inline]
    #[allow(unsafe_code)]
    pub(crate) unsafe fn predict_byte_axis(&self, mode: IntraMode, dst: &mut PlaneViewMut<'_>) {
        use row_fill::ByteRows;
        let rows = match mode {
            IntraMode::Dc => ByteRows::Constant(self.gathered_dc()),
            IntraMode::Vertical => ByteRows::Above(&self.above),
            IntraMode::Horizontal => ByteRows::Left(&self.left),
            _ => unreachable!("basic AV1 intra mode"),
        };
        // SAFETY: the prepared square has legal sides and the caller selected AVX2.
        unsafe { row_fill::predict_byte_rows(rows, (self.size, self.size), dst) };
    }
}

impl<T: Sample> IntraEdges<T> {
    /// Fill a square destination using the selected mode (no clip: every
    /// mode here interpolates or copies edge samples, so it holds at any
    /// depth).
    ///
    /// # Panics
    ///
    /// If the destination does not match the square edge size.
    pub fn predict(&self, mode: IntraMode, dst: &mut PlaneViewMut<'_, T>) {
        let n = self.size;
        assert!(dst.width() == n && dst.height() == n);
        if mode == IntraMode::Dc {
            dst.fill(self.gathered_dc());
            return;
        }
        if let Some(angle) = mode.nominal_angle()
            && !matches!(mode, IntraMode::Vertical | IntraMode::Horizontal)
        {
            self.predict_angle(angle, dst);
            return;
        }
        match mode {
            IntraMode::Vertical => {
                (0..n).for_each(|y| dst.row_mut(y)[..n].copy_from_slice(&self.above[..n]));
            }
            IntraMode::Horizontal => (0..n).for_each(|y| dst.row_mut(y)[..n].fill(self.left[y])),
            IntraMode::Paeth => self.predict_paeth(dst),
            IntraMode::Smooth | IntraMode::SmoothVertical | IntraMode::SmoothHorizontal => {
                self.predict_smooth(mode, dst);
            }
            _ => unreachable!("DC and oblique directions handled above"),
        }
    }

    fn gathered_dc(&self) -> T {
        match self.dc {
            IntraDc::Constant(base) => base,
            IntraDc::Gathered { above, left } => {
                let n = self.size;
                let sum = |edge: &[T]| edge[..n].iter().map(|&pixel| -> u32 { pixel.into() }).sum();
                let edges = (|| sum(&self.above), || sum(&self.left));
                T::from_i32(rounded_dc(n, (above, left), edges) as i32)
            }
        }
    }

    /// Paeth prediction (AV1 §7.11.2.2), the scalar reference of the
    /// `crate::intra::av1` kernels.
    fn predict_paeth(&self, dst: &mut PlaneViewMut<'_, T>) {
        let n = self.size;
        for (y, &left) in self.left[..n].iter().enumerate() {
            for (pixel, &top) in dst.row_mut(y)[..n].iter_mut().zip(&self.above[..n]) {
                *pixel = paeth(left, top, self.corner);
            }
        }
    }

    /// Smooth prediction (AV1 §7.11.2.6), `mode` one of the three smooth
    /// modes; the scalar reference of the `crate::intra::av1` kernels.
    fn predict_smooth(&self, mode: IntraMode, dst: &mut PlaneViewMut<'_, T>) {
        let n = self.size;
        let weights = smooth_weights(n);
        let (bottom, right): (u32, u32) = (self.left[n - 1].into(), self.above[n - 1].into());
        for (y, (&wy, &left)) in weights.iter().zip(&self.left[..n]).enumerate() {
            let wy = u32::from(wy);
            let left: u32 = left.into();
            let row = dst.row_mut(y)[..n]
                .iter_mut()
                .zip(&self.above[..n])
                .zip(weights);
            for ((pixel, &top), &wx) in row {
                let wx = u32::from(wx);
                let top: u32 = top.into();
                let vertical = wy * top + (SMOOTH_SCALE - wy) * bottom;
                let horizontal = wx * left + (SMOOTH_SCALE - wx) * right;
                *pixel = T::from_i32(match mode {
                    IntraMode::Smooth => {
                        (vertical + horizontal + SMOOTH_SCALE) >> (SMOOTH_SHIFT + 1)
                    }
                    IntraMode::SmoothVertical => (vertical + SMOOTH_SCALE / 2) >> SMOOTH_SHIFT,
                    _ => (horizontal + SMOOTH_SCALE / 2) >> SMOOTH_SHIFT,
                } as i32);
            }
        }
    }

    /// The block side.
    pub(crate) fn size(&self) -> usize {
        self.size
    }

    /// `AboveRow[0..size]`.
    pub(crate) fn above_row(&self) -> &[T] {
        &self.above[..self.size]
    }

    /// `LeftCol[0..size]`.
    pub(crate) fn left_column(&self) -> &[T] {
        &self.left[..self.size]
    }

    /// `AboveRow[-1]`.
    pub(crate) fn corner(&self) -> T {
        self.corner
    }
}

/// The smooth weights of a block side (4, 8, 16, 32 or 64). Every weight
/// is in `4..=255`, so it and `256 − weight` fit a byte.
pub(crate) fn smooth_weights(side: usize) -> &'static [u8] {
    &SMOOTH_WEIGHTS[side - 4..2 * side - 4]
}

/// Paeth's choice among `left`, `top` and `corner` (AV1 and AV2 alike).
pub(crate) fn paeth<T: Sample>(left: T, top: T, corner: T) -> T {
    let base = left.to_i32() + top.to_i32() - corner.to_i32();
    let dl = (base - left.to_i32()).abs();
    let dt = (base - top.to_i32()).abs();
    let dc = (base - corner.to_i32()).abs();
    if dl <= dt && dl <= dc {
        left
    } else if dt <= dc {
        top
    } else {
        corner
    }
}

/// AV1 smooth weights for sizes 4, 8, 16, 32 and 64, concatenated.
const SMOOTH_WEIGHTS: [u8; 124] = [
    255, 149, 85, 64, 255, 197, 146, 105, 73, 50, 37, 32, 255, 225, 196, 170, 145, 123, 102, 84,
    68, 54, 43, 33, 26, 20, 17, 16, 255, 240, 225, 210, 196, 182, 169, 157, 145, 133, 122, 111,
    101, 92, 83, 74, 66, 59, 52, 45, 39, 34, 29, 25, 21, 17, 14, 12, 10, 9, 8, 8, 255, 248, 240,
    233, 225, 218, 210, 203, 196, 189, 182, 176, 169, 163, 156, 150, 144, 138, 133, 127, 121, 116,
    111, 106, 101, 96, 91, 86, 82, 77, 73, 69, 65, 61, 57, 54, 50, 47, 44, 41, 38, 35, 32, 29, 27,
    25, 22, 20, 18, 16, 15, 13, 12, 10, 9, 8, 7, 6, 6, 5, 5, 4, 4, 4,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_edges_stay_flat_with_either_neighbour_missing() {
        for n in [4, 8, 16, 32, 64] {
            let mut plane = Plane::new(2 * n, 2 * n, 0).unwrap();
            plane.view_mut().fill(73);
            for (x, y) in [(n, n), (0, n), (n, 0)] {
                let edges = IntraEdges::new(&plane, x, y, n);
                for mode in IntraMode::EXTENDED {
                    let mut dst = Plane::new(n, n, 0).unwrap();
                    edges.predict(mode, &mut dst.view_mut());
                    for row in 0..n {
                        assert!(
                            dst.view().row(row).iter().all(|&pixel| pixel == 73),
                            "{mode:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn tile_corner_defaults_and_smooth_rounding() {
        let plane = Plane::new(8, 8, 0).unwrap();
        let edges = IntraEdges::new(&plane, 0, 0, 8);
        let mut dst = Plane::new(8, 8, 0).unwrap();
        for (mode, value) in [
            (IntraMode::Dc, 128),
            (IntraMode::Vertical, 127),
            (IntraMode::Horizontal, 129),
            (IntraMode::Paeth, 128),
        ] {
            edges.predict(mode, &mut dst.view_mut());
            assert!((0..8).all(|y| dst.view().row(y).iter().all(|&v| v == value)));
        }
        edges.predict(IntraMode::SmoothVertical, &mut dst.view_mut());
        assert_eq!(dst.view().row(0)[0], 127);
        assert_eq!(dst.view().row(7)[0], 129);
        edges.predict(IntraMode::SmoothHorizontal, &mut dst.view_mut());
        assert_eq!(dst.view().row(0)[0], 129);
        assert_eq!(dst.view().row(0)[7], 127);
    }

    #[test]
    fn smooth_four_by_four_has_known_corner_values() {
        let mut plane = Plane::new(8, 8, 0).unwrap();
        plane.view_mut().row_mut(3)[4..8].copy_from_slice(&[10, 20, 30, 40]);
        for (row, value) in [50, 60, 70, 80].into_iter().enumerate() {
            plane.view_mut().row_mut(4 + row)[3] = value;
        }
        let edges = IntraEdges::new(&plane, 4, 4, 4);
        let mut dst = Plane::new(4, 4, 0).unwrap();
        edges.predict(IntraMode::Smooth, &mut dst.view_mut());
        assert_eq!(
            [
                dst.view().row(0)[0],
                dst.view().row(0)[3],
                dst.view().row(3)[0],
                dst.view().row(3)[3]
            ],
            [30, 41, 71, 60]
        );
    }

    #[test]
    fn gathered_dc_matches_the_direct_edge_reader() {
        let mut plane = Plane::new(68, 68, 8).unwrap();
        let mut view = plane.view_mut();
        for y in 0..68 {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                *sample = (x * 31 + y * 67) as u8;
            }
        }
        for size in [4, 8, 16, 32, 64] {
            for (x, y) in [(0, 0), (0, 4), (4, 0), (4, 4)] {
                let edges = IntraEdges::new(&plane, x, y, size);
                assert_eq!(
                    edges.gathered_dc(),
                    dc_value(&plane, x, y, size, y > 0, x > 0),
                );
                let view = plane.view();
                assert_eq!(
                    edges.gathered_dc(),
                    dc_value_of_edges(
                        (y > 0).then(|| view.sub_view(x, y - 1, size, 1).unwrap()),
                        (x > 0).then(|| view.sub_view(x - 1, y, 1, size).unwrap()),
                        size,
                    ),
                );
            }
        }
    }

    #[test]
    fn paeth_ties_prefer_left_then_above() {
        assert_eq!(paeth::<u8>(0, 30, 20), 0);
        assert_eq!(paeth::<u8>(30, 0, 20), 0);
        assert_eq!(paeth::<u8>(50, 10, 30), 30);
    }
}
