//! [`Dsp`] inter prediction: motion-compensated prediction of blocks and
//! sub-blocks, compound averaging, AV1 mixed-filter, masked and warped
//! prediction, scaled references and resampling, HEVC weighted prediction,
//! VP9 convolutions and the H.264 predictor.

use super::{Dsp, check_covers, check_covers_i16, check_sub_blocks, sample_buffers_cover};
use crate::block::BlockSize;
use crate::mc;
use crate::mc::av1::filter::Av1Filters;
use crate::mc::{ConvolveFn, Filter, SubBlockMotion};
use nc_common::{PlaneView, PlaneViewMut};

/// Run the kernel of `kernels` for blocks of `size`.
fn average_with(
    kernels: [crate::mc::AverageFn; 5],
    size: BlockSize,
    (p0, p1): (&[i16], &[i16]),
    src_stride: usize,
    dst: &mut PlaneViewMut<'_>,
) {
    check_covers_i16(size, p0.len(), src_stride, "first compound prediction");
    check_covers_i16(size, p1.len(), src_stride, "second compound prediction");
    check_covers(size, &dst.as_view(), "destination");
    let dst_stride = dst.stride();
    // SAFETY: every buffer covers the block (checked above); the table
    // matches a supported ISA.
    unsafe {
        (kernels[size.width_class()])(
            p0,
            p1,
            src_stride,
            dst.data_mut(),
            dst_stride,
            size.height(),
        );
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
        if (frac_x, frac_y) == (0, 0) {
            // SAFETY: the complete source/output footprints were checked
            // above; the copy table has this instance's supported ISA.
            unsafe {
                (self.copies.whole_put[size.width_class()])(
                    &window.data()[filter.before() * (window.stride() + 1)..],
                    window.stride(),
                    dst.data_mut(),
                    dst_stride,
                    w,
                    h,
                );
            }
            return;
        }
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

    /// [`Self::predict`] on sample buffers instead of views: `src` starts
    /// at the window's top-left with rows `src_stride` apart, `dst` at the
    /// block's with rows `dst_stride` apart. One footprint check replaces
    /// the views' construction: for a decoder's per-block hot path.
    ///
    /// # Panics
    ///
    /// If `src` does not cover the `w + taps - 1` by `h + taps - 1` window,
    /// `dst` the block, or an offset is out of range.
    #[inline]
    pub fn predict_samples(
        &self,
        filter: Filter,
        size: BlockSize,
        (src, src_stride): (&[u8], usize),
        (frac_x, frac_y): (usize, usize),
        (dst, dst_stride): (&mut [u8], usize),
    ) {
        assert!(
            sample_buffers_cover(
                filter,
                size,
                (src.len(), src_stride),
                (frac_x, frac_y),
                (dst.len(), dst_stride)
            ),
            "AV1 prediction buffers do not cover the block, or offsets out of range"
        );
        if (frac_x, frac_y) == (0, 0) {
            // SAFETY: the complete source/output footprints were checked
            // above; the copy table has this instance's supported ISA.
            unsafe {
                (self.copies.whole_put[size.width_class()])(
                    &src[filter.before() * (src_stride + 1)..],
                    src_stride,
                    dst,
                    dst_stride,
                    size.width(),
                    size.height(),
                );
            }
            return;
        }
        // SAFETY: the buffers cover the window and the block (checked
        // above); the table matches a supported ISA (checked in `with_isa`).
        unsafe {
            (self.mc.table(filter)[size.width_class()])(
                src,
                src_stride,
                dst,
                dst_stride,
                size.height(),
                frac_x,
                frac_y,
            );
        }
    }

    /// [`Self::predict_compound`] on sample buffers, as
    /// [`Self::predict_samples`].
    ///
    /// # Panics
    ///
    /// As [`Self::predict_samples`], or if `filter` has no compound
    /// prediction.
    #[inline]
    pub fn predict_compound_samples(
        &self,
        filter: Filter,
        size: BlockSize,
        (src, src_stride): (&[u8], usize),
        (frac_x, frac_y): (usize, usize),
        (dst, dst_stride): (&mut [i16], usize),
    ) {
        let kernels = self
            .mc
            .compound
            .prep(filter)
            .unwrap_or_else(|| panic!("{filter:?} has no compound prediction"));
        assert!(
            sample_buffers_cover(
                filter,
                size,
                (src.len(), src_stride),
                (frac_x, frac_y),
                (dst.len(), dst_stride)
            ),
            "AV1 prediction buffers do not cover the block, or offsets out of range"
        );
        if (frac_x, frac_y) == (0, 0) {
            let scale = match filter {
                Filter::HevcLuma | Filter::HevcChroma => (6, 8192),
                _ => (4, 0),
            };
            // SAFETY: the complete source/output footprints were checked
            // above; the copy table has this instance's supported ISA.
            unsafe {
                if scale == (4, 0) {
                    (self.copies.whole_prep[size.width_class()])(
                        &src[filter.before() * (src_stride + 1)..],
                        src_stride,
                        dst,
                        dst_stride,
                        size.width(),
                        size.height(),
                    );
                } else {
                    (self.copies.prep)(
                        &src[filter.before() * (src_stride + 1)..],
                        src_stride,
                        dst,
                        dst_stride,
                        (size.width(), size.height()),
                        scale,
                    );
                }
            }
            return;
        }
        // SAFETY: the buffers cover the window and the block (checked
        // above); the table matches a supported ISA (checked in `with_isa`).
        unsafe {
            (kernels[size.width_class()])(
                src,
                src_stride,
                dst,
                dst_stride,
                size.height(),
                frac_x,
                frac_y,
            );
        }
    }

    /// [`Self::predict`] of a block whose `size` sub-blocks each have their
    /// own vector (H.266 affine motion, §8.5.6.3), in one call: sub-block
    /// `i` of `motion` (raster order, `per_row` to a row) is predicted from
    /// `window` at its [`SubBlockMotion`] into its place in `dst`. The
    /// batch is checked once and each sub-block goes straight to the ISA's
    /// kernel, without the per-call checks and window construction a
    /// [`Self::predict`] per sub-block costs (on 4x4 sub-blocks, as much as
    /// the filtering).
    ///
    /// # Panics
    ///
    /// If a sub-block's window leaves `window`, an offset is out of range,
    /// `per_row` is zero or does not divide `motion`, or `dst` is smaller
    /// than the block.
    pub fn predict_sub_blocks(
        &self,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_>,
        motion: &[SubBlockMotion],
        per_row: usize,
        dst: &mut PlaneViewMut<'_>,
    ) {
        check_sub_blocks(filter, size, window, motion, per_row, &dst.as_view());
        let (w, h) = (size.width(), size.height());
        let kernel = self.mc.table(filter)[size.width_class()];
        let (src, src_stride) = (window.data(), window.stride());
        let dst_stride = dst.stride();
        let out = dst.data_mut();
        for (i, m) in motion.iter().enumerate() {
            let from = usize::from(m.y) * src_stride + usize::from(m.x);
            let to = (i / per_row) * h * dst_stride + (i % per_row) * w;
            // SAFETY: the sub-block's window lies inside `window` and its
            // place inside `dst` (checked above), and the table matches a
            // supported ISA (checked in `with_isa`).
            unsafe {
                kernel(
                    &src[from..],
                    src_stride,
                    &mut out[to..],
                    dst_stride,
                    h,
                    usize::from(m.frac_x),
                    usize::from(m.frac_y),
                );
            }
        }
    }

    /// Compound-precision prediction of a `size` block into `dst` (`h`
    /// rows at `dst_stride`): [`Self::predict`]'s contract with unclipped
    /// `i16` outputs. With an AV1 filter, `InterRound1` = 7 (AV1
    /// §7.11.3.4), one of the two predictions [`Self::average_compound`]
    /// combines; with an HEVC filter, `predSamplesLX - 8192` (HEVC
    /// §8.5.3.3.3), centered to preserve filter overshoot in i16, which
    /// [`Self::hevc_weighted_prediction_centered`] combines. With a VP9 filter,
    /// the prediction rounded to 8 bits, as VP9 averages it (VP9 §8.5.2), at
    /// the scale of AV1's: [`Self::average_compound`] of two is their rounded
    /// 8-bit average.
    ///
    /// # Panics
    ///
    /// If `filter` is not an AV1, HEVC or VP9 filter, or as [`Self::predict`].
    pub fn predict_compound(
        &self,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_>,
        (frac_x, frac_y): (usize, usize),
        dst: &mut [i16],
        dst_stride: usize,
    ) {
        assert!(
            filter.has_compound(),
            "{filter:?} has no compound prediction"
        );
        let (w, h) = (size.width(), size.height());
        let extra = filter.taps() - 1;
        assert!(
            window.width() >= w + extra && window.height() >= h + extra,
            "{filter:?} compound window {}x{} is smaller than {}x{}",
            window.width(),
            window.height(),
            w + extra,
            h + extra
        );
        assert!(
            frac_x < filter.positions() && frac_y < filter.positions(),
            "{filter:?} sub-sample offsets ({frac_x}, {frac_y}) out of range"
        );
        check_covers_i16(size, dst.len(), dst_stride, "compound prediction");
        if (frac_x, frac_y) == (0, 0) {
            let scale = match filter {
                Filter::HevcLuma | Filter::HevcChroma => (6, 8192),
                _ => (4, 0),
            };
            // SAFETY: the complete source/output footprints were checked
            // above; the copy table has this instance's supported ISA.
            unsafe {
                if scale == (4, 0) {
                    (self.copies.whole_prep[size.width_class()])(
                        &window.data()[filter.before() * (window.stride() + 1)..],
                        window.stride(),
                        dst,
                        dst_stride,
                        w,
                        h,
                    );
                } else {
                    (self.copies.prep)(
                        &window.data()[filter.before() * (window.stride() + 1)..],
                        window.stride(),
                        dst,
                        dst_stride,
                        (w, h),
                        scale,
                    );
                }
            }
            return;
        }
        let Some(kernels) = self.mc.compound.prep(filter) else {
            // The buffer by size: zeroing the largest would cost a small block
            // more than its prediction.
            let phase = (frac_x, frac_y);
            match w * h {
                0..=256 => self.vp9_prep::<256>(filter, size, window, phase, dst, dst_stride),
                257..=1024 => self.vp9_prep::<1024>(filter, size, window, phase, dst, dst_stride),
                _ => self.vp9_prep::<4096>(filter, size, window, phase, dst, dst_stride),
            }
            return;
        };
        // SAFETY: the window and destination cover the block (checked
        // above); the table matches a supported ISA (checked in `with_isa`).
        unsafe {
            (kernels[size.width_class()])(
                window.data(),
                window.stride(),
                dst,
                dst_stride,
                h,
                frac_x,
                frac_y,
            );
        }
    }

    /// [`Self::predict_compound`] with a VP9 filter at a sub-sample position, for a
    /// block of at most `AREA` samples: the 8-bit prediction, then its copy at
    /// compound scale.
    fn vp9_prep<const AREA: usize>(
        &self,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_>,
        phase: (usize, usize),
        dst: &mut [i16],
        dst_stride: usize,
    ) {
        let kind = match filter {
            Filter::Vp9 => crate::Vp9Filter::Regular,
            Filter::Vp9Smooth => crate::Vp9Filter::Smooth,
            Filter::Vp9Sharp => crate::Vp9Filter::Sharp,
            _ => panic!("{filter:?} has no compound prediction"),
        };
        let (w, h) = (size.width(), size.height());
        let mut samples = [0; AREA];
        let packed = &mut samples[..w * h];
        self.vp9_convolve(kind, window.data(), window.stride(), phase, (w, h), packed);
        check_covers_i16(size, dst.len(), dst_stride, "compound prediction");
        // SAFETY: `packed` holds the block at stride `w` and `dst` covers it
        // (checked above); the copy table has this instance's supported ISA.
        unsafe {
            (self.copies.whole_prep[size.width_class()])(packed, w, dst, dst_stride, w, h);
        }
    }

    /// Whether the ISA has AV1 kernels for blocks whose directions use
    /// different filter families ([`Self::av1_put_mixed`]).
    pub(crate) fn has_av1_mixed(&self) -> bool {
        self.mc.av1_mixed.is_some()
    }

    /// AV1 prediction of a `size` block whose directions use different
    /// filter families (`filters`, 8-tap families; `dual_filter`) at 1/16
    /// phases `fracs`, final 8-bit samples into `dst`: [`Self::predict`]'s
    /// contract, through the ISA's mixed kernels (`mc::Av1MixedFn`).
    ///
    /// # Panics
    ///
    /// As [`Self::predict`], or if the ISA has no mixed kernels.
    pub(crate) fn av1_put_mixed(
        &self,
        filters: Av1Filters,
        size: BlockSize,
        window: &PlaneView<'_>,
        fracs: (usize, usize),
        dst: &mut PlaneViewMut<'_>,
    ) {
        let kernel = self.av1_mixed().put[size.width_class()];
        check_av1_mixed_window(size, window, fracs);
        check_covers(size, &dst.as_view(), "destination");
        let dst_stride = dst.stride();
        let taps = av1_mixed_taps(filters, size, fracs);
        // SAFETY: the views cover the window and the block (checked above);
        // the table matches a supported ISA (checked in `with_isa`).
        unsafe {
            kernel(
                window.data(),
                window.stride(),
                dst.data_mut(),
                dst_stride,
                size.height(),
                fracs,
                taps,
            );
        }
    }

    /// [`Self::av1_put_mixed`] at compound precision into `dst` (`h` rows
    /// at `dst_stride`), as [`Self::predict_compound`].
    ///
    /// # Panics
    ///
    /// As [`Self::av1_put_mixed`], or if `dst` is too short.
    pub(crate) fn av1_prep_mixed(
        &self,
        filters: Av1Filters,
        size: BlockSize,
        window: &PlaneView<'_>,
        fracs: (usize, usize),
        dst: &mut [i16],
        dst_stride: usize,
    ) {
        let kernel = self.av1_mixed().prep[size.width_class()];
        check_av1_mixed_window(size, window, fracs);
        check_covers_i16(size, dst.len(), dst_stride, "compound prediction");
        let taps = av1_mixed_taps(filters, size, fracs);
        // SAFETY: the window and destination cover the block (checked
        // above); the table matches a supported ISA (checked in `with_isa`).
        unsafe {
            kernel(
                window.data(),
                window.stride(),
                dst,
                dst_stride,
                size.height(),
                fracs,
                taps,
            );
        }
    }

    fn av1_mixed(&self) -> &mc::Av1MixedFns {
        self.mc
            .av1_mixed
            .as_ref()
            .expect("the ISA has mixed-family AV1 kernels")
    }

    /// HEVC default-weight bi-prediction of a `size` block (HEVC eq. 8-251,
    /// 8-bit): the second list's prediction from `window` (as
    /// [`Self::predict_compound`] places and filters it) averaged with the
    /// first list's centred prediction `first` (`size` at `first_stride`,
    /// from [`Self::predict_compound`]) into `dst`. The same samples as
    /// [`Self::hevc_weighted_prediction_centered`] with default weights,
    /// without the second prediction's 16-bit store.
    ///
    /// # Panics
    ///
    /// If `filter` is not an HEVC filter, or a buffer does not cover the
    /// block, as for [`Self::predict_compound`].
    #[allow(clippy::too_many_arguments)]
    pub fn hevc_predict_bi(
        &self,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_>,
        (frac_x, frac_y): (usize, usize),
        (first, first_stride): (&[i16], usize),
        dst: &mut PlaneViewMut<'_>,
    ) {
        let kernels = self
            .mc
            .compound
            .hevc_bi(filter)
            .unwrap_or_else(|| panic!("{filter:?} has no HEVC bi-prediction"));
        let (w, h) = (size.width(), size.height());
        let extra = filter.taps() - 1;
        assert!(
            window.width() >= w + extra && window.height() >= h + extra,
            "{filter:?} bi-prediction window {}x{} is smaller than {}x{}",
            window.width(),
            window.height(),
            w + extra,
            h + extra
        );
        assert!(
            frac_x < filter.positions() && frac_y < filter.positions(),
            "{filter:?} sub-sample offsets ({frac_x}, {frac_y}) out of range"
        );
        check_covers_i16(size, first.len(), first_stride, "first prediction");
        check_covers(size, &dst.as_view(), "destination");
        let dst_stride = dst.stride();
        // SAFETY: the window, first prediction and destination cover the
        // block (checked above); the table matches a supported ISA.
        unsafe {
            (kernels[size.width_class()])(
                window.data(),
                window.stride(),
                first,
                first_stride,
                dst.data_mut(),
                dst_stride,
                h,
                frac_x,
                frac_y,
            );
        }
    }

    /// The equal-weight average of two compound predictions of a `size`
    /// block (`p0`, `p1` at `src_stride`), rounded and clipped into `dst`
    /// (AV1 §7.11.3.15).
    ///
    /// # Panics
    ///
    /// If a buffer does not cover the block.
    pub fn average_compound(
        &self,
        size: BlockSize,
        (p0, p1): (&[i16], &[i16]),
        src_stride: usize,
        dst: &mut PlaneViewMut<'_>,
    ) {
        average_with(self.mc.compound.average, size, (p0, p1), src_stride, dst);
    }

    /// The equal-weight average of two compound predictions that
    /// [`Self::predict_compound`] made with `filter`, in that filter's
    /// codec's rounding: AV1's (§7.11.3.15, [`Self::average_compound`]) for
    /// AV1 filters, default bi-prediction (HEVC eq. 8-251, VVC §8.5.6.7.2)
    /// for HEVC filters, the 8-bit average (VP9 §8.5.2) for VP9 filters. Mode
    /// decision ranks a compound candidate with the sample values its codec
    /// will reconstruct.
    ///
    /// # Panics
    ///
    /// If `filter` has no compound precision or a buffer does not cover the
    /// block.
    pub fn average_compound_for(
        &self,
        filter: Filter,
        size: BlockSize,
        (p0, p1): (&[i16], &[i16]),
        src_stride: usize,
        dst: &mut PlaneViewMut<'_>,
    ) {
        match filter {
            Filter::HevcLuma | Filter::HevcChroma => {
                let kernels = self.mc.compound.hevc_average;
                average_with(kernels, size, (p0, p1), src_stride, dst);
            }
            Filter::Av1
            | Filter::Av1Smooth
            | Filter::Av1Sharp
            | Filter::Vp9
            | Filter::Vp9Smooth
            | Filter::Vp9Sharp => {
                self.average_compound(size, (p0, p1), src_stride, dst);
            }
            _ => panic!("{filter:?} has no compound precision"),
        }
    }

    /// A prediction kernel for one H.264 filter and block size, resolved
    /// once (no per-call dispatch, size checks or view construction): for
    /// the per-macroblock hot path.
    ///
    /// # Panics
    ///
    /// If `filter` is not one of the H.264 filters.
    #[must_use]
    pub fn h264_predictor(&self, filter: Filter, size: BlockSize) -> H264Predictor {
        assert!(
            matches!(filter, Filter::H264Luma | Filter::H264Chroma),
            "{filter:?} is not an H.264 filter"
        );
        let shape = (size.width(), size.height());
        // By reference: by value, the `Option` copied the whole 760-byte
        // phase table on every call (H.264 Default: 0.65 % of instructions).
        let kernels = self
            .mc
            .h264_phases
            .as_ref()
            .and_then(|phases| phases.slots(filter, shape))
            .unwrap_or([self.mc.table(filter)[size.width_class()]; mc::H264_PHASE_SLOTS]);
        H264Predictor {
            kernels,
            height: size.height(),
            positions: filter.positions(),
            slot_cap: if filter == Filter::H264Luma {
                mc::H264_LUMA_PHASE_CAP
            } else {
                mc::H264_CHROMA_CLASS_CAP
            },
        }
    }
}

/// The taps of a mixed-family AV1 block: each direction's filter for its
/// block edge, at its phase.
fn av1_mixed_taps(
    filters: Av1Filters,
    size: BlockSize,
    (frac_x, frac_y): (usize, usize),
) -> (&'static [i16; mc::TAPS], &'static [i16; mc::TAPS]) {
    (
        &filters.x.kernel(size.width())[frac_x],
        &filters.y.kernel(size.height())[frac_y],
    )
}

/// Panics unless `window` covers an 8-tap AV1 prediction of `size` and the
/// phases are below 16.
fn check_av1_mixed_window(
    size: BlockSize,
    window: &PlaneView<'_>,
    (frac_x, frac_y): (usize, usize),
) {
    let filter = Filter::Av1;
    let extra = filter.taps() - 1;
    assert!(
        window.width() >= size.width() + extra && window.height() >= size.height() + extra,
        "AV1 mixed prediction window {}x{} is smaller than {}x{}",
        window.width(),
        window.height(),
        size.width() + extra,
        size.height() + extra
    );
    assert!(
        frac_x < filter.positions() && frac_y < filter.positions(),
        "AV1 sub-sample offsets ({frac_x}, {frac_y}) out of range"
    );
}

/// An H.264 prediction kernel for one filter and block size, from
/// [`Dsp::h264_predictor`].
///
/// The H.264 kernels check their whole window and destination once on entry
/// (`mc::generic::check_h264_window`) and then run on raw pointers, so this
/// handle needs no checks of its own beyond the sub-sample offsets.
///
/// Where the ISA has them, the kernels are resolved per phase
/// (`mc::H264PhaseFns`): a call picks its kernel by table lookup, and the
/// kernel runs without branching on the phase.
#[derive(Clone, Copy)]
pub struct H264Predictor {
    /// By `mc::h264_slot` of the offsets.
    kernels: [ConvolveFn; mc::H264_PHASE_SLOTS],
    height: usize,
    positions: usize,
    /// `mc::h264_slot`'s cap for this filter.
    slot_cap: usize,
}

impl core::fmt::Debug for H264Predictor {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("H264Predictor")
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

impl H264Predictor {
    /// Predict the block from `window` (its top-left reference sample offset
    /// by the filter's `before()`, as for [`Dsp::predict`]) into `dst`.
    ///
    /// # Panics
    ///
    /// If the window or `dst` is too small, or an offset is out of range.
    #[allow(
        clippy::inline_always,
        reason = "called a few times per macroblock; the point of the handle is no call overhead"
    )]
    #[inline(always)]
    pub fn predict(
        &self,
        window: &[u8],
        window_stride: usize,
        frac_x: usize,
        frac_y: usize,
        dst: &mut [u8],
        dst_stride: usize,
    ) {
        assert!(
            frac_x < self.positions && frac_y < self.positions,
            "sub-sample offsets ({frac_x}, {frac_y}) out of range"
        );
        let kernel = self.kernels[mc::h264_slot(frac_x, frac_y, self.slot_cap)];
        // SAFETY: the kernel comes from a table built for a supported ISA
        // (`Dsp::with_isa`), and H.264 kernels verify that `window` and
        // `dst` cover the block before touching them.
        unsafe {
            kernel(
                window,
                window_stride,
                dst,
                dst_stride,
                self.height,
                frac_x,
                frac_y,
            );
        }
    }
}

