//! Prediction of single-reference inter blocks (AV1 §7.11.3): translation
//! with the block's interpolation filters (§7.11.3.3–4), local and global
//! warps (§7.11.3.5), chroma of blocks 4 samples wide or high from the
//! vectors of every block its 4x4 chroma covers (§7.11.3.1), overlapped
//! block motion compensation (§7.11.3.10) and inter-intra (§7.11.3.13–14).
//!
//! Reference samples outside the frame repeat its edge (the spec's `Clip3`
//! of reference coordinates): reconstructions are edge-replicated beyond
//! the frame and carry extended borders; windows that reach past those
//! are gathered with clamped coordinates.
//!
//! Block geometry follows libaom `reconinter_template.inc` and the decoder's
//! OBMC set-up (`dec_build_prediction_by_above_pred`; BSD-2-Clause, see
//! `THIRD_PARTY.md`).
use super::super::frame_header::WarpType;
use super::super::motion::MotionCell;
use super::inter::{InterIntra, InterModes, MAX_NEIGHBOR_OBMC, MotionMode, wedge_used};
use super::{BlockPos, FrameDecoder, MI_SIZE};
use crate::backend::Av1Mv;
use nc_common::decode::DecodeError;
use nc_common::{Plane, PlaneIndex, PlaneView, PlaneViewMut};
use nc_dsp::Dsp;
use nc_dsp::av1_mc::blend::{Av1Mask, Av1ObmcEdge, av1_blend_interintra, av1_obmc_blend};
use nc_dsp::av1_mc::convolve::Av1McAxis;
use nc_dsp::av1_mc::filter::{AV1_FILTER_BEFORE, AV1_FILTER_TAPS, Av1Filters};
use nc_dsp::av1_mc::mask::{Av1InterIntraMode, Av1WedgeMasks, av1_interintra_smooth_mask};
use nc_dsp::av1_mc::warp::{Av1Shear, av1_setup_shear, av1_warp};
use nc_dsp::intra_prediction::av1_block::{BlockEdges, EdgeAvail, IntraKind};

/// 1/16-sample positions per sample (`1 << SUBPEL_BITS`).
const SUBPEL_SHIFTS: i32 = 16;
const SUBPEL_BITS: u32 = 4;
/// Smallest side of a plane block that may be warped (8 samples).
const WARP_MIN_SIDE: usize = 8;
/// Smallest OBMC prediction across the shared edge, and the largest
/// overlap (half of a 64-sample side).
const OBMC_MIN_PREDICTION: usize = 4;
const OBMC_MAX_OVERLAP: usize = 32;
/// Nominal angles of the vertical and horizontal inter-intra modes.
const VERTICAL_ANGLE: u16 = 90;
const HORIZONTAL_ANGLE: u16 = 180;

/// Scratch the inter predictions reuse across blocks.
#[derive(Debug, Default)]
pub(in super::super) struct PredictionScratch {
    /// Reference windows gathered with clamped coordinates.
    window: Vec<u8>,
    /// Neighbour predictions of OBMC and intra predictions of inter-intra.
    block: Vec<u8>,
    /// Smooth inter-intra masks.
    mask: Vec<u8>,
    /// The wedge masks, built on first use.
    wedges: Option<Box<Av1WedgeMasks>>,
}

/// One plane's reference: its samples and the frame's size in it.
#[derive(Clone, Copy)]
pub(super) struct PlaneReference<'p> {
    pub plane: &'p Plane,
    pub size: (usize, usize),
}

