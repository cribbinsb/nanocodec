//! [`Dsp`]: a per-instance table of kernel implementations behind safe methods.
//!
//! Soundness rests on two checks, both made here and nowhere else:
//!
//! 1. A table for an ISA is only built after [`Isa::is_supported`] confirms
//!    the CPU can run it ([`Dsp::with_isa`]).
//! 2. Every call validates its views against the block size before calling
//!    a kernel, which is what the kernel contract (`pixel` module docs)
//!    requires.

#![allow(unsafe_code)]

use nc_common::{PlaneView, PlaneViewMut};

use crate::block::BlockSize;
use crate::cpu::Isa;
use crate::diff::{self, DiffFns, SUBPEL_VARIANCE_POSITIONS, Variance};
use crate::mc::{self, Filter, McFns};
use crate::pixel::{self, GridBest, GridRows, PixelFns};
use crate::sample::{self, Moments, SampleFns};
use crate::txfm::{self, Av1Quantizer, DctSize, TxfmFns};

/// Pixel kernels for one ISA. Cheap to copy; create one per encoder or
/// decoder instance.
#[derive(Debug, Clone, Copy)]
pub struct Dsp {
    isa: Isa,
    pixel: PixelFns,
    sample: SampleFns,
    txfm: TxfmFns,
    mc: McFns,
    diff: DiffFns,
}

impl Default for Dsp {
    fn default() -> Self {
        Self::new()
    }
}

impl Dsp {
    /// Kernels for the fastest ISA this CPU and build support.
    #[must_use]
    pub fn new() -> Self {
        Self::with_isa(Isa::best()).expect("Isa::best() is always supported")
    }

    /// Kernels for a specific ISA, or `None` if it cannot run here.
    #[must_use]
    pub fn with_isa(isa: Isa) -> Option<Self> {
        if !isa.is_supported() {
            return None;
        }
        let (pixel, sample, txfm, mc, diff) = match isa {
            Isa::Scalar => (
                pixel::scalar::pixel_fns(),
                sample::scalar::sample_fns(),
                txfm::scalar::txfm_fns(),
                mc::scalar::mc_fns(),
                diff::scalar::diff_fns(),
            ),
            #[cfg(target_arch = "x86_64")]
            // SAFETY: AVX2 support was checked just above.
            Isa::Avx2 => unsafe {
                (
                    pixel::avx2::pixel_fns(),
                    sample::avx2::sample_fns(),
                    txfm::avx2::txfm_fns(),
                    mc::avx2::mc_fns(),
                    diff::avx2::diff_fns(),
                )
            },
            #[cfg(target_arch = "aarch64")]
            Isa::Neon => (
                pixel::neon::pixel_fns(),
                sample::neon::sample_fns(),
                txfm::neon::txfm_fns(),
                mc::neon::mc_fns(),
                diff::neon::diff_fns(),
            ),
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            Isa::Simd128 => (
                pixel::simd128::pixel_fns(),
                sample::simd128::sample_fns(),
                txfm::simd128::txfm_fns(),
                mc::simd128::mc_fns(),
                diff::simd128::diff_fns(),
            ),
            #[allow(unreachable_patterns)]
            _ => unreachable!("is_supported() is false for ISAs not compiled in"),
        };
        Some(Self {
            isa,
            pixel,
            sample,
            txfm,
            mc,
            diff,
        })
    }