impl Dsp {
    /// HEVC weighted sample prediction (§8.5.3.3.4, see the
    /// `hevc_weight` module docs) of the `dst`-sized block from the 14-bit
    /// predictions `a` and `b`, row-major at the block width:
    /// `dst = clamp((a·w0 + b·w1 + round) >> shift, 0, 255)`. For
    /// uni-prediction pass `b = a` with `w1 = 0`. Deeper samples:
    /// [`crate::DepthKernels::hevc_weighted_prediction`].
    ///
    /// # Panics
    ///
    /// If `a` or `b` is shorter than the block, or `shift` is outside
    /// 1..=14.
    pub fn hevc_weighted_prediction(
        &self,
        weights: crate::HevcWeights,
        a: &[i16],
        b: &[i16],
        dst: &mut PlaneViewMut<'_>,
    ) {
        let (w, h) = (dst.width(), dst.height());
        assert!(
            a.len() >= w * h && b.len() >= w * h,
            "prediction shorter than the block"
        );
        assert!(
            (1..=crate::mc::hevc_weight::MAX_SHIFT).contains(&weights.shift),
            "weighted prediction shift out of range"
        );
        let dst_stride = dst.stride();
        // SAFETY: the kernel matches this CPU (table built for it); the
        // slices cover the block (checked above, and by the view).
        unsafe {
            (self.hevc_weight)(&weights, a, b, w, h, dst.data_mut(), dst_stride);
        }
    }