/// Predict the `w`x`h` block at plane sample (`x`, `y`) of a plane
/// subsampled by `sub`, displaced by luma vector `mv`, with `filters`
/// (§7.11.3.3 unscaled, §7.11.3.4).
#[allow(clippy::too_many_arguments)]
#[expect(
    clippy::inline_always,
    reason = "three times per inter block; out of line its set-up cost ~40M instructions on static 720p"
)]
#[inline(always)]
fn translate(
    dsp: &Dsp,
    reference: PlaneReference<'_>,
    window: &mut Vec<u8>,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    mv: Av1Mv,
    (sub_x, sub_y): (bool, bool),
    filters: Av1Filters,
    dst: &mut PlaneViewMut<'_>,
) {
    // Positions in 1/16 samples of the plane (`mv * 2 >> sub`).
    let pos_x = ((x as i32) << SUBPEL_BITS) + i32::from(mv.col) * (2 >> u32::from(sub_x));
    let pos_y = ((y as i32) << SUBPEL_BITS) + i32::from(mv.row) * (2 >> u32::from(sub_y));
    let axis = |pos: i32| Av1McAxis::unscaled((pos & (SUBPEL_SHIFTS - 1)) as usize);
    let x0 = (pos_x >> SUBPEL_BITS) as isize - AV1_FILTER_BEFORE as isize;
    let y0 = (pos_y >> SUBPEL_BITS) as isize - AV1_FILTER_BEFORE as isize;
    let (span_w, span_h) = (w + AV1_FILTER_TAPS - 1, h + AV1_FILTER_TAPS - 1);
    let axes = (axis(pos_x), axis(pos_y));
    if let Some(view) = reference.plane.region(x0, y0, span_w, span_h) {
        dsp.av1_predict(filters, &view, (w, h), axes, dst);
        return;
    }
    let view = gather(reference, window, (x0, y0), (span_w, span_h));
    dsp.av1_predict(filters, &view, (w, h), axes, dst);
}

/// The `w`x`h` window at (`x0`, `y0`) of a reference plane with clamped
/// coordinates, in `buffer`: only for vectors reaching past the border.
#[cold]
#[inline(never)]
fn gather<'b>(
    reference: PlaneReference<'_>,
    buffer: &'b mut Vec<u8>,
    (x0, y0): (isize, isize),
    (w, h): (usize, usize),
) -> PlaneView<'b> {
    let view = reference.plane.view();
    let (last_x, last_y) = (reference.size.0 as isize - 1, reference.size.1 as isize - 1);
    buffer.clear();
    buffer.resize(w * h, 0);
    for (r, row) in buffer.chunks_exact_mut(w).enumerate() {
        let src = view.row((y0 + r as isize).clamp(0, last_y) as usize);
        for (c, v) in row.iter_mut().enumerate() {
            *v = src[(x0 + c as isize).clamp(0, last_x) as usize];
        }
    }
    PlaneView::new(buffer, w, w, h).expect("window covers its samples")
}

/// The warp of a plane block: the local model, or the global one of a
/// large `GLOBALMV` block (libaom `av1_allow_warp`), if valid.
#[derive(Clone, Copy)]
struct Warp {
    params: [i32; 6],
    shear: Av1Shear,
}