    /// The ISA these kernels use.
    #[must_use]
    pub fn isa(&self) -> Isa {
        self.isa
    }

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
        let kernel = self.pixel.sad[size.width_class()];
        // SAFETY: with doubled strides and half the rows, the kernel reads
        // rows 0, 2, ..., h - 2 of blocks that both slices cover in full
        // (checked above and in `block_slice`). Half of a supported height
        // (>= 8) is still a supported height (>= 4). The table matches a
        // supported ISA.
        unsafe {
            kernel(
                src.data(),
                2 * src.stride(),
                rf,
                2 * reference.stride(),
                size.height() / 2,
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
    pub fn sad_quads_8x8_row(&self, src: &PlaneView<'_>, rf: &PlaneView<'_>, out: &mut [[u32; 4]]) {
        check_covers_row(out.len(), src, "source");
        check_covers_row(out.len(), rf, "reference");
        // SAFETY: both views cover the row of blocks (checked above); the
        // table matches a supported ISA.
        unsafe {
            (self.pixel.sad_quads_8x8_row)(src.data(), src.stride(), rf.data(), rf.stride(), out);
        }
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
        (x, y): (usize, usize),
        out: &mut [u32],
    ) {
        assert!(!out.is_empty(), "empty SAD scan");
        check_covers(
            BlockSize::new(16, 16).expect("16x16 is valid"),
            src,
            "source",
        );
        let width = 16 + out.len() - 1;
        let fits = x
            .checked_add(width)
            .is_some_and(|end| end <= reference.width())
            && y.checked_add(16)
                .is_some_and(|end| end <= reference.height());
        assert!(
            fits,
            "scan of {width}x16 at ({x}, {y}) leaves the {}x{} reference",
            reference.width(),
            reference.height()
        );
        let rf = &reference.data()[y * reference.stride() + x..];
        // SAFETY: the source covers 16x16 and the reference slice covers 16
        // rows of `16 + out.len() - 1` samples at its stride (checked above);
        // the table matches a supported ISA.
        unsafe {
            (self.pixel.sad_scan_16x16_even_rows)(
                src.data(),
                src.stride(),
                rf,
                reference.stride(),
                out,
            );
        }
    }

    /// Fold the SADs of every square block of the 64x64 block of `src`
    /// against the 64x64 block at `position` inside `reference` into
    /// `best` (see [`GridBest`] for the block order): where a block's SAD
    /// is below its best, the best becomes that SAD and its tag `tag`.
    /// 8x8 blocks with `visible[i] == 0` count as SAD zero (pass `u32::MAX`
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
        visible: &[u32; 64],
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
}

impl Dsp {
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
    /// Single-reference prediction of a `size` block into `dst` with one
    /// codec's interpolation `filter` (`mc` module docs). `window` starts at
    /// the reference sample under the block's top-left corner, displaced by
    /// the motion vector's whole-sample part, minus [`Filter::before`] in
    /// each direction; `frac_x` and `frac_y` are the vector's sub-sample
    /// parts in the filter's units ([`Filter::positions`]).
    ///
    /// # Panics
    ///
    /// If `window` is smaller than `w + taps - 1` by `h + taps - 1`, `dst` is
    /// smaller than `size`, or an offset is out of range.
    pub fn predict(
        &self,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_>,
        frac_x: usize,
        frac_y: usize,
        dst: &mut PlaneViewMut<'_>,
    ) {
        let (w, h) = (size.width(), size.height());
        let extra = filter.taps() - 1;
        assert!(
            window.width() >= w + extra && window.height() >= h + extra,
            "{filter:?} prediction window {}x{} is smaller than {}x{}",
            window.width(),
            window.height(),
            w + extra,
            h + extra
        );
        assert!(
            frac_x < filter.positions() && frac_y < filter.positions(),
            "{filter:?} sub-sample offsets ({frac_x}, {frac_y}) out of range"
        );
        check_covers(size, &dst.as_view(), "destination");
        let dst_stride = dst.stride();
        // SAFETY: the views cover the window and the block (checked above);
        // the table matches a supported ISA (checked in `with_isa`).
        unsafe {
            (self.mc.table(filter)[size.width_class()])(
                window.data(),
                window.stride(),
                dst.data_mut(),
                dst_stride,
                h,
                frac_x,
                frac_y,
            );
        }
    }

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

    /// `dst = clamp(dst + residual, 0, 255)` over a `size` block. Residual
    /// values must lie within `±(2^15 - 256)` (any inverse transform output
    /// does); larger ones give unspecified (but memory-safe) results.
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
            (self.diff.add_residual[size.width_class()])(
                dst.data_mut(),
                dst_stride,
                residual,
                residual_stride,
                size.height(),
            );
        }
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

impl Dsp {
    /// AV1 forward 2-D `DCT_DCT` (libaom `fwd_txfm2d`) of the `n`x`n`
    /// residual at `residual` (row-major, `stride`), into `out` in libaom's
    /// column-major coefficient layout (`txfm` module docs). Residuals must
    /// be differences of 8-bit samples (`|r| <= 255`); larger values give
    /// unspecified (but memory-safe) results.
    ///
    /// # Panics
    ///
    /// If `stride < n`, `residual` does not cover `n` rows, or
    /// `out.len() < n * n`.
    pub fn av1_forward_dct(&self, size: DctSize, residual: &[i16], stride: usize, out: &mut [i32]) {
        let n = size.side();
        assert!(
            stride >= n && residual.len() >= (n - 1) * stride + n,
            "residual of {} values at stride {stride} does not cover {n}x{n}",
            residual.len()
        );
        assert!(
            out.len() >= n * n,
            "{} coefficients for a {n}x{n} block",
            out.len()
        );
        // SAFETY: the table matches a supported ISA (checked in `with_isa`);
        // the kernel bounds-checks its slices.
        unsafe { (self.txfm.forward_dct[size as usize])(residual, stride, out) }
    }

    /// AV1 inverse 2-D `DCT_DCT` of `coeffs` (dequantised, libaom layout),
    /// added to the prediction in the top-left `n`x`n` of `dst` with 8-bit
    /// clipping; bit-exact with AV1 §7.13.3.
    ///
    /// # Panics
    ///
    /// If `coeffs.len() < n * n` or `dst` is smaller than `n`x`n`.
    pub fn av1_inverse_dct_add(&self, size: DctSize, coeffs: &[i32], dst: &mut PlaneViewMut<'_>) {
        let n = size.side();
        assert!(
            coeffs.len() >= n * n,
            "{} coefficients for a {n}x{n} block",
            coeffs.len()
        );
        assert!(
            dst.width() >= n && dst.height() >= n,
            "destination {}x{} is smaller than {n}x{n}",
            dst.width(),
            dst.height()
        );
        let stride = dst.stride();
        // SAFETY: as for `av1_forward_dct`.
        unsafe { (self.txfm.inverse_dct_add[size as usize])(coeffs, dst.data_mut(), stride) }
    }

    /// AV1 quantisation of `coeffs` in place (`txfm` module docs); returns
    /// the number of non-zero levels. Coefficient 0 uses the DC step.
    ///
    /// # Panics
    ///
    /// If a step is not positive.
    pub fn av1_quantize(&self, coeffs: &mut [i32], q: &Av1Quantizer) -> u32 {
        assert!(
            q.dc_step > 0 && q.ac_step > 0,
            "quantiser steps must be positive"
        );
        // SAFETY: as for `av1_forward_dct`.
        unsafe { (self.txfm.quantize)(coeffs, q) }
    }

    /// AV1 dequantisation (AV1 §7.12.3) of `levels` into `out`.
    ///
    /// # Panics
    ///
    /// If `out` is shorter than `levels`.
    pub fn av1_dequantize(&self, levels: &[i32], q: &Av1Quantizer, out: &mut [i32]) {
        assert!(
            out.len() >= levels.len(),
            "dequantise output shorter than input"
        );
        // SAFETY: as for `av1_forward_dct`.
        unsafe { (self.txfm.dequantize)(levels, q, out) }
    }
}

/// The data of four `size` blocks at `positions` inside `reference`, each
/// slice covering its block at the reference stride.
fn candidate_slices<'a>(
    size: BlockSize,
    reference: &PlaneView<'a>,
    positions: [(usize, usize); 4],
) -> [&'a [u8]; 4] {
    positions.map(|position| block_slice(size, reference, position))
}

/// The data of the `size` block at `position` inside `reference`, covering
/// the block at the reference stride.
fn block_slice<'a>(size: BlockSize, reference: &PlaneView<'a>, (x, y): (usize, usize)) -> &'a [u8] {
    // Checked additions: a huge position must not wrap around and pass.
    let fits = x
        .checked_add(size.width())
        .is_some_and(|end| end <= reference.width())
        && y.checked_add(size.height())
            .is_some_and(|end| end <= reference.height());
    assert!(
        fits,
        "block at ({x}, {y}) leaves the {}x{} reference",
        reference.width(),
        reference.height()
    );
    &reference.data()[y * reference.stride() + x..]
}

