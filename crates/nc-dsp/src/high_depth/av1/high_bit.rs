//! [`Av1Pixel`] for `u16`: the AV1 kernels' scalar references at `u16` and the
//! depth, with the narrow unscaled prediction paths.

use super::super::{Av1Taps, DepthKernels};
use super::Av1Pixel;
use crate::cdef::band::{CdefLines, CdefSets, CdefUnit};
use crate::deblock::runs::EdgeRun;
use crate::deblock::runs::Plane as RunPlane;
use crate::film_grain::Av1FilmGrainParams;
use crate::intra::shared::av1_block::{BlockEdges, IntraKind};
use crate::intra::shared::filter::FilterIntraMode;
use crate::mc::av1::blend::{Av1CompoundPred, Av1Mask, Av1ObmcEdge};
use crate::mc::av1::convolve::{Av1McAxis, KERNEL_EDGE, check_prediction};
use crate::mc::av1::filter::{AV1_FILTER_TAPS, AV1_SUBPEL_POSITIONS, Av1Filters};
use crate::mc::av1::inter_round0;
use crate::mc::av1::warp::{Av1Shear, warp_compound, warp_final};
use crate::mc::av1::warp_kernels::{WarpOut, WarpPhases};
use crate::restoration::{Av1LoopRestoration, Av1LrScratch, Av1StripeBoundaries};
use crate::{Av1EdgeFilter, Av1TxSize, Av1TxType};
use core::ops::Range;
use nc_common::{ChromaFormat, Picture, PlaneView, PlaneViewMut};

/// An unscaled prediction the `u16` kernel table covers: its taps, the
/// width class of its tiles and their size (blocks of 128 tile into 64;
/// sides of 4 to 128 samples, powers of two).
#[derive(Clone, Copy)]
struct Unscaled {
    taps: Av1Taps<'static>,
    class: usize,
    tile: (usize, usize),
}

impl Unscaled {
    /// The case of a `w`x`h` block with `filters` at `axes`, if both
    /// directions are unscaled and its sides are kernel sides.
    fn of(
        filters: Av1Filters,
        (w, h): (usize, usize),
        axes: (Av1McAxis, Av1McAxis),
    ) -> Option<Self> {
        let (phase_x, phase_y) = (axes.0.unscaled_phase()?, axes.1.unscaled_phase()?);
        let side = |n: usize| {
            (n.is_power_of_two() && (KERNEL_MIN_SIDE..=2 * KERNEL_EDGE).contains(&n))
                .then(|| n.min(KERNEL_EDGE))
        };
        let tile = (side(w)?, side(h)?);
        Some(Self {
            taps: (&filters.x.kernel(w)[phase_x], &filters.y.kernel(h)[phase_y]),
            class: (tile.0.trailing_zeros() - KERNEL_MIN_SIDE.trailing_zeros()) as usize,
            tile,
        })
    }

    /// The top-left corners of the tiles covering a `w`x`h` block.
    fn corners(&self, (w, h): (usize, usize)) -> impl Iterator<Item = (usize, usize)> + use<> {
        let (tw, th) = self.tile;
        (0..h)
            .step_by(th)
            .flat_map(move |top| (0..w).step_by(tw).map(move |left| (left, top)))
    }
}

/// The smallest kernel side.
const KERNEL_MIN_SIDE: usize = 4;

const NARROW_PADDED_MAX: usize = 16;

const NARROW_WINDOW: usize = (NARROW_PADDED_MAX + AV1_FILTER_TAPS - 1).pow(2);

const NARROW_BLOCK: usize = NARROW_PADDED_MAX * NARROW_PADDED_MAX;

#[cold]
#[inline(never)]
fn put_samples_u16_general(
    kernels: DepthKernels<'_>,
    filters: Av1Filters,
    (src, src_stride): (&[u16], usize),
    (w, h): (usize, usize),
    fracs: (usize, usize),
    (dst, dst_stride): (&mut [u16], usize),
) {
    let span = (w + AV1_FILTER_TAPS - 1, h + AV1_FILTER_TAPS - 1);
    let window =
        PlaneView::new(src, src_stride, span.0, span.1).expect("window covers its samples");
    let mut dst = PlaneViewMut::new(dst, dst_stride, w, h).expect("destination covers the block");
    let axes = (Av1McAxis::unscaled(fracs.0), Av1McAxis::unscaled(fracs.1));
    u16::av1_predict(kernels, filters, &window, (w, h), axes, &mut dst);
}

