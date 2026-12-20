//! [`Pixel`] for `u16`: every kernel is the [`HighFns`] table entry (the scalar
//! reference at `u16`, or a vector tier) at the stream's depth.

use super::{DepthKernels, Pixel, check_window, family, width_class};
use crate::VvcGeometric;
use crate::block::BlockSize;
use crate::deblock::HEVC_LINES;
use crate::dispatch::{
    check_covers, check_covers_i16, check_sub_blocks, hevc_edge_at, sao_offsets, sao_rect,
};
use crate::intra::hevc::PlanarEdges;
use crate::mc::hevc_weight::HevcWeights;
use crate::mc::{Filter, SubBlockMotion, VvcRprFilter, VvcScaledBlock};
use crate::sao::Rect;
use crate::txfm::h26x::HevcTransform;
use nc_common::{PlaneView, PlaneViewMut};

impl Pixel for u16 {
    fn predict(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, u16>,
        frac: (usize, usize),
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        check_window(filter, size, window, frac);
        check_covers(size, &dst.as_view(), "destination");
        let stride = dst.stride();
        let class = width_class(size);
        let kernel = kernels
            .dsp
            .high
            .h264
            .predict_of(filter, class)
            .unwrap_or_else(|| kernels.dsp.high.predict[family(filter)][class]);
        // SAFETY: the views cover the window and the block (checked above);
        // the table matches a supported ISA (checked in `with_isa`).
        unsafe {
            kernel(
                window.data(),
                window.stride(),
                dst.data_mut(),
                stride,
                size.height(),
                frac,
                kernels.depth,
            );
        }
    }

    fn predict_compound(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, u16>,
        frac: (usize, usize),
        dst: &mut [i16],
        dst_stride: usize,
    ) {
        check_window(filter, size, window, frac);
        check_covers_i16(size, dst.len(), dst_stride, "compound prediction");
        let kernel = kernels.dsp.high.prep[family(filter)][width_class(size)];
        // SAFETY: as for `predict`.
        unsafe {
            kernel(
                window.data(),
                window.stride(),
                dst,
                dst_stride,
                size.height(),
                frac,
                kernels.depth,
            );
        }
    }

    fn hevc_predict_bi(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, u16>,
        frac: (usize, usize),
        (first, first_stride): (&[i16], usize),
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        check_window(filter, size, window, frac);
        check_covers_i16(size, first.len(), first_stride, "first prediction");
        check_covers(size, &dst.as_view(), "destination");
        let stride = dst.stride();
        let kernel = kernels.dsp.high.bi[family(filter)][width_class(size)];
        // SAFETY: as for `predict`.
        unsafe {
            kernel(
                window.data(),
                window.stride(),
                (first, first_stride),
                dst.data_mut(),
                stride,
                size.height(),
                frac,
                kernels.depth,
            );
        }
    }

    fn predict_sub_blocks(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, u16>,
        motion: &[SubBlockMotion],
        per_row: usize,
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        check_sub_blocks(filter, size, window, motion, per_row, &dst.as_view());
        let (w, h) = (size.width(), size.height());
        let kernel = kernels.dsp.high.predict[family(filter)][width_class(size)];
        let (src, src_stride) = (window.data(), window.stride());
        let dst_stride = dst.stride();
        let out = dst.data_mut();
        for (i, m) in motion.iter().enumerate() {
            let from = usize::from(m.y) * src_stride + usize::from(m.x);
            let to = (i / per_row) * h * dst_stride + (i % per_row) * w;
            // SAFETY: the sub-block's window lies inside `window` and its
            // place inside `dst` (checked above); the table matches a
            // supported ISA.
            unsafe {
                kernel(
                    &src[from..],
                    src_stride,
                    &mut out[to..],
                    dst_stride,
                    h,
                    (usize::from(m.frac_x), usize::from(m.frac_y)),
                    kernels.depth,
                );
            }
        }
    }

    fn predict_high_precision(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: (usize, usize),
        window: &PlaneView<'_, u16>,
        phases: (usize, usize),
        alternate_half: bool,
        out: &mut [i16],
    ) {
        crate::mc::precision::check_high_precision(filter, size, window, phases, alternate_half);
        assert!(
            out.len() >= size.0 * size.1,
            "prediction shorter than the block"
        );
        // SAFETY: the window and output cover the block (checked above);
        // the table matches a supported ISA.
        unsafe {
            (kernels.dsp.high.high_precision)(
                filter,
                size,
                window,
                phases,
                alternate_half,
                out,
                kernels.depth,
            );
        }
    }

    fn hevc_weighted_prediction(
        kernels: DepthKernels<'_>,
        weights: HevcWeights,
        a: &[i16],
        b: &[i16],
        dst: &mut PlaneViewMut<'_, u16>,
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
        let stride = dst.stride();
        // SAFETY: the slices cover the block (checked above, and by the view).
        unsafe {
            (kernels.dsp.high.hevc_weight)(
                &weights,
                a,
                b,
                w,
                h,
                dst.data_mut(),
                stride,
                kernels.depth,
            );
        }
    }

