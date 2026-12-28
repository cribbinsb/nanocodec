//! Reconstruction of one block: intra prediction per transform block with
//! VP9's frame-edge rules, inter prediction (sub-8x8, compound, scaled
//! references), coefficient tokens and the inverse transform (VP9 §8.5,
//! §8.6; libvpx `vp9_decodeframe.c` `dec_build_inter_predictors`,
//! `predict_and_reconstruct_intra_block`, `reconstruct_inter_block`,
//! `vp9_reconintra.c` `build_intra_predictors`, `vp9_detokenize.c`
//! `vp9_decode_block_tokens`, `vp9_scale.c`; BSD-3-Clause, see
//! `THIRD_PARTY.md`).

use nc_common::decode::{DecodeError, Result};
use nc_common::{BitDepth, Picture, Plane, PlaneIndex, PlaneView, Sample};
use nc_dsp::{
    Av1Coefficient, DepthKernels, Pixel, VP9_MAX_SCALED_STEP, VP9_TAPS, VP9_TAPS_BEFORE, Vp9Filter,
    Vp9IntraEdges, Vp9IntraMode,
};

use super::block::{BlockInfo, REFS_PER_FRAME};
use super::frame::{BlockPosition, FrameDecoder, Tile, context_mask};
use super::header::valid_reference_size;
use crate::bool_coder::BoolReader;
use crate::coeff::{self, Coder, Dequantizer, Extent, Model, PlaneType};
use crate::recon::{TxBlock, tx_type};
use crate::transform::{Steps, TxSize, TxType};
use crate::types::{IntraMode, MI_SIZE, Mv};

/// `REF_SCALE_SHIFT`: fixed-point bits of a reference scale factor.
const REF_SCALE_SHIFT: u32 = 14;
const REF_NO_SCALE: i64 = 1 << REF_SCALE_SHIFT;
/// `SUBPEL_BITS`: 1/16-sample positions.
const SUBPEL_BITS: u32 = 4;
const SUBPEL_MASK: i32 = (1 << SUBPEL_BITS) - 1;
/// `VP9_INTERP_EXTEND`: filter support kept beyond a clamped vector.
const INTERP_EXTEND: i32 = 4;
/// Largest block side.
const MAX_SIDE: usize = 64;
/// Largest reference window: a 64-sample block at the largest step.
const MAX_WINDOW: usize = (((MAX_SIDE - 1) * VP9_MAX_SCALED_STEP + 15) >> 4) + VP9_TAPS;
/// Unavailable above samples are one below mid-grey (127 at 8 bits), left
/// samples one above (129; `base ∓ 1` in `build_intra_predictors_high`).
const BASE_OFFSET: i32 = 1;
/// Largest transform side.
const MAX_TX_SIDE: usize = 32;

/// libvpx `INTERP_FILTER` numbers to kernels.
fn kernel(filter: u8) -> Vp9Filter {
    [
        Vp9Filter::Regular,
        Vp9Filter::Smooth,
        Vp9Filter::Sharp,
        Vp9Filter::Bilinear,
    ][usize::from(filter)]
}

/// Scale factors of a reference of another size (`struct scale_factors`).
#[derive(Debug, Clone, Copy)]
struct Scale {
    x_fp: i64,
    y_fp: i64,
    x_step: i32,
    y_step: i32,
}

impl Scale {
    fn x(&self, value: i32) -> i32 {
        ((i64::from(value) * self.x_fp) >> REF_SCALE_SHIFT) as i32
    }

    fn y(&self, value: i32) -> i32 {
        ((i64::from(value) * self.y_fp) >> REF_SCALE_SHIFT) as i32
    }
}

/// A reference picture as one frame sees it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Reference<'a, T: Sample> {
    /// Each plane, resolved once per frame.
    planes: [ReferencePlane<'a, T>; 3],
    scale: Scaling,
}

/// One plane of a reference, resolved once per frame: windows inside its
/// padded area are read in place (one range check per prediction).
#[derive(Debug, Clone, Copy)]
struct ReferencePlane<'a, T: Sample> {
    /// The whole padded area.
    padded: PlaneView<'a, T>,
    /// The visible area, for windows that leave the padded one.
    visible: PlaneView<'a, T>,
    /// Padding columns and rows before the visible area.
    border: (usize, usize),
    /// Visible size of the reference plane (`y_crop_width`,
    /// `y_crop_height`; `uv_crop_*` subsampled and rounded up for chroma).
    crop: (usize, usize),
}

impl<T: Sample> ReferencePlane<'_, T> {
    /// The `span` window at `corner` (visible coordinates), as samples
    /// `stride` apart, if it lies inside the padded area.
    fn padded_window(
        &self,
        (left, top): (i32, i32),
        (w, h): (usize, usize),
    ) -> Option<(&[T], usize)> {
        let col = usize::try_from(left as isize + self.border.0 as isize).ok()?;
        let row = usize::try_from(top as isize + self.border.1 as isize).ok()?;
        let padded = &self.padded;
        (col + w <= padded.width() && row + h <= padded.height()).then(|| {
            (
                &padded.data()[row * padded.stride() + col..],
                padded.stride(),
            )
        })
    }

    /// The `span` window at `corner`: in place inside the padded area, else
    /// rebuilt in `window` with clamped edges (rows `span.0` apart).
    fn window<'w>(
        &'w self,
        corner: (i32, i32),
        span: (usize, usize),
        window: &'w mut [T],
    ) -> (&'w [T], usize) {
        if let Some(padded) = self.padded_window(corner, span) {
            return padded;
        }
        nc_dsp::emulate_edges(
            (self.visible.data(), self.visible.stride()),
            self.crop,
            (corner.0 as isize, corner.1 as isize),
            span,
            (window, span.0),
        );
        (window, span.0)
    }
}

