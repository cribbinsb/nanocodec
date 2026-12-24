//! [`Dsp`] block metrics: SAD (single, x4, quads, grids and scans), SATD and
//! Hadamard tiles, variance and SSE of predictions and windows, and the
//! pre-analysis statistics rows.

use super::{Dsp, block_slice, candidate_slices, check_covers, check_covers_row, macroblock_pairs};
use crate::block::BlockSize;
use crate::diff::{
    SUBPEL_VARIANCE_POSITIONS, SubpelVarianceFn, Variance, VarianceEnergy, VarianceFn,
};
use crate::pixel;
use crate::pixel::{GridBest, GridRows, MacroblockSad, RefSums};
use crate::sample::Moments;
use nc_common::{PlaneView, PlaneViewMut};

impl Dsp {
    /// Sum of absolute differences between the top-left `size` blocks of
    /// `src` and `rf`.
    ///
    /// # Panics
    ///
    /// If either view is smaller than `size`.
    #[must_use]
    pub fn sad(&self, size: BlockSize, src: &PlaneView<'_>, rf: &PlaneView<'_>) -> u32 {
        check_covers(size, src, "source");
        check_covers(size, rf, "reference");
        let kernel = self.pixel.sad[size.width_class()];
        // SAFETY: both views cover the block (checked above) and the table
        // matches a supported ISA (checked in `with_isa`).
        unsafe {
            kernel(
                src.data(),
                src.stride(),
                rf.data(),
                rf.stride(),
                size.height(),
            )
        }
    }

