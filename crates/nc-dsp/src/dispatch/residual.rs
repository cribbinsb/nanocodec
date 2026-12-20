//! [`Dsp`] residual and reconstruction kernels: residuals and their SAD,
//! residual adds, end-of-block scans, `CfL` error and alpha, intra-estimate
//! statistics and VVC dependent quantization.

use super::{Dsp, check_covers, check_covers_i16};
use crate::block::BlockSize;
use crate::diff;
use nc_common::{PlaneView, PlaneViewMut};

impl Dsp {
    /// `src - pred` of a `size` block into `out` (row-major at `out_stride`).
    ///
    /// # Panics
    ///
    /// If a view is smaller than `size`, `out_stride < w`, or `out` does not
    /// cover `h` rows.
    pub fn residual(
        &self,
        size: BlockSize,
        src: &PlaneView<'_>,
        pred: &PlaneView<'_>,
        out: &mut [i16],
        out_stride: usize,
    ) {
        check_covers(size, src, "source");
        check_covers(size, pred, "prediction");
        check_covers_i16(size, out.len(), out_stride, "residual");
        // SAFETY: every slice covers the block (checked above); the table
        // matches a supported ISA.
        unsafe {
            (self.diff.residual[size.width_class()])(
                src.data(),
                src.stride(),
                pred.data(),
                pred.stride(),
                out,
                out_stride,
                size.height(),
            );
        }
    }

    /// Write the residual and return its absolute sum without rereading it.
    /// The sum is at most `64 * 64 * 255` for supported 8-bit blocks.
    ///
    /// # Panics
    ///
    /// If a view is smaller than `size`, `out_stride < w`, or `out` does not
    /// cover `h` rows.
    pub fn residual_sad(
        &self,
        size: BlockSize,
        src: &PlaneView<'_>,
        pred: &PlaneView<'_>,
        out: &mut [i16],
        out_stride: usize,
    ) -> u32 {
        check_covers(size, src, "source");
        check_covers(size, pred, "prediction");
        check_covers_i16(size, out.len(), out_stride, "residual");
        // SAFETY: every slice covers the block (checked above); the table
        // matches a supported ISA.
        unsafe {
            (self.diff.residual_sad[size.width_class()])(
                src.data(),
                src.stride(),
                pred.data(),
                pred.stride(),
                out,
                out_stride,
                size.height(),
            )
        }
    }

    /// `dst = clamp(dst + residual, 0, 255)` over a `size` block (the
    /// shared reconstruction kernel, `diff::ReconstructFn`, in place).
    ///
    /// # Panics
    ///
    /// If `dst` is smaller than `size`, `residual_stride < w`, or `residual`
    /// does not cover `h` rows.
    pub fn add_residual(
        &self,
        size: BlockSize,
        dst: &mut PlaneViewMut<'_>,
        residual: &[i16],
        residual_stride: usize,
    ) {
        check_covers(size, &dst.as_view(), "destination");
        check_covers_i16(size, residual.len(), residual_stride, "residual");
        let dst_stride = dst.stride();
        // SAFETY: as for `residual`.
        unsafe {
            (self.diff.reconstruct[size.width_class()])(
                diff::Prediction::InPlace,
                diff::ResidualRows::Samples(residual, residual_stride),
                dst.data_mut(),
                dst_stride,
                size.height(),
            );
        }
    }

    /// The levels of a block (`levels`, raster order of its coded region,
    /// unsigned) chosen by the four-state search, and the chosen path's cost
    /// against the all-zero block (negative: worth coding); `None` when no
    /// level pays.
    ///
    /// # Panics
    /// If the block's scan, magnitudes or levels are shorter than its first
    /// position needs.
    pub fn vvc_dep_quant(
        &self,
        block: &crate::VvcDqBlock<'_>,
        rates: &crate::VvcDqRates,
        scratch: &mut crate::VvcDqScratch,
        levels: &mut [u16],
    ) -> Option<i64> {
        assert!(block.first < block.positions.len() && levels.len() >= block.positions.len());
        // SAFETY: the table holds this CPU's kernel (`kernel`).
        unsafe { (self.vvc_dep_quant)(block, rates, scratch, levels) }
    }