impl<'a, T: Sample> Reference<'a, T> {
    /// `vp9_setup_scale_factors_for_frame` for a frame of `frame` size.
    pub(super) fn new(
        picture: &'a Picture<T>,
        (width, height): (usize, usize),
        frame: (usize, usize),
    ) -> Self {
        let scale = if valid_reference_size((width, height), frame) {
            let mut scale = Scale {
                x_fp: ((width as i64) << REF_SCALE_SHIFT) / frame.0 as i64,
                y_fp: ((height as i64) << REF_SCALE_SHIFT) / frame.1 as i64,
                x_step: 0,
                y_step: 0,
            };
            scale.x_step = scale.x(16);
            scale.y_step = scale.y(16);
            if scale.x_fp == REF_NO_SCALE && scale.y_fp == REF_NO_SCALE {
                Scaling::None
            } else {
                Scaling::Scaled(scale)
            }
        } else {
            Scaling::Invalid
        };
        let format = picture.chroma_format();
        let planes = PlaneIndex::ALL.map(|index| {
            let plane = picture.plane(index);
            ReferencePlane {
                padded: plane.padded_view(),
                visible: plane.view(),
                border: (plane.border_x(), plane.border_y()),
                crop: format.plane_size(index, (width, height)),
            }
        });
        Self { planes, scale }
    }
}

/// How a reference maps onto the frame.
#[derive(Debug, Clone, Copy)]
enum Scaling {
    /// Same scale: read in place.
    None,
    Scaled(Scale),
    /// Beyond 2x larger or 16x smaller (`REF_INVALID_SCALE`).
    Invalid,
}

/// Scratch of inter prediction ([`predict_from`]), reused across blocks.
#[derive(Debug)]
pub(super) struct InterScratch<T> {
    /// A reference window rebuilt with clamped edges.
    window: Vec<T>,
    /// The scaled prediction's working memory.
    scaled: nc_dsp::Vp9ScaledScratch,
}

impl<T: Sample> InterScratch<T> {
    pub(super) fn new() -> Self {
        Self {
            window: vec![T::default(); MAX_WINDOW * (MAX_WINDOW + VP9_TAPS - 1)],
            scaled: nc_dsp::Vp9ScaledScratch::default(),
        }
    }
}

/// One prediction request inside a block.
struct PredictionBlock {
    /// The plane's horizontal and vertical subsampling.
    subsampling: (usize, usize),
    /// The block's top-left in plane samples, the sub-block's offset and
    /// size, and the whole block's plane size.
    origin: (i32, i32),
    offset: (i32, i32),
    size: (usize, usize),
    block_size: (i32, i32),
    mv: Mv,
}

/// Where a prediction goes: picture samples `stride` apart, written or
/// averaged with what is there.
struct Target<'a, T> {
    block: &'a mut [T],
    stride: usize,
    average: bool,
}

impl<T: Pixel> Target<'_, T> {
    /// Interpolate into the target (see [`nc_dsp::Dsp::vp9_convolve_into`]).
    fn convolve(
        self,
        kernels: DepthKernels<'_>,
        kind: Vp9Filter,
        window: (&[T], usize),
        phase: (usize, usize),
        size: (usize, usize),
    ) {
        kernels.vp9_convolve(
            kind,
            window,
            phase,
            size,
            (self.block, self.stride),
            self.average,
        );
    }
}

/// `dec_build_inter_predictors` from a reference of the frame's size: the
/// `size` block at 1/16-sample position `(x16, y16)` of `plane` into
/// `target`. References are extended ([`extend_reference`]), so a window
/// inside the padded plane reads as the clamped visible one.
#[allow(
    clippy::inline_always,
    reason = "one call per prediction; keeps the block loop's invariants in registers"
)]
#[inline(always)]
fn predict_unscaled<T: Pixel>(
    kernels: DepthKernels<'_>,
    plane: &ReferencePlane<'_, T>,
    kind: Vp9Filter,
    (x16, y16): (i32, i32),
    (w, h): (usize, usize),
    window: &mut [T],
    target: Target<'_, T>,
) {
    let span = (w + VP9_TAPS - 1, h + VP9_TAPS - 1);
    let before = VP9_TAPS_BEFORE as i32;
    let corner = ((x16 >> SUBPEL_BITS) - before, (y16 >> SUBPEL_BITS) - before);
    let phase = ((x16 & SUBPEL_MASK) as usize, (y16 & SUBPEL_MASK) as usize);
    target.convolve(
        kernels,
        kind,
        plane.window(corner, span, window),
        phase,
        (w, h),
    );
}