#[cold]
#[inline(never)]
fn prep_samples_u16_general(
    kernels: DepthKernels<'_>,
    filters: Av1Filters,
    (src, src_stride): (&[u16], usize),
    (w, h): (usize, usize),
    fracs: (usize, usize),
    dst: (&mut [i16], usize),
) {
    let span = (w + AV1_FILTER_TAPS - 1, h + AV1_FILTER_TAPS - 1);
    let window =
        PlaneView::new(src, src_stride, span.0, span.1).expect("window covers its samples");
    let axes = (Av1McAxis::unscaled(fracs.0), Av1McAxis::unscaled(fracs.1));
    u16::av1_predict_compound(kernels, filters, &window, (w, h), axes, dst);
}

fn narrow_unscaled_u16(
    filters: Av1Filters,
    (w, h): (usize, usize),
    axes: (Av1McAxis, Av1McAxis),
) -> Option<Unscaled> {
    if w.min(h) != 2 || !w.is_power_of_two() || !h.is_power_of_two() {
        return None;
    }
    let padded = (w.max(KERNEL_MIN_SIDE), h.max(KERNEL_MIN_SIDE));
    if padded.0.max(padded.1) > NARROW_PADDED_MAX {
        return None;
    }
    let (phase_x, phase_y) = (axes.0.unscaled_phase()?, axes.1.unscaled_phase()?);
    Some(Unscaled {
        taps: (&filters.x.kernel(w)[phase_x], &filters.y.kernel(h)[phase_y]),
        class: (padded.0.trailing_zeros() - KERNEL_MIN_SIDE.trailing_zeros()) as usize,
        tile: padded,
    })
}

fn put_narrow_u16(
    kernels: DepthKernels<'_>,
    case: Unscaled,
    window: &PlaneView<'_, u16>,
    (w, h): (usize, usize),
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let (pw, ph) = case.tile;
    let span_w = pw + AV1_FILTER_TAPS - 1;
    let mut samples = [0u16; NARROW_WINDOW];
    for (r, row) in samples
        .chunks_exact_mut(span_w)
        .take(h + AV1_FILTER_TAPS - 1)
        .enumerate()
    {
        row[..w + AV1_FILTER_TAPS - 1].copy_from_slice(&window.row(r)[..w + AV1_FILTER_TAPS - 1]);
    }
    let mut block = [0u16; NARROW_BLOCK];
    let kernel = kernels.dsp.high.av1_mc.put[case.class];
    // SAFETY: `samples` covers `(ph + 7) * span_w` and `block` covers `ph * pw`.
    unsafe {
        kernel(
            (&samples, span_w),
            (&mut block, pw),
            ph,
            case.taps,
            kernels.depth,
        );
    }
    for r in 0..h {
        dst.row_mut(r)[..w].copy_from_slice(&block[r * pw..r * pw + w]);
    }
}

fn prep_narrow_u16(
    kernels: DepthKernels<'_>,
    case: Unscaled,
    window: &PlaneView<'_, u16>,
    (w, h): (usize, usize),
    (dst, stride): (&mut [i16], usize),
) {
    let (pw, ph) = case.tile;
    let span_w = pw + AV1_FILTER_TAPS - 1;
    let mut samples = [0u16; NARROW_WINDOW];
    for (r, row) in samples
        .chunks_exact_mut(span_w)
        .take(h + AV1_FILTER_TAPS - 1)
        .enumerate()
    {
        row[..w + AV1_FILTER_TAPS - 1].copy_from_slice(&window.row(r)[..w + AV1_FILTER_TAPS - 1]);
    }
    let mut block = [0i16; NARROW_BLOCK];
    let kernel = kernels.dsp.high.av1_mc.prep[case.class];
    // SAFETY: `samples` covers `(ph + 7) * span_w` and `block` covers `ph * pw`.
    unsafe {
        kernel(
            (&samples, span_w),
            (&mut block, pw),
            ph,
            case.taps,
            kernels.depth,
        );
    }
    for r in 0..h {
        dst[r * stride..r * stride + w].copy_from_slice(&block[r * pw..r * pw + w]);
    }
}

impl Av1Pixel for u16 {
    type Coefficient = i32;

