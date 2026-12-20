//! AV2's implicit intra tools in the encoder: the intra edge filter
//! (`enable_intra_edge_filter`, AVM v1.0.0 §7.13.2.17: directional
//! predictions first smooth their edges, and the corner, by a strength from
//! the block size, the angle and whether the neighbours are smooth-predicted)
//! and intra bi-prediction (`enable_ibp`, §7.13.2.9: DC ramps towards both
//! edges, and luma z1 / z3 directional predictions blend in the prediction
//! from the opposite edge by position).
//!
//! Neither tool codes anything per block and neither needs a search: once
//! the sequence enables it, the encoder must form every affected prediction
//! exactly as the decoder does. An affected transform is predicted by
//! nc-dsp's [`Av2ToolEdges`] (the encoder's SIMD zones around the decoder's
//! strength rule, taps and weights, each filtered edge computed once per
//! transform); only the inputs the decoder takes from the block layer are
//! derived here, as the decoder derives them (`general::block::pixels`,
//! dav2d `recon_b_luma_tx` / `recon_b`): availability, the smooth
//! neighbours, the per-block bi-prediction decision and the picture limits.
//! The tests check the whole path against the decoder's own kernels
//! (nc-dsp `prepare_intra_edges` + `predict`).
//!
//! Predictions neither tool changes (Paeth, smooth, pure vertical and
//! horizontal, 4x4 transforms without the edge filter, ...) keep the
//! encoder's own kernels: [`IntraTools::changes`] is the one test.

use crate::intra_modes::Mode;
use crate::sequence::IntraTools;
use nc_dsp::av2_dec::ipred::{
    ANGLE_SMOOTH_LEFT_EDGE_FLAG, ANGLE_SMOOTH_TOP_EDGE_FLAG, smooth_edge_flags,
};
use nc_dsp::intra::shared::av2::{Av2ToolParams, Av2ToolPredictor};
/// Transforms of this side never use intra bi-prediction (AVM
/// `av2_is_ibp_enabled`: `tx_size != TX_4X4`).
const NO_IBP_SIDE: usize = 4;
/// Angles of pure vertical and horizontal prediction: plain copies, which
/// neither tool changes.
const VERTICAL_ANGLE: u16 = 90;
const HORIZONTAL_ANGLE: u16 = 180;

impl IntraTools {
    /// Whether either tool changes the prediction of a `side`-wide transform
    /// of `plane` by `mode`; when it does, the transform is predicted by
    /// [`predict`].
    pub(crate) fn changes(self, mode: Mode, plane: usize, side: usize) -> bool {
        let angle = mode.angle();
        let zone = angle.is_some_and(|a| a != VERTICAL_ANGLE && a != HORIZONTAL_ANGLE);
        let filtered = self.edge_filter && zone;
        let blended = self.ibp
            && side > NO_IBP_SIDE
            && match mode {
                Mode::Dc => true,
                // z2 has no bi-prediction; odd deltas turn it off.
                Mode::Directional { delta, .. } => {
                    plane == 0
                        && delta % 2 == 0
                        && angle.is_some_and(|a| !(VERTICAL_ANGLE..=HORIZONTAL_ANGLE).contains(&a))
                }
                _ => false,
            };
        filtered || blended
    }
}

/// What the tools read of one transform beyond its edges and mode:
/// position, size and neighbours, in plane samples.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ToolTarget {
    /// Plane index (0 luma, 1 or 2 chroma at half resolution).
    pub plane: usize,
    /// The coding block's luma position.
    pub block: (usize, usize),
    /// The transform's position in plane samples.
    pub tx: (usize, usize),
    /// The transform's side in plane samples.
    pub side: usize,
    /// Whether the blocks above and to the left are smooth-predicted.
    pub smooth: (bool, bool),
}

impl ToolTarget {
    /// Whether bi-prediction applies at this size: it also selects the
    /// per-edge smooth flags (dav2d `is_sm_flag`).
    fn sized(&self, tools: IntraTools) -> bool {
        tools.ibp && self.side > NO_IBP_SIDE
    }

    /// The transform's tool inputs in a plane of `plane_size` (the
    /// decoder's flags, `general::block::pixels` `predict_luma` /
    /// `predict_chroma`).
    pub(crate) fn params(&self, tools: IntraTools, plane_size: (usize, usize)) -> Av2ToolParams {
        let (x, y) = self.tx;
        let (width, height) = plane_size;
        let smooth = smooth_edge_flags(self.sized(tools), self.smooth.0, self.smooth.1);
        // The edge filter's picture limits, as the decoder computes them: the
        // samples from the transform to the luma picture's right and bottom,
        // which for chroma subtract the block's luma position and the
        // transform's chroma offset in it (dav2d `recon_b`).
        let (max_width, max_height) = if self.plane == 0 {
            (width - x, height - y)
        } else {
            let (block_x, block_y) = self.block;
            (
                2 * width - block_x - (x - block_x / 2),
                2 * height - block_y - (y - block_y / 2),
            )
        };
        Av2ToolParams {
            side: self.side,
            luma: self.plane == 0,
            edge_filter: tools.edge_filter,
            sequence_ibp: tools.ibp,
            has_top: y > 0,
            has_left: x > 0,
            smooth_top: smooth & ANGLE_SMOOTH_TOP_EDGE_FLAG != 0,
            smooth_left: smooth & ANGLE_SMOOTH_LEFT_EDGE_FLAG != 0,
            max_width,
            max_height,
        }
    }

