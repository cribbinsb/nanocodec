//! Quantisation state: the frame's and each plane's quantisers, the default
//! scaling lists, rounding, and the chroma QP offset policy.

use super::{HevcBackend, LAMBDA_AT_QP12, ROUNDING_UNITS_PER_STEP};
use crate::backend::HevcParams;
use crate::dec::params::ScalingLists;
use crate::quant;
use crate::quant::{chroma_qp, largest_zero_coefficient};
use nc_common::detmath::DetMath;
use nc_dsp::{Dsp, HevcQuantizer, HevcScaling};
use nc_encoder::chroma_policy::ChromaPolicy;
use std::sync::Arc;

/// Frame-constant quantisation and decision weights. A plane has one QP;
/// intra/inter dead zones and four transform sizes are prepared once.
/// Exact bodycam/crowd P instruction savings:0.23%/0.33% at QP28/39.
#[derive(Debug)]
pub(super) struct FrameQuantization {
    pub(super) lambda: f32,
    pub(super) sqrt_lambda: f32,
    pub(super) planes: [PlaneQuantization; 2],
}

#[derive(Debug)]
pub(super) struct PlaneQuantization {
    pub(super) qp: i32,
    pub(super) transforms: [[TransformQuantization; 4]; 2],
    /// Largest orthonormal inter coefficient that quantises to zero
    /// (`CodecBackend::dead_zones`, the shared static test).
    pub(super) inter_zero_limit: f32,
}

#[derive(Debug, Clone)]
pub(super) struct TransformQuantization {
    pub(super) quantizer: HevcQuantizer,
    /// The default scaling list's steps (`hevc.scaling_list`), `None` while
    /// flat (also for 4x4 blocks, whose default list is flat, Table 7-5).
    pub(super) scaling: Option<Arc<HevcScaling>>,
    pub(super) zero_limit: u64,
    pub(super) pre_transform_sad_limit: u32,
    pub(super) column_zero_limit: u32,
    /// Smallest level kept: 1 normally; past QP 51 the smallest level a
    /// quantiser at the planned step (`headroom_step` times the coded one,
    /// `FramePlan::lambda_scale`) would keep, `ceil((1 − rounding) ·
    /// headroom_step)`.
    planned_min_level: i32,
}

impl TransformQuantization {
    /// Quantise `coeffs` into `levels` with the dead zone of the planned
    /// step (past QP 51); returns the number of non-zero levels. The coding
    /// path and the key-frame cost estimate share it, so decisions are
    /// priced as blocks are coded.
    pub(super) fn quantize(&self, dsp: &Dsp, coeffs: &[i16], levels: &mut [i16]) -> u32 {
        let nonzero = match self.scaling.as_deref() {
            Some(scaling) => dsp.hevc_quantize_scaled(coeffs, &self.quantizer, scaling, levels),
            None => dsp.hevc_quantize_from(coeffs, &self.quantizer, levels),
        };
        if self.planned_min_level > 1 && nonzero > 0 {
            nc_encoder::apply_planned_dead_zone(levels, self.planned_min_level) as u32
        } else {
            nonzero
        }
    }

    /// Scale `levels` into `scaled` (§8.6.3), under the scaling list if any.
    pub(super) fn dequantize(&self, dsp: &Dsp, levels: &[i16], scaled: &mut [i16]) {
        match self.scaling.as_deref() {
            Some(scaling) => dsp.hevc_dequantize_scaled(levels, &self.quantizer, scaling, scaled),
            None => dsp.hevc_dequantize(levels, &self.quantizer, scaled),
        }
    }
}

impl FrameQuantization {
    /// The quantisation of `params` at `qp` for a frame planned at its
    /// coded quantizer (no λ headroom).
    pub(super) fn without_headroom(
        qp: i32,
        chroma_offset: i32,
        rounding: [(i32, i32); 2],
        params: &HevcParams,
        scaling: Option<&DefaultScaling>,
    ) -> Self {
        Self::new(
            qp,
            chroma_offset,
            rounding,
            params.lambda_scale,
            params.column_zero_scale,
            params.pre_transform_zero_scale,
            1.0,
            scaling,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        qp: i32,
        chroma_offset: i32,
        rounding: [(i32, i32); 2],
        lambda_scale: f32,
        column_zero_scale: f32,
        pre_transform_zero_scale: f32,
        headroom_step: f32,
        scaling: Option<&DefaultScaling>,
    ) -> Self {
        let lambda = lambda_scale * LAMBDA_AT_QP12 * 2f32.det_powf((qp - 12) as f32 / 3.0);
        Self {
            lambda,
            sqrt_lambda: lambda.sqrt(),
            planes: [
                (qp, rounding[0]),
                (chroma_qp(qp + chroma_offset), rounding[1]),
            ]
            .map(|(qp, rounding)| PlaneQuantization {
                qp,
                inter_zero_limit: quant::orthonormal_zero_limit(qp, rounding.1),
                transforms: std::array::from_fn(|intra| {
                    let rounding = [rounding.1, rounding.0][intra];
                    std::array::from_fn(|index| {
                        let log2 = index as u8 + 2;
                        let zero_limit = largest_zero_coefficient(qp, log2, rounding);
                        let keep = 1.0 - rounding as f32 / ROUNDING_UNITS_PER_STEP;
                        let quantizer = HevcQuantizer::with_rounding(qp as u8, log2, rounding);
                        TransformQuantization {
                            planned_min_level: nc_encoder::planned_min_level(keep, headroom_step),
                            column_zero_limit: (zero_limit as f32 * column_zero_scale) as u32,
                            scaling: scaling.and_then(|s| s.at(qp, intra != 0, log2)),
                            quantizer,
                            zero_limit,
                            pre_transform_sad_limit: crate::transform::forward_zero_sad_limit(
                                log2,
                                if intra == 0 {
                                    (zero_limit as f64 * f64::from(pre_transform_zero_scale)) as u64
                                } else {
                                    zero_limit
                                },
                            ),
                        }
                    })
                }),
            }),
        }
    }
}

/// The default scaling lists' steps (`hevc.scaling_list`) of every
/// `qP % 6`, prediction and transform size, built once per stream: a
/// step depends on the QP only through `qP % 6` (`quantScale`,
/// `levelScale`).
#[derive(Debug)]
pub(super) struct DefaultScaling {
    /// By `qP % 6`, intra (0 inter, 1 intra) and `log2 − 2`; `None` where
    /// the list is flat (4x4, Table 7-5).
    steps: [[[Option<Arc<HevcScaling>>; 4]; 2]; QP_PERIOD],
}

/// QPs over which the quantiser step doubles (§8.6.3: `levelScale[qP % 6]`).
const QP_PERIOD: usize = 6;

impl DefaultScaling {
    pub(super) fn new() -> Self {
        let lists = ScalingLists::default_lists();
        Self {
            steps: std::array::from_fn(|rem| {
                std::array::from_fn(|intra| {
                    std::array::from_fn(|index| {
                        let log2 = index as u8 + 2;
                        let weights = lists.factors(log2, default_matrix(intra != 0));
                        weights.iter().any(|&m| m != nc_dsp::FLAT_WEIGHT).then(|| {
                            // Only `qP % 6` matters to the steps; the
                            // rounding is the caller's.
                            let q = HevcQuantizer::new(rem as u8, log2, intra != 0);
                            Arc::new(HevcScaling::new(&q, weights))
                        })
                    })
                })
            }),
        }
    }

