//! An owned plane of samples (`u8`, or `u16` for more than 8 bits; see
//! [`crate::sample`]) with aligned rows and a padded border.
//!
//! Motion compensation reads blocks that hang off the picture edge, and
//! sub-pixel filters read a few samples beyond every block. Rather than
//! clamping coordinates in inner loops, every plane keeps a border around the
//! visible area. [`Plane::extend_borders`] fills it with the nearest edge
//! sample, which is exactly the edge behaviour all three codecs specify for
//! out-of-picture references.
//!
//! Memory layout (one allocation, `stride` samples per row):
//!
//! ```text
//!   <- pad_x -> <------ width ------> <- pad_x (+ alignment slack) ->
//!   +---------+---------------------+---------------------------------+  ^
//!   |                     border rows (top)                          |  border
//!   +---------+---------------------+---------------------------------+  v
//!   |  left   |   visible samples   |  right                          |
//!   +---------+---------------------+---------------------------------+
//!   |                     border rows (bottom)                       |
//!   +----------------------------------------------------------------+
//! ```
//!
//! `pad_x` is the requested border rounded up to [`ROW_ALIGNMENT`] bytes, so
//! the first visible sample of every row is aligned.

use crate::aligned::AlignedBuf;
use crate::error::{Error, Result};
use crate::sample::Sample;
use crate::view::{PlaneView, PlaneViewMut, required_len};

/// Alignment of the first visible sample of every row, in bytes. One cache
/// line, and a multiple of every SIMD register width we use.
pub const ROW_ALIGNMENT: usize = 64;

/// Largest supported plane dimension: the largest VP9 and AV1 frame side.
const MAX_DIMENSION: usize = 1 << 16;
/// Largest plane area in samples, padding included; with
/// [`MAX_DIMENSION`] it keeps all offset arithmetic far from overflow on
/// 32-bit targets (wasm32).
const MAX_AREA: usize = 1 << 28;

/// An owned plane of samples. See the module documentation for layout.
#[derive(Debug, Clone)]
pub struct Plane<T: Sample = u8> {
    buf: AlignedBuf<T>,
    width: usize,
    height: usize,
    stride: usize,
    pad_x: usize,
    pad_y: usize,
    rows: usize,
}

/// Where a plane's samples lie in its buffer.
struct Layout {
    stride: usize,
    rows: usize,
    pad_x: usize,
}

impl<T: Sample> Plane<T> {
    /// The layout of a `width` x `height` plane with `border`.
    ///
    /// # Errors
    ///
    /// As [`Plane::new`].
    fn layout(width: usize, height: usize, border: usize) -> Result<Layout> {
        if width == 0 || height == 0 {
            return Err(Error::InvalidDimensions {
                width,
                height,
                reason: "plane dimensions must be non-zero",
            });
        }
        if width > MAX_DIMENSION || height > MAX_DIMENSION || border > MAX_DIMENSION {
            return Err(Error::InvalidDimensions {
                width,
                height,
                reason: "plane dimension or border too large",
            });
        }
        let pad_x = border.next_multiple_of(ROW_ALIGNMENT / T::BYTES);
        let stride = conflict_free_stride::<T>(width + 2 * pad_x);
        let rows = height + 2 * border;
        if stride.checked_mul(rows).is_none_or(|area| area > MAX_AREA) {
            return Err(Error::InvalidDimensions {
                width,
                height,
                reason: "plane area too large",
            });
        }
        Ok(Layout {
            stride,
            rows,
            pad_x,
        })
    }

    /// Heap bytes [`Plane::new`] of the same arguments allocates.
    ///
    /// # Errors
    ///
    /// As [`Plane::new`].
    pub(crate) fn bytes_of(width: usize, height: usize, border: usize) -> Result<usize> {
        let Layout { stride, rows, .. } = Self::layout(width, height, border)?;
        Ok(AlignedBuf::<T>::bytes_of(stride * rows, ROW_ALIGNMENT))
    }

    /// A zeroed `width` x `height` plane with at least `border` samples of
    /// padding on every side.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidDimensions`] if a dimension is zero, or a dimension or
    /// the border exceeds the supported maximum.
    pub fn new(width: usize, height: usize, border: usize) -> Result<Self> {
        let Layout {
            stride,
            rows,
            pad_x,
        } = Self::layout(width, height, border)?;
        Ok(Self {
            buf: AlignedBuf::zeroed(stride * rows, ROW_ALIGNMENT),
            width,
            height,
            stride,
            pad_x,
            pad_y: border,
            rows,
        })
    }