/// A row of `blocks` 8x8 blocks must fit in `view`.
fn check_covers_row(blocks: usize, view: &PlaneView<'_>, what: &str) {
    assert!(
        view.width() / 8 >= blocks && view.height() >= 8,
        "{what} view {}x{} is smaller than a row of {blocks} 8x8 blocks",
        view.width(),
        view.height()
    );
}

/// An `i16` buffer of `len` values at `stride` must cover the block.
fn check_covers_i16(size: BlockSize, len: usize, stride: usize, what: &str) {
    let (w, h) = (size.width(), size.height());
    assert!(
        stride >= w && len >= (h - 1) * stride + w,
        "{what} buffer of {len} values at stride {stride} does not cover {w}x{h}"
    );
}

fn check_covers(size: BlockSize, view: &PlaneView<'_>, what: &str) {
    assert!(
        view.width() >= size.width() && view.height() >= size.height(),
        "{what} view {}x{} is smaller than the {}x{} block",
        view.width(),
        view.height(),
        size.width(),
        size.height()
    );
}

#[cfg(test)]
mod tests {
    use nc_common::PlaneView;

    use super::Dsp;
    use crate::{BlockSize, Isa};

    #[test]
    fn best_isa_matches_scalar_on_a_simple_block() {
        let src: Vec<u8> = (0..64 * 64).map(|i| (i * 7 % 251) as u8).collect();
        let rf: Vec<u8> = (0..64 * 64).map(|i| (i * 13 % 241) as u8).collect();
        let s = PlaneView::new(&src, 64, 64, 64).unwrap();
        let r = PlaneView::new(&rf, 64, 64, 64).unwrap();
        let scalar = Dsp::with_isa(Isa::Scalar).unwrap();
        let best = Dsp::new();
        for size in BlockSize::all() {
            assert_eq!(
                best.sad(size, &s, &r),
                scalar.sad(size, &s, &r),
                "sad {size:?}"
            );
            assert_eq!(
                best.satd(size, &s, &r),
                scalar.satd(size, &s, &r),
                "satd {size:?}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "smaller than")]
    fn undersized_view_panics() {
        let data = [0u8; 16];
        let v = PlaneView::new(&data, 4, 4, 4).unwrap();
        let _ = Dsp::new().sad(BlockSize::new(8, 8).unwrap(), &v, &v);
    }
}