    /// SAD of the `src` block against four candidate blocks, which must
    /// share a stride (they come from the same reference plane).
    ///
    /// # Panics
    ///
    /// If any view is smaller than `size`, or the candidates' strides differ.
    #[must_use]
    pub fn sad_x4(
        &self,
        size: BlockSize,
        src: &PlaneView<'_>,
        refs: &[PlaneView<'_>; 4],
    ) -> [u32; 4] {
        check_covers(size, src, "source");
        let ref_stride = refs[0].stride();
        for rf in refs {
            check_covers(size, rf, "reference");
            assert_eq!(
                rf.stride(),
                ref_stride,
                "sad_x4 candidates must share a stride"
            );
        }
        let kernel = self.pixel.sad_x4[size.width_class()];
        let ref_data = refs.map(|rf| rf.data());
        // SAFETY: all views cover the block and share `ref_stride` (checked
        // above); the table matches a supported ISA.
        unsafe {
            kernel(
                src.data(),
                src.stride(),
                ref_data,
                ref_stride,
                size.height(),
            )
        }
    }

    /// [`Dsp::sad_x4`] with the four candidates given as top-left positions
    /// (`x`, `y`) inside one `reference` view, the form motion searches use:
    /// checking a position is two comparisons, much cheaper than building a
    /// view per candidate.
    ///
    /// # Panics
    ///
    /// If `src` is smaller than `size` or a candidate block leaves `reference`.
    #[must_use]
    pub fn sad_x4_at(
        &self,
        size: BlockSize,
        src: &PlaneView<'_>,
        reference: &PlaneView<'_>,
        positions: [(usize, usize); 4],
    ) -> [u32; 4] {
        check_covers(size, src, "source");
        let refs = candidate_slices(size, reference, positions);
        let kernel = self.pixel.sad_x4[size.width_class()];
        // SAFETY: the source view covers the block and every candidate slice
        // covers its block at the reference stride (checked above and in
        // `candidate_slices`); the table matches a supported ISA.
        unsafe {
            kernel(
                src.data(),
                src.stride(),
                refs,
                reference.stride(),
                size.height(),
            )
        }
    }

    /// [`Dsp::sad`] with the reference block given as a top-left position
    /// (`x`, `y`) inside a `reference` view, the form motion searches use (see
    /// [`Dsp::sad_x4_at`]).
    ///
    /// # Panics
    ///
    /// If `src` is smaller than `size` or the reference block leaves
    /// `reference`.
    #[must_use]
    pub fn sad_at(
        &self,
        size: BlockSize,
        src: &PlaneView<'_>,
        reference: &PlaneView<'_>,
        position: (usize, usize),
    ) -> u32 {
        check_covers(size, src, "source");
        let rf = block_slice(size, reference, position);
        let kernel = self.pixel.sad[size.width_class()];
        // SAFETY: the source view covers the block, the reference slice covers
        // its block at the reference stride (checked above and in
        // `block_slice`); the table matches a supported ISA.
        unsafe {
            kernel(
                src.data(),
                src.stride(),
                rf,
                reference.stride(),
                size.height(),
            )
        }
    }

    /// [`Dsp::sad_at`] over every other row only (rows 0, 2, 4, ...): about
    /// half the cost, and an estimate of half the full SAD. For large blocks
    /// whose cost only needs to be compared, not exact (e.g. aggregating
    /// motion costs to 32x32 and 64x64).
    ///
    /// # Panics
    ///
    /// If `size` is less than 8 rows high, `src` is smaller than `size`, or
    /// the reference block leaves `reference`.
    #[must_use]
    pub fn sad_even_rows_at(
        &self,
        size: BlockSize,
        src: &PlaneView<'_>,
        reference: &PlaneView<'_>,
        position: (usize, usize),
    ) -> u32 {
        assert!(size.height() >= 8, "row subsampling needs at least 8 rows");
        check_covers(size, src, "source");
        let rf = block_slice(size, reference, position);
        // SAFETY: both slices cover the block in full (checked above and in
        // `block_slice`), and it has at least 8 rows (asserted).
        unsafe {
            self.sad_even_rows_unchecked(size, (src.data(), src.stride()), (rf, reference.stride()))
        }
    }

    /// [`Dsp::sad`] over every other row only (rows 0, 2, 4, ...) of the
    /// top-left `size` blocks of `src` and `rf`: exactly the SAD of those
    /// rows, e.g. a sampled residual energy.
    ///
    /// # Panics
    ///
    /// If `size` is less than 8 rows high, or either view is smaller than
    /// `size`.
    #[must_use]
    pub fn sad_even_rows(&self, size: BlockSize, src: &PlaneView<'_>, rf: &PlaneView<'_>) -> u32 {
        assert!(size.height() >= 8, "row subsampling needs at least 8 rows");
        check_covers(size, src, "source");
        check_covers(size, rf, "reference");
        // SAFETY: both views cover the block (checked above), and it has at
        // least 8 rows (asserted).
        unsafe {
            self.sad_even_rows_unchecked(size, (src.data(), src.stride()), (rf.data(), rf.stride()))
        }
    }

    /// The SAD kernel of `size`'s width over rows 0, 2, ..., h - 2.
    ///
    /// # Safety
    ///
    /// Both slices must cover a `size` block at their strides, and `size`
    /// must be at least 8 rows high.
    unsafe fn sad_even_rows_unchecked(
        &self,
        size: BlockSize,
        (src, src_stride): (&[u8], usize),
        (rf, rf_stride): (&[u8], usize),
    ) -> u32 {
        let kernel = self.pixel.sad[size.width_class()];
        // SAFETY: with doubled strides and half the rows, the kernel reads
        // rows 0, 2, ..., h - 2 of blocks that both slices cover in full
        // (caller contract). Half of a supported height (>= 8) is still a
        // supported height (>= 4). The table matches a supported ISA.
        unsafe { kernel(src, 2 * src_stride, rf, 2 * rf_stride, size.height() / 2) }
    }

    /// The largest |DC| and the largest |AC| coefficient, over the 8x8
    /// cells along the top eight rows of `src` and `rf`, of the 4x4
    /// Walsh-Hadamard transform of each cell's difference at half
    /// resolution: both cells downscaled 2:1 as [`Dsp::downscale_2x`]
    /// does (the rounded mean of each 2x2 box), then subtracted. Plain
    /// sums: a cell's DC is the sum of its 16 downscaled differences. The
    /// static skip's band test reads it.
    ///
    /// # Panics
    ///
    /// If the views differ in width, are under eight rows, or their width
    /// is not a whole number of cells.
    #[must_use]
    pub fn half_hadamard_row_peaks(
        &self,
        src: &PlaneView<'_>,
        rf: &PlaneView<'_>,
    ) -> crate::HadamardPeaks {
        const CELL: usize = crate::pixel::hadamard_peaks::CELL;
        let width = src.width();
        assert!(
            width.is_multiple_of(CELL) && rf.width() == width,
            "a row of whole 8x8 cells in both views"
        );
        assert!(
            src.height() >= CELL && rf.height() >= CELL,
            "eight rows in both views"
        );
        // SAFETY: both views cover eight rows of `width` samples, whole
        // cells (checked above); the table matches a supported ISA.
        unsafe {
            (self.pixel.half_hadamard_row_peaks)(
                src.data(),
                src.stride(),
                rf.data(),
                rf.stride(),
                width / CELL,
            )
        }
    }

    /// SADs of the four 4x4 quadrants of each 8x8 block along a row of
    /// `src` and `rf`: block i covers columns 8i..8i+8 of the top 8 rows.
    /// Each entry is [top-left, top-right, bottom-left, bottom-right] and
    /// sums to that block's SAD.
    ///
    /// # Panics
    ///
    /// If either view is smaller than 8 rows of `8 * out.len()` samples.
    pub fn sad_quads_8x8_row(&self, src: &PlaneView<'_>, rf: &PlaneView<'_>, out: &mut [[u16; 4]]) {
        check_covers_row(out.len(), src, "source");
        check_covers_row(out.len(), rf, "reference");
        // SAFETY: both views cover the row of blocks (checked above); the
        // table matches a supported ISA.
        unsafe {
            (self.pixel.sad_quads_8x8_row)(src.data(), src.stride(), rf.data(), rf.stride(), out);
        }
    }

    /// The SAD of each 8x8 block along a row of `src` and `rf`: block i
    /// covers columns 8i..8i+8 of the top 8 rows. Each equals the sum of
    /// that block's [`Dsp::sad_quads_8x8_row`] entry, for a caller that
    /// needs only the total.
    ///
    /// # Panics
    ///
    /// If either view is smaller than 8 rows of `8 * out.len()` samples.
    pub fn sad_8x8_row(&self, src: &PlaneView<'_>, rf: &PlaneView<'_>, out: &mut [u16]) {
        check_covers_row(out.len(), src, "source");
        check_covers_row(out.len(), rf, "reference");
        // SAFETY: both views cover the row of blocks (checked above); the
        // table matches a supported ISA.
        unsafe {
            (self.pixel.sad_8x8_row)(src.data(), src.stride(), rf.data(), rf.stride(), out);
        }
    }

    /// [`Dsp::sad_8x8_row`] into `sads`, the largest of each block's four
    /// 4x4 SADs (`[top-left, top-right, bottom-left, bottom-right]` of
    /// [`Dsp::sad_quads_8x8_row`]) into `quad_max`, and, if given, each `rf`
    /// block's sample sum into `ref_sums`, from the same loads. Any plane:
    /// block i covers columns 8i..8i+8 of the top 8 rows. A block's largest
    /// 4x4 SAD within a bound is exactly every 4x4 SAD of it within that
    /// bound (at most `16 * 255 = 4080`); with the source block's sum (its
    /// moments) the reference sum gives the block's signed zero-vector
    /// change (at most `64 * 255 = 16320`).
    ///
    /// # Panics
    ///
    /// If either view is smaller than 8 rows of `8 * sads.len()` samples,
    /// or `quad_max` or a given `ref_sums` is not as long as `sads`.
    pub fn sad_quad_max_8x8_row(
        &self,
        src: &PlaneView<'_>,
        rf: &PlaneView<'_>,
        sads: &mut [u16],
        quad_max: &mut [u16],
        ref_sums: Option<&mut [u16]>,
    ) {
        check_covers_row(sads.len(), src, "source");
        check_covers_row(sads.len(), rf, "reference");
        assert_eq!(quad_max.len(), sads.len(), "one maximum per SAD");
        let (form, ref_sums) = match ref_sums {
            Some(sums) => {
                assert_eq!(sums.len(), sads.len(), "one sum per SAD");
                (RefSums::With, sums)
            }
            None => (RefSums::Without, &mut [][..]),
        };
        // SAFETY: both views cover the row of blocks and the outputs are
        // as long as the form reads (checked above); the table matches a
        // supported ISA.
        unsafe {
            (self.pixel.sad_quad_max_8x8_row[form as usize])(
                src.data(),
                src.stride(),
                rf.data(),
                rf.stride(),
                sads,
                quad_max,
                ref_sums,
            );
        }
    }

    /// The 4x4 SADs of a whole 16x16 block, as four 8x8 blocks in raster
    /// order, each `[top-left, top-right, bottom-left, bottom-right]`: the
    /// same values as two [`Dsp::sad_quads_8x8_row`] calls, behind one check.
    ///
    /// # Panics
    ///
    /// If either view is smaller than 16x16.
    #[must_use]
    pub fn sad_quads_16x16(&self, src: &PlaneView<'_>, rf: &PlaneView<'_>) -> [[u16; 4]; 4] {
        let size = BlockSize::new(16, 16).expect("16x16 is a block size");
        check_covers(size, src, "source");
        check_covers(size, rf, "reference");
        let (src_stride, ref_stride) = (src.stride(), rf.stride());
        let mut out = [[0u16; 4]; 4];
        let (top, bottom) = out.split_at_mut(2);
        // SAFETY: both views cover the 16x16 block (checked above), i.e. two
        // rows of two 8x8 blocks; the table matches a supported ISA.
        unsafe {
            (self.pixel.sad_quads_8x8_row)(src.data(), src_stride, rf.data(), ref_stride, top);
            (self.pixel.sad_quads_8x8_row)(
                &src.data()[8 * src_stride..],
                src_stride,
                &rf.data()[8 * ref_stride..],
                ref_stride,
                bottom,
            );
        }
        out
    }

    /// The 4x4 SADs of a 4:2:0 macroblock: [`Dsp::sad_quads_16x16`] of the
    /// luma views and [`Dsp::sad_quads_8x8`] of each chroma pair, behind one
    /// call (separately, the three calls' overhead was about a third of
    /// their cost per H.264 macroblock).
    ///
    /// # Panics
    ///
    /// If a luma view is smaller than 16x16 or a chroma view than 8x8.
    #[must_use]
    pub fn sad_quads_macroblock(
        &self,
        luma: (&PlaneView<'_>, &PlaneView<'_>),
        chroma: [(&PlaneView<'_>, &PlaneView<'_>); 2],
    ) -> ([[u16; 4]; 4], [[u16; 4]; 2]) {
        let (luma, chroma) = macroblock_pairs(luma, chroma);
        // SAFETY: the pair extents were checked and the ISA is supported.
        unsafe { (self.pixel.sad_4x4_macroblock)(luma, chroma) }
    }

    /// Residual skip summary of the same 4x4 SADs using luma, chroma AC,
    /// and chroma DC limits. All totals use the grid's own sums.
    ///
    /// # Panics
    ///
    /// If a luma view is smaller than 16x16 or a chroma view than 8x8.
    #[must_use]
    #[allow(
        clippy::inline_always,
        reason = "two calls per H.264 macroblock; out of line its view checks and argument passing cost more than the kernel's setup (callgrind 2026-11-30)"
    )]
    #[inline(always)]
    pub fn macroblock_sad(
        &self,
        luma: (&PlaneView<'_>, &PlaneView<'_>),
        chroma: [(&PlaneView<'_>, &PlaneView<'_>); 2],
        limits: [u32; 3],
    ) -> MacroblockSad {
        let (luma, chroma) = macroblock_pairs(luma, chroma);
        // SAFETY: the pair extents were checked and the ISA is supported.
        unsafe {
            if let Some(kernel) = self.pixel.macroblock_sad {
                kernel(luma, chroma, limits)
            } else {
                pixel::summarize_macroblock((self.pixel.sad_4x4_macroblock)(luma, chroma), limits)
            }
        }
    }

    /// Whether every 4x4 SAD of the 16x16 luma blocks `src` and `rf` is within
    /// `limit`: [`Dsp::macroblock_sad`]'s luma half.
    ///
    /// # Panics
    ///
    /// If a view is smaller than 16x16.
    #[must_use]
    #[inline]
    pub fn macroblock_luma_within(
        &self,
        src: &PlaneView<'_>,
        rf: &PlaneView<'_>,
        limit: u32,
    ) -> bool {
        let size = BlockSize::new(16, 16).expect("16x16 is a block size");
        check_covers(size, src, "source");
        check_covers(size, rf, "reference");
        if let Some((luma, _)) = self.pixel.macroblock_within {
            // SAFETY: the extents were checked and the ISA is supported.
            return unsafe { luma((src.data(), src.stride(), rf.data(), rf.stride()), limit) };
        }
        [0, 8].into_iter().all(|y| {
            let half = "half of a checked 16x16 block";
            let (src, rf) = (
                src.sub_view(0, y, 16, 8).expect(half),
                rf.sub_view(0, y, 16, 8).expect(half),
            );
            let mut quads = [[0u16; 4]; 2];
            self.sad_quads_8x8_row(&src, &rf, &mut quads);
            quads
                .as_flattened()
                .iter()
                .all(|&sad| u32::from(sad) <= limit)
        })
    }

    /// Whether every 4x4 SAD of the 8x8 blocks `src` and `rf` is within
    /// `block_limit` and their sum within `cell_limit`:
    /// [`Dsp::macroblock_sad`]'s chroma half, one plane of it.
    ///
    /// # Panics
    ///
    /// If a view is smaller than 8x8.
    #[must_use]
    #[inline]
    pub fn macroblock_chroma_within(
        &self,
        src: &PlaneView<'_>,
        rf: &PlaneView<'_>,
        (block_limit, cell_limit): (u32, u32),
    ) -> bool {
        if let Some((_, chroma)) = self.pixel.macroblock_within {
            check_covers_row(1, src, "source");
            check_covers_row(1, rf, "reference");
            let pair = (src.data(), src.stride(), rf.data(), rf.stride());
            // SAFETY: the extents were checked and the ISA is supported.
            return unsafe { chroma(pair, block_limit, cell_limit) };
        }
        let quads = self.sad_quads_8x8(src, rf);
        quads.iter().all(|&sad| u32::from(sad) <= block_limit)
            && quads.iter().map(|&sad| u32::from(sad)).sum::<u32>() <= cell_limit
    }

    /// The four 4x4 SADs of an 8x8 block, `[top-left, top-right,
    /// bottom-left, bottom-right]`.
    ///
    /// # Panics
    ///
    /// If either view is smaller than 8x8.
    #[must_use]
    pub fn sad_quads_8x8(&self, src: &PlaneView<'_>, rf: &PlaneView<'_>) -> [u16; 4] {
        check_covers_row(1, src, "source");
        check_covers_row(1, rf, "reference");
        let mut out = [[0u16; 4]; 1];
        // SAFETY: both views cover the 8x8 block (checked above); the table
        // matches a supported ISA.
        unsafe {
            (self.pixel.sad_quads_8x8_row)(
                src.data(),
                src.stride(),
                rf.data(),
                rf.stride(),
                &mut out,
            );
        }
        out[0]
    }

    /// SADs of the 16x16 block of `src`, over rows 0, 2, ..., 14 only,
    /// against `out.len()` reference blocks at consecutive x positions
    /// starting at `position` inside `reference`: `out[dx]` is the
    /// candidate at (`x + dx`, `y`). About half the cost of full SADs, and
    /// an estimate of half of them, for wide searches on small images.
    ///
    /// # Panics
    ///
    /// If `src` is smaller than 16x16, `out` is empty, or the scanned
    /// reference area leaves `reference`.
    pub fn sad_scan_16x16_even_rows_at(
        &self,
        src: &PlaneView<'_>,
        reference: &PlaneView<'_>,
        position: (usize, usize),
        out: &mut [u32],
    ) {
        self.sad_scan_bounded_16x16_at(src, reference, position, out, u32::MAX);
    }

    /// As [`Self::sad_scan_16x16_even_rows_at`], with an exclusive SAD bound.
    /// Costs below the bound are exact. Other costs are at least the bound.
    ///
    /// # Panics
    ///
    /// Under the same conditions as the unbounded scan.
    pub fn sad_scan_bounded_16x16_at(
        &self,
        src: &PlaneView<'_>,
        reference: &PlaneView<'_>,
        (x, y): (usize, usize),
        out: &mut [u32],
        bound: u32,
    ) {
        check_scan(src, reference, (x, y), out.len(), 1);
        let rf = &reference.data()[y * reference.stride() + x..];
        // SAFETY: `check_scan` proved the row's candidates inside
        // `reference` (`scan_fits`): 16 rows of `out.len() + 15` samples at
        // its stride from `rf`.
        unsafe { self.scan_row_16x16(src, rf, reference.stride(), out, bound) };
    }

    /// The best of the `out.len()` x `rows` candidates of
    /// [`Self::sad_scan_16x16_even_rows_at`] whose first row starts at
    /// `position` (candidate (`column`, `row`) at (`x + column`, `y +
    /// row`)), against `best`, a candidate already measured on the same
    /// grid (or [`ScanBest::NONE`]): the smallest SAD, ties to the earliest
    /// in raster order, as a raster scan with a strict `<` finds it. Each
    /// row is scanned bounded by the best so far, and the scan stops once
    /// nothing can be below it. Returns the best and the rows scanned. `out`
    /// is the rows' scratch. With no rows or no columns nothing is scanned
    /// (no kernel call, nothing checked): it returns `best` and 0.
    ///
    /// One call checks the whole area once: scanned a row per call, the
    /// motion searches' windows paid about 60 instructions of checks and
    /// call per row beside the kernel's ~200 (x86 callgrind, H.264 medium,
    /// 2026-12-04).
    ///
    /// # Panics
    ///
    /// If `src` is smaller than 16x16 or a candidate leaves `reference`.
    pub fn sad_scan_best_16x16_at(
        &self,
        src: &PlaneView<'_>,
        reference: &PlaneView<'_>,
        (x, y): (usize, usize),
        out: &mut [u32],
        rows: usize,
        mut best: ScanBest,
    ) -> (ScanBest, usize) {
        if rows == 0 || out.is_empty() {
            return (best, 0);
        }
        check_scan(src, reference, (x, y), out.len(), rows);
        let stride = reference.stride();
        for row in 0..rows {
            let bound = best.bound_at(row);
            if bound == 0 {
                return (best, row);
            }
            let rf = &reference.data()[(y + row) * stride + x..];
            // SAFETY: `check_scan` proved every candidate of every row
            // inside `reference` (`scan_fits`), so from this row's first
            // candidate the plane holds 16 rows of `out.len() + 15` samples
            // at `stride`: the kernel's reads.
            unsafe { self.scan_row_16x16(src, rf, stride, out, bound) };
            best.offer_row(out, row, bound);
        }
        (best, rows)
    }

    /// One row of an even-row 16x16 scan, bounded by `bound` (exclusive)
    /// where the ISA has a bounded kernel.
    ///
    /// # Safety
    ///
    /// `src` covers 16x16 and `rf` covers 16 rows of `16 + out.len() - 1`
    /// samples at `stride` ([`check_scan`]).
    #[inline]
    unsafe fn scan_row_16x16(
        &self,
        src: &PlaneView<'_>,
        rf: &[u8],
        stride: usize,
        out: &mut [u32],
        bound: u32,
    ) {
        // SAFETY: guaranteed by the caller; the table matches a supported
        // ISA.
        unsafe {
            // Four sampled rows can sum to at most this much.
            if bound <= 4 * 16 * 255
                && let Some(scan) = self.pixel.sad_scan_bounded
            {
                scan(src.data(), src.stride(), rf, stride, out, bound);
                return;
            }
            (self.pixel.sad_scan_16x16_even_rows)(src.data(), src.stride(), rf, stride, out);
        }
    }

    /// Fold the SADs of every square block of the 64x64 block of `src`
    /// against the 64x64 block at `position` inside `reference` into
    /// `best` (see [`GridBest`] for the block order): where a block's SAD
    /// is below its best, the best becomes that SAD and its tag `tag`.
    /// 8x8 blocks with `visible[i] == 0` count as SAD zero (pass `u16::MAX`
    /// for blocks that count). `rows` selects exact or row-subsampled SADs.
    ///
    /// # Panics
    ///
    /// If `src` is smaller than 64x64 or the reference block leaves
    /// `reference`.
    pub fn sad_grid_best_64x64_at(
        &self,
        src: &PlaneView<'_>,
        reference: &PlaneView<'_>,
        position: (usize, usize),
        visible: &[u16; 64],
        rows: GridRows,
        best: &mut GridBest,
        tag: u32,
    ) {
        let size = BlockSize::new(64, 64).expect("64x64 is valid");
        check_covers(size, src, "source");
        let rf = block_slice(size, reference, position);
        // SAFETY: as for `sad_at`.
        unsafe {
            (self.pixel.sad_grid_best_64x64[rows as usize])(
                src.data(),
                src.stride(),
                rf,
                reference.stride(),
                visible,
                best,
                tag,
            );
        }
    }

    /// Evaluate four hierarchy-search candidates, retaining input-order ties.
    /// Source loads can be shared across candidates on supported ISAs.
    ///
    /// # Panics
    /// If the source or any reference position does not cover 64x64 pixels.
    pub fn sad_grid_best_x4_at(
        &self,
        src: &PlaneView<'_>,
        reference: &PlaneView<'_>,
        positions: [(usize, usize); 4],
        visible: &[u16; 64],
        rows: GridRows,
        best: &mut GridBest,
        tags: [u32; 4],
    ) {
        if let Some(kernels) = self.pixel.sad_grid_best_x4 {
            let size = BlockSize::new(64, 64).expect("64x64 is valid");
            check_covers(size, src, "source");
            let refs = positions.map(|position| block_slice(size, reference, position));
            // SAFETY: source and all four reference extents were checked above.
            unsafe {
                kernels[rows as usize](
                    src.data(),
                    src.stride(),
                    refs,
                    reference.stride(),
                    visible,
                    best,
                    tags,
                );
            }
        } else {
            for (position, tag) in positions.into_iter().zip(tags) {
                self.sad_grid_best_64x64_at(src, reference, position, visible, rows, best, tag);
            }
        }
    }

    /// SADs of the four 8x8 quadrants of a 16x16 block, with the reference
    /// block given as a position inside `reference` (see [`Dsp::sad_at`]):
    /// [top-left, top-right, bottom-left, bottom-right]. They sum to the
    /// 16x16 SAD.
    ///
    /// # Panics
    ///
    /// If `src` is smaller than 16x16 or the reference block leaves
    /// `reference`.
    #[must_use]
    pub fn sad_quads_16x16_at(
        &self,
        src: &PlaneView<'_>,
        reference: &PlaneView<'_>,
        position: (usize, usize),
    ) -> [u32; 4] {
        let size = BlockSize::new(16, 16).expect("16x16 is valid");
        check_covers(size, src, "source");
        let rf = block_slice(size, reference, position);
        // SAFETY: as for `sad_at`.
        unsafe { (self.pixel.sad_quads_16x16)(src.data(), src.stride(), rf, reference.stride()) }
    }

    /// Sum of absolute Hadamard-transformed differences (see the `pixel`
    /// module docs for tiling and normalisation).
    ///
    /// # Panics
    ///
    /// If either view is smaller than `size`.
    #[must_use]
    #[allow(
        clippy::inline_always,
        reason = "constant block sizes eliminate SATD dispatch and redundant view checks"
    )]
    #[inline(always)]
    // H264 legal two-clip probe: P -0.85%, key -0.38% instructions, exact bytes.
    pub fn satd(&self, size: BlockSize, src: &PlaneView<'_>, rf: &PlaneView<'_>) -> u32 {
        check_covers(size, src, "source");
        check_covers(size, rf, "reference");
        let (w, h) = (size.width(), size.height());
        let kernel = if w >= 8 && h >= 8 {
            self.pixel.satd_8x8
        } else {
            self.pixel.satd_4x4
        };
        // SAFETY: both views cover the block (checked above) and the table
        // matches a supported ISA (checked in `with_isa`).
        unsafe { kernel(src.data(), src.stride(), rf.data(), rf.stride(), w, h) }
    }

    /// The AC energy of each 8x8 tile of `src` into `out`, in raster order:
    /// its normalised Hadamard absolute sum less its normalised DC (its
    /// SATD minus its SAD against a zero block, on one scale; the `pixel`
    /// module docs). The psychovisual RD term's texture measure.
    ///
    /// # Panics
    ///
    /// If an edge of `src` is not a multiple of 8, or `out` does not hold
    /// one entry per tile.
    pub fn ac_energy_8x8_tiles(&self, src: &PlaneView<'_>, out: &mut [u32]) {
        let (w, h) = (src.width(), src.height());
        assert!(
            w.is_multiple_of(8) && h.is_multiple_of(8),
            "AC energy tiles: {w}x{h} is not whole 8x8 tiles"
        );
        assert_eq!(out.len(), (w / 8) * (h / 8), "one AC energy per tile");
        // SAFETY: the view covers `w` x `h` samples, whole 8x8 tiles, with
        // one output per tile (checked above), and the table matches a
        // supported ISA (checked in `with_isa`).
        unsafe { (self.pixel.ac_energy_8x8)(src.data(), src.stride(), w, h, out) }
    }

    /// The transform of each 8x8 tile of `src` into `out`, in raster
    /// order, from which the SATD of a vertical, horizontal, DC or
    /// quadrant-DC prediction follows exactly without predicting
    /// ([`crate::HadamardTile8x8`]; the `pixel` module docs).
    ///
    /// # Panics
    ///
    /// If an edge of `src` is not a multiple of 8, or `out` does not hold
    /// one entry per tile.
    pub fn hadamard_8x8_tiles(&self, src: &PlaneView<'_>, out: &mut [crate::HadamardTile8x8]) {
        let (w, h) = (src.width(), src.height());
        assert!(
            w.is_multiple_of(8) && h.is_multiple_of(8),
            "Hadamard tiles: {w}x{h} is not whole 8x8 tiles"
        );
        assert_eq!(out.len(), (w / 8) * (h / 8), "one transform per tile");
        // SAFETY: the view covers `w` x `h` samples, whole 8x8 tiles, with
        // one output per tile (checked above), and the table matches a
        // supported ISA (checked in `with_isa`).
        unsafe { (self.pixel.hadamard_8x8)(src.data(), src.stride(), w, h, out) }
    }

    /// Four independently normalized 8x8 SATDs of a 16x16 block, ordered
    /// top-left, top-right, bottom-left, bottom-right.
    ///
    /// # Panics
    ///
    /// If either view is smaller than 16x16.
    #[must_use]
    pub fn satd_8x8_quads(&self, src: &PlaneView<'_>, rf: &PlaneView<'_>) -> [u32; 4] {
        let size = BlockSize::new(16, 16).expect("16x16 is a kernel size");
        check_covers(size, src, "source");
        check_covers(size, rf, "reference");
        if let Some(kernel) = self.pixel.satd_8x8_quads {
            // SAFETY: both views cover 16x16 and dispatch supports this ISA.
            return unsafe { kernel(src.data(), src.stride(), rf.data(), rf.stride()) };
        }
        // Retain each ISA's existing 8x8 kernel until a batch is measured
        // faster there. Scalar dispatch is also the independent reference.
        let mut costs = [0; 4];
        for (q, cost) in costs.iter_mut().enumerate() {
            let (x, y) = (8 * (q % 2), 8 * (q / 2));
            // SAFETY: every quadrant lies within the checked 16x16 views.
            *cost = unsafe {
                (self.pixel.satd_8x8)(
                    &src.data()[y * src.stride() + x..],
                    src.stride(),
                    &rf.data()[y * rf.stride() + x..],
                    rf.stride(),
                    8,
                    8,
                )
            };
        }
        costs
    }

    /// [`Self::satd`] computed on 4x4 tiles whatever the block size (the
    /// cost of coding the block with 4x4 transforms, where `satd` estimates
    /// 8x8 transforms for blocks of 8x8 and larger).
    ///
    /// # Panics
    ///
    /// If either view is smaller than `size`.
    #[must_use]
    #[allow(
        clippy::inline_always,
        reason = "constant block sizes eliminate SATD dispatch and redundant view checks"
    )]
    #[inline(always)]
    pub fn satd_4x4_tiles(&self, size: BlockSize, src: &PlaneView<'_>, rf: &PlaneView<'_>) -> u32 {
        check_covers(size, src, "source");
        check_covers(size, rf, "reference");
        // SAFETY: as for `satd`; the 4x4-tile kernel accepts every size.
        unsafe {
            (self.pixel.satd_4x4)(
                src.data(),
                src.stride(),
                rf.data(),
                rf.stride(),
                size.width(),
                size.height(),
            )
        }
    }
}