    /// [`Self::end_of_block`] of 32-bit `levels`, with the OR of their
    /// magnitudes (which exceeds an all-ones limit exactly when one
    /// magnitude does).
    ///
    /// # Panics
    ///
    /// If the two slices differ in length.
    #[must_use]
    pub fn end_of_block_wide(&self, levels: &[i32], table: &[u16]) -> (usize, u32) {
        assert_eq!(levels.len(), table.len(), "end-of-block table length");
        // SAFETY: as for `end_of_block`.
        unsafe { (self.end_of_block_wide)(levels, table) }
    }

    /// Scan position plus one of the last nonzero 32-bit level, or zero
    /// when every level is zero. `table` maps raster positions to scan
    /// positions plus one.
    ///
    /// # Panics
    ///
    /// If the slices differ in length.
    #[must_use]
    pub fn last_nonzero_wide(&self, levels: &[i32], table: &[u16]) -> usize {
        assert_eq!(levels.len(), table.len(), "end-of-block table length");
        // SAFETY: the dispatch table contains only kernels for a supported ISA.
        unsafe { (self.last_nonzero_wide)(levels, table).0 }
    }

    /// The engine's directional intra estimate statistics of the
    /// `n`-square block `src` (`n` in 4..=64, a power of two) against its
    /// source `edge` (module `intra_estimate`).
    ///
    /// # Panics
    ///
    /// If `src` is smaller than the block or `edge` shorter than `3n + 1`.
    #[must_use]
    pub fn intra_estimate_stats(
        &self,
        src: &PlaneView<'_>,
        n: usize,
        edge: &[u8],
    ) -> crate::EstimateStats {
        assert!(crate::intra::estimate::ESTIMATE_SIDES.contains(&n));
        assert!(src.width() >= n && src.height() >= n && edge.len() > 3 * n);
        // SAFETY: the table matches the checked CPU ISA; the kernel indexes
        // only the checked block and edge.
        unsafe { (self.intra_estimate)(src.data(), src.stride(), n, edge) }
    }

    /// End of block of `levels`: one past the largest scan index of a
    /// nonzero level, from the codec's end-of-block `table` ([`crate::eob_table`]
    /// of its scan; module `end_of_block`).
    ///
    /// # Panics
    ///
    /// If the two slices differ in length.
    #[must_use]
    pub fn end_of_block(&self, levels: &[i16], table: &[u16]) -> usize {
        assert_eq!(levels.len(), table.len(), "end-of-block table length");
        // SAFETY: the table matches the checked CPU ISA; the kernel reads
        // only within the equal-length slices.
        unsafe { (self.end_of_block)(levels, table) }
    }

    /// Squared error of the `src` view (any shape in `cfl_sse::SHAPES`:
    /// squares and 2:1 rectangles with sides 4, 8 or 16, and 32x32) against
    /// its chroma-from-luma (`CfL`) prediction from `ac` (row-major, each within
    /// `cfl_sse::MAX_AC`), `dc` and `alpha` (within `cfl_sse::MAX_ALPHA`)
    /// (`cfl_sse` module docs).
    ///
    /// # Panics
    ///
    /// If the view's shape is not in `cfl_sse::SHAPES`, or `ac` is short.
    #[must_use]
    pub fn cfl_sse(&self, src: &PlaneView<'_>, ac: &[i16], dc: u8, alpha: i8) -> u32 {
        let (width, height) = (src.width(), src.height());
        assert!(
            crate::intra::cfl::SHAPES.contains(&(width, height)),
            "CfL shape {width}x{height} is not supported"
        );
        assert!(ac.len() >= width * height, "CfL AC slice too short");
        debug_assert!(alpha.unsigned_abs() <= crate::intra::cfl::MAX_ALPHA.unsigned_abs());
        debug_assert!(
            ac[..width * height]
                .iter()
                .all(|a| a.unsigned_abs() <= crate::intra::cfl::MAX_AC.unsigned_abs())
        );
        // SAFETY: the table matches the checked CPU ISA; `SHAPES` guarantees
        // width is 4, 8, 16 or 32 and `src` / `ac` cover `width * height`.
        unsafe { (self.cfl_sse.sse)(src.data(), src.stride(), ac, width, height, dc, alpha) }
    }