impl<'a> FrameDecoder<'a> {
    /// The reference picture plane of reference name `name`.
    fn plane_reference(
        &self,
        name: i8,
        plane: PlaneIndex,
    ) -> Result<PlaneReference<'a>, DecodeError> {
        let picture = self.references[name as usize]
            .ok_or(DecodeError::Malformed("AV1 missing reference"))?;
        let ss = usize::from(plane != PlaneIndex::Y);
        let (w, h) = (self.header.size.width, self.header.size.height);
        Ok(PlaneReference {
            plane: picture.plane(plane),
            size: ((w + ss) >> ss, (h + ss) >> ss),
        })
    }

    /// The warp a block of `modes` uses for a `w`x`h` plane block.
    fn warp(&self, block: BlockPos, modes: &InterModes, (w, h): (usize, usize)) -> Option<Warp> {
        if w < WARP_MIN_SIDE || h < WARP_MIN_SIDE || self.header.force_integer_mv {
            return None;
        }
        if let MotionMode::Warped(Some(model)) = modes.motion {
            return Some(Warp {
                params: model.params,
                shear: model.shear,
            });
        }
        if !self.global_warp_block(block.size, modes) {
            return None;
        }
        let gm = &self.header.global_motion[modes.refs[0] as usize];
        debug_assert!(gm.kind > WarpType::Translation);
        av1_setup_shear(&gm.params).map(|shear| Warp {
            params: gm.params,
            shear,
        })
    }

    /// Predict every plane of an inter block, then blend OBMC predictions
    /// into it.
    pub(super) fn predict_inter(
        &mut self,
        block: BlockPos,
        modes: &InterModes,
    ) -> Result<(), DecodeError> {
        let translated = matches!(modes.motion, MotionMode::Simple)
            && modes.interintra.is_none()
            && !self.global_warp_block(block.size, modes);
        if translated && !(block.has_chroma() && self.sub8x8_chroma(block)) {
            return self.predict_translation(block, modes);
        }
        self.predict_plane(block, modes, PlaneIndex::Y)?;
        if block.has_chroma() {
            for plane in [PlaneIndex::U, PlaneIndex::V] {
                if self.sub8x8_chroma(block) {
                    self.predict_sub8x8_chroma(block, plane)?;
                } else {
                    self.predict_plane(block, modes, plane)?;
                }
            }
        }
        if let MotionMode::Obmc = modes.motion {
            self.obmc(block)?;
        }
        Ok(())
    }

    /// The common case: every plane of the block translated from its one
    /// reference, with none of the warp, inter-intra or 4xN chroma checks.
    fn predict_translation(
        &mut self,
        block: BlockPos,
        modes: &InterModes,
    ) -> Result<(), DecodeError> {
        let picture = self.references[modes.refs[0] as usize]
            .ok_or(DecodeError::Malformed("AV1 missing reference"))?;
        let (width, height) = (self.header.size.width, self.header.size.height);
        let planes: &[PlaneIndex] = if block.has_chroma() {
            &PlaneIndex::ALL
        } else {
            &[PlaneIndex::Y]
        };
        for &plane in planes {
            let ss = usize::from(plane != PlaneIndex::Y);
            let (origin, size) = Self::plane_block(block, plane);
            let reference = PlaneReference {
                plane: picture.plane(plane),
                size: ((width + ss) >> ss, (height + ss) >> ss),
            };
            let mut dst = self
                .recon
                .plane_mut(plane)
                .region_mut(origin.0 as isize, origin.1 as isize, size.0, size.1)
                .ok_or(DecodeError::Malformed("AV1 prediction rectangle"))?;
            translate(
                self.dsp,
                reference,
                &mut self.maps.prediction.window,
                origin,
                size,
                modes.mv,
                (ss == 1, ss == 1),
                modes.filters,
                &mut dst,
            );
        }
        Ok(())
    }

    /// The plane block of `block`: its plane sample position and size (4x4
    /// chroma at least, starting a unit up or left for 4-sample sides).
    fn plane_block(block: BlockPos, plane: PlaneIndex) -> ((usize, usize), (usize, usize)) {
        if plane == PlaneIndex::Y {
            return (
                (block.mi_col * MI_SIZE, block.mi_row * MI_SIZE),
                (block.size.width(), block.size.height()),
            );
        }
        let col = block.mi_col - usize::from(block.size.width_mi() == 1);
        let row = block.mi_row - usize::from(block.size.height_mi() == 1);
        (
            (col * MI_SIZE / 2, row * MI_SIZE / 2),
            (
                (block.size.width() / 2).max(MI_SIZE),
                (block.size.height() / 2).max(MI_SIZE),
            ),
        )
    }

    /// Predict one plane of the block from its own motion.
    fn predict_plane(
        &mut self,
        block: BlockPos,
        modes: &InterModes,
        plane: PlaneIndex,
    ) -> Result<(), DecodeError> {
        let (origin, size) = Self::plane_block(block, plane);
        let sub = plane != PlaneIndex::Y;
        let warp = self.warp(block, modes, size);
        let reference = self.plane_reference(modes.refs[0], plane)?;
        let mut dst = self
            .recon
            .plane_mut(plane)
            .region_mut(origin.0 as isize, origin.1 as isize, size.0, size.1)
            .ok_or(DecodeError::Malformed("AV1 prediction rectangle"))?;
        match warp {
            Some(warp) => {
                let view = reference
                    .plane
                    .region(0, 0, reference.size.0, reference.size.1)
                    .ok_or(DecodeError::Malformed(
                        "AV1 reference smaller than its frame",
                    ))?;
                av1_warp(
                    &view,
                    &warp.params,
                    warp.shear,
                    origin,
                    size,
                    (sub, sub),
                    &mut dst,
                );
            }
            None => translate(
                self.dsp,
                reference,
                &mut self.maps.prediction.window,
                origin,
                size,
                modes.mv,
                (sub, sub),
                modes.filters,
                &mut dst,
            ),
        }
        if let Some(interintra) = modes.interintra {
            self.interintra(block, plane, interintra, (origin, size))?;
        }
        Ok(())
    }

    /// Whether the chroma of a block 4 samples wide or high is predicted
    /// piecewise from every block its chroma covers: all must be inter
    /// (libaom `is_sub8x8_inter`).
    #[inline]
    fn sub8x8_chroma(&self, block: BlockPos) -> bool {
        let (narrow, short) = (block.size.width_mi() == 1, block.size.height_mi() == 1);
        (narrow || short) && self.covered_blocks_inter(block, (narrow, short))
    }

    /// Whether every block the chroma of a `narrow` or `short` block
    /// covers is an inter block.
    fn covered_blocks_inter(&self, block: BlockPos, (narrow, short): (bool, bool)) -> bool {
        let rows = block.mi_row - usize::from(short)..=block.mi_row;
        rows.flat_map(|row| {
            (block.mi_col - usize::from(narrow)..=block.mi_col).map(move |col| (row, col))
        })
        .all(|(row, col)| self.maps.motion.at(row, col).is_inter())
    }

    /// Predict the chroma of a block 4 samples wide or high in pieces, each
    /// from the vector, reference and filters of the block it belongs to.
    fn predict_sub8x8_chroma(
        &mut self,
        block: BlockPos,
        plane: PlaneIndex,
    ) -> Result<(), DecodeError> {
        let (origin, size) = Self::plane_block(block, plane);
        let piece = (block.size.width() / 2, block.size.height() / 2);
        let first = (
            block.mi_row + 1 - size.1 / piece.1,
            block.mi_col + 1 - size.0 / piece.0,
        );
        for (i, y) in (0..size.1).step_by(piece.1).enumerate() {
            for (j, x) in (0..size.0).step_by(piece.0).enumerate() {
                let cell = *self.maps.motion.at(first.0 + i, first.1 + j);
                let reference = self.plane_reference(cell.refs[0], plane)?;
                let at = (origin.0 + x, origin.1 + y);
                let mut dst = self
                    .recon
                    .plane_mut(plane)
                    .region_mut(at.0 as isize, at.1 as isize, piece.0, piece.1)
                    .ok_or(DecodeError::Malformed("AV1 prediction rectangle"))?;
                translate(
                    self.dsp,
                    reference,
                    &mut self.maps.prediction.window,
                    at,
                    piece,
                    cell.mv[0],
                    (true, true),
                    cell.filters(),
                    &mut dst,
                );
            }
        }
        Ok(())
    }

    /// Blend the intra prediction of an inter-intra block into one plane's
    /// inter prediction (§7.11.3.13–14).
    fn interintra(
        &mut self,
        block: BlockPos,
        plane: PlaneIndex,
        interintra: InterIntra,
        ((x, y), (w, h)): ((usize, usize), (usize, usize)),
    ) -> Result<(), DecodeError> {
        let (above, left) = block.available(plane);
        let edges = BlockEdges::read(
            self.recon.plane(plane),
            x,
            y,
            w,
            h,
            EdgeAvail {
                have_above: above,
                have_left: left,
                have_above_right: false,
                have_below_left: false,
            },
        );
        let kind = match interintra.mode {
            Av1InterIntraMode::Dc => IntraKind::Dc,
            Av1InterIntraMode::Smooth => IntraKind::Smooth,
            Av1InterIntraMode::Vertical => IntraKind::Directional {
                angle: VERTICAL_ANGLE,
                edge_filter: None,
            },
            Av1InterIntraMode::Horizontal => IntraKind::Directional {
                angle: HORIZONTAL_ANGLE,
                edge_filter: None,
            },
        };
        let scratch = &mut self.maps.prediction;
        scratch.block.clear();
        scratch.block.resize(w * h, 0);
        let mut intra = PlaneViewMut::new(&mut scratch.block, w, w, h).expect("block buffer");
        edges.predict(kind, &mut intra);
        let sub = plane != PlaneIndex::Y;
        let mask = if let Some(index) = interintra.wedge {
            debug_assert!(wedge_used(block.size));
            let wedges = scratch.wedges.get_or_insert_with(Default::default);
            let luma = (block.size.width(), block.size.height());
            Av1Mask {
                data: wedges
                    .mask(luma, false, index)
                    .ok_or(DecodeError::Malformed("AV1 wedge size"))?,
                stride: luma.0,
                sub_x: sub,
                sub_y: sub,
            }
        } else {
            scratch.mask.clear();
            scratch.mask.resize(w * h, 0);
            av1_interintra_smooth_mask(interintra.mode, (w, h), &mut scratch.mask);
            Av1Mask {
                data: &scratch.mask,
                stride: w,
                sub_x: false,
                sub_y: false,
            }
        };
        let intra = PlaneView::new(&scratch.block, w, w, h).expect("block buffer");
        let mut dst = self
            .recon
            .plane_mut(plane)
            .region_mut(x as isize, y as isize, w, h)
            .ok_or(DecodeError::Malformed("AV1 prediction rectangle"))?;
        av1_blend_interintra(&intra, mask, (w, h), &mut dst);
        Ok(())
    }

    /// Overlapped block motion compensation (§7.11.3.10): blend the
    /// predictions of the inter blocks above, then of those to the left,
    /// into the block's edges.
    fn obmc(&mut self, block: BlockPos) -> Result<(), DecodeError> {
        let mut above = Vec::new();
        let limit = MAX_NEIGHBOR_OBMC[usize::from(block.size.width_mi_log2())];
        self.overlappable_above(block, limit, |offset, units, cell| {
            above.push((offset, units, *cell));
        });
        let mut left = Vec::new();
        let limit = MAX_NEIGHBOR_OBMC[usize::from(block.size.height_mi_log2())];
        self.overlappable_left(block, limit, |offset, units, cell| {
            left.push((offset, units, *cell));
        });
        for &(offset, units, cell) in &above {
            for plane in PlaneIndex::ALL {
                self.obmc_neighbour(block, plane, Av1ObmcEdge::Above, (offset, units), &cell)?;
            }
        }
        for &(offset, units, cell) in &left {
            for plane in PlaneIndex::ALL {
                self.obmc_neighbour(block, plane, Av1ObmcEdge::Left, (offset, units), &cell)?;
            }
        }
        Ok(())
    }

    /// Predict one plane of the overlap with `neighbour` (at `offset` 4x4
    /// units along the edge, `units` long) from its motion and blend it
    /// in.
    fn obmc_neighbour(
        &mut self,
        block: BlockPos,
        plane: PlaneIndex,
        edge: Av1ObmcEdge,
        (offset, units): (usize, usize),
        neighbour: &MotionCell,
    ) -> Result<(), DecodeError> {
        let ss = usize::from(plane != PlaneIndex::Y);
        let (bw, bh) = (block.size.width(), block.size.height());
        // Chroma 4x4, 8x4 and 4x8 blends only from the left (libaom
        // `av1_skip_u4x4_pred_in_obmc`).
        let small_chroma = matches!((bw >> 1, bh >> 1), (4 | 8, 4) | (4, 8));
        if ss == 1 && edge == Av1ObmcEdge::Above && small_chroma {
            return Ok(());
        }
        // (predicted, blended) samples across the edge.
        let across = |side: usize| {
            (
                (side >> (ss + 1)).clamp(OBMC_MIN_PREDICTION, OBMC_MAX_OVERLAP >> ss),
                side.min(2 * OBMC_MAX_OVERLAP) >> (1 + ss),
            )
        };
        let along = (units * MI_SIZE) >> ss;
        let along_start = (offset * MI_SIZE) >> ss;
        let (x, y) = (
            (block.mi_col * MI_SIZE) >> ss,
            (block.mi_row * MI_SIZE) >> ss,
        );
        let ((px, py), (pw, ph), (ow, oh)) = match edge {
            Av1ObmcEdge::Above => {
                let (predicted, overlap) = across(bh);
                ((x + along_start, y), (along, predicted), (along, overlap))
            }
            Av1ObmcEdge::Left => {
                let (predicted, overlap) = across(bw);
                ((x, y + along_start), (predicted, along), (overlap, along))
            }
        };
        let reference = self.plane_reference(neighbour.refs[0], plane)?;
        let scratch = &mut self.maps.prediction;
        scratch.block.clear();
        scratch.block.resize(pw * ph, 0);
        let mut prediction =
            PlaneViewMut::new(&mut scratch.block, pw, pw, ph).expect("block buffer");
        translate(
            self.dsp,
            reference,
            &mut scratch.window,
            (px, py),
            (pw, ph),
            neighbour.mv[0],
            (ss == 1, ss == 1),
            neighbour.filters(),
            &mut prediction,
        );
        let prediction = PlaneView::new(&scratch.block, pw, pw, ph).expect("block buffer");
        let mut dst = self
            .recon
            .plane_mut(plane)
            .region_mut(px as isize, py as isize, ow, oh)
            .ok_or(DecodeError::Malformed("AV1 prediction rectangle"))?;
        av1_obmc_blend(&prediction, edge, (ow, oh), &mut dst);
        Ok(())
    }
}
