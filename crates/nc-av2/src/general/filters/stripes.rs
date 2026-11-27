//! Loop-restoration stripes (dav2d `dav2d_lr_slice`, `lr_sbrow`,
//! `lr_stripe`; AVM `av2_loop_restoration_filter_unit`'s stripes): each
//! tile row's rows in stripes of 64, the first 8 shorter, so that each
//! stripe boundary inside a tile row sits 8 rows above a 64-row band
//! boundary (AVM `save_tile_row_boundary_lines`). Across a boundary
//! between tile rows the filters read the frame after CDEF itself (dav2d's
//! `LR_HAVE_TOP_INTEGRATED` and `LR_HAVE_BOTTOM_INTEGRATED` stripes, the
//! rows above from `lr_cdef_line`). Across other stripe boundaries
//! restoration filters (GDF, the Wiener filters) read beyond their stripe
//! only the
//! [`STRIPE_CONTEXT_ROWS`] rows next to it, and those from the deblocked
//! frame (the rows dav2d saves before CDEF changes them); further rows
//! repeat the last of them.

use crate::general::frame_header::FrameHeader;

/// Rows of the deblocked frame a stripe sees above and below it.
pub const STRIPE_CONTEXT_ROWS: usize = 2;
/// Height of a stripe, and how much shorter the first is.
const STRIPE_HEIGHT: usize = 64;
const STRIPE_OFFSET: usize = 8;

/// One stripe: rows `top..bottom` of a frame `frame_height` rows tall.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stripe {
    /// First row.
    pub top: usize,
    /// Row after the last.
    pub bottom: usize,
    /// The frame's height.
    pub frame_height: usize,
    /// The luma row whose 64-row band's restoration unit and GDF flag the
    /// stripe takes: 8 rows below its top, except for the first stripe of
    /// a tile row and the 8-row stripe ending a tile row above another
    /// (dav2d `lr_sbrow`'s `row_y`, `lr_stripe`'s `inc`).
    pub band_top: usize,
    /// The stripe starts a tile row below another.
    pub tile_top: bool,
    /// The stripe ends a tile row above another.
    pub tile_bottom: bool,
}

impl Stripe {
    /// Rows in the stripe.
    #[must_use]
    pub fn height(self) -> usize {
        self.bottom - self.top
    }

    /// The frame row a filter reads for the row `offset` rows below the
    /// stripe's top (negative: above it), when it reads at most `context`
    /// rows beyond the stripe: the row and whether it is the deblocked
    /// frame's. Inside the stripe, and across a boundary between tile
    /// rows, it is the row itself; next to another stripe boundary inside
    /// the frame, the deblocked rows; at the frame's top and bottom, the
    /// stripe's edge row.
    #[must_use]
    pub fn context_row(self, offset: isize, context: usize) -> (usize, bool) {
        let height = self.height() as isize;
        if (0..height).contains(&offset)
            || (offset < 0 && self.tile_top)
            || (offset >= height && self.tile_bottom)
        {
            (self.top.wrapping_add_signed(offset), false)
        } else if offset < 0 {
            if self.top == 0 {
                (self.top, false)
            } else {
                (self.top - offset.unsigned_abs().min(context), true)
            }
        } else if self.bottom == self.frame_height {
            (self.bottom - 1, false)
        } else {
            let below = (offset - height) as usize;
            (self.bottom + below.min(context - 1), true)
        }
    }
}

/// The stripes of a frame `height` rows tall, top to bottom, in tile rows
/// starting at the luma rows `tile_rows` (the first 0).
pub fn stripes(height: usize, tile_rows: &[usize]) -> impl Iterator<Item = Stripe> + '_ {
    tile_rows
        .iter()
        .enumerate()
        .flat_map(move |(index, &start)| {
            let end = tile_rows
                .get(index + 1)
                .copied()
                .unwrap_or(height)
                .min(height);
            let mut top = start;
            std::iter::from_fn(move || {
                if top >= end {
                    return None;
                }
                let bottom = if top == start {
                    start + STRIPE_HEIGHT - STRIPE_OFFSET
                } else {
                    top + STRIPE_HEIGHT
                }
                .min(end);
                let band_top = if top == start || (bottom == end && end < height) {
                    top
                } else {
                    top + STRIPE_OFFSET
                };
                let stripe = Stripe {
                    top,
                    bottom,
                    frame_height: height,
                    band_top,
                    tile_top: top == start && start > 0,
                    tile_bottom: bottom == end && end < height,
                };
                top = bottom;
                Some(stripe)
            })
        })
}

/// The tiles' extents in luma samples of a frame `size` samples wide and
/// tall (its coded size): column and row starts, each list ending with the
/// frame's extent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileSpans {
    /// Column starts, then the width.
    pub columns: Vec<usize>,
    /// Row starts, then the height.
    pub rows: Vec<usize>,
}

impl TileSpans {
    /// The spans of `header`'s tiles.
    #[must_use]
    pub fn new(header: &FrameHeader, (width, height): (usize, usize)) -> Self {
        let superblock = 1_usize << header.superblock_log2;
        let spans = |starts: &[u16], extent: usize| {
            let mut spans: Vec<usize> = starts[..starts.len() - 1]
                .iter()
                .map(|&start| usize::from(start) * superblock)
                .collect();
            spans.push(extent);
            spans
        };
        Self {
            columns: spans(&header.tiles.column_starts, width),
            rows: spans(&header.tiles.row_starts, height),
        }
    }

    /// The tile starts of the rows (without the height).
    #[must_use]
    pub fn row_starts(&self) -> &[usize] {
        &self.rows[..self.rows.len() - 1]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stripes_start_eight_rows_above_each_band() {
        let tops: Vec<_> = stripes(128, &[0]).map(|s| (s.top, s.bottom)).collect();
        assert_eq!(tops, [(0, 56), (56, 120), (120, 128)]);
        let short: Vec<_> = stripes(40, &[0]).map(|s| (s.top, s.bottom)).collect();
        assert_eq!(short, [(0, 40)]);
    }

    #[test]
    fn stripes_restart_at_each_tile_row() {
        let stripes: Vec<_> = stripes(256, &[0, 192])
            .map(|s| (s.top, s.bottom, s.band_top))
            .collect();
        assert_eq!(
            stripes,
            [
                (0, 56, 0),
                (56, 120, 64),
                (120, 184, 128),
                (184, 192, 184),
                (192, 248, 192),
                (248, 256, 256)
            ]
        );
    }

    #[test]
    fn context_rows_come_from_the_deblocked_frame() {
        let stripe = Stripe {
            top: 56,
            bottom: 120,
            frame_height: 128,
            band_top: 64,
            tile_top: false,
            tile_bottom: false,
        };
        assert_eq!(stripe.context_row(-1, 2), (55, true));
        assert_eq!(stripe.context_row(-6, 2), (54, true));
        assert_eq!(stripe.context_row(64, 2), (120, true));
        assert_eq!(stripe.context_row(69, 2), (121, true));
        let first = Stripe {
            top: 0,
            bottom: 56,
            frame_height: 128,
            band_top: 0,
            tile_top: false,
            tile_bottom: false,
        };
        assert_eq!(first.context_row(-3, 2), (0, false));
        let last = Stripe {
            top: 120,
            bottom: 128,
            frame_height: 128,
            band_top: 128,
            tile_top: false,
            tile_bottom: false,
        };
        assert_eq!(last.context_row(9, 2), (127, false));
    }
}
