//! AV1 loop restoration and super-resolution (AV1 §7.16, §7.17), 8-bit.
//!
//! - [`superres`]: horizontal upscaling of frames coded at a reduced width.
//! - [`Av1LoopRestoration`]: one plane's restoration: units of
//!   [`Av1LrFilter`] ([`wiener`] or [`self_guided`]) over 64-row stripes
//!   (luma; offset 8 rows up), each reading the CDEF output inside its
//!   stripe and, across internal stripe edges, the deblocked rows kept in
//!   [`Av1StripeBoundaries`] (the spec's `get_source_sample`, §7.17.6).
//!
//! Units, stripes and boundary rows follow libaom v3.15.3
//! `av1/common/restoration.c` (BSD-2-Clause, see `THIRD_PARTY.md`).

mod self_guided;
pub mod superres;
mod wiener;

use nc_common::{PlaneView, PlaneViewMut};

pub use superres::Av1Superres;

/// Source samples each filter reads beyond its region on every side
/// (`RESTORATION_BORDER`).
pub const AV1_LR_BORDER: usize = 3;
/// Luma rows per stripe (`RESTORATION_PROC_UNIT_SIZE`).
const STRIPE_HEIGHT: usize = 64;
/// Luma rows the stripes (and unit rows) are shifted up
/// (`RESTORATION_UNIT_OFFSET`).
const STRIPE_OFFSET: usize = 8;
/// Deblocked rows kept on each side of an internal stripe edge
/// (`RESTORATION_CTX_VERT`).
const CONTEXT_ROWS: usize = 2;

/// The Wiener coefficients of a unit (`LrWiener`): the three outer taps
/// of each direction (the centre tap is derived).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Av1Wiener {
    /// Vertical taps (pass 0 of the syntax).
    pub vertical: [i8; 3],
    /// Horizontal taps (pass 1 of the syntax).
    pub horizontal: [i8; 3],
}

/// The self-guided parameters of a unit (`LrSgrSet`, `LrSgrXqd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Av1SgrProj {
    /// Parameter set, 0 to 15.
    pub set: u8,
    /// The two coded projection weights.
    pub xqd: [i8; 2],
}

impl Av1SgrProj {
    /// Whether each of the two passes of parameter set `set` (0 to 15)
    /// runs; the syntax codes a projection weight only for a pass that
    /// runs (AV1 §5.11.58).
    ///
    /// # Panics
    ///
    /// If `set` is 16 or more.
    #[must_use]
    pub fn passes(set: u8) -> [bool; 2] {
        self_guided::passes(set)
    }
}

/// The filter of one restoration unit (`LrType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Av1LrFilter {
    /// `RESTORE_NONE`: the unit keeps its CDEF output.
    #[default]
    None,
    /// `RESTORE_WIENER`.
    Wiener(Av1Wiener),
    /// `RESTORE_SGRPROJ`.
    SgrProj(Av1SgrProj),
}

/// Units along one plane dimension of `size` samples for units of
/// `unit_size` (`count_units_in_frame`): rounded to nearest, at least one;
/// the last unit takes the remainder.
#[must_use]
pub fn av1_lr_unit_count(unit_size: usize, size: usize) -> usize {
    ((size + unit_size / 2) / unit_size).max(1)
}

/// Deblocked samples around each internal stripe edge of one plane:
/// for the edge at row `y`, rows `y - 2 .. y + 2` (clamped to the plane),
/// at the upscaled width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Av1StripeBoundaries {
    width: usize,
    rows: Vec<u8>,
}

/// First row of stripe `index` of a plane subsampled vertically by
/// `sub_y` (the first stripe is shorter by the offset).
fn stripe_start(index: usize, sub_y: bool) -> usize {
    (index * STRIPE_HEIGHT).saturating_sub(STRIPE_OFFSET) >> u32::from(sub_y)
}

/// Rows of the 2 + 2 context lines of one stripe edge.
const EDGE_ROWS: usize = 2 * CONTEXT_ROWS;