    /// Combine centered HEVC predictors from [`Self::predict_compound`].
    /// `weights` uses the usual uncentered prediction formula: the 8192 bias
    /// is restored algebraically in its round term, without a sample pass.
    /// The existing [`Self::hevc_weighted_prediction`] keeps its uncentered
    /// contract for VVC and other callers.
    pub fn hevc_weighted_prediction_centered(
        &self,
        mut weights: crate::HevcWeights,
        a: &[i16],
        b: &[i16],
        dst: &mut PlaneViewMut<'_>,
    ) {
        weights.round += i32::from(crate::mc::HEVC_PREP_OFFSET)
            * (i32::from(weights.w0) + i32::from(weights.w1));
        self.hevc_weighted_prediction(weights, a, b, dst);
    }

    /// VP9 interpolation with byte rounding and clipping after each pass.
    /// `window` begins three samples above and left of the integer position.
    /// Sizes are at most 64, phases are in 0..16, and the source includes seven
    /// extra samples on each axis. Output rows are tightly packed.
    pub fn vp9_convolve(
        &self,
        kind: crate::Vp9Filter,
        window: &[u8],
        stride: usize,
        phase: (usize, usize),
        (width, height): (usize, usize),
        dst: &mut [u8],
    ) {
        self.vp9_convolve_into(kind, window, stride, phase, (width, height), dst, width);
    }

