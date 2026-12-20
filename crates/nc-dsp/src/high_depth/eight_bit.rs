//! [`Pixel`] for `u8`: every kernel is the 8-bit [`Dsp`] method, with its SIMD
//! tiers.

use super::{DepthKernels, Pixel, eight_offsets};
use crate::VvcGeometric;
use crate::block::BlockSize;
use crate::intra::hevc::PlanarEdges;
use crate::mc::hevc_weight::HevcWeights;
use crate::mc::{Filter, SubBlockMotion, VvcRprFilter, VvcScaledBlock};
use crate::txfm::h26x::HevcTransform;
use nc_common::{PlaneView, PlaneViewMut};

impl Pixel for u8 {
    fn predict(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, u8>,
        (frac_x, frac_y): (usize, usize),
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        kernels
            .dsp
            .predict(filter, size, window, frac_x, frac_y, dst);
    }

    fn predict_compound(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, u8>,
        frac: (usize, usize),
        dst: &mut [i16],
        dst_stride: usize,
    ) {
        kernels
            .dsp
            .predict_compound(filter, size, window, frac, dst, dst_stride);
    }

    fn hevc_predict_bi(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, u8>,
        frac: (usize, usize),
        first: (&[i16], usize),
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        kernels
            .dsp
            .hevc_predict_bi(filter, size, window, frac, first, dst);
    }

    fn predict_sub_blocks(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: BlockSize,
        window: &PlaneView<'_, u8>,
        motion: &[SubBlockMotion],
        per_row: usize,
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        kernels
            .dsp
            .predict_sub_blocks(filter, size, window, motion, per_row, dst);
    }

    fn predict_high_precision(
        kernels: DepthKernels<'_>,
        filter: Filter,
        size: (usize, usize),
        window: &PlaneView<'_, u8>,
        phases: (usize, usize),
        alternate_half: bool,
        out: &mut [i16],
    ) {
        kernels
            .dsp
            .predict_high_precision(filter, size, window, phases, alternate_half, out);
    }

    fn hevc_weighted_prediction(
        kernels: DepthKernels<'_>,
        weights: HevcWeights,
        a: &[i16],
        b: &[i16],
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        kernels.dsp.hevc_weighted_prediction(weights, a, b, dst);
    }

    fn vvc_geometric_blend(
        kernels: DepthKernels<'_>,
        mask: VvcGeometric,
        origin: (usize, usize),
        size: (usize, usize),
        subsampling: (usize, usize),
        sources: (&[i16], &[i16]),
        out: &mut [u8],
    ) {
        kernels
            .dsp
            .vvc_geometric_blend(mask, origin, size, subsampling, sources, out);
    }

    fn vvc_dmvr_bilinear(
        kernels: DepthKernels<'_>,
        size: (usize, usize),
        input: &PlaneView<'_, u8>,
        phases: (usize, usize),
        out: &mut [i16],
    ) {
        kernels.dsp.vvc_dmvr_bilinear(size, input, phases, out);
    }

    fn vvc_bdof(
        kernels: DepthKernels<'_>,
        size: (usize, usize),
        inputs: [&[i16]; 2],
        out: &mut [u8],
    ) {
        kernels.dsp.vvc_bdof(size, inputs, out);
    }

    fn vvc_bdof_pad(
        kernels: DepthKernels<'_>,
        size: (usize, usize),
        window: &PlaneView<'_, u8>,
        interior: &[i16],
        out: &mut [i16],
    ) {
        kernels.dsp.vvc_bdof_pad(size, window, interior, out);
    }

    fn vvc_predict_scaled(
        kernels: DepthKernels<'_>,
        reference: &PlaneView<'_, u8>,
        block: &VvcScaledBlock,
        filters: [VvcRprFilter; 2],
        flags: (bool, bool),
        out: &mut [i16],
    ) {
        crate::mc::vvc_predict_scaled(reference, block, filters, flags, kernels.depth, out);
    }

    fn hevc_weighted_prediction_centered(
        kernels: DepthKernels<'_>,
        weights: HevcWeights,
        a: &[i16],
        b: &[i16],
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        kernels
            .dsp
            .hevc_weighted_prediction_centered(weights, a, b, dst);
    }

    fn hevc_intra_angular(
        kernels: DepthKernels<'_>,
        refs: &[u8],
        n: usize,
        angle: i32,
        out: &mut [u8],
    ) {
        kernels.dsp.hevc_intra_angular(refs, n, angle, out);
    }

    fn hevc_intra_planar(
        kernels: DepthKernels<'_>,
        edges: &PlanarEdges<'_, u8>,
        n: usize,
        out: &mut [u8],
    ) {
        kernels.dsp.hevc_intra_planar(edges, n, out);
    }

    fn hevc_inverse_add(
        kernels: DepthKernels<'_>,
        transform: HevcTransform,
        coeffs: &[i16],
        extent: (usize, usize),
        dst: &mut PlaneViewMut<'_, u8>,
    ) {
        kernels.dsp.hevc_inverse_add(transform, coeffs, extent, dst);
    }

    fn hevc_deblock_luma_edge(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, u8>,
        at: (usize, usize),
        vertical: bool,
        tc: [i16; 2],
        beta: i16,
    ) {
        kernels
            .dsp
            .hevc_deblock_luma_edge_i16(dst, at, vertical, tc, beta);
    }

    fn hevc_deblock_luma_pieces(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, u8>,
        vertical: bool,
        pieces: &[crate::HevcLumaPiece],
    ) {
        crate::deblock::hevc_high::filter_luma_pieces_u8(kernels.dsp, dst, vertical, pieces);
    }

    fn hevc_deblock_chroma_edge(
        kernels: DepthKernels<'_>,
        dst: &mut PlaneViewMut<'_, u8>,
        at: (usize, usize),
        vertical: bool,
        lines: usize,
        tc: [i16; 4],
    ) {
        kernels
            .dsp
            .hevc_deblock_chroma_edge_i16(dst, at, vertical, lines, tc);
    }

    fn sao_band_apply_masked(
        kernels: DepthKernels<'_>,
        position: u8,
        offsets: [i16; 4],
        plane: &mut PlaneViewMut<'_, u8>,
        rect: (usize, usize, usize, usize),
        exempt: &[bool],
    ) {
        kernels
            .dsp
            .sao_band_apply_masked(position, eight_offsets(offsets), plane, rect, exempt);
    }

    fn sao_edge_apply(
        kernels: DepthKernels<'_>,
        class: u8,
        offsets: [i16; 4],
        input: &PlaneView<'_, u8>,
        out: &mut PlaneViewMut<'_, u8>,
        rect: (usize, usize, usize, usize),
    ) {
        kernels
            .dsp
            .sao_edge_apply(class, eight_offsets(offsets), input, out, rect);
    }
}