impl Dsp {
    /// Finish the statistics of one 8x8 block row: each block's sum, spread
    /// and, with `luma` (its SAD against the reference from
    /// [`Dsp::sad_8x8_row`]), its SAD. Without `luma` no output has a
    /// SAD. No output is static: the scene's change decides that
    /// ([`crate::AnalysisBlock::with_static`]).
    ///
    /// # Panics
    /// If the moment/output lengths differ or `luma` is too short.
    pub fn analysis_stats_row(
        &self,
        moments: &[Moments],
        luma: Option<&[u16]>,
        out: &mut [crate::AnalysisBlock],
    ) {
        assert_eq!(moments.len(), out.len(), "one moment per output block");
        if let Some(luma) = luma {
            assert!(luma.len() >= out.len(), "luma changes cover the row");
        }
        // SAFETY: all input/output extents are checked above; this table was
        // constructed only for a supported ISA.
        unsafe { (self.analysis_stats)(moments, luma, out) }
    }

    /// Sum and sum of squares of each 8x8 block along a row of `src`: block
    /// i covers columns 8i..8i+8 of the top 8 rows.
    ///
    /// # Panics
    ///
    /// If `src` is smaller than 8 rows of `8 * out.len()` samples.
    pub fn moments_8x8_row(&self, src: &PlaneView<'_>, out: &mut [Moments]) {
        check_covers_row(out.len(), src, "source");
        // SAFETY: the view covers the row of blocks (checked above) and the
        // table matches a supported ISA (checked in `with_isa`).
        unsafe { (self.sample.moments_8x8_row)(src.data(), src.stride(), out) }
    }