    /// VP9 prediction directly into strided picture rows, with the source-window
    /// and size contract of [`Self::vp9_convolve`]. Padding between rows is preserved.
    pub fn vp9_convolve_into(
        &self,
        kind: crate::Vp9Filter,
        window: &[u8],
        stride: usize,
        phase: (usize, usize),
        size: (usize, usize),
        dst: &mut [u8],
        dst_stride: usize,
    ) {
        self.vp9_convolve_mode(kind, window, stride, phase, size, dst, dst_stride, false);
    }

    /// Predict and average into existing strided picture rows. Combines the
    /// clipped prediction with each destination byte as `(a + b + 1) >> 1`.
    /// Source-window and size contracts are as [`Self::vp9_convolve_into`].
    pub fn vp9_convolve_avg_into(
        &self,
        kind: crate::Vp9Filter,
        window: &[u8],
        stride: usize,
        phase: (usize, usize),
        size: (usize, usize),
        dst: &mut [u8],
        dst_stride: usize,
    ) {
        self.vp9_convolve_mode(kind, window, stride, phase, size, dst, dst_stride, true);
    }

    fn vp9_convolve_mode(
        &self,
        kind: crate::Vp9Filter,
        window: &[u8],
        stride: usize,
        phase: (usize, usize),
        (width, height): (usize, usize),
        dst: &mut [u8],
        dst_stride: usize,
        average: bool,
    ) {
        assert!(
            width <= crate::mc::vp9::simd::MAX_SIDE
                && height <= crate::mc::vp9::simd::MAX_SIDE
                && phase.0 < crate::mc::vp9::VP9_POSITIONS
                && phase.1 < crate::mc::vp9::VP9_POSITIONS
        );
        if width == 0 || height == 0 {
            return;
        }
        crate::mc::generic::check_plane(
            window,
            stride,
            width + crate::VP9_TAPS - 1,
            height + crate::VP9_TAPS - 1,
        );
        crate::mc::generic::check_plane(dst, dst_stride, width, height);
        // SAFETY: the dispatch table matches this CPU. The assertions cover
        // every source tap and destination store, including exact final rows.
        unsafe {
            (self.vp9_mc)(
                kind,
                window,
                stride,
                phase,
                (width, height),
                dst,
                dst_stride,
                average,
            );
        }
    }
}