impl Av1StripeBoundaries {
    /// Keep the boundary rows of `deblocked` (the plane after deblocking,
    /// before CDEF), upscaling them by `superres` when the frame uses it.
    /// `deblocked` is the plane at its coded width (for superres, the
    /// readable width rounded up to whole 4x4 blocks) and visible height.
    #[must_use]
    pub fn save(deblocked: &PlaneView<'_>, sub_y: bool, superres: Option<&Av1Superres>) -> Self {
        let height = deblocked.height();
        let width = superres.map_or(deblocked.width(), Av1Superres::upscaled_width);
        let mut rows = Vec::new();
        let mut row = vec![0u8; width];
        for index in 1.. {
            let edge = stripe_start(index, sub_y);
            if edge >= height {
                break;
            }
            for y in edge - CONTEXT_ROWS..edge + CONTEXT_ROWS {
                let source = &deblocked.row(y.min(height - 1))[..deblocked.width()];
                match superres {
                    Some(s) => s.upscale_row(source, &mut row),
                    None => row.copy_from_slice(source),
                }
                rows.extend_from_slice(&row);
            }
        }
        Self { width, rows }
    }

    /// Deblocked row `y` (clamped to the edge's context) next to the
    /// edge of stripe `index` (at least 1).
    fn row(&self, index: usize, offset: usize) -> &[u8] {
        let start = ((index - 1) * EDGE_ROWS + offset) * self.width;
        &self.rows[start..start + self.width]
    }
}

/// One plane's loop restoration parameters: units of `unit_size`
/// samples, `columns` x `rows` of them, filters in raster order.
#[derive(Debug, Clone, Copy)]
pub struct Av1LoopRestoration<'a> {
    /// `LoopRestorationSize` of the plane.
    pub unit_size: usize,
    /// Units per row ([`av1_lr_unit_count`] of the upscaled width).
    pub columns: usize,
    /// Unit rows ([`av1_lr_unit_count`] of the height).
    pub rows: usize,
    /// The filter of each unit, row by row.
    pub filters: &'a [Av1LrFilter],
}

/// The span `[start, end)` of unit `index` of `count` along a dimension
/// of `size` samples, shifted up by `offset` (rows) and clamped.
fn unit_span(
    index: usize,
    count: usize,
    unit_size: usize,
    size: usize,
    offset: usize,
) -> (usize, usize) {
    let start = (index * unit_size).saturating_sub(offset);
    let end = if index + 1 == count {
        size
    } else {
        (index + 1) * unit_size - offset
    };
    (start, end)
}

impl Av1LoopRestoration<'_> {
    /// Restore one plane (AV1 §7.17): `cdef` is the plane after CDEF (and
    /// superres), `boundaries` its [`Av1StripeBoundaries`]; every sample
    /// goes to `dst` (units without a filter copy `cdef`).
    ///
    /// # Panics
    ///
    /// If the unit grid does not match `filters`, or `dst` is smaller than
    /// `cdef`.
    pub fn apply(
        &self,
        cdef: &PlaneView<'_>,
        boundaries: &Av1StripeBoundaries,
        sub_y: bool,
        dst: &mut PlaneViewMut<'_>,
    ) {
        assert_eq!(
            self.filters.len(),
            self.columns * self.rows,
            "restoration unit grid"
        );
        let (width, height) = (cdef.width(), cdef.height());
        assert!(
            dst.width() >= width && dst.height() >= height,
            "restoration destination too small"
        );
        let offset = STRIPE_OFFSET >> u32::from(sub_y);
        for unit_row in 0..self.rows {
            let (y0, y1) = unit_span(unit_row, self.rows, self.unit_size, height, offset);
            for unit_column in 0..self.columns {
                let (x0, x1) = unit_span(unit_column, self.columns, self.unit_size, width, 0);
                let filter = self.filters[unit_row * self.columns + unit_column];
                // Units start on stripe edges, so each stripe of the unit is
                // filtered whole.
                let mut y = y0;
                while y < y1 {
                    let stripe = (y + offset) / (STRIPE_HEIGHT >> u32::from(sub_y));
                    let end = stripe_start(stripe + 1, sub_y).min(y1);
                    restore_region(
                        cdef,
                        boundaries,
                        filter,
                        (stripe, sub_y),
                        (x0, y),
                        (x1 - x0, end - y),
                        dst,
                    );
                    y = end;
                }
            }
        }
    }
}