    /// The tools' predictor of `mode` for this transform: bi-prediction
    /// for luma unless the angle delta is odd, for chroma DC only.
    pub(crate) fn predictor(&self, tools: IntraTools, mode: Mode) -> Av2ToolPredictor {
        let ibp = self.sized(tools)
            && if self.plane == 0 {
                !matches!(mode, Mode::Directional { delta, .. } if delta % 2 != 0)
            } else {
                mode == Mode::Dc
            };
        match mode {
            Mode::Dc => Av2ToolPredictor::Dc {
                above: self.tx.1 > 0,
                left: self.tx.0 > 0,
                ibp,
            },
            Mode::Directional { .. } => Av2ToolPredictor::Directional {
                angle: mode.angle().expect("directional"),
                ibp,
            },
            _ => unreachable!("the tools change only DC and directional predictions"),
        }
    }
}

/// The decoder's own path, the oracle of the tests: its edge preparation
/// and predictors (`general::block::pixels`).
#[cfg(test)]
pub(crate) mod decoder {
    use super::{NO_IBP_SIDE, ToolTarget};
    use crate::intra_modes::{Direction, Mode};
    use crate::sequence::IntraTools;
    use nc_common::{BitDepth, Plane};
    use nc_dsp::av2_dec::ipred::{
        self, ANGLE_HAS_LEFT_FLAG, ANGLE_HAS_TOP_FLAG, ANGLE_IBP_FLAG, ANGLE_IS_LUMA,
        ANGLE_SEQHDR_IBP_FLAG, ANGLE_USE_EDGE_FILTER_FLAG, EdgeRequest, IntraPredMode,
    };

    /// Samples per edge-availability unit (`EdgeRequest` counts 4-sample units).
    const UNIT: usize = 4;

    /// `value` when `on`.
    const fn flag(on: bool, value: i32) -> i32 {
        if on { value } else { 0 }
    }

    /// The decoder's coded mode of `mode` (dav2d `enum IntraPredMode`).
    fn coded_mode(mode: Mode) -> IntraPredMode {
        match mode {
            Mode::Dc | Mode::ChromaFromLuma(_) => IntraPredMode::Dc,
            Mode::Smooth => IntraPredMode::Smooth,
            Mode::SmoothVertical => IntraPredMode::SmoothV,
            Mode::SmoothHorizontal => IntraPredMode::SmoothH,
            Mode::Paeth => IntraPredMode::Paeth,
            Mode::Directional { direction, .. } => match direction {
                Direction::D45 => IntraPredMode::DiagDownLeft,
                Direction::D67 => IntraPredMode::VertLeft,
                Direction::Vertical => IntraPredMode::Vert,
                Direction::D113 => IntraPredMode::VertRight,
                Direction::D135 => IntraPredMode::DiagDownRight,
                Direction::D157 => IntraPredMode::HorDown,
                Direction::Horizontal => IntraPredMode::Hor,
                Direction::D203 => IntraPredMode::HorUp,
            },
        }
    }

    /// The decoder's predictor flags of `target` predicted by `mode`.
    fn flags(tools: IntraTools, target: &ToolTarget, mode: Mode) -> i32 {
        let luma = target.plane == 0;
        let sized = tools.ibp && target.side > NO_IBP_SIDE;
        let smooth = ipred::smooth_edge_flags(sized, target.smooth.0, target.smooth.1);
        let ibp = sized
            && if luma {
                !matches!(mode, Mode::Directional { delta, .. } if delta % 2 != 0)
            } else {
                mode == Mode::Dc
            };
        i32::from(mode.angle().unwrap_or(0))
            | flag(luma, ANGLE_IS_LUMA)
            | smooth
            | flag(tools.edge_filter, ANGLE_USE_EDGE_FILTER_FLAG)
            | flag(ibp, ANGLE_IBP_FLAG)
            | flag(tools.ibp, ANGLE_SEQHDR_IBP_FLAG)
            | flag(target.tx.0 > 0, ANGLE_HAS_LEFT_FLAG)
            | flag(target.tx.1 > 0, ANGLE_HAS_TOP_FLAG)
    }

    /// Predict `target` with `mode` from `recon` into the `side`×`side`
    /// raster `output` through the decoder's kernels; `extensions` are the
    /// available above-right and below-left samples.
    pub(crate) fn predict(
        recon: &Plane,
        tools: IntraTools,
        target: &ToolTarget,
        extensions: (usize, usize),
        mode: Mode,
        output: &mut [u8],
    ) {
        let view = recon.view();
        let (width, height) = (view.width(), view.height());
        let (x, y) = target.tx;
        let side = target.side;
        let intra_flags = flags(tools, target, mode);
        let request = EdgeRequest {
            x: (x / UNIT) as i32,
            y: (y / UNIT) as i32,
            end_x: (width / UNIT) as i32,
            end_y: (height / UNIT) as i32,
            n_tr: (extensions.0 / UNIT) as i32,
            n_bl: (extensions.1 / UNIT) as i32,
            mode: coded_mode(mode),
            tw4: (side / UNIT) as i32,
            th4: (side / UNIT) as i32,
            intra_flags,
        };
        let params = target.params(tools, (width, height));
        let stride = view.stride();
        let mut edge = [0; ipred::EDGE_LEN];
        let implementation = ipred::prepare_intra_edges(
            &request,
            view.data(),
            y * stride + x,
            stride,
            None,
            &mut edge,
            ipred::EDGE_TOPLEFT,
            BitDepth::EIGHT,
        );
        ipred::predict(
            implementation,
            output,
            0,
            side,
            edge.as_slice(),
            ipred::EDGE_TOPLEFT,
            side,
            side,
            intra_flags,
            params.max_width as i32,
            params.max_height as i32,
            BitDepth::EIGHT,
        );
    }
}