impl Dsp {
    /// One row of the AV1 masked compound blend (the kernel of
    /// [`crate::mc::av1::blend::av1_blend_mask`]): `dst[j]` from `p0[j]`,
    /// `p1[j]` and weight `weights[j]` (0 to 64).
    ///
    /// # Panics
    ///
    /// If an input is shorter than `dst`.
    pub(crate) fn av1_mask_blend_row(
        &self,
        p0: &[i16],
        p1: &[i16],
        weights: &[i16],
        dst: &mut [u8],
    ) {
        let n = dst.len();
        assert!(p0.len() >= n && p1.len() >= n && weights.len() >= n);
        // SAFETY: the table was built for a supported ISA; the kernel indexes
        // its slices (lengths checked).
        unsafe { (self.av1_mask_blend)(p0, p1, weights, dst) }
    }

    /// Warp one 8x8 block from its source window (the kernel of
    /// [`crate::mc::av1::warp::av1_warp`]).
    pub(crate) fn av1_warp8x8(
        &self,
        (window, stride): (&[u8], usize),
        phases: &crate::mc::av1::warp_kernels::WarpPhases,
        round1: u32,
        out: &mut crate::mc::av1::warp_kernels::WarpOut,
    ) {
        assert!((1..=11).contains(&round1), "warp rounding of {round1} bits");
        assert!(
            stride >= crate::mc::av1::warp_kernels::WINDOW_STRIDE
                && window.len() >= crate::mc::av1::warp_kernels::window_span(stride),
            "warp window too short"
        );
        // SAFETY: the table was built for a supported ISA; the kernel indexes
        // the window (its span checked) and writes only `out`.
        unsafe { (self.av1_warp)((window, stride), phases, round1, out) }
    }
}