/// The prediction of a block of 8x8 or more from references of the frame's
/// size (almost all blocks): one prediction per plane and reference, without
/// the sub-block grid or the scaled path's state in the loop.
#[allow(
    clippy::inline_always,
    reason = "one call per block; out of line, the plane loop measured slower (x86 +0.9 %)"
)]
#[inline(always)]
fn predict_whole_block<T: Pixel>(
    kernels: DepthKernels<'_>,
    planes: &mut [Plane<T>; 3],
    (references, filter): (&[Option<&Reference<'_, T>>; 2], Vp9Filter),
    (info, position): (&BlockInfo, &BlockPosition),
    window: &mut [T],
) {
    for (plane, picture_plane) in PlaneIndex::ALL.into_iter().zip(planes) {
        let kind = usize::from(plane != PlaneIndex::Y);
        let (sx, sy) = position.subsampling(kind);
        let (n4w, n4h) = position.plane_size_4x4(kind);
        let size = (n4w * 4, n4h * 4);
        let (x, y) = (
            ((position.mi_col * MI_SIZE) >> sx) as i32,
            ((position.mi_row * MI_SIZE) >> sy) as i32,
        );
        let stride = picture_plane.stride();
        // Vectors are in 1/8 luma samples: 1/16 plane samples are twice
        // that along a full-resolution axis.
        let unit = (1 << (1 - sx), 1 << (1 - sy));
        for (r, reference) in references.iter().flatten().enumerate() {
            let mv = info.mv[r];
            let block = picture_plane
                .samples_at_mut(x as isize, y as isize, size.0, size.1)
                .expect("prediction blocks lie inside the plane");
            let target = Target {
                block,
                stride,
                average: r == 1,
            };
            // Positions in 1/16 plane samples.
            let at = (x * 16 + mv.col * unit.0, y * 16 + mv.row * unit.1);
            let plane_ref = &reference.planes[plane as usize];
            predict_unscaled(kernels, plane_ref, filter, at, size, window, target);
        }
    }
}

/// A block's references (the second for compound blocks), each checked once
/// per block to be present and of a valid size.
fn block_references<'r, T: Sample>(
    frame_references: &'r [Option<Reference<'r, T>>; REFS_PER_FRAME],
    info: &BlockInfo,
) -> Result<[Option<&'r Reference<'r, T>>; 2]> {
    let refs = 1 + usize::from(info.is_compound());
    let mut references = [None; 2];
    for (slot, &frame) in references.iter_mut().zip(&info.ref_frame).take(refs) {
        let reference = frame_references[(frame - 1) as usize]
            .as_ref()
            .ok_or(DecodeError::Malformed("VP9 missing reference"))?;
        if matches!(reference.scale, Scaling::Invalid) {
            return Err(DecodeError::Malformed("VP9 reference of invalid size"));
        }
        *slot = Some(reference);
    }
    Ok(references)
}