    fn vvc_geometric_blend(
        kernels: DepthKernels<'_>,
        mask: VvcGeometric,
        origin: (usize, usize),
        size: (usize, usize),
        subsampling: (usize, usize),
        sources: (&[i16], &[i16]),
        out: &mut [u16],
    ) {
        let count = size.0 * size.1;
        assert!(
            sources.0.len() >= count && sources.1.len() >= count && out.len() >= count,
            "geometric blend buffers shorter than the block"
        );
        // SAFETY: every buffer covers the block (checked above); the table
        // matches a supported ISA.
        unsafe {
            (kernels.dsp.high.vvc_geometric_blend)(
                mask,
                origin,
                size,
                subsampling,
                sources,
                out,
                kernels.depth,
            );
        }
    }

    fn vvc_dmvr_bilinear(
        kernels: DepthKernels<'_>,
        size: (usize, usize),
        input: &PlaneView<'_, u16>,
        phases: (usize, usize),
        out: &mut [i16],
    ) {
        crate::mc::vvc::dmvr::check_bilinear(size, input, phases, out);
        // The SIMD tiers filter both directions; above 10 bits a whole-sample
        // column phase must take one vertical pass (the scalar reference).
        if kernels.depth.bits() > crate::mc::vvc::dmvr::MAX_TWO_PASS_BITS {
            crate::mc::vvc::dmvr::bilinear_at(size, input, phases, out, kernels.depth);
            return;
        }
        // SAFETY: window, phases and output checked; the table matches a
        // supported ISA.
        unsafe { (kernels.dsp.high.vvc_dmvr_bilinear)(size, input, phases, out, kernels.depth) }
    }

    fn vvc_bdof(
        kernels: DepthKernels<'_>,
        size: (usize, usize),
        inputs: [&[i16]; 2],
        out: &mut [u16],
    ) {
        crate::mc::vvc::bdof::check(size, inputs, out.len());
        // SAFETY: dimensions and buffers checked; the table matches a
        // supported ISA.
        unsafe { (kernels.dsp.high.vvc_bdof)(size, inputs, out, kernels.depth) }
    }

    fn vvc_bdof_pad(
        kernels: DepthKernels<'_>,
        size: (usize, usize),
        window: &PlaneView<'_, u16>,
        interior: &[i16],
        out: &mut [i16],
    ) {
        crate::mc::vvc::bdof::check_pad(size, window, interior, out);
        // SAFETY: dimensions and buffers checked; the table matches a
        // supported ISA.
        unsafe { (kernels.dsp.high.vvc_bdof_pad)(size, window, interior, out, kernels.depth) }
    }

    fn vvc_predict_scaled(
        kernels: DepthKernels<'_>,
        reference: &PlaneView<'_, u16>,
        block: &VvcScaledBlock,
        filters: [VvcRprFilter; 2],
        flags: (bool, bool),
        out: &mut [i16],
    ) {
        let (width, height) = block.size;
        let [left, top, right, bottom] = block.bounds;
        assert!(out.len() >= width * height);
        assert!(left >= 0 && top >= 0 && right >= left && bottom >= top);
        assert!((right as usize) < reference.width() && (bottom as usize) < reference.height());
        // SAFETY: output and reference bounds checked above; the table matches
        // a supported ISA.
        unsafe {
            (kernels.dsp.high.vvc_predict_scaled)(
                reference,
                block,
                filters,
                flags,
                kernels.depth,
                out,
            );
        }
    }

    fn hevc_weighted_prediction_centered(
        kernels: DepthKernels<'_>,
        mut weights: HevcWeights,
        a: &[i16],
        b: &[i16],
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        weights.round += i32::from(crate::mc::HEVC_PREP_OFFSET)
            * (i32::from(weights.w0) + i32::from(weights.w1));
        Self::hevc_weighted_prediction(kernels, weights, a, b, dst);
    }

    fn hevc_intra_angular(
        kernels: DepthKernels<'_>,
        refs: &[u16],
        n: usize,
        angle: i32,
        out: &mut [u16],
    ) {
        use crate::intra::hevc::MAX_ANGLE;
        assert!(matches!(n, 4 | 8 | 16 | 32), "HEVC intra side {n}");
        assert!(
            (-MAX_ANGLE..=MAX_ANGLE).contains(&angle),
            "HEVC angle {angle}"
        );
        assert_eq!(refs.len(), 3 * n + 1, "HEVC main reference length");
        let out = &mut out[..n * n];
        if kernels.depth.bits() > crate::intra::hevc::HIGH_SIMD_MAX_BITS {
            crate::intra::hevc::reference::angular::<u16>(refs, n, angle, out);
            return;
        }
        // SAFETY: checked sizes; the table matches a supported ISA.
        unsafe { (kernels.dsp.high.hevc_angular)(refs, n, angle, out) }
    }