impl Dsp {
    pub(crate) fn vvc_refinement_kernels(&self) -> crate::mc::vvc::refinement::Kernels {
        self.vvc_refinement
    }

    /// Scaled AV1 block inter prediction at final 8-bit precision via this
    /// ISA's kernel (`mc::av1::scaled`).
    #[inline]
    pub(crate) fn av1_predict_scaled(
        &self,
        filters: crate::mc::av1::filter::Av1Filters,
        window: &PlaneView<'_>,
        size: (usize, usize),
        axes: (
            crate::mc::av1::convolve::Av1McAxis,
            crate::mc::av1::convolve::Av1McAxis,
        ),
        dst: &mut PlaneViewMut<'_>,
    ) {
        // SAFETY: `self.av1_scaled` matches the validated CPU ISA; the kernel
        // validates window, destination, axes and block dimensions.
        unsafe { (self.av1_scaled.predict)(filters, window, size, axes, dst) }
    }

    /// Scaled AV1 block inter prediction at compound precision via this ISA's
    /// kernel (`mc::av1::scaled`).
    #[inline]
    pub(crate) fn av1_predict_compound_scaled(
        &self,
        filters: crate::mc::av1::filter::Av1Filters,
        window: &PlaneView<'_>,
        size: (usize, usize),
        axes: (
            crate::mc::av1::convolve::Av1McAxis,
            crate::mc::av1::convolve::Av1McAxis,
        ),
        dst: &mut [i16],
        dst_stride: usize,
    ) {
        // SAFETY: `self.av1_scaled` matches the validated CPU ISA; caller
        // checked `dst` and the kernel validates window, axes and dimensions.
        unsafe {
            (self.av1_scaled.predict_compound)(filters, window, size, axes, dst, dst_stride);
        }
    }