    /// Fill all of `dst` with the 2x downscale of the top-left
    /// `2 * dst.width()` x `2 * dst.height()` region of `src`: each output is
    /// the rounded mean of a 2x2 box.
    ///
    /// # Panics
    ///
    /// If `src` is smaller than twice `dst` in either dimension.
    pub fn downscale_2x(&self, src: &PlaneView<'_>, dst: &mut PlaneViewMut<'_>) {
        let (w, h) = (dst.width(), dst.height());
        assert!(
            src.width() >= 2 * w && src.height() >= 2 * h,
            "downscale_2x source {}x{} is smaller than twice the {w}x{h} destination",
            src.width(),
            src.height()
        );
        if w == 0 || h == 0 {
            return;
        }
        let dst_stride = dst.stride();
        // SAFETY: the views cover the source and destination regions
        // (checked above and by the view constructors) and the table matches
        // a supported ISA.
        unsafe {
            (self.sample.downscale_2x)(src.data(), src.stride(), dst.data_mut(), dst_stride, w, h);
        }
    }
}

impl Dsp {
    /// Variance of `src` against the prediction at whole-sample position
    /// (`x`, `y`) of `reference`, refined by libaom's bilinear filter at
    /// 1/8-sample offsets: [`Self::variance`] when both offsets are zero,
    /// otherwise [`Self::sub_pixel_variance`], with the same results.
    /// [`Self::window_variance`] measures one block at many positions.
    ///
    /// # Panics
    ///
    /// If the `(w + 1)` x `(h + 1)` window at (`x`, `y`) leaves `reference`,
    /// `src` is smaller than `size`, or an offset is 8 or more.
    #[must_use]
    #[inline]
    pub fn prediction_variance(
        &self,
        size: BlockSize,
        reference: &PlaneView<'_>,
        x: usize,
        y: usize,
        x_offset: usize,
        y_offset: usize,
        src: &PlaneView<'_>,
    ) -> Variance {
        self.window_variance(size, reference, src)
            .at(x, y, x_offset, y_offset)
            .unwrap_or_else(|| {
                panic!(
                    "prediction window at ({x}, {y}) leaves the {}x{} reference",
                    reference.width(),
                    reference.height()
                )
            })
    }