    /// Heap bytes this plane holds: its samples, borders and alignment
    /// slack (what an account of an owner's memory adds up).
    #[must_use]
    pub fn allocated_bytes(&self) -> usize {
        self.buf.allocated_bytes()
    }

    /// Visible samples per row.
    #[must_use]
    pub fn width(&self) -> usize {
        self.width
    }

    /// Visible rows.
    #[must_use]
    pub fn height(&self) -> usize {
        self.height
    }

    /// Samples between the starts of consecutive rows.
    #[must_use]
    pub fn stride(&self) -> usize {
        self.stride
    }

    /// Padding available on both sides of each row.
    #[must_use]
    pub fn border_x(&self) -> usize {
        self.pad_x.min(self.stride - self.pad_x - self.width)
    }

    /// Padding rows available both above and below the visible area.
    #[must_use]
    pub fn border_y(&self) -> usize {
        self.pad_y.min(self.rows - self.pad_y - self.height)
    }

    /// The visible area.
    // Backends take this view per transform block; out of line it measured
    // ~66 instructions per call (callgrind, HEVC code_residual).
    #[must_use]
    #[inline]
    pub fn view(&self) -> PlaneView<'_, T> {
        self.region(0, 0, self.width, self.height)
            .expect("the visible area is always inside the plane")
    }

    /// The visible area, writable.
    #[inline]
    pub fn view_mut(&mut self) -> PlaneViewMut<'_, T> {
        let (width, height) = (self.width, self.height);
        self.region_mut(0, 0, width, height)
            .expect("the visible area is always inside the plane")
    }

    /// The visible area, writable, with its slice running on to the end of
    /// the plane's buffer (through the border below and to the right):
    /// for kernels that read and write back whole groups of lines past the
    /// visible edge, unchanged.
    #[inline]
    pub fn view_mut_to_end(&mut self) -> PlaneViewMut<'_, T> {
        let (width, height, stride) = (self.width, self.height, self.stride);
        let samples = self
            .samples_at_mut(0, 0, width, height)
            .expect("the visible area is always inside the plane");
        PlaneViewMut::new(samples, stride, width, height).expect("the plane holds its visible area")
    }

    /// The whole padded area as one view: `width + 2 * border_x` by
    /// `height + 2 * border_y` samples, with visible sample (0, 0) at
    /// (`border_x`, `border_y`). Motion searches index candidate blocks in
    /// this view directly instead of creating one view per candidate.
    #[must_use]
    pub fn padded_view(&self) -> PlaneView<'_, T> {
        let (pad_x, pad_y) = (self.border_x(), self.border_y());
        let (width, height) = (self.width + 2 * pad_x, self.height + 2 * pad_y);
        self.region(-(pad_x as isize), -(pad_y as isize), width, height)
            .expect("the padded area is the whole plane")
    }

    /// The `width` x `height` window whose top-left sample is at (`x`, `y`)
    /// in visible coordinates. Negative and past-the-edge coordinates reach
    /// into the border. `None` if the window leaves the padded area.
    #[must_use]
    #[allow(
        clippy::inline_always,
        reason = "called per kernel invocation; out of line it measured ~65 instructions per call (callgrind)"
    )]
    #[inline(always)]
    pub fn region(
        &self,
        x: isize,
        y: isize,
        width: usize,
        height: usize,
    ) -> Option<PlaneView<'_, T>> {
        let start = self.offset_of(x, y, width, height)?;
        let len = required_len(width, height, self.stride);
        // `offset_of` checked the window against the padded area, so
        // `stride >= width` and the slice covers every row.
        let data = self.buf.as_slice().get(start..start + len)?;
        Some(PlaneView::from_validated(data, self.stride, width, height))
    }

    /// Writable version of [`Plane::region`].
    #[allow(
        clippy::inline_always,
        reason = "called per kernel invocation; out of line it measured ~65 instructions per call (callgrind)"
    )]
    #[inline(always)]
    pub fn region_mut(
        &mut self,
        x: isize,
        y: isize,
        width: usize,
        height: usize,
    ) -> Option<PlaneViewMut<'_, T>> {
        let start = self.offset_of(x, y, width, height)?;
        let len = required_len(width, height, self.stride);
        let stride = self.stride;
        // As in `region`.
        let data = self.buf.as_mut_slice().get_mut(start..start + len)?;
        Some(PlaneViewMut::from_validated(data, stride, width, height))
    }

    /// The samples from the top-left of the `width` x `height` window at
    /// (`x`, `y`) (as [`Plane::region`]) to the end of the plane, rows
    /// [`Plane::stride`] apart: for kernels that check their footprint
    /// themselves, without building a view per call. `None` if the window
    /// leaves the padded area.
    #[must_use]
    #[inline]
    pub fn samples_at(&self, x: isize, y: isize, width: usize, height: usize) -> Option<&[T]> {
        let start = self.offset_of(x, y, width, height)?;
        Some(&self.buf.as_slice()[start..])
    }

    /// Writable version of [`Plane::samples_at`].
    #[inline]
    pub fn samples_at_mut(
        &mut self,
        x: isize,
        y: isize,
        width: usize,
        height: usize,
    ) -> Option<&mut [T]> {
        let start = self.offset_of(x, y, width, height)?;
        Some(&mut self.buf.as_mut_slice()[start..])
    }

    /// Fill the border by replicating the nearest visible sample.
    ///
    /// Call after the visible area changes (e.g. after reconstructing a
    /// reference frame) and before motion compensation reads from it.
    pub fn extend_borders(&mut self) {
        self.extend_border_rows(0..self.height);
    }

    /// Replicate edge samples into the border beside the visible `rows`,
    /// and above or below them when they include the first or last row: a
    /// picture whose rows become final in bands extends each band once
    /// (every row of the picture, in any order, gives
    /// [`Self::extend_borders`]).
    ///
    /// # Panics
    ///
    /// If `rows` reaches past the plane's height.
    ///
    /// Ordinary (cached) stores: non-temporal ones, used on x86 until
    /// 2026-11-17, lost on both x86 machines we time (whole-encode CPU time
    /// with ordinary stores, Faster preset, 720p, AVX2 tier: Zen 3 HEVC
    /// -0.6 %, AV1 -0.6 %; Zen 5 HEVC -3.2 %, AV1 -4.0 %).
    pub fn extend_border_rows(&mut self, rows: core::ops::Range<usize>) {
        assert!(rows.end <= self.height, "rows beyond the plane");
        if rows.is_empty() {
            return;
        }
        let (stride, pad_x, pad_y) = (self.stride, self.pad_x, self.pad_y);
        let (width, height) = (self.width, self.height);
        let data = self.buf.as_mut_slice();

        for y in pad_y + rows.start..pad_y + rows.end {
            let row = &mut data[y * stride..(y + 1) * stride];
            let (left_value, right_value) = (row[pad_x], row[pad_x + width - 1]);
            row[..pad_x].fill(left_value);
            row[pad_x + width..].fill(right_value);
        }

        if rows.start == 0 {
            let (above, rest) = data.split_at_mut(pad_y * stride);
            let first_row = &rest[..stride];
            for row in above.chunks_exact_mut(stride) {
                row.copy_from_slice(first_row);
            }
        }

        if rows.end == height {
            let last_visible = (pad_y + height - 1) * stride;
            let (upper, below) = data.split_at_mut(last_visible + stride);
            let last_row = &upper[last_visible..];
            for row in below.chunks_exact_mut(stride) {
                row.copy_from_slice(last_row);
            }
        }
    }

    /// Sample offset of visible coordinate (`x`, `y`), if a `width` x `height`
    /// window there stays inside the padded area.
    #[allow(
        clippy::inline_always,
        reason = "called per kernel invocation; out of line it measured ~65 instructions per call (callgrind)"
    )]
    #[inline(always)]
    fn offset_of(&self, x: isize, y: isize, width: usize, height: usize) -> Option<usize> {
        let col = usize::try_from(x + self.pad_x as isize).ok()?;
        let row = usize::try_from(y + self.pad_y as isize).ok()?;
        let fits = col + width <= self.stride && row + height <= self.rows;
        fits.then_some(row * self.stride + col)
    }
}