    /// Resample all of `src` into all of `dst` with a Lanczos-3 polyphase
    /// filter (`nc_dsp::resample`), using this ISA's SIMD kernels.
    ///
    /// # Panics
    ///
    /// If `src` or `dst` has a zero dimension.
    pub fn resample_plane(&self, src: &PlaneView<'_>, dst: &mut PlaneViewMut<'_>) {
        let mut plan = crate::resample::PlaneResampler::new(
            (src.width(), src.height()),
            (dst.width(), dst.height()),
        );
        self.resample_plane_with(&mut plan, src, dst);
    }

    /// Resample all of `src` into the top-left `plan.out_size()` region of `dst`
    /// with a precomputed [`PlaneResampler`](crate::resample::PlaneResampler),
    /// reusing `plan`'s internal scratch buffers (zero heap allocations).
    ///
    /// # Panics
    ///
    /// If `src` does not match `plan.in_size()` or `dst` is smaller than
    /// `plan.out_size()`.
    pub fn resample_plane_with(
        &self,
        plan: &mut crate::resample::PlaneResampler,
        src: &PlaneView<'_>,
        dst: &mut PlaneViewMut<'_>,
    ) {
        assert_eq!(
            (src.width(), src.height()),
            plan.in_size(),
            "resample_plane_with source {}x{} does not match plan {:?}",
            src.width(),
            src.height(),
            plan.in_size()
        );
        self.resample_rows_with(plan, src, 0, dst);
        self.resample_finish_with(plan, dst);
    }