    /// [`Self::prediction_variance`] of the `size` block `src` at any
    /// window of `reference`, with the block, the reference and the kernels
    /// checked and chosen once here rather than on every call: mode decision
    /// measures each block at about ten vectors.
    ///
    /// # Panics
    ///
    /// If `src` is smaller than `size`.
    #[must_use]
    #[inline]
    pub fn window_variance<'a>(
        &self,
        size: BlockSize,
        reference: &PlaneView<'a>,
        src: &PlaneView<'a>,
    ) -> WindowVariance<'a> {
        check_covers(size, src, "source");
        let (w, h) = (size.width(), size.height());
        WindowVariance {
            variance: self.diff.variance[size.width_class()],
            sub_pixel_variance: self.diff.sub_pixel_variance[size.width_class()],
            reference: reference.data(),
            stride: reference.stride(),
            x_end: reference.width().saturating_sub(w),
            y_end: reference.height().saturating_sub(h),
            src: src.data(),
            src_stride: src.stride(),
            height: h,
        }
    }

    /// Four bilinear variances at half-pel offsets from one whole-pel
    /// centre, in left, right, above, below order. Returns `None` for
    /// other positions, windows outside the reference or a tier without a
    /// shared cross kernel. The caller can use [`WindowVariance::at_four`].
    ///
    /// # Panics
    /// If a supported cross's source view is smaller than `size`.
    #[must_use]
    pub fn halfpel_cross_variance(
        &self,
        size: BlockSize,
        reference: &PlaneView<'_>,
        src: &PlaneView<'_>,
        positions: [(usize, usize, usize, usize); 4],
    ) -> Option<[Variance; 4]> {
        let width_class = size.width_class().checked_sub(2)?;
        let kernel = self.diff.halfpel_cross?[width_class];
        let [
            (left, y, 4, 0),
            (x, right_y, 4, 0),
            (above_x, top, 0, 4),
            (below_x, below_y, 0, 4),
        ] = positions
        else {
            return None;
        };
        let (w, h) = (size.width(), size.height());
        if y != right_y
            || y != below_y
            || x != above_x
            || x != below_x
            || x.checked_sub(1) != Some(left)
            || y.checked_sub(1) != Some(top)
            || x >= reference.width().saturating_sub(w)
            || y >= reference.height().saturating_sub(h)
        {
            return None;
        }
        check_covers(size, src, "source");
        let stride = reference.stride();
        let window = &reference.data()[top * stride + left..];
        // SAFETY: the cross covers (left, top) through (x + w, y + h),
        // inside the checked reference. The source and ISA are validated.
        Some(unsafe { kernel(src.data(), src.stride(), window, stride, h) })
    }

    /// Sum and sum of squares of `src - pred` over a `size` block.
    ///
    /// # Panics
    ///
    /// If either view is smaller than `size`.
    #[must_use]
    pub fn variance(&self, size: BlockSize, src: &PlaneView<'_>, pred: &PlaneView<'_>) -> Variance {
        check_covers(size, src, "source");
        check_covers(size, pred, "prediction");
        // SAFETY: as for `residual`.
        unsafe {
            (self.diff.variance[size.width_class()])(
                src.data(),
                src.stride(),
                pred.data(),
                pred.stride(),
                size.height(),
            )
        }
    }

    /// The sum and sum of squares of the `size` block `src`'s own samples:
    /// [`Self::variance`] against a block of zeros, in one load per sample.
    /// `n_variance(area)` of the result is the block's AC energy.
    ///
    /// # Panics
    ///
    /// If `src` does not cover a `size` block.
    #[must_use]
    pub fn block_sums(&self, size: BlockSize, src: &PlaneView<'_>) -> Variance {
        check_covers(size, src, "source");
        // SAFETY: as for `residual`.
        unsafe {
            (self.diff.block_sums[size.width_class()])(src.data(), src.stride(), size.height())
        }
    }

    /// [`Self::variance`] of each 8x8 block along a row of `src - pred`:
    /// block i covers columns 8i..8i+8 of the top 8 rows. One dispatch for
    /// the row, so tests that judge a residual block by block (the
    /// encoders' zero-residual test) do not pay the per-call checks of
    /// [`Self::variance`] for every 8x8 block.
    ///
    /// # Panics
    ///
    /// If either view is smaller than 8 rows of `8 * out.len()` samples.
    #[allow(
        clippy::inline_always,
        reason = "per row of the shared zero-residual test; out of line its checks and dispatch were ~60 x86 instructions a call (callgrind 2026-11-30)"
    )]
    #[inline(always)]
    pub fn variance_8x8_row(
        &self,
        src: &PlaneView<'_>,
        pred: &PlaneView<'_>,
        out: &mut [Variance],
    ) {
        check_covers_row(out.len(), src, "source");
        check_covers_row(out.len(), pred, "prediction");
        if let Some(kernel) = self.diff.variance_8x8_row {
            // SAFETY: the views cover every 8x8 cell and the ISA is supported.
            unsafe { kernel(src.data(), src.stride(), pred.data(), pred.stride(), out) };
            return;
        }
        let block = BlockSize::new(8, 8).expect("8x8 is a block size");
        let kernel = self.diff.variance[block.width_class()];
        for (i, stats) in out.iter_mut().enumerate() {
            let x = 8 * i;
            // SAFETY: both views cover 8 rows of this block from column `x`
            // (checked above), and the table matches a supported ISA.
            *stats = unsafe {
                kernel(
                    &src.data()[x..],
                    src.stride(),
                    &pred.data()[x..],
                    pred.stride(),
                    8,
                )
            };
        }
    }

    /// Sum of squared differences of each 8x8 block along a row of `src`
    /// and `pred` into `out`: block i covers columns 8i..8i+8 of the top 8
    /// rows (the variance kernels' `sse`, without their sums).
    ///
    /// # Panics
    ///
    /// If either view is smaller than 8 rows of `8 * out.len()` samples.
    pub fn sse_8x8_row(&self, src: &PlaneView<'_>, pred: &PlaneView<'_>, out: &mut [u32]) {
        check_covers_row(out.len(), src, "source");
        check_covers_row(out.len(), pred, "prediction");
        // SAFETY: both views cover 8 rows of `8 * out.len()` samples
        // (checked above), and the table matches a supported ISA.
        unsafe {
            (self.diff.sse_8x8_row)(src.data(), src.stride(), pred.data(), pred.stride(), out);
        }
    }

    /// [`Self::variance`] of `src - pred` and the sums of `pred` itself
    /// ([`VarianceEnergy`]) in one pass.
    ///
    /// # Panics
    ///
    /// If either view is smaller than `size`.
    #[must_use]
    pub fn variance_energy(
        &self,
        size: BlockSize,
        src: &PlaneView<'_>,
        pred: &PlaneView<'_>,
    ) -> VarianceEnergy {
        check_covers(size, src, "source");
        check_covers(size, pred, "prediction");
        // SAFETY: as for `residual`.
        unsafe {
            (self.diff.variance_energy[size.width_class()])(
                src.data(),
                src.stride(),
                pred.data(),
                pred.stride(),
                size.height(),
            )
        }
    }

    /// Variance of `src` against libaom's bilinear prediction from
    /// `reference` at 1/8-sample offsets (`diff` module docs). `reference`
    /// starts at the whole-sample position and must cover `(w + 1)` x
    /// `(h + 1)` samples.
    ///
    /// # Panics
    ///
    /// If a view is too small or an offset is 8 or more.
    #[must_use]
    pub fn sub_pixel_variance(
        &self,
        size: BlockSize,
        reference: &PlaneView<'_>,
        x_offset: usize,
        y_offset: usize,
        src: &PlaneView<'_>,
    ) -> Variance {
        let (w, h) = (size.width(), size.height());
        assert!(
            reference.width() > w && reference.height() > h,
            "sub-pixel reference {}x{} is smaller than {}x{}",
            reference.width(),
            reference.height(),
            w + 1,
            h + 1
        );
        assert!(
            x_offset < SUBPEL_VARIANCE_POSITIONS && y_offset < SUBPEL_VARIANCE_POSITIONS,
            "sub-pixel offsets ({x_offset}, {y_offset}) out of range"
        );
        check_covers(size, src, "source");
        // SAFETY: as for `residual`.
        unsafe {
            (self.diff.sub_pixel_variance[size.width_class()])(
                reference.data(),
                reference.stride(),
                x_offset,
                y_offset,
                src.data(),
                src.stride(),
                h,
            )
        }
    }
}