/// The row stride (in samples of `T`) for rows of `row_samples`: a multiple
/// of [`ROW_ALIGNMENT`] bytes that is an odd number of alignment units. A stride that is a multiple of a large
/// power of two (1920 + 2 * 64 = 2048) maps the rows of a block column onto
/// a few L1 sets, so the 16-21 rows a motion-compensation window or a
/// deblocking edge touch evict each other (callgrind, H.264 1080p decode:
/// 2.5x the D1 misses of ffmpeg). An odd multiple spreads consecutive rows
/// over every set, for at most one alignment unit more per row.
fn conflict_free_stride<T: Sample>(row_samples: usize) -> usize {
    let unit = ROW_ALIGNMENT / T::BYTES;
    let stride = row_samples.next_multiple_of(unit);
    if (stride / unit).is_multiple_of(2) {
        stride + unit
    } else {
        stride
    }
}

#[cfg(test)]
mod tests {
    use super::{Plane, ROW_ALIGNMENT};

    #[test]
    fn visible_rows_are_aligned() {
        let plane = Plane::<u8>::new(1280, 720, 40).unwrap();
        assert_eq!(plane.stride() % ROW_ALIGNMENT, 0);
        assert!(plane.border_x() >= 40);
        let view = plane.view();
        for y in 0..view.height() {
            assert_eq!(view.row(y).as_ptr() as usize % ROW_ALIGNMENT, 0);
        }
    }