    /// The region of a plane that `plan` is for
    /// ([`PlaneResampler::of_region`](crate::resample::PlaneResampler::of_region)):
    /// `src` is the plan's window of the plane.
    ///
    /// # Panics
    ///
    /// As [`Self::resample_plane_with`].
    pub fn resample_region(
        &self,
        plan: &mut crate::resample::PlaneResampler,
        src: &PlaneView<'_>,
        dst: &mut PlaneViewMut<'_>,
    ) {
        if !plan.is_vertical_first() {
            return self.resample_plane_with(plan, src, dst);
        }
        assert_eq!(
            (src.width(), src.height()),
            plan.in_size(),
            "resample_region: the source is not the plan's window"
        );
        plan.check_output(dst);
        // SAFETY: `self.resample` matches the validated CPU ISA and the
        // kernel's geometry was checked above.
        unsafe { (self.resample.vertical_first)(plan, src, dst) }
    }

    /// The first pass of [`Self::resample_plane_with`] over input rows
    /// `first_row..` alone (the rows of `band`, at the input width): for an
    /// input that exists only a band at a time. Every input row goes through
    /// it once, in any order, before [`Self::resample_finish_with`]; `dst`
    /// is the same destination in every call.
    ///
    /// # Panics
    ///
    /// If `band` is not rows of `plan.in_size()` or `dst` is smaller than
    /// `plan.out_size()`.
    pub fn resample_rows_with(
        &self,
        plan: &mut crate::resample::PlaneResampler,
        band: &PlaneView<'_>,
        first_row: usize,
        dst: &mut PlaneViewMut<'_>,
    ) {
        plan.check_rows(band, first_row, dst);
        // SAFETY: `self.resample` matches the validated CPU ISA and the
        // rows contract was just checked.
        unsafe { (self.resample.rows)(plan, band, first_row, dst) }
    }

    /// The second pass of [`Self::resample_plane_with`], once every input
    /// row has gone through [`Self::resample_rows_with`].
    ///
    /// # Panics
    ///
    /// If `dst` is smaller than `plan.out_size()`.
    pub fn resample_finish_with(
        &self,
        plan: &crate::resample::PlaneResampler,
        dst: &mut PlaneViewMut<'_>,
    ) {
        plan.check_output(dst);
        // SAFETY: `self.resample` matches the validated CPU ISA and `dst`
        // covers the plan's output.
        unsafe { (self.resample.finish)(plan, dst) }
    }
}