    /// Fused `CfL` slope search over `0, +1, -1, ..., +max_alpha, -max_alpha`
    /// returning `(dc_sse, best_sse, best_alpha)` with strict `<`
    /// tie-breaking, matching `cfl_sse` over every slope. `max_alpha` is the
    /// codec's largest coded magnitude (AV1 16, AV2 8).
    ///
    /// # Panics
    ///
    /// If the view's shape is not in `cfl_sse::SHAPES`, `ac` is short, or
    /// `max_alpha` is not a positive multiple of `cfl_sse::ALPHA_GROUP` up to
    /// `cfl_sse::MAX_ALPHA`.
    #[must_use]
    pub fn cfl_best_alpha(
        &self,
        src: &PlaneView<'_>,
        ac: &[i16],
        dc: u8,
        max_alpha: i8,
    ) -> (u32, u32, i8) {
        let (width, height) = (src.width(), src.height());
        assert!(
            crate::intra::cfl::SHAPES.contains(&(width, height)),
            "CfL shape {width}x{height} is not supported"
        );
        assert!(
            max_alpha > 0
                && max_alpha <= crate::intra::cfl::MAX_ALPHA
                && max_alpha % crate::intra::cfl::ALPHA_GROUP == 0,
            "CfL slope bound {max_alpha}"
        );
        assert!(ac.len() >= width * height, "CfL AC slice too short");
        debug_assert!(
            ac[..width * height]
                .iter()
                .all(|a| a.unsigned_abs() <= crate::intra::cfl::MAX_AC.unsigned_abs())
        );
        // SAFETY: the table matches the checked CPU ISA; `SHAPES` guarantees
        // width is 4, 8, 16 or 32 and `src` / `ac` cover `width * height`.
        unsafe {
            (self.cfl_sse.best_alpha)(src.data(), src.stride(), ac, width, height, dc, max_alpha)
        }
    }

    /// `dst = clamp(dst + residual, 0, 255)` over the whole view: the
    /// reconstruction of a DC-only inverse transform (`constant_add` module
    /// docs; AV1, VP9 and VVC DC shortcuts).
    pub fn add_constant(&self, dst: &mut PlaneViewMut<'_>, residual: i32) {
        if residual == 0 {
            return;
        }
        let (width, height, stride) = (dst.width(), dst.height(), dst.stride());
        if !crate::constant_add::vector_width(width) {
            crate::constant_add::scalar(residual, width, height, dst.data_mut(), stride);
            return;
        }
        // SAFETY: the table matches the checked CPU ISA; the kernel checks
        // that `data` covers the block.
        unsafe { (self.constant_add)(residual, width, height, dst.data_mut(), stride) }
    }

    /// Add a packed i16 residual (or DC constant) to prediction and store clipped
    /// pixels directly into the destination plane, without an intermediate block
    /// (the shared reconstruction kernel, as [`Self::add_residual`]).
    ///
    /// # Panics
    /// If either view or the residual does not cover `size`.
    pub fn reconstruct_i16(
        &self,
        size: BlockSize,
        prediction: &PlaneView<'_>,
        residual: crate::Residual16<'_>,
        dst: &mut PlaneViewMut<'_>,
    ) {
        check_covers(size, prediction, "prediction");
        check_covers(size, &dst.as_view(), "destination");
        let residual = match residual {
            crate::Residual16::Samples(samples) => {
                diff::ResidualRows::Samples(samples, size.width())
            }
            crate::Residual16::Constant(dc) => diff::ResidualRows::Constant(dc),
        };
        let ds = dst.stride();
        // SAFETY: the table matches the checked CPU ISA; the kernel checks
        // the prediction, residual and destination cover the block.
        unsafe {
            (self.diff.reconstruct[size.width_class()])(
                diff::Prediction::Block(prediction.data(), prediction.stride()),
                residual,
                dst.data_mut(),
                ds,
                size.height(),
            );
        }
    }
}