/// Filter the `w`x`h` region at `(x, y)` of stripe `stripe`.
fn restore_region(
    cdef: &PlaneView<'_>,
    boundaries: &Av1StripeBoundaries,
    filter: Av1LrFilter,
    (stripe, sub_y): (usize, bool),
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    dst: &mut PlaneViewMut<'_>,
) {
    if filter == Av1LrFilter::None {
        for r in 0..h {
            dst.row_mut(y + r)[x..x + w].copy_from_slice(&cdef.row(y + r)[x..x + w]);
        }
        return;
    }
    let side = 2 * AV1_LR_BORDER;
    let stride = w + side;
    let window = gather_window(cdef, boundaries, (stripe, sub_y), (x, y), (w, h));
    let view =
        PlaneView::new(&window, stride, stride, h + side).expect("window covers its samples");
    let mut out = vec![0u8; w * h];
    let mut out_view = PlaneViewMut::new(&mut out, w, w, h).expect("output covers its samples");
    match filter {
        Av1LrFilter::Wiener(coefficients) => {
            wiener::wiener(coefficients, &view, (w, h), &mut out_view);
        }
        Av1LrFilter::SgrProj(params) => {
            self_guided::self_guided(params, &view, (w, h), &mut out_view);
        }
        Av1LrFilter::None => unreachable!("handled above"),
    }
    for r in 0..h {
        dst.row_mut(y + r)[x..x + w].copy_from_slice(&out[r * w..(r + 1) * w]);
    }
}

/// The region with [`AV1_LR_BORDER`] samples around it, as
/// `get_source_sample` (AV1 §7.17.6) reads them: columns and rows clamped
/// to the plane; above the stripe (past an internal edge) the two
/// deblocked rows above it, the upper one repeated; below the stripe the
/// two deblocked rows below it, the lower one repeated.
fn gather_window(
    cdef: &PlaneView<'_>,
    boundaries: &Av1StripeBoundaries,
    (stripe, sub_y): (usize, bool),
    (x, y): (usize, usize),
    (w, h): (usize, usize),
) -> Vec<u8> {
    let (width, height) = (cdef.width() as isize, cdef.height() as isize);
    let stripe_top = stripe_start(stripe, sub_y) as isize;
    let next_top = stripe_start(stripe + 1, sub_y) as isize;
    let stride = w + 2 * AV1_LR_BORDER;
    let mut window = Vec::with_capacity(stride * (h + 2 * AV1_LR_BORDER));
    let border = AV1_LR_BORDER as isize;
    for r in -border..h as isize + border {
        let row_y = (y as isize + r).clamp(0, height - 1);
        let source: &[u8] = if row_y < stripe_top {
            // Rows stripe_top - 2 and - 1 are context rows 0 and 1 of this
            // stripe's top edge.
            let offset = (row_y - (stripe_top - CONTEXT_ROWS as isize)).max(0) as usize;
            boundaries.row(stripe, offset)
        } else if row_y >= next_top {
            // Rows next_top and + 1 are context rows 2 and 3 of the next
            // stripe's edge.
            let offset = CONTEXT_ROWS + (row_y - next_top).min(CONTEXT_ROWS as isize - 1) as usize;
            boundaries.row(stripe + 1, offset)
        } else {
            &cdef.row(row_y as usize)[..cdef.width()]
        };
        for c in -border..w as isize + border {
            window.push(source[(x as isize + c).clamp(0, width - 1) as usize]);
        }
    }
    window
}