/// The best candidate of an even-row 16x16 scan
/// ([`Dsp::sad_scan_best_16x16_at`]): its SAD and grid position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanBest {
    /// The candidate's SAD.
    pub sad: u32,
    /// Its column: the offset from the scan's first candidate in x.
    pub column: usize,
    /// Its row: the offset in y.
    pub row: usize,
}

impl ScanBest {
    /// No candidate yet: any SAD replaces it.
    pub const NONE: Self = Self {
        sad: u32::MAX,
        column: 0,
        row: usize::MAX,
    };

    /// The exclusive bound under which a candidate of `row` can replace
    /// this best: one more in rows up to its own, where an equal SAD at an
    /// earlier raster position wins and so must be measured exactly.
    fn bound_at(&self, row: usize) -> u32 {
        self.sad.saturating_add(u32::from(row <= self.row))
    }

    /// Offer the SADs of grid row `row`, scanned with `bound`.
    fn offer_row(&mut self, sads: &[u32], row: usize, bound: u32) {
        // A fold over every column from the largest value vectorises in
        // whole vectors (`Iterator::min` starts from the first column and
        // leaves a scalar tail); the column is looked for only in a row
        // that can win.
        let min = sads.iter().fold(u32::MAX, |min, &sad| min.min(sad));
        if min >= bound {
            return;
        }
        let column = sads.iter().position(|&sad| sad == min).unwrap_or(0);
        if (min, row, column) < (self.sad, self.row, self.column) {
            *self = Self {
                sad: min,
                column,
                row,
            };
        }
    }
}