    fn av1_inverse_add(
        kernels: DepthKernels<'_>,
        tx: Av1TxSize,
        kind: Av1TxType,
        coeffs: &mut [i32],
        eob: usize,
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        assert!(kind.fits(tx), "{kind:?} is not defined for {tx:?}");
        let (width, height) = (tx.width(), tx.height());
        assert!(
            coeffs.len() >= tx.coded_area(),
            "{} coefficients for a {width}x{height} transform",
            coeffs.len()
        );
        assert!(
            dst.width() >= width && dst.height() >= height,
            "inverse destination smaller than {tx:?}"
        );
        if eob == 0 {
            return;
        }
        let depth = kernels.depth;
        let stride = dst.stride();
        if eob == 1 {
            if kind == Av1TxType::DctDct {
                let res = crate::txfm::av1_inverse::generic::dc_residual_high(tx, coeffs[0], depth);
                // SAFETY: `high` matches this CPU; destination validated above.
                unsafe {
                    (kernels.dsp.high.av1_inverse.dc)(
                        res,
                        width,
                        height,
                        dst.data_mut(),
                        stride,
                        depth,
                    );
                }
                return;
            }
            if kind == Av1TxType::Idtx {
                let res = crate::txfm::av1_inverse::generic::idtx_dc_residual(tx, coeffs[0], depth);
                let p0 = &mut dst.data_mut()[0];
                *p0 = depth.clip_to(i32::from(*p0) + res);
                return;
            }
        }
        let nonzero_rows = if eob >= tx.coded_area() {
            tx.coded_height()
        } else if depth.bits() == 10 && kind == Av1TxType::DctDct && width == height && width >= 8 {
            crate::txfm::av1_inverse::av1_dct_nonzero_side(eob).min(tx.coded_height())
        } else {
            crate::txfm::av1_inverse::av1_inverse_nonzero_rows(tx, kind, eob)
        };
        let index = tx.index().expect("valid size (checked by fits)");
        let (vertical, horizontal) = kind.kernels();
        match depth.bits() {
            10 => {
                // SAFETY: `high` matches this CPU; lengths validated above.
                unsafe {
                    (kernels.dsp.high.av1_inverse.add_10[index])(
                        vertical,
                        horizontal,
                        coeffs,
                        nonzero_rows,
                        dst.data_mut(),
                        stride,
                        depth,
                    );
                }
            }
            12 => {
                // SAFETY: `high` matches this CPU; lengths validated above.
                unsafe {
                    (kernels.dsp.high.av1_inverse.add_12[index])(
                        vertical,
                        horizontal,
                        coeffs,
                        nonzero_rows,
                        dst.data_mut(),
                        stride,
                        depth,
                    );
                }
            }
            _ => crate::txfm::av1_inverse::high::inverse_add_at(
                tx,
                kind,
                coeffs,
                dst.data_mut(),
                stride,
                depth,
            ),
        }
    }

    fn av1_inverse_wht_add(
        kernels: DepthKernels<'_>,
        coeffs: &[i32; 16],
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        assert!(
            dst.width() >= 4 && dst.height() >= 4,
            "WHT destination below 4x4"
        );
        crate::txfm::av1_inverse::wht::inverse_wht_add(coeffs, dst, kernels.depth);
    }