    #[test]
    fn strides_are_odd_multiples_of_the_alignment() {
        for width in [64, 1280, 1920, 3840] {
            let plane = Plane::<u8>::new(width, 16, 64).unwrap();
            assert_eq!(plane.stride() % (2 * ROW_ALIGNMENT), ROW_ALIGNMENT);
            let wide = Plane::<u16>::new(width, 16, 64).unwrap();
            assert_eq!((2 * wide.stride()) % (2 * ROW_ALIGNMENT), ROW_ALIGNMENT);
            assert_eq!(wide.view().row(1).as_ptr() as usize % ROW_ALIGNMENT, 0);
        }
    }

    #[test]
    fn rejects_bad_dimensions() {
        assert!(Plane::<u8>::new(0, 10, 8).is_err());
        assert!(Plane::<u8>::new(10, 1 << 20, 8).is_err());
        // The largest VP9 test vector (20400 wide); area bounds the rest.
        assert!(Plane::<u8>::new(20_400, 120, 0).is_ok());
        assert!(Plane::<u8>::new(1 << 16, 1 << 16, 0).is_err());
    }

    #[test]
    fn region_reaches_into_border_but_not_beyond() {
        let plane = Plane::<u8>::new(16, 8, 8).unwrap();
        let bx = plane.border_x() as isize;
        let by = plane.border_y() as isize;
        assert!(plane.region(-bx, -by, 4, 4).is_some());
        assert!(plane.region(-bx - 1, 0, 4, 4).is_none());
        assert!(plane.region(0, -by - 1, 4, 4).is_none());
        assert!(plane.region(0, 8 + by - 4, 4, 4).is_some());
        assert!(plane.region(0, 8 + by - 3, 4, 4).is_none());
    }

    #[test]
    fn extend_borders_replicates_edges() {
        let mut plane = Plane::<u8>::new(4, 3, 4).unwrap();
        {
            let mut v = plane.view_mut();
            for y in 0..3 {
                let row = v.row_mut(y);
                for (x, s) in row.iter_mut().enumerate() {
                    *s = (10 * y + x) as u8;
                }
            }
        }
        plane.extend_borders();
        let border = plane.border_y() as isize;
        let at = |x: isize, y: isize| plane.region(x, y, 1, 1).unwrap().row(0)[0];
        assert_eq!(at(-1, 0), 0); // left of (0,0)
        assert_eq!(at(4, 1), 13); // right of (3,1)
        assert_eq!(at(2, -border), 2); // above (2,0)
        assert_eq!(at(1, 2 + border), 21); // below (1,2)
        assert_eq!(at(-1, -1), 0); // corner takes the corner sample
        assert_eq!(at(5, 3), 23);
    }

    #[test]
    fn banded_extension_equals_whole_extension() {
        let filled = || {
            let mut plane = Plane::<u8>::new(6, 7, 4).unwrap();
            let mut v = plane.view_mut();
            for y in 0..7 {
                for (x, s) in v.row_mut(y).iter_mut().enumerate() {
                    *s = (13 * y + 3 * x) as u8;
                }
            }
            plane
        };
        let mut whole = filled();
        whole.extend_borders();
        let mut banded = filled();
        for rows in [2..5, 0..2, 5..7] {
            banded.extend_border_rows(rows);
        }
        assert_eq!(whole.padded_view().data(), banded.padded_view().data());
    }
}