/// Check an even-row 16x16 scan of `columns` x `rows` candidates (both at
/// least one) whose first is at `position` inside `reference`
/// ([`scan_fits`]).
#[allow(
    clippy::inline_always,
    reason = "every scan row of the motion searches passes here; out of line its call cost the single-row scans about 25 instructions each (callgrind 2026-12-04)"
)]
#[inline(always)]
fn check_scan(
    src: &PlaneView<'_>,
    reference: &PlaneView<'_>,
    position: (usize, usize),
    columns: usize,
    rows: usize,
) {
    assert!(columns > 0 && rows > 0, "empty SAD scan");
    check_covers(
        BlockSize::new(16, 16).expect("16x16 is valid"),
        src,
        "source",
    );
    let size = (reference.width(), reference.height());
    assert!(
        scan_fits(size, position, columns, rows),
        "scan of {columns}x{rows} 16x16 candidates at {position:?} leaves the {size:?} reference",
    );
}

/// Whether every one of `columns` x `rows` 16x16 candidates, the first at
/// (`x`, `y`), lies inside a `width` x `height` plane: the first candidate
/// fits, and the further candidates fit in the room it leaves, compared by
/// subtraction, so no extent is ever formed and no sum can wrap (with or
/// without overflow checks). With both counts at least one this proves
/// `x + columns + 15 <= width` and `y + rows + 15 <= height`, so every
/// sample the kernels read is inside the plane: the last candidate's
/// columns up to `x + columns + 14` and its rows up to `y + rows + 13`.
/// Zero counts are never asked (callers return first).
pub(super) fn scan_fits(
    (width, height): (usize, usize),
    (x, y): (usize, usize),
    columns: usize,
    rows: usize,
) -> bool {
    let room = |extent: usize, at: usize| extent.checked_sub(at)?.checked_sub(16);
    match (room(width, x), room(height, y)) {
        (Some(room_x), Some(room_y)) => columns - 1 <= room_x && rows - 1 <= room_y,
        _ => false,
    }
}