    #[inline]
    fn av1_intra_predict_block(
        kernels: DepthKernels<'_>,
        edges: &BlockEdges<u16>,
        kind: IntraKind,
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        use crate::intra::shared::IntraMode;
        use crate::intra::shared::av1_block::Square;
        let intra = &kernels.dsp.high.av1_intra;
        #[cfg(target_arch = "x86_64")]
        if let IntraKind::Directional { angle, edge_filter } = kind
            && let Some(predict) = intra.directional_word
            && ((1..90).contains(&angle)
                || ((91..180).contains(&angle) && edges.shape().0 <= 16 && edges.shape().1 <= 16)
                || (181..270).contains(&angle))
            && edges.depth().bits() <= 12
        {
            // SAFETY: the table matches this CPU and the checked angle,
            // geometry and sample depth are supported by the word kernel.
            unsafe { predict(edges, angle, edge_filter, dst) };
            return;
        }
        edges.predict_full(
            |square, prediction, dst| match prediction {
                Square::Angle(angle) => {
                    // SAFETY: `high` matches this CPU; `directional` validates angle and `dst`.
                    unsafe { (intra.directional)(square, angle, dst) };
                }
                Square::Mode(IntraMode::Paeth) => {
                    // SAFETY: `high` matches this CPU; `paeth_u16` validates `dst`.
                    unsafe { (intra.paeth_u16)(edges, dst) };
                }
                Square::Mode(
                    IntraMode::Smooth | IntraMode::SmoothVertical | IntraMode::SmoothHorizontal,
                ) => {
                    // SAFETY: `high` matches this CPU; `smooth_u16` validates `dst`.
                    unsafe { (intra.smooth_u16)(edges, kind, dst) };
                }
                Square::Mode(mode) => square.predict(mode, dst),
            },
            // SAFETY: `high` matches this CPU.
            |e, dst| unsafe { (intra.paeth_u16)(e, dst) },
            // SAFETY: `high` matches this CPU.
            |e, k, dst| unsafe { (intra.smooth_u16)(e, k, dst) },
            // SAFETY: `high` matches this CPU.
            |win, weight, out| unsafe { (intra.run_u16)(win, weight, out) },
            |angle, edge_filter, dst| {
                #[cfg(target_arch = "aarch64")]
                if (1..90).contains(&angle)
                    && edges.depth().bits() <= 12
                    && kernels.dsp.isa() != crate::Isa::Scalar
                {
                    // All AArch64 SIMD tables include NEON.
                    crate::intra::av1::zones_word_neon::above(edges, angle, edge_filter, dst);
                    return true;
                }
                #[cfg(not(target_arch = "aarch64"))]
                let _ = (angle, edge_filter, dst);
                false
            },
            None,
            kind,
            dst,
        );
    }

    fn av1_intra_predict_filter_block(
        kernels: DepthKernels<'_>,
        edges: &BlockEdges<u16>,
        mode: FilterIntraMode,
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        let patches = kernels.dsp.high.av1_intra.filter_patches;
        let depth = kernels.depth;
        edges.predict_filter_with(
            // SAFETY: `high` matches this CPU; `predict_filter_with` checks block sides.
            |grid, width, height, mode| unsafe { patches(grid, width, height, mode, depth) },
            mode,
            dst,
        );
    }

    fn av1_cfl_predict(
        kernels: DepthKernels<'_>,
        luma: &PlaneView<'_, u16>,
        luma_extent: (usize, usize),
        dc: u16,
        alpha_q3: i32,
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        // SAFETY: `high` matches this CPU; `cfl_u16` validates views and extents.
        unsafe {
            (kernels.dsp.high.av1_intra.cfl_u16)(
                luma,
                luma_extent,
                dc,
                alpha_q3,
                dst,
                kernels.depth,
            );
        }
    }