    fn hevc_intra_planar(
        kernels: DepthKernels<'_>,
        edges: &PlanarEdges<'_, u16>,
        n: usize,
        out: &mut [u16],
    ) {
        assert!(matches!(n, 4 | 8 | 16 | 32), "HEVC intra side {n}");
        let edges = PlanarEdges {
            above: &edges.above[..n],
            left: &edges.left[..n],
            ..*edges
        };
        let out = &mut out[..n * n];
        if kernels.depth.bits() > crate::intra::hevc::HIGH_SIMD_MAX_BITS {
            crate::intra::hevc::reference::planar::<u16>(&edges, n, out);
            return;
        }
        // SAFETY: as for `hevc_intra_angular`.
        unsafe { (kernels.dsp.high.hevc_planar)(&edges, n, out) }
    }

    fn hevc_inverse_add(
        kernels: DepthKernels<'_>,
        transform: HevcTransform,
        coeffs: &[i16],
        (rows, columns): (usize, usize),
        dst: &mut PlaneViewMut<'_, u16>,
    ) {
        let n = transform.side();
        assert!(coeffs.len() >= n * n, "coefficients do not cover the block");
        assert!(
            rows <= n && columns <= n,
            "extent ({rows}, {columns}) beyond the {n}x{n} transform"
        );
        assert!(
            dst.width() >= n && dst.height() >= n,
            "destination smaller than HEVC transform"
        );
        if rows == 0 || columns == 0 {
            return;
        }
        let stride = dst.stride();
        // SAFETY: the coefficients cover `n * n` and `dst` covers `n` rows of
        // `n` at `stride` (checked above); the table matches a supported ISA.
        unsafe {
            (kernels.dsp.high.hevc_inverse_add[transform as usize])(
                coeffs,
                (rows, columns),
                dst.data_mut(),
                stride,
                kernels.depth,
            );
        }
    }

    fn hevc_deblock_luma_edge(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, u16>,
        at: (usize, usize),
        vertical: bool,
        tc: [i16; 2],
        beta: i16,
    ) {
        let edge = hevc_edge_at(dst, at, vertical, HEVC_LINES, [tc[0], tc[1], 0, 0], beta);
        // SAFETY: `hevc_edge_at` checked that every sample the lines read
        // lies inside `dst`; the table matches a supported ISA.
        unsafe { (kernels.dsp.high.hevc_deblock_luma)(dst.data_mut(), &edge, kernels.depth) }
    }

    fn hevc_deblock_luma_pieces(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, u16>,
        vertical: bool,
        pieces: &[crate::HevcLumaPiece],
    ) {
        crate::deblock::hevc_high::filter_luma_pieces_u16(
            kernels.dsp,
            kernels.depth,
            dst,
            vertical,
            pieces,
        );
    }

    fn hevc_deblock_chroma_edge(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, u16>,
        at: (usize, usize),
        vertical: bool,
        lines: usize,
        tc: [i16; 4],
    ) {
        assert!(
            lines == HEVC_LINES || lines == HEVC_LINES / 2,
            "HEVC chroma edges are 4 or 8 lines"
        );
        let edge = hevc_edge_at(dst, at, vertical, lines, tc, 0);
        // SAFETY: as for `hevc_deblock_luma_edge`.
        unsafe { (kernels.dsp.high.hevc_deblock_chroma)(dst.data_mut(), &edge, kernels.depth) }
    }

    fn sao_band_apply_masked(
        kernels: DepthKernels<'_>,
        position: u8,
        offsets: [i16; 4],
        plane: &mut PlaneViewMut<'_, u16>,
        (x0, y0, x1, y1): (usize, usize, usize, usize),
        exempt: &[bool],
    ) {
        assert!(
            position < 32 && x0 <= x1 && x1 <= plane.width() && y0 <= y1 && y1 <= plane.height()
        );
        assert!(exempt.is_empty() || exempt.len() == (x1 - x0) * (y1 - y0));
        let stride = plane.stride();
        let rect = Rect {
            x0,
            y0,
            x1,
            y1,
            row_step: 1,
        };
        // SAFETY: the view validates its storage; the rectangle and mask are
        // checked above; the table matches a supported ISA.
        unsafe {
            (kernels.dsp.high.sao_band)(
                plane.data_mut(),
                stride,
                rect,
                position,
                offsets,
                exempt,
                kernels.depth,
            );
        }
    }

    fn sao_edge_apply(
        kernels: DepthKernels<'_>,
        class: u8,
        offsets: [i16; 4],
        input: &PlaneView<'_, u16>,
        out: &mut PlaneViewMut<'_, u16>,
        rect: (usize, usize, usize, usize),
    ) {
        assert!(
            input.width() == out.width() && input.height() == out.height(),
            "SAO planes differ in size"
        );
        let rect = sao_rect(class, input.width(), input.height(), rect);
        let offs = sao_offsets(class, input.stride());
        let out_stride = out.stride();
        // SAFETY: `sao_rect` checked the rectangle and its neighbours lie
        // inside both planes; the table matches a supported ISA.
        unsafe {
            (kernels.dsp.high.sao_apply)(
                input.data(),
                input.stride(),
                out.data_mut(),
                out_stride,
                offs,
                offsets,
                rect,
                kernels.depth,
            );
        }
    }
}