    /// The steps at `qp` of a `2^log2` block, if its list is not flat.
    fn at(&self, qp: i32, intra: bool, log2: u8) -> Option<Arc<HevcScaling>> {
        self.steps[qp as usize % QP_PERIOD][usize::from(intra)][usize::from(log2 - 2)].clone()
    }
}

/// The `matrixId` of a default scaling list (§7.3.4: 0 intra luma, 3 inter
/// luma). The default chroma lists equal the luma ones (Table 7-6 gives one
/// list per prediction), so both planes take these.
fn default_matrix(intra: bool) -> usize {
    if intra {
        INTRA_LUMA_MATRIX
    } else {
        INTER_LUMA_MATRIX
    }
}

const INTRA_LUMA_MATRIX: usize = 0;

const INTER_LUMA_MATRIX: usize = 3;

/// The forward quantiser rounding offsets (`hevc.*_rounding`), intra and
/// inter, for luma and for chroma.
pub(super) fn rounding_of(params: &HevcParams) -> [(i32, i32); 2] {
    let intra = params.intra_rounding.round() as i32;
    [
        (intra, params.inter_rounding.round() as i32),
        (intra, params.chroma_inter_rounding.round() as i32),
    ]
}

/// QP steps over which λ (a squared step) doubles.
const QP_PER_LAMBDA_DOUBLING: f64 = 3.0;

/// How the current picture's chroma is quantised and priced, set once per
/// picture ([`HevcBackend::chroma_allocation`]): block decisions read it.
#[derive(Debug, Clone, Copy)]
pub(super) struct ChromaAllocation {
    /// The chroma QP offset (`qPiCb` − `QpY`): the PPS offset, or the engine
    /// chroma policy's for the picture QP and the last picture's
    /// luma/chroma error ratio (the PPS offset plus the slice offset).
    pub(super) qp_offset: i32,
    /// Chroma's λ over luma's: the inverse of chroma's error weight. It is
    /// the squared chroma step's share, `2^((QpC − QpY) / 3)` (HM's chroma
    /// weight, as VVC's `chroma_lambda`), so chroma is priced at its own
    /// step, or less where the policy's adaptive weight is higher.
    pub(super) lambda_ratio: f64,
}

impl HevcBackend {
    /// The chroma quantisation of a picture at `self.qp`.
    pub(super) fn chroma_allocation(&self) -> ChromaAllocation {
        let share =
            |chroma: i32| 2f64.det_powf(f64::from(chroma - self.qp) / QP_PER_LAMBDA_DOUBLING);
        let Some(policy) = self.info.chroma_policy else {
            let qp_offset = self.info.chroma_qp_offset;
            return ChromaAllocation {
                qp_offset,
                lambda_ratio: share(chroma_qp(self.qp + qp_offset)),
            };
        };
        let ratio = self.chroma_error_ratio;
        let qp_offset = policy_chroma_offset(policy.after_error_ratio(ratio), self.qp);
        // The squared step ratio as steps: chroma's step over a luma step of 1.
        let step = share(chroma_qp(self.qp + qp_offset)).sqrt();
        ChromaAllocation {
            qp_offset,
            lambda_ratio: 1.0 / policy.chroma_weight(1.0, step, ratio),
        }
    }
}

/// The parameter-set contents of a stream for `config` with `params`.
/// HEVC's chroma QP offset range (`pps_cb_qp_offset` + `slice_cb_qp_offset`, §7.4.7.1).
const CHROMA_OFFSET_LIMIT: i32 = 12;

/// The chroma QP offset (`qPiCb` − `QpY`) whose Table 8-10 chroma QP at
/// luma QP `qp` is nearest the engine chroma policy's
/// (`nc_encoder::chroma_policy`; HEVC QPs are its unit).
fn policy_chroma_offset(policy: ChromaPolicy, qp: i32) -> i32 {
    policy.closest_qp_offset(
        -CHROMA_OFFSET_LIMIT..=CHROMA_OFFSET_LIMIT,
        f64::from(qp),
        |offset| f64::from(chroma_qp(qp + offset)),
    )
}