    #[allow(
        clippy::inline_always,
        reason = "hot sample-buffer entry; out of line its setup added ~27M instructions on 1080p"
    )]
    #[inline(always)]
    fn av1_put_samples(
        kernels: DepthKernels<'_>,
        filters: Av1Filters,
        (src, src_stride): (&[u16], usize),
        (w, h): (usize, usize),
        (fx, fy): (usize, usize),
        (dst, dst_stride): (&mut [u16], usize),
    ) {
        const KERNEL_SIDE_MASK: usize = 4 | 8 | 16 | 32 | 64;
        if (w & KERNEL_SIDE_MASK) != 0
            && w.is_power_of_two()
            && (h & KERNEL_SIDE_MASK) != 0
            && h.is_power_of_two()
            && (fx | fy) < AV1_SUBPEL_POSITIONS
            && src_stride >= w + AV1_FILTER_TAPS - 1
            && dst_stride >= w
        {
            let class = (w.trailing_zeros() - KERNEL_MIN_SIDE.trailing_zeros()) as usize;
            let taps = (&filters.x.kernel(w)[fx], &filters.y.kernel(h)[fy]);
            let kernel = kernels.dsp.high.av1_mc.put[class];
            // SAFETY: `high` matches this CPU; `kernel` validates `src` and `dst` lengths.
            unsafe { kernel((src, src_stride), (dst, dst_stride), h, taps, kernels.depth) };
            return;
        }
        put_samples_u16_general(
            kernels,
            filters,
            (src, src_stride),
            (w, h),
            (fx, fy),
            (dst, dst_stride),
        );
    }

    #[allow(
        clippy::inline_always,
        reason = "called twice per plane on every compound block; out of line cost 26.6M self Ir"
    )]
    #[inline(always)]
    fn av1_prep_samples(
        kernels: DepthKernels<'_>,
        filters: Av1Filters,
        (src, src_stride): (&[u16], usize),
        (w, h): (usize, usize),
        (fx, fy): (usize, usize),
        (dst, dst_stride): (&mut [i16], usize),
    ) {
        const KERNEL_SIDE_MASK: usize = 4 | 8 | 16 | 32 | 64;
        if (w & KERNEL_SIDE_MASK) != 0
            && w.is_power_of_two()
            && (h & KERNEL_SIDE_MASK) != 0
            && h.is_power_of_two()
            && (fx | fy) < AV1_SUBPEL_POSITIONS
            && src_stride >= w + AV1_FILTER_TAPS - 1
            && dst_stride >= w
        {
            let class = (w.trailing_zeros() - KERNEL_MIN_SIDE.trailing_zeros()) as usize;
            let taps = (&filters.x.kernel(w)[fx], &filters.y.kernel(h)[fy]);
            let kernel = kernels.dsp.high.av1_mc.prep[class];
            // SAFETY: `high` matches this CPU; `kernel` validates `src` and `dst` lengths.
            unsafe { kernel((src, src_stride), (dst, dst_stride), h, taps, kernels.depth) };
            return;
        }
        prep_samples_u16_general(
            kernels,
            filters,
            (src, src_stride),
            (w, h),
            (fx, fy),
            (dst, dst_stride),
        );
    }

    #[inline]
    fn av1_predict(
        kernels: DepthKernels<'_>,
        filters: Av1Filters,
        window: &PlaneView<'_, u16>,
        size: (usize, usize),
        axes: (Av1McAxis, Av1McAxis),
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        if let Some(case) = Unscaled::of(filters, size, axes) {
            check_prediction(window, size, axes);
            assert!(
                dst.width() >= size.0 && dst.height() >= size.1,
                "AV1 prediction destination too small"
            );
            let (ws, ds) = (window.stride(), dst.stride());
            let kernel = kernels.dsp.high.av1_mc.put[case.class];
            if case.tile == size {
                // SAFETY: `high` matches this CPU; window and destination cover the block.
                unsafe {
                    kernel(
                        (window.data(), ws),
                        (dst.data_mut(), ds),
                        size.1,
                        case.taps,
                        kernels.depth,
                    );
                }
                return;
            }
            for (left, top) in case.corners(size) {
                let src = &window.data()[top * ws + left..];
                let out = &mut dst.data_mut()[top * ds + left..];
                // SAFETY: `high` matches this CPU; window and destination cover every tile.
                unsafe { kernel((src, ws), (out, ds), case.tile.1, case.taps, kernels.depth) };
            }
            return;
        }
        if let Some(padded) = narrow_unscaled_u16(filters, size, axes) {
            check_prediction(window, size, axes);
            assert!(
                dst.width() >= size.0 && dst.height() >= size.1,
                "AV1 prediction destination too small"
            );
            put_narrow_u16(kernels, padded, window, size, dst);
            return;
        }
        // SAFETY: `high` matches this CPU; `scaled_put` validates window and `dst`.
        unsafe {
            (kernels.dsp.high.av1_mc.scaled_put)(filters, window, size, axes, dst, kernels.depth);
        }
    }

    #[inline]
    fn av1_predict_compound(
        kernels: DepthKernels<'_>,
        filters: Av1Filters,
        window: &PlaneView<'_, u16>,
        (w, h): (usize, usize),
        axes: (Av1McAxis, Av1McAxis),
        (dst, stride): (&mut [i16], usize),
    ) {
        assert!(
            crate::bounds::covers_rect(dst.len(), stride, w, h),
            "AV1 compound prediction buffer too small for {w}x{h}"
        );
        if let Some(case) = Unscaled::of(filters, (w, h), axes) {
            check_prediction(window, (w, h), axes);
            let ws = window.stride();
            let kernel = kernels.dsp.high.av1_mc.prep[case.class];
            if case.tile == (w, h) {
                // SAFETY: as for `av1_predict`.
                unsafe {
                    kernel(
                        (window.data(), ws),
                        (dst, stride),
                        h,
                        case.taps,
                        kernels.depth,
                    );
                }
                return;
            }
            for (left, top) in case.corners((w, h)) {
                let src = &window.data()[top * ws + left..];
                // SAFETY: as for `av1_predict`.
                unsafe {
                    kernel(
                        (src, ws),
                        (&mut dst[top * stride + left..], stride),
                        case.tile.1,
                        case.taps,
                        kernels.depth,
                    );
                }
            }
            return;
        }
        if let Some(padded) = narrow_unscaled_u16(filters, (w, h), axes) {
            check_prediction(window, (w, h), axes);
            prep_narrow_u16(kernels, padded, window, (w, h), (dst, stride));
            return;
        }
        // SAFETY: `high` matches this CPU; `scaled_prep` validates window and `dst`.
        unsafe {
            (kernels.dsp.high.av1_mc.scaled_prep)(
                filters,
                window,
                (w, h),
                axes,
                (dst, stride),
                kernels.depth,
            );
        }
    }

    #[inline]
    fn av1_average_compound(
        kernels: DepthKernels<'_>,
        (p0, p1): (&[i16], &[i16]),
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        let prediction = |data| Av1CompoundPred {
            data,
            stride: size.0,
        };
        // SAFETY: `high` matches this CPU; kernel validates `p0`, `p1`, and `dst`.
        unsafe {
            (kernels.dsp.high.av1_mc.blend.average)(
                prediction(p0),
                prediction(p1),
                size,
                dst,
                kernels.depth,
            );
        }
    }

    fn av1_blend_mask(
        kernels: DepthKernels<'_>,
        (p0, p1): (Av1CompoundPred<'_>, Av1CompoundPred<'_>),
        mask: Av1Mask<'_>,
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        // SAFETY: `high` matches this CPU; kernel validates `p0`, `p1`, `mask`, and `dst`.
        unsafe {
            (kernels.dsp.high.av1_mc.blend.mask)(p0, p1, mask, size, dst, kernels.depth);
        }
    }

    #[cfg(target_arch = "x86_64")]
    fn av1_try_blend_difference(
        kernels: DepthKernels<'_>,
        (p0, p1): (Av1CompoundPred<'_>, Av1CompoundPred<'_>),
        inverse: bool,
        size: (usize, usize),
        mask: &mut [u8],
        dst: &mut PlaneViewMut<'_, u16>,
    ) -> bool {
        kernels
            .dsp
            .high
            .av1_mc
            .blend
            .blend_difference
            .is_some_and(|fuse| {
                // SAFETY: dispatch matches this CPU and the leaf checks all spans.
                unsafe { fuse(p0, p1, inverse, size, mask, dst, kernels.depth) }
            })
    }

    fn av1_blend_distance(
        kernels: DepthKernels<'_>,
        (p0, p1): (Av1CompoundPred<'_>, Av1CompoundPred<'_>),
        weights: [u8; 2],
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        // SAFETY: `high` matches this CPU; kernel validates `p0`, `p1`, and `dst`.
        unsafe {
            (kernels.dsp.high.av1_mc.blend.distance)(p0, p1, weights, size, dst, kernels.depth);
        }
    }

    fn av1_blend_interintra(
        kernels: DepthKernels<'_>,
        intra: &PlaneView<'_, u16>,
        mask: Av1Mask<'_>,
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        // SAFETY: `high` matches this CPU; kernel validates `intra`, `mask`, and `dst`.
        unsafe { (kernels.dsp.high.av1_mc.blend.interintra)(intra, mask, size, dst) };
    }

    fn av1_obmc_blend(
        kernels: DepthKernels<'_>,
        obmc: &PlaneView<'_, u16>,
        edge: Av1ObmcEdge,
        size: (usize, usize),
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        // SAFETY: `high` matches this CPU; kernel validates `obmc` and `dst`.
        unsafe { (kernels.dsp.high.av1_mc.blend.obmc)(obmc, edge, size, dst) };
    }

    fn av1_warp(
        kernels: DepthKernels<'_>,
        reference: &PlaneView<'_, u16>,
        (model, shear): (&[i32; 6], Av1Shear),
        position: (usize, usize),
        size: (usize, usize),
        sub: (bool, bool),
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        #[cfg(target_arch = "x86_64")]
        if crate::mc::av1::warp::direct_word::put(
            (kernels.dsp, kernels.depth),
            reference,
            (model, shear),
            position,
            size,
            sub,
            dst,
        ) {
            return;
        }
        let r0 = inter_round0(kernels.depth);
        let warp_fn = kernels.dsp.high.av1_mc.warp8x8;
        let kernel = |w: (&[u16], usize), phases: &WarpPhases, r1: u32, out: &mut WarpOut| {
            // SAFETY: `high` matches this CPU; `warp` passes a validated 15x16 window.
            unsafe { warp_fn(w, phases, (r0, r1), out) };
        };
        warp_final(
            &kernel,
            reference,
            (model, shear),
            position,
            size,
            sub,
            dst,
            kernels.depth,
        );
    }

    fn av1_warp_compound(
        kernels: DepthKernels<'_>,
        reference: &PlaneView<'_, u16>,
        (model, shear): (&[i32; 6], Av1Shear),
        position: (usize, usize),
        size: (usize, usize),
        sub: (bool, bool),
        dst: (&mut [i16], usize),
    ) {
        #[cfg(target_arch = "x86_64")]
        if crate::mc::av1::warp::direct_word::prep(
            (kernels.dsp, kernels.depth),
            reference,
            (model, shear),
            position,
            size,
            sub,
            (&mut *dst.0, dst.1),
        ) {
            return;
        }
        let r0 = inter_round0(kernels.depth);
        let warp_fn = kernels.dsp.high.av1_mc.warp8x8;
        let kernel = |w: (&[u16], usize), phases: &WarpPhases, r1: u32, out: &mut WarpOut| {
            // SAFETY: `high` matches this CPU; `warp` passes a validated 15x16 window.
            unsafe { warp_fn(w, phases, (r0, r1), out) };
        };
        warp_compound(
            &kernel,
            reference,
            (model, shear),
            position,
            size,
            sub,
            dst,
            kernels.depth,
        );
    }

    /// High depth has no lane kernels: its passes take run lists.
    fn av1_lane_pass(
        _kernels: DepthKernels<'_>,
        _dst: &PlaneViewMut<'_, u16>,
        _vertical: bool,
        _chroma: bool,
        _lanes: &mut crate::LoopFilterLanes,
    ) -> bool {
        false
    }

    fn av1_loop_filter_lanes(
        _kernels: DepthKernels<'_>,
        _dst: &mut PlaneViewMut<'_, u16>,
        _vertical: bool,
        _lanes: &mut crate::LoopFilterLanes,
    ) {
        unreachable!("high-depth passes never begin a lane pass");
    }

    fn av1_loop_filter_runs(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, u16>,
        vertical: bool,
        runs: &[EdgeRun<Av1EdgeFilter>],
        _lanes: &mut crate::LoopFilterLanes,
    ) {
        let plane = RunPlane {
            width: dst.width(),
            height: dst.height(),
            stride: dst.stride(),
            vertical,
        };
        // SAFETY: `high` matches this CPU; `ValidatedRuns` validates every run's footprint.
        unsafe {
            (kernels.dsp.high.av1_deblock_runs)(dst.data_mut(), plane, runs, kernels.depth);
        }
    }

    fn cdef_filter_band(
        kernels: DepthKernels<'_>,
        lines: &mut CdefLines<u16>,
        picture: &mut Picture<u16>,
        rows: Range<usize>,
        units: &[CdefUnit],
        sets: &CdefSets,
    ) {
        kernels
            .dsp
            .cdef_filter_band_u16(lines, picture, rows, units, (sets, kernels.depth));
    }

    fn av1_loop_restoration(
        kernels: DepthKernels<'_>,
        restoration: &Av1LoopRestoration<'_>,
        plane: &mut PlaneViewMut<'_, u16>,
        boundaries: (&Av1StripeBoundaries<u16>, bool),
        scratch: &mut Av1LrScratch<u16>,
    ) {
        restoration.apply_u16(kernels.dsp, plane, boundaries, scratch, kernels.depth);
    }

    fn av1_add_film_grain(
        kernels: DepthKernels<'_>,
        grain: (&Av1FilmGrainParams, ChromaFormat),
        input: [&PlaneView<'_, u16>; 3],
        size: (usize, usize),
        output: [&mut PlaneViewMut<'_, u16>; 3],
    ) {
        kernels
            .dsp
            .av1_add_film_grain_u16(grain, input, size, output, kernels.depth);
    }
}