/// One block's residual variance against windows of one reference, from
/// [`Dsp::window_variance`]: [`Dsp::prediction_variance`] with the block,
/// the reference and the kernels checked once, so each window checks only
/// its own position.
#[derive(Clone, Copy)]
pub struct WindowVariance<'a> {
    variance: VarianceFn,
    sub_pixel_variance: SubpelVarianceFn,
    reference: &'a [u8],
    stride: usize,
    /// A window's top-left lies left of `x_end` and above `y_end`, so that
    /// its `(w + 1)` x `(h + 1)` samples stay inside the reference.
    x_end: usize,
    y_end: usize,
    src: &'a [u8],
    src_stride: usize,
    height: usize,
}

impl core::fmt::Debug for WindowVariance<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WindowVariance")
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

impl WindowVariance<'_> {
    /// [`Dsp::prediction_variance`] at whole-sample position (`x`, `y`) and
    /// 1/8-sample offsets (`x_offset`, `y_offset`), or `None` if the
    /// `(w + 1)` x `(h + 1)` window there leaves the reference.
    ///
    /// # Panics
    ///
    /// If an offset is 8 or more.
    #[must_use]
    #[allow(
        clippy::inline_always,
        reason = "called per candidate vector in mode decision; the position check folds into the caller's"
    )]
    #[inline(always)]
    pub fn at(&self, x: usize, y: usize, x_offset: usize, y_offset: usize) -> Option<Variance> {
        if x >= self.x_end || y >= self.y_end {
            return None;
        }
        assert!(
            x_offset < SUBPEL_VARIANCE_POSITIONS && y_offset < SUBPEL_VARIANCE_POSITIONS,
            "sub-pixel offsets ({x_offset}, {y_offset}) out of range"
        );
        let window = &self.reference[y * self.stride + x..];
        // SAFETY: `x < x_end` and `y < y_end` put the window's last sample at
        // column `x + w < width` and row `y + h < height` of the reference
        // view, whose backing extent `PlaneView` validated; the source was
        // checked to cover the block when the handle was made, and the
        // kernels come from the table built for a supported ISA.
        Some(unsafe {
            if x_offset == 0 && y_offset == 0 {
                (self.variance)(self.src, self.src_stride, window, self.stride, self.height)
            } else {
                (self.sub_pixel_variance)(
                    window,
                    self.stride,
                    x_offset,
                    y_offset,
                    self.src,
                    self.src_stride,
                    self.height,
                )
            }
        })
    }

    /// [`Self::at`] at four positions `(x, y, x_offset, y_offset)` (a
    /// sub-sample cross around one centre), or `None` if any window leaves
    /// the reference. All four are checked before any is measured; a
    /// shared-load kernel can replace the four kernel calls behind this
    /// entry.
    ///
    /// # Panics
    ///
    /// As [`Self::at`] for any of the positions.
    #[must_use]
    #[inline]
    pub fn at_four(&self, positions: [(usize, usize, usize, usize); 4]) -> Option<[Variance; 4]> {
        if positions
            .iter()
            .any(|&(x, y, _, _)| x >= self.x_end || y >= self.y_end)
        {
            return None;
        }
        Some(positions.map(|(x, y, x_offset, y_offset)| {
            self.at(x, y, x_offset, y_offset)
                .expect("every position was checked")
        }))
    }
}

impl Dsp {
    /// Sum of squared differences of a 4×4 source and a raster-order predictor.
    ///
    /// # Panics
    /// If the source has fewer than four columns or rows.
    #[must_use]
    pub fn sse_4x4_packed(&self, src: &PlaneView<'_>, pred: &[u8; 16]) -> u32 {
        assert!(
            src.width() >= 4 && src.height() >= 4,
            "short 4x4 SSE source"
        );
        // SAFETY: the source dimensions and the dispatch ISA were checked.
        unsafe { (self.diff.sse_4x4_packed)(src, pred) }
    }

    /// Sum of squared differences between two equally sized planes.
    ///
    /// # Panics
    ///
    /// If the planes differ in size.
    #[must_use]
    pub fn sse(&self, a: &PlaneView<'_>, b: &PlaneView<'_>) -> u64 {
        assert!(
            (a.width(), a.height()) == (b.width(), b.height()),
            "sse: {}x{} and {}x{} planes",
            a.width(),
            a.height(),
            b.width(),
            b.height()
        );
        // SAFETY: the ISA was checked at installation, and both views have
        // the same dimensions and validate their own coverage.
        unsafe { (self.diff.plane_sse)(a, b) }
    }
}