/// `dec_build_inter_predictors` from a reference of another size into
/// `target`. Out of line: only spatial layers and size changes use it.
#[inline(never)]
fn predict_scaled<T: Pixel>(
    kernels: DepthKernels<'_>,
    (scale, plane, kind): (&Scale, &ReferencePlane<'_, T>, Vp9Filter),
    position: &BlockPosition,
    request: &PredictionBlock,
    scratch: &mut InterScratch<T>,
    Target {
        block,
        stride,
        average,
    }: Target<'_, T>,
) {
    let (w, h) = request.size;
    let (x, y) = scaled_position(scale, position, request);
    let (x_phase, y_phase) = ((x & SUBPEL_MASK) as usize, (y & SUBPEL_MASK) as usize);
    let (xs, ys) = (scale.x_step as usize, scale.y_step as usize);
    // The footprint plus the rows above and below that the scaled
    // driver's horizontal pass reads (see `vp9_convolve_scaled_into`).
    let span = (
        ((x_phase + (w - 1) * xs) >> SUBPEL_BITS) + VP9_TAPS,
        ((y_phase + (h - 1) * ys) >> SUBPEL_BITS) + 2 * VP9_TAPS - 1,
    );
    let before = VP9_TAPS_BEFORE as i32;
    let corner = ((x >> SUBPEL_BITS) - before, (y >> SUBPEL_BITS) - 2 * before);
    kernels.vp9_convolve_scaled(
        kind,
        plane.window(corner, span, &mut scratch.window),
        ((x_phase, xs), (y_phase, ys)),
        (w, h),
        (block, stride),
        average,
        &mut scratch.scaled,
    );
}

/// Luma border of decoded pictures (chroma: half): inter predictions whose
/// filter window lies within it read the reference in place, others are
/// rebuilt by [`nc_dsp::emulate_edges`]. 32, as libvpx's decoder: against
/// 64 and 16 (2026-11-12, pinned CPU time and callgrind) it was as fast as
/// 64 at 720p and 3 % faster at 1080p (less border extension), and 16 was
/// no faster; the 1080p peak RSS was 25.9 MB against 28.0 MB with 64.
pub(super) const REFERENCE_BORDER: usize = 32;

/// Make a decoded `picture` of visible size `(width, height)` readable as
/// a reference: every sample beyond the visible area, in the block-aligned
/// area and in the border, becomes a copy of the nearest visible sample,
/// as the reference reads clamped coordinates (VP9 §8.5.2.4).
pub(super) fn extend_reference<T: Sample>(
    picture: &mut Picture<T>,
    (width, height): (usize, usize),
) {
    let format = picture.chroma_format();
    for (plane, index) in picture.planes_mut().iter_mut().zip(PlaneIndex::ALL) {
        let (keep_w, keep_h) = format.plane_size(index, (width, height));
        let mut view = plane.view_mut();
        let (plane_w, plane_h) = (view.width(), view.height());
        for y in 0..keep_h {
            let row = &mut view.row_mut(y)[..plane_w];
            let edge = row[keep_w - 1];
            row[keep_w..].fill(edge);
        }
        let stride = view.stride();
        for y in keep_h..plane_h {
            let (above, below) = view.data_mut().split_at_mut(y * stride);
            below[..plane_w].copy_from_slice(&above[(keep_h - 1) * stride..][..plane_w]);
        }
        plane.extend_borders();
    }
}

impl<T: Pixel> FrameDecoder<'_, T> {
    /// The frame's depth as this instance sees it: the constant 8 in the
    /// `u8` instance ([`BitDepth::of`]), so depth arithmetic folds away.
    fn depth(&self) -> BitDepth {
        self.inputs.depth.of::<T>()
    }

    /// `dec_build_inter_predictors_sb`: every plane of an inter block.
    /// References, the filter and each plane's destination are resolved
    /// once per block; a block of 8x8 or more makes one prediction per
    /// plane and reference.
    pub(super) fn predict_inter_block(
        &mut self,
        info: &BlockInfo,
        position: &BlockPosition,
    ) -> Result<()> {
        let references = block_references(&self.inputs.references, info)?;
        let kind = kernel(info.filter);
        let sub8x8 = info.size.is_sub8x8();
        let kernels = self.inputs.dsp.at(self.depth());
        let scratch = &mut self.scratch.inter;
        let unscaled = references
            .iter()
            .flatten()
            .all(|reference| matches!(reference.scale, Scaling::None));
        if !sub8x8 && unscaled {
            predict_whole_block(
                kernels,
                self.recon.planes_mut(),
                (&references, kind),
                (info, position),
                &mut scratch.window,
            );
            return Ok(());
        }
        for (plane, picture_plane) in PlaneIndex::ALL.into_iter().zip(self.recon.planes_mut()) {
            let plane_kind = usize::from(plane != PlaneIndex::Y);
            let subsampling = position.subsampling(plane_kind);
            let (sx, sy) = subsampling;
            let (n4w, n4h) = position.plane_size_4x4(plane_kind);
            let origin = (
                ((position.mi_col * MI_SIZE) >> sx) as i32,
                ((position.mi_row * MI_SIZE) >> sy) as i32,
            );
            // Sub-8x8 blocks predict each 4x4 block of the plane with a
            // vector of its own (`sub8x8_mv`).
            let (grid, size) = if sub8x8 {
                ((n4w, n4h), (4, 4))
            } else {
                ((1, 1), (n4w * 4, n4h * 4))
            };
            let stride = picture_plane.stride();
            for (r, reference) in references.iter().flatten().enumerate() {
                let plane_ref = &reference.planes[plane as usize];
                for row in 0..grid.1 {
                    for col in 0..grid.0 {
                        let offset = ((4 * col) as i32, (4 * row) as i32);
                        let mv = if sub8x8 {
                            sub8x8_mv(info, r, subsampling, row * grid.0 + col)
                        } else {
                            info.mv[r]
                        };
                        let (x, y) = (origin.0 + offset.0, origin.1 + offset.1);
                        // The first prediction goes straight into the
                        // picture; a compound block's second averages into
                        // it (`(first + second + 1) >> 1`, `convolve_avg`).
                        let block = picture_plane
                            .samples_at_mut(x as isize, y as isize, size.0, size.1)
                            .expect("prediction blocks lie inside the plane");
                        let target = Target {
                            block,
                            stride,
                            average: r == 1,
                        };
                        match &reference.scale {
                            Scaling::None => {
                                // Positions in 1/16 plane samples.
                                let at = (
                                    x * 16 + mv.col * (1 << (1 - sx)),
                                    y * 16 + mv.row * (1 << (1 - sy)),
                                );
                                predict_unscaled(
                                    kernels,
                                    plane_ref,
                                    kind,
                                    at,
                                    size,
                                    &mut scratch.window,
                                    target,
                                );
                            }
                            Scaling::Scaled(scale) => {
                                let request = PredictionBlock {
                                    subsampling,
                                    origin,
                                    offset,
                                    size,
                                    block_size: ((n4w * 4) as i32, (n4h * 4) as i32),
                                    mv,
                                };
                                predict_scaled(
                                    kernels,
                                    (scale, plane_ref, kind),
                                    position,
                                    &request,
                                    scratch,
                                    target,
                                );
                            }
                            Scaling::Invalid => unreachable!("checked above"),
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// The transform size of `plane` in the block.
    fn plane_tx(info: &BlockInfo, position: &BlockPosition, plane: usize) -> TxSize {
        if plane == 0 {
            info.tx_size
        } else {
            info.size.uv_tx(info.tx_size, position.subsampling(1))
        }
    }

    /// Quantizer steps of `plane` in the block's segment.
    fn steps(&self, segment: u8, plane: usize) -> Steps {
        self.steps[usize::from(segment)][usize::from(plane > 0)]
    }

    /// `predict_and_reconstruct_intra_block` over every transform block.
    pub(super) fn reconstruct_intra(
        &mut self,
        reader: &mut BoolReader<'_>,
        tile: &mut Tile,
        info: &BlockInfo,
        position: &BlockPosition,
    ) {
        for (plane, &index) in PLANES.iter().enumerate() {
            let kind = usize::from(plane > 0);
            let tx = Self::plane_tx(info, position, plane);
            let step = tx.units();
            let (max_w, max_h) = position.plane_limits_4x4(kind);
            let (n4w, _) = position.plane_size_4x4(kind);
            for row in (0..max_h).step_by(step) {
                for col in (0..max_w).step_by(step) {
                    let mode = if plane > 0 {
                        info.uv_mode
                    } else {
                        info.y_mode((row << 1) + col).intra()
                    };
                    let edges = IntraAvailability {
                        top: row > 0 || position.above.is_some(),
                        left: col > 0 || position.left.is_some(),
                        right: col + step < n4w,
                    };
                    if !self.inputs.syntax_only {
                        self.predict_intra(plane, position, (col, row), tx, mode, edges);
                    }
                    if !info.skip {
                        let ty = tx_type(
                            index,
                            Some(mode),
                            tx,
                            self.inputs.header.quantizer.lossless(),
                        );
                        self.residual(reader, tile, info, position, (plane, col, row), tx, ty);
                    }
                }
            }
        }
    }

    /// Residuals of an inter block; returns whether any coefficient was coded.
    pub(super) fn reconstruct_inter(
        &mut self,
        reader: &mut BoolReader<'_>,
        tile: &mut Tile,
        info: &BlockInfo,
        position: &BlockPosition,
    ) -> bool {
        let mut coded = false;
        for plane in 0..PLANES.len() {
            coded |= self.reconstruct_inter_plane(reader, tile, info, position, plane);
        }
        coded
    }

    /// Inter transforms have one type and model throughout a block-plane.
    /// Resolve their token setup once, as in libvpx's `vp9_decode_block_tokens`.
    // Keep the transform loop isolated instead of expanding the block decoder.
    #[inline(never)]
    fn reconstruct_inter_plane(
        &mut self,
        reader: &mut BoolReader<'_>,
        tile: &mut Tile,
        info: &BlockInfo,
        position: &BlockPosition,
        plane: usize,
    ) -> bool {
        let kind = usize::from(plane > 0);
        let (max_w, max_h) = position.plane_limits_4x4(kind);
        if max_w == 0 || max_h == 0 {
            return false;
        }
        let tx = Self::plane_tx(info, position, plane);
        let step = tx.units();
        let lossless = self.inputs.header.quantizer.lossless();
        let ty = tx_type(PLANES[plane], None, tx, lossless);
        let (bx, by) = position.plane_4x4(kind);
        let (log2_x, log2_y) = position.sb_4x4_log2(kind);
        let sb_col = bx >> log2_x;
        let (start_x, start_y) = (bx & ((1 << log2_x) - 1), by & ((1 << log2_y) - 1));
        let steps = self.steps(info.segment_id, plane);
        let model = Model::of(PLANES[plane], tx, ty, true);
        let depth = self.depth();
        let setup = coeff::ReadSetup::new(
            model,
            Dequantizer {
                dc: steps.dc,
                ac: steps.ac,
                shift: tx.dequant_shift(),
                categories: coeff::categories(depth),
            },
        );
        let mut coder = Coder::new(model, self.inputs.context, &mut self.counts);
        let mut above = self.above_nonzero[plane][sb_col];
        let mut left = tile.left_nonzero[plane];
        let scratch = &mut *self.scratch;
        let mut coded = false;
        for row in (0..max_h).step_by(step) {
            let y = start_y + row;
            let left_mask = context_mask(y, step);
            let visible_left = context_mask(y, step.min(max_h - row));
            for col in (0..max_w).step_by(step) {
                let x = start_x + col;
                let above_mask = context_mask(x, step);
                let ctx = usize::from(above & above_mask != 0) + usize::from(left & left_mask != 0);
                let extent = coeff::read_prepared(
                    reader,
                    &mut scratch.coefficients,
                    &mut scratch.token_cache,
                    &setup,
                    &mut coder,
                    ctx,
                );
                let nonzero = extent.eob > 0;
                // Units outside the coded frame must remain zero, even for a
                // partially visible transform with nonzero coefficients.
                above &= !above_mask;
                left &= !left_mask;
                if nonzero {
                    above |= context_mask(x, step.min(max_w - col));
                    left |= visible_left;
                    let block = TxBlock {
                        plane: PLANES[plane],
                        x: (bx + col) * 4,
                        y: (by + row) * 4,
                        tx,
                        offset_x: 0,
                        offset_y: 0,
                        block_side: 0,
                    };
                    if !self.inputs.syntax_only {
                        add_residual(
                            self.inputs.dsp.at(depth),
                            &mut self.recon,
                            &block,
                            (ty, lossless),
                            &scratch.coefficients,
                            extent,
                        );
                    }
                    setup.clear(&mut scratch.coefficients, extent.eob);
                    coded = true;
                }
            }
        }
        self.above_nonzero[plane][sb_col] = above;
        tile.left_nonzero[plane] = left;
        coded
    }

    /// `vp9_decode_block_tokens` and the inverse transform of the
    /// transform block at 4x4 offset `(col, row)` of the block in `plane`.
    #[allow(
        clippy::too_many_arguments,
        reason = "one transform block's full context"
    )]
    fn residual(
        &mut self,
        reader: &mut BoolReader<'_>,
        tile: &mut Tile,
        info: &BlockInfo,
        position: &BlockPosition,
        (plane, col, row): (usize, usize, usize),
        tx: TxSize,
        ty: TxType,
    ) -> bool {
        let steps = self.steps(info.segment_id, plane);
        let depth = self.depth();
        let dequantizer = Dequantizer {
            dc: steps.dc,
            ac: steps.ac,
            shift: tx.dequant_shift(),
            categories: coeff::categories(depth),
        };
        let kind = usize::from(plane > 0);
        let (bx, by) = position.plane_4x4(kind);
        let (max_w, max_h) = position.plane_limits_4x4(kind);
        let n = tx.units();
        let (log2_x, log2_y) = position.sb_4x4_log2(kind);
        let (x, y) = (
            (bx & ((1 << log2_x) - 1)) + col,
            (by & ((1 << log2_y) - 1)) + row,
        );
        let above = &mut self.above_nonzero[plane][bx >> log2_x];
        let left = &mut tile.left_nonzero[plane];
        let above_mask = context_mask(x, n);
        let left_mask = context_mask(y, n);
        let ctx = usize::from(*above & above_mask != 0) + usize::from(*left & left_mask != 0);
        let model = Model {
            tx,
            ty,
            plane: if plane == 0 {
                PlaneType::Y
            } else {
                PlaneType::Uv
            },
            inter: info.is_inter(),
        };
        let mut coder = Coder::new(model, self.inputs.context, &mut self.counts);
        let extent = coeff::read(
            reader,
            &mut self.scratch.coefficients[..],
            &mut self.scratch.token_cache,
            model,
            &mut coder,
            (ctx, dequantizer),
        );
        let eob = extent.eob;
        // `get_ctx_shift`: units beyond the frame edge stay zero.
        *above &= !above_mask;
        *left &= !left_mask;
        if eob > 0 {
            *above |= context_mask(x, n.min(max_w - col));
            *left |= context_mask(y, n.min(max_h - row));
            let block = TxBlock {
                plane: PLANES[plane],
                x: (bx + col) * 4,
                y: (by + row) * 4,
                tx,
                offset_x: 0,
                offset_y: 0,
                block_side: 0,
            };
            let lossless = self.inputs.header.quantizer.lossless();
            if !self.inputs.syntax_only {
                add_residual(
                    self.inputs.dsp.at(depth),
                    &mut self.recon,
                    &block,
                    (ty, lossless),
                    &self.scratch.coefficients[..],
                    extent,
                );
            }
            coeff::clear(&mut self.scratch.coefficients[..], model, eob);
        }
        eob > 0
    }

    /// `build_intra_predictors` of the transform block at 4x4 offset
    /// `(col, row)`: edges beyond the 8-aligned frame repeat its last
    /// sample (`frame_width` is the aligned width here).
    fn predict_intra(
        &mut self,
        plane: usize,
        position: &BlockPosition,
        (col, row): (usize, usize),
        tx: TxSize,
        mode: IntraMode,
        available: IntraAvailability,
    ) {
        let kind = usize::from(plane > 0);
        let (bx, by) = position.plane_4x4(kind);
        let (sx, sy) = position.subsampling(kind);
        let (x, y) = ((bx + col) * 4, (by + row) * 4);
        let side = tx.side();
        let frame_w = (self.mi_cols * MI_SIZE) >> sx;
        let frame_h = (self.mi_rows * MI_SIZE) >> sy;
        // The block with its above row and left column (one offset check
        // instead of a view per transform block); `base` is sample (x, y).
        let picture_plane = self.recon.plane(PLANES[plane]);
        let stride = picture_plane.stride();
        // Only 4x4 blocks read above-right samples from the row.
        let above_width = if side == 4 { 2 * side } else { side };
        let region = picture_plane
            .samples_at(x as isize - 1, y as isize - 1, above_width + 1, side + 1)
            .expect("intra blocks lie inside the plane");
        let base = stride + 1;
        let depth = self.depth();
        let (base_above, base_left) = (
            T::from_i32(depth.mid() - BASE_OFFSET),
            T::from_i32(depth.mid() + BASE_OFFSET),
        );
        let mut edges = Vp9IntraEdges {
            above: [base_above; 2 * MAX_TX_SIDE + 1],
            left: [base_left; MAX_TX_SIDE],
            has_above: available.top,
            has_left: available.left,
        };
        if available.top {
            let above = &region[1..];
            // Above-right samples come from the row only for 4x4 blocks
            // with `have_right`; otherwise they repeat the last above one.
            let count = if side == 4 && available.right {
                2 * side
            } else {
                side
            };
            // Samples past the aligned frame width repeat its last one.
            let end = (x + count).min(frame_w);
            let inside = end - x;
            if inside == count {
                // Inside the frame (almost always): fixed-size copies.
                match side {
                    4 => above_edge::<T, 4>(&mut edges.above, above, count),
                    8 => above_edge::<T, 8>(&mut edges.above, above, count),
                    16 => above_edge::<T, 16>(&mut edges.above, above, count),
                    _ => above_edge::<T, 32>(&mut edges.above, above, count),
                }
            } else {
                edges.above[1..=inside].copy_from_slice(&above[..inside]);
                edges.above[1 + inside..=count].fill(above[inside - 1]);
                let last_above = edges.above[side];
                edges.above[1 + count..=2 * side].fill(last_above);
            }
            edges.above[0] = if available.left { region[0] } else { base_left };
        }
        if available.left {
            // Rows past the aligned frame height repeat its last one.
            let last = frame_h - 1 - y;
            for (i, sample) in edges.left[..side].iter_mut().enumerate() {
                *sample = region[base - 1 + i.min(last) * stride];
            }
        }
        let prediction = &mut self.scratch.intra[..side * side];
        self.inputs.dsp.at(depth).vp9_intra_predict(
            Vp9IntraMode::ALL[mode as usize],
            side,
            &edges,
            prediction,
        );
        let (block, stride) = block_samples(&mut self.recon, PLANES[plane], (x, y), (side, side));
        match side {
            4 => store_rows::<T, 4>(prediction, block, stride),
            8 => store_rows::<T, 8>(prediction, block, stride),
            16 => store_rows::<T, 16>(prediction, block, stride),
            _ => store_rows::<T, 32>(prediction, block, stride),
        }
    }
}

/// The above edge of an `S`-wide block whose `count` above samples (`S`, or
/// `2 * S` with the above-right ones) lie in `row`: copied, and the rest of
/// the `2 * S` repeating the last above sample. Constant sizes keep these
/// inline moves (runtime ones were a `memcpy` and a `memset` call).
fn above_edge<T: Copy, const S: usize>(
    above: &mut [T; 2 * MAX_TX_SIDE + 1],
    row: &[T],
    count: usize,
) {
    let (near, far) = above[1..=2 * S].split_at_mut(S);
    near.copy_from_slice(&row[..S]);
    if count == 2 * S {
        far.copy_from_slice(&row[S..2 * S]);
    } else {
        far.fill(near[S - 1]);
    }
}

/// Copy packed `S`-wide rows into the block at the start of `block` (rows
/// `stride` apart). A constant width keeps each row inline vector moves (a
/// runtime width became a `memcpy` call per row).
fn store_rows<T: Copy, const S: usize>(packed: &[T], block: &mut [T], stride: usize) {
    for (line, row) in packed
        .as_chunks::<S>()
        .0
        .iter()
        .zip(block.chunks_mut(stride))
    {
        row[..S].copy_from_slice(line);
    }
}

const PLANES: [PlaneIndex; 3] = PlaneIndex::ALL;

/// Inverse-transform `coefficients` (dequantized, raster) into the picture
/// under `block` with the fused kernels (4x4: libvpx's DC-only and zero-row
/// shortcuts, `vpx_idct4x4_1_add`, `vp9_iht4x4_16_add`; the shared residual
/// path's 4x4 inverse wrote a residual block and added it in a second loop).
fn add_residual<T: Pixel>(
    kernels: DepthKernels<'_>,
    recon: &mut Picture<T>,
    block: &TxBlock,
    (ty, lossless): (TxType, bool),
    coefficients: &[T::Vp9Coefficient],
    extent: Extent,
) {
    let side = block.tx.side();
    let samples = block_samples(recon, block.plane, (block.x, block.y), (side, side));
    if lossless {
        add_lossless(&coefficients[..WHT_AREA], samples, kernels.depth());
        return;
    }
    kernels.vp9_inverse_add(
        block.tx.log2(),
        crate::transform::passes(ty),
        &coefficients[..block.tx.area()],
        (extent.rows, extent.columns),
        samples,
    );
}

/// Coefficients of a lossless (4x4 WHT) block.
const WHT_AREA: usize = 16;
/// `UNIT_QUANT_SHIFT`: lossless coefficients are dequantized at 4x.
const UNIT_QUANT_SHIFT: u32 = 2;

/// A lossless block (`vpx_iwht4x4_16_add`, `vpx_highbd_iwht4x4_16_add`):
/// the reversible WHT of the levels added to the block at the start of
/// `dst`, clipped to `depth`. The residual is held as a coefficient of the
/// depth (`tran_low_t`: 16 bits at 8 bits), so a corrupt stream's wraps as
/// libvpx's does; a valid one's fits.
#[cold]
fn add_lossless<T: Sample, C: Av1Coefficient>(
    coefficients: &[C],
    (dst, stride): (&mut [T], usize),
    depth: BitDepth,
) {
    let levels: [i32; WHT_AREA] =
        std::array::from_fn(|i| coefficients[i].to_i32() >> UNIT_QUANT_SHIFT);
    let residual = nc_dsp::txfm::reversible_wht4::inverse(&levels);
    for (row, values) in dst.chunks_mut(stride).zip(residual.as_chunks::<4>().0) {
        for (sample, &value) in row[..4].iter_mut().zip(values) {
            let value = C::from_i32(value).to_i32();
            *sample = depth.clip_to(sample.to_i32() + value);
        }
    }
}

/// The samples of `plane` from `(x, y)` on, rows `stride` apart, for a
/// `w` x `h` block: one offset check per block instead of a plane view.
fn block_samples<T: Sample>(
    picture: &mut Picture<T>,
    plane: PlaneIndex,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
) -> (&mut [T], usize) {
    let plane = picture.plane_mut(plane);
    let stride = plane.stride();
    let samples = plane
        .samples_at_mut(x as isize, y as isize, w, h)
        .expect("blocks lie inside the plane");
    (samples, stride)
}

/// Which neighbours of a transform block intra prediction may read.
#[derive(Debug, Clone, Copy)]
struct IntraAvailability {
    top: bool,
    left: bool,
    /// The above-right samples lie inside the block (`have_right`).
    right: bool,
}

/// The vector of 4x4 block `index` (raster order in the plane) of a
/// sub-8x8 block's plane subsampled by `(x, y)` for reference `r`
/// (libvpx `average_split_mvs`, VP9 §8.5.2.2): luma and 4:4:4 chroma take
/// their own block's vector, 4:2:0 chroma the rounded mean of all four,
/// 4:4:0 chroma the mean of its column's two, and 4:2:2 chroma the mean of
/// blocks `index` and `index + 1`, as libvpx and the specification do (so
/// its lower 4x4 averages blocks 1 and 2, not 2 and 3).
fn sub8x8_mv(info: &BlockInfo, r: usize, (x, y): (usize, usize), index: usize) -> Mv {
    let mean = |blocks: &[usize]| {
        let n = blocks.len() as i32;
        let round = |sum: i32| (if sum < 0 { sum - n / 2 } else { sum + n / 2 }) / n;
        let sum = |f: fn(&Mv) -> i32| blocks.iter().map(|&b| f(&info.sub_mvs[b][r])).sum();
        Mv {
            row: round(sum(|m| m.row)),
            col: round(sum(|m| m.col)),
        }
    };
    match (x, y) {
        (0, 0) => info.sub_mvs[index][r],
        (0, _) => mean(&[index, index + 2]),
        (_, 0) => mean(&[index, index + 1]),
        _ => mean(&[0, 1, 2, 3]),
    }
}

/// The scaled start of a sub-block in 1/16 reference samples
/// (`dec_build_inter_predictors` with `is_scaled`): the vector is clamped
/// near the frame (`clamp_mv_to_umv_border_sb`), the block position and
/// vector scale separately, and the vector takes the 1/16 phase of the
/// scaled luma-based position (`vp9_scale_mv`).
fn scaled_position(
    scale: &Scale,
    position: &BlockPosition,
    request: &PredictionBlock,
) -> (i32, i32) {
    let (sx, sy) = request.subsampling;
    let (factor_x, factor_y) = (1 << (1 - sx), 1 << (1 - sy));
    let (bw, bh) = request.block_size;
    let spel_left = (INTERP_EXTEND + bw) << SUBPEL_BITS;
    let spel_right = spel_left - (1 << SUBPEL_BITS);
    let spel_top = (INTERP_EXTEND + bh) << SUBPEL_BITS;
    let spel_bottom = spel_top - (1 << SUBPEL_BITS);
    let mv_row = (request.mv.row * factor_y).clamp(
        position.to_top * factor_y - spel_top,
        position.to_bottom * factor_y + spel_bottom,
    );
    let mv_col = (request.mv.col * factor_x).clamp(
        position.to_left * factor_x - spel_left,
        position.to_right * factor_x + spel_right,
    );
    let (x_start, y_start) = request.origin;
    let (ox, oy) = request.offset;
    let x0 = scale.x(x_start + ox);
    let y0 = scale.y(y_start + oy);
    let (mi_x, mi_y) = (
        (position.mi_col * MI_SIZE) as i32,
        (position.mi_row * MI_SIZE) as i32,
    );
    let col = scale.x(mv_col) + (scale.x((mi_x + ox) << SUBPEL_BITS) & SUBPEL_MASK);
    let row = scale.y(mv_row) + (scale.y((mi_y + oy) << SUBPEL_BITS) & SUBPEL_MASK);
    (
        ((x0 + (col >> SUBPEL_BITS)) << SUBPEL_BITS) + (col & SUBPEL_MASK),
        ((y0 + (row >> SUBPEL_BITS)) << SUBPEL_BITS) + (row & SUBPEL_MASK),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fused 4x4 kernel against the shared residual path (inverse, then
    /// add) for every type, DC-only and zero-row extents and extreme values.
    #[test]
    fn fused_4x4_matches_the_residual_path() {
        let dsp = nc_dsp::Dsp::new();
        let mut state = 0x2545_f491_u32;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        for case in 0..4000 {
            let ty = [
                TxType::DctDct,
                TxType::AdstDct,
                TxType::DctAdst,
                TxType::AdstAdst,
            ][case % 4];
            let rows = 1 + (next() as usize % 4);
            let columns = if case % 7 == 0 {
                1
            } else {
                1 + (next() as usize % 4)
            };
            let mut coefficients = [0i16; 16];
            for (i, c) in coefficients.iter_mut().enumerate() {
                if i / 4 < rows && i % 4 < columns {
                    *c = match next() % 5 {
                        0 => 0,
                        1 => next() as i16,
                        2 => [i16::MAX, i16::MIN, 1, -1][next() as usize % 4],
                        _ => (next() % 2001) as i16 - 1000,
                    };
                }
            }
            let prediction: Vec<u8> = (0..4 * 6).map(|_| next() as u8).collect();
            let mut residual = [0i16; 16];
            crate::transform::inverse(&dsp, TxSize::Tx4, ty, false, &coefficients, &mut residual);
            let mut want = prediction.clone();
            for (y, row) in residual.as_chunks::<4>().0.iter().enumerate() {
                for (x, &r) in row.iter().enumerate() {
                    let sample = &mut want[y * 6 + x];
                    *sample = (i32::from(*sample) + i32::from(r)).clamp(0, 255) as u8;
                }
            }
            let mut got = prediction;
            dsp.vp9_inverse_add(
                2,
                crate::transform::passes(ty),
                &coefficients,
                (rows, columns),
                (&mut got, 6),
            );
            assert_eq!(got, want, "case {case} {ty:?} extent {rows}x{columns}");
        }
    }
}
