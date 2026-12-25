//! The block quantizer: per-block settings, quantizer matrices, plane
//! rounding, trellis lambdas and parity conformance.

use super::{
    CoderOptions, Forward, ForwardSlot, MAX_PLANE_AREA, Output, RateSource, TEXTURE_ZERO_MIN_SIDE,
    pixel_step,
};
use crate::coeff::tcq_search::{TcqQuantizer, TcqSearch};
use crate::coeff::trellis::{CodedBlock, TrellisQuantizer};
use crate::coeff::{LevelCoding, LevelStats};
use crate::coeff_trim::Trim;
use crate::transform::{Dequantizer, PlaneQindex, Qindices};
use crate::tx_size::TxSize;
use crate::tx_type::TxType;
use crate::{coeff, transform};
use nc_common::decode::Result;
use nc_common::{PlaneIndex, PlaneView, PlaneViewMut, Source};
use nc_dsp::{BlockSize, Dsp, Residual16, Variance};
use nc_encoder::{ZeroLimits, residual_quantises_to_zero_known_lazy};

/// The trellis of one frame: λ (sample SSE per bit) per plane kind.
#[derive(Debug, Clone, Copy)]
pub(super) struct TrellisLambdas {
    luma: f32,
    /// `None` leaves chroma to the plain quantiser.
    chroma: Option<f32>,
    max_states: usize,
    csf_tilt: f32,
}

/// Quantizer rounding offsets by transform size, for luma and for chroma.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaneRounding {
    pub luma: [transform::Rounding; TxSize::ALL.len()],
    pub chroma: [transform::Rounding; TxSize::ALL.len()],
}

impl PlaneRounding {
    /// The offsets of `plane`'s transforms of size `tx`.
    fn of(&self, plane: PlaneIndex, tx: TxSize) -> transform::Rounding {
        match plane {
            PlaneIndex::Y => self.luma[tx.index()],
            PlaneIndex::U | PlaneIndex::V => self.chroma[tx.index()],
        }
    }
}

impl TrellisLambdas {
    /// The λ of `plane`, or `None` when it is not trellised.
    pub(super) fn of(self, plane: PlaneIndex) -> Option<f32> {
        match plane {
            PlaneIndex::Y => Some(self.luma),
            PlaneIndex::U | PlaneIndex::V => self.chroma,
        }
    }
}

/// The quantizer-dependent tools of one qindex: its per-plane quantizers
/// and the Lagrange multipliers of trimming, the trellis, parity hiding and
/// TCQ, which scale with its step ([`quantizer_settings`]).
#[derive(Debug, Clone, Copy)]
pub(super) struct QuantizerSettings {
    pub(super) qindex: PlaneQindex,
    pub(super) trim: Option<Trim>,
    pub(super) trellis: Option<TrellisLambdas>,
    pub(super) parity_hiding: Option<f64>,
    pub(super) tcq: Option<TcqSearch>,
    /// [`CoderOptions::headroom_step`].
    pub(super) headroom_step: f32,
}

/// What a caller already knows of one transform's residual (the
/// prediction search measured it where the transform covers the plane):
/// its squared error and, from the same pass, its signed sum.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct KnownResidual {
    /// Squared error.
    pub sse: Option<u32>,
    /// Signed sum.
    pub sum: Option<i32>,
    /// [`Quantizer::dct_zero_without_transform`]'s verdict, where a caller
    /// already reached it for this prediction, transform and quantizer.
    pub zero: Option<bool>,
}

impl KnownResidual {
    /// Nothing known: the coder measures what it needs.
    pub(super) const NONE: Self = Self {
        sse: None,
        sum: None,
        zero: None,
    };
}

/// The [`QuantizerSettings`] of a block coded at `qindex` in a frame with
/// `options`.
pub(super) fn quantizer_settings(options: &CoderOptions, qindex: u8) -> QuantizerSettings {
    let lambda = options.lambda_per_step_squared * pixel_step(qindex) * pixel_step(qindex);
    let chroma_weight = options.chroma_weight;
    QuantizerSettings {
        qindex: PlaneQindex::new(qindex, options.quant_deltas),
        trim: options.trim.map(|trim| Trim {
            lambda,
            chroma_weight,
            options: trim,
        }),
        trellis: options
            .trellis
            .map(|trellis| trellis_lambdas(trellis, lambda, chroma_weight)),
        parity_hiding: (options.levels == LevelCoding::ParityHiding).then_some(lambda),
        tcq: (options.levels == LevelCoding::Tcq).then(|| TcqSearch {
            lambda: lambda as f32 * options.trellis.map_or(1.0, |t| t.lambda_scale),
            prune_bits: options.tcq_prune_bits,
        }),
        headroom_step: options.headroom_step,
    }
}

/// Quantizer matrix weights for `(plane, tx, tx_type)` (`None` for flat 15,
/// lossless, or `IDTX` where AV2 does not apply QM).
fn qm_for(
    qm_levels: [u8; 2],
    plane: PlaneIndex,
    tx: TxSize,
    tx_type: TxType,
    qindex: Qindices,
) -> Option<&'static [u8]> {
    if qindex.ac == 0 || tx_type == TxType::Idtx {
        return None;
    }
    let chroma = plane != PlaneIndex::Y;
    let level = qm_levels[usize::from(chroma)];
    transform::qm_table(level, chroma, tx)
}

/// Forward and inverse transform of one transform block, with its scratch.
#[derive(Debug)]
pub(super) struct Quantizer {
    pub(super) dsp: Dsp,
    /// The frame's base qindex, which selects the coefficient models.
    frame_qindex: u8,
    /// The quantizer of the block being coded, per plane.
    pub(super) qindex: PlaneQindex,
    /// Frame quantizer matrix levels `[qm_y, qm_uv]` (15 = flat/off).
    qm_levels: [u8; 2],
    rounding: PlaneRounding,
    trim: Option<Trim>,
    pub(super) trellis: Option<TrellisLambdas>,
    /// The trellis's search buffers.
    search: TrellisQuantizer,
    /// Settle provably all-zero `DCT_DCT` transforms from the residual's
    /// SSE before transforming ([`transform::dct_quantizes_to_zero`]). On
    /// for P frames, where most transforms quantize to zero: `crowd_mot17_09`
    /// 720p q180 P −5.1% instructions; on key frames the extra SSE pass
    /// costs more than it saves (+0.4%).
    zero_test: bool,
    /// Exact SSE cutoffs by plane and transform size at the active qindex.
    pub(super) zero_sse: [[u64; TxSize::ALL.len()]; 3],
    /// The texture test's zero limits ([`crate::pre_tx_skip::zero_limits`])
    /// by plane and transform size at the active qindex: computed once per
    /// quantizer change instead of on every undecided transform.
    texture_zero_limits: [[ZeroLimits; TxSize::ALL.len()]; 3],
    /// [`CoderOptions::headroom_step`] of the configured settings.
    headroom_step: f32,
    /// The frame hides luma DC parities: luma levels are made to conform
    /// ([`coeff::parity::conform`]) at this λ (sample SSE per bit).
    parity_hiding: Option<f64>,
    /// The frame trellis-codes lossy luma: every luma transform's levels
    /// are chosen by the TCQ search ([`TcqQuantizer`]) with these
    /// parameters.
    tcq: Option<TcqSearch>,
    /// The TCQ search's buffers.
    tcq_search: TcqQuantizer,
    /// The texture-aware zero test ([`nc_encoder::residual_quantises_to_zero`]
    /// at this AC energy allowance) on `DCT_DCT` transforms of at least
    /// [`TEXTURE_ZERO_MIN_SIDE`] that the exact test could not settle, or
    /// `None` for none (`av2.zero_test_texture_scale`).
    texture_zero_scale: Option<f32>,
    residual: Vec<i16>,
    /// Unquantized coefficients of a transform coded without a
    /// [`ForwardSlot`].
    coefficients: Vec<i32>,
    /// Dequantized coefficients for the reconstruction.
    dequantized: Vec<i16>,
    inverse: Vec<i16>,
}

impl Quantizer {
    pub(super) fn new(
        frame_qindex: u8,
        rounding: PlaneRounding,
        settings: QuantizerSettings,
        zero_test: bool,
        texture_zero_scale: Option<f32>,
        qm_levels: [u8; 2],
    ) -> Self {
        let mut quantizer = Self {
            dsp: Dsp::new(),
            frame_qindex,
            qindex: settings.qindex,
            qm_levels,
            rounding,
            trim: None,
            trellis: None,
            search: TrellisQuantizer::default(),
            zero_test,
            zero_sse: [[0; TxSize::ALL.len()]; 3],
            texture_zero_limits: [[ZeroLimits { dc: 0., ac: 0. }; TxSize::ALL.len()]; 3],
            headroom_step: 1.,
            parity_hiding: None,
            tcq: None,
            tcq_search: TcqQuantizer::default(),
            texture_zero_scale,
            residual: vec![0; MAX_PLANE_AREA],
            coefficients: vec![0; TxSize::Tx64.coded_len()],
            dequantized: vec![0; TxSize::Tx64.coded_len()],
            inverse: vec![0; MAX_PLANE_AREA],
        };
        quantizer.configure(settings);
        quantizer
    }

    /// Whether a `DCT_DCT` transform of `plane` whose residual squared
    /// error is below [`Self::zero_sse`] is known to quantize to zero
    /// levels: the bounds assume the flat quantizer (a matrix weight below
    /// 32 shrinks a step under them) and a lossy one.
    pub(super) fn sse_zero_test_applies(&self, plane: PlaneIndex) -> bool {
        self.zero_test
            && self.qindex.of(plane).ac != 0
            && self.qm_levels[usize::from(plane != PlaneIndex::Y)] >= transform::FLAT_QM_LEVEL
    }

    /// Whether [`Self::code`] takes the `DCT_DCT` residual `source −
    /// prediction` of `plane` at `tx`, of squared error `sse`, as all-zero
    /// levels without transforming it: the exact SSE bound at the active
    /// steps and rounding (flat matrix, lossy:
    /// [`Self::sse_zero_test_applies`]), then the texture test where one is
    /// enabled (`av2.zero_test_texture_scale`; a heuristic, not a proof),
    /// settled from the residual's sum and `sse` where the sum is known
    /// (the same verdict; only an undecided residual reads its samples).
    /// The one predicate the coder and the inter skip estimate share, so
    /// the estimate settles no plane the coder would transform.
    pub(super) fn dct_zero_without_transform<'v>(
        &self,
        plane: PlaneIndex,
        tx: TxSize,
        views: impl FnOnce() -> (PlaneView<'v>, PlaneView<'v>),
        (sse, sum): (u64, Option<i32>),
    ) -> bool {
        if !self.sse_zero_test_applies(plane) {
            return false;
        }
        if sse < self.zero_sse[plane as usize][tx.index()] {
            return true;
        }
        // The texture test, where enabled at this size; only it reads the
        // samples, and only where the residual's statistics leave it open,
        // so the views are built there.
        let side = tx.width();
        let Some(scale) = self
            .texture_zero_scale
            .filter(|_| side >= TEXTURE_ZERO_MIN_SIDE)
        else {
            return false;
        };
        let known = sum.map(|sum| Variance {
            sse: u32::try_from(sse).expect("SSE of a transform at most 64x64"),
            sum,
        });
        residual_quantises_to_zero_known_lazy(
            &self.dsp,
            side,
            views,
            self.texture_zero_limits[plane as usize][tx.index()],
            scale,
            known,
        )
    }

    /// Quantize at `settings` from now on (a block's own qindex).
    pub(super) fn configure(&mut self, settings: QuantizerSettings) {
        let QuantizerSettings {
            qindex,
            trim,
            trellis,
            parity_hiding,
            tcq,
            headroom_step,
        } = settings;
        let lossy = qindex.luma.ac != 0;
        self.qindex = qindex;
        self.headroom_step = headroom_step;
        if self.zero_test {
            // Past qindex 255 a residual is proven zero against the planned
            // step: its SSE bound grows with the step squared (as HEVC's
            // pre-transform bound with the step).
            let planned = f64::from(headroom_step * headroom_step);
            self.zero_sse = PlaneIndex::ALL.map(|plane| {
                TxSize::ALL.map(|tx| {
                    let limit = transform::dct_zero_sse_limit(
                        tx,
                        qindex.of(plane),
                        self.rounding.of(plane, tx),
                    );
                    (limit as f64 * planned) as u64
                })
            });
            if self.texture_zero_scale.is_some() {
                self.texture_zero_limits = PlaneIndex::ALL.map(|plane| {
                    TxSize::ALL.map(|tx| {
                        crate::pre_tx_skip::zero_limits(
                            qindex.of(plane),
                            self.rounding.of(plane, tx),
                        )
                    })
                });
            }
        }
        self.trim = trim.filter(|_| lossy);
        self.trellis = trellis.filter(|_| lossy);
        self.parity_hiding = parity_hiding;
        self.tcq = tcq.filter(|_| lossy);
    }

    /// Quantize the difference between `source` (`plane` at `position`) and
    /// `predicted` for one transform of type `tx_type` into `levels`, and
    /// reconstruct it or estimate its distortion as `output` says. With a
    /// `rate` source the frame's trellis chooses the levels of a trellised
    /// plane; otherwise the plain quantiser does, followed by trimming
    /// where it is on. A transform coded as all zero leaves `levels` as they were: its
    /// [`LevelStats`] say it has none. A `forward` slot keeps the forward transform, or
    /// supplies it when it already holds this type's.
    #[allow(
        clippy::too_many_lines,
        reason = "one transform's quantization pipeline, in order"
    )]
    pub(super) fn code(
        &mut self,
        source: (&Source<'_>, PlaneIndex, (usize, usize)),
        (tx, tx_type): (TxSize, TxType),
        (prediction, mut known_residual): (&PlaneView<'_>, KnownResidual),
        (levels, output): (&mut [i32], Output<'_, '_>),
        rate: Option<RateSource<'_>>,
        forward: Option<ForwardSlot<'_>>,
    ) -> Result<LevelStats> {
        let (picture, plane, (x, y)) = source;
        let qindex = self.qindex.of(plane);
        let rounding = self.rounding.of(plane, tx);
        // Every coding of TCQ luma, trials included, is a TCQ search: mode
        // decision then weighs the levels that will be coded (trials of
        // plain levels cost 0.2-0.9 dB luma at equal rate).
        let tcq = self.tcq_search_of(plane);
        let dequantizer = self.dequantizer(plane);
        let side = tx.width();
        let block = BlockSize::new(side, side).expect("square transform sizes are block sizes");
        let source = picture.plane(plane).block(x, y, side, side);
        let known = forward
            .as_ref()
            .map(|slot| *slot.state)
            .filter(|state| state.tx_type() == Some(tx_type));
        let zero = match known {
            Some(state) => state == Forward::Zero(tx_type),
            None if tx_type == TxType::DctDct && self.sse_zero_test_applies(plane) => {
                let verdict = known_residual.zero;
                let (sse, sum) = if let Some(sse) = known_residual.sse {
                    (sse, known_residual.sum)
                } else {
                    let measured = self.dsp.variance(block, &source, prediction);
                    known_residual.sse = Some(measured.sse);
                    (measured.sse, Some(measured.sum))
                };
                let test = || {
                    self.dct_zero_without_transform(
                        plane,
                        tx,
                        || (source, *prediction),
                        (u64::from(sse), sum),
                    )
                };
                debug_assert!(verdict.is_none_or(|zero| zero == test()));
                verdict.unwrap_or_else(test)
            }
            None => false,
        };
        let (state, coefficients) = match forward {
            Some(slot) => (Some(slot.state), slot.coefficients),
            None => (None, &mut self.coefficients[..tx.coded_len()]),
        };
        if known.is_none() && !zero {
            let residual = &mut self.residual[..side * side];
            self.dsp
                .residual(block, &source, prediction, residual, side);
            transform::forward_samples(
                &self.dsp,
                (tx, tx_type),
                residual,
                qindex.ac,
                coefficients,
            )?;
        }
        if let Some(state) = state {
            *state = if zero {
                Forward::Zero(tx_type)
            } else {
                Forward::Transformed(tx_type)
            };
        }
        if zero {
            output.without_residual(&self.dsp, block, &source, prediction, known_residual.sse);
            return Ok(LevelStats::EMPTY);
        }
        let qm = qm_for(self.qm_levels, plane, tx, tx_type, qindex);
        // The trellis and trimming start from the plain end of block and
        // return their own if they alter the levels.
        let plain_eob = if qm.is_some() {
            let nonzero = transform::quantize_with_qm(
                &self.dsp,
                tx,
                coefficients,
                (qindex, rounding),
                qm,
                levels,
            );
            coeff::quantized_end_of_block(&self.dsp, levels, tx, nonzero)
        } else if cfg!(target_arch = "aarch64")
            || (self.dsp.isa() == nc_dsp::Isa::Avx512 && tx.coded_len() >= 64)
        {
            transform::quantize_eob(&self.dsp, tx, coefficients, (qindex, rounding), levels)
        } else {
            let nonzero =
                transform::quantize(&self.dsp, tx, coefficients, (qindex, rounding), levels);
            coeff::quantized_end_of_block(&self.dsp, levels, tx, nonzero)
        };
        let plain_eob = planned_levels(
            &self.dsp,
            (tx, rounding, self.headroom_step),
            levels,
            plain_eob,
        );
        // TCQ luma takes the rate source; the trellis, trimming and parity
        // hiding see plain levels only.
        let (tcq_rate, rate) = match tcq {
            Some(_) => (rate, None),
            None => (None, rate),
        };
        let trellis = self
            .trellis
            .and_then(|t| Some((t.of(plane)?, t.max_states, t.csf_tilt)))
            .zip(rate);
        let eob = if let Some((search, rate)) = tcq.zip(tcq_rate) {
            let block = CodedBlock {
                tx,
                context: rate.context,
                qindex: self.frame_qindex,
                steps: qindex,
                kind: coeff::Kind {
                    set: rate.set,
                    tx_type,
                    levels: LevelCoding::Tcq,
                },
            };
            self.tcq_search.quantize(
                rate.writer,
                block,
                search,
                qm,
                coefficients,
                (levels, plain_eob),
            )
        } else if tcq.is_some() {
            // Every TCQ luma coding has a rate source (`prices_levels`);
            // plain levels would still decode under TCQ.
            plain_eob
        } else if let Some((lambda_states, rate)) = trellis {
            let block = CodedBlock {
                tx,
                context: rate.context,
                qindex: self.frame_qindex,
                steps: qindex,
                kind: coeff::Kind {
                    set: rate.set,
                    tx_type,
                    levels: if self.parity_hiding.is_some() {
                        LevelCoding::ParityHiding
                    } else {
                        LevelCoding::Plain
                    },
                },
            };
            let eob = self.search.quantize(
                rate.writer,
                block,
                lambda_states,
                qm,
                coefficients,
                (levels, plain_eob),
            );
            conform_parity(
                self.parity_hiding,
                (plane, qindex),
                (tx, tx_type),
                (levels, coefficients),
                eob,
            )
        } else {
            let eob = match self.trim {
                Some(trim) => {
                    let luma = plane == PlaneIndex::Y;
                    trim.apply(luma, tx, qindex, coefficients, (levels, plain_eob))
                }
                None => plain_eob,
            };
            conform_parity(
                self.parity_hiding,
                (plane, qindex),
                (tx, tx_type),
                (levels, coefficients),
                eob,
            )
        };
        let stats = LevelStats::quantized(levels, tx, eob);
        if stats.eob() == 0 {
            output.without_residual(&self.dsp, block, &source, prediction, known_residual.sse);
            return Ok(stats);
        }
        match output {
            Output::Reconstruct(reconstructed) => {
                self.reconstruct(
                    (plane, dequantizer),
                    (tx, tx_type),
                    (levels, stats),
                    prediction,
                    reconstructed,
                )?;
            }
            Output::Measure(reconstructed, distortion) => {
                self.reconstruct(
                    (plane, dequantizer),
                    (tx, tx_type),
                    (levels, stats),
                    prediction,
                    reconstructed,
                )?;
                *distortion += u64::from(
                    self.dsp
                        .variance(block, &source, &reconstructed.as_view())
                        .sse,
                );
            }
        }
        Ok(stats)
    }

    /// The TCQ search's parameters when `plane`'s transforms are
    /// trellis-coded.
    pub(super) fn tcq_search_of(&self, plane: PlaneIndex) -> Option<TcqSearch> {
        self.tcq.filter(|_| plane == PlaneIndex::Y)
    }

    /// How `plane`'s levels dequantize: every luma level of a TCQ frame is
    /// a TCQ level.
    pub(super) fn dequantizer(&self, plane: PlaneIndex) -> Dequantizer {
        if self.tcq_search_of(plane).is_some() {
            Dequantizer::Tcq
        } else {
            Dequantizer::Plain
        }
    }

    /// Reconstruct one transform of `plane` coded as `levels` (with their
    /// `stats`) over `prediction` into `reconstructed`.
    pub(super) fn reconstruct(
        &mut self,
        (plane, dequantizer): (PlaneIndex, Dequantizer),
        (tx, tx_type): (TxSize, TxType),
        (levels, stats): (&[i32], LevelStats),
        prediction: &PlaneView<'_>,
        reconstructed: &mut PlaneViewMut<'_>,
    ) -> Result<()> {
        if stats.eob() == 0 {
            self.dsp.copy_plane(prediction, reconstructed);
            return Ok(());
        }
        let side = tx.width();
        let block = BlockSize::new(side, side).expect("square transform sizes are block sizes");
        let qindex = self.qindex.of(plane);
        let qm = qm_for(self.qm_levels, plane, tx, tx_type, qindex);
        if let Some(residual) = transform::dc_only_residual_with_qm(
            (tx, tx_type),
            (levels, stats.eob(), dequantizer),
            qindex,
            qm,
        ) {
            self.dsp.reconstruct_i16(
                block,
                prediction,
                Residual16::Constant(residual),
                reconstructed,
            );
            return Ok(());
        }
        let inverse = &mut self.inverse[..side * side];
        transform::reconstruct_quantized_with_qm(
            &self.dsp,
            (tx, tx_type),
            (levels, stats, dequantizer),
            qindex,
            qm,
            &mut self.dequantized,
            inverse,
        )?;
        self.dsp.reconstruct_i16(
            block,
            prediction,
            Residual16::Samples(inverse),
            reconstructed,
        );
        Ok(())
    }
}

/// The plain `levels` (end of block `eob`) of a `tx` transform at
/// `rounding`, thinned to those a quantiser at the planned step
/// (`headroom_step` times the coded one, past qindex 255) would keep
/// (`nc_encoder::planned_dead_zone`, at the AC rounding); returns their end
/// of block. The later stages (TCQ, trellis, trimming, parity) start from
/// them and price at the scaled λ.
fn planned_levels(
    dsp: &Dsp,
    (tx, rounding, headroom_step): (TxSize, transform::Rounding, f32),
    levels: &mut [i32],
    eob: usize,
) -> usize {
    if headroom_step <= 1. || eob == 0 {
        return eob;
    }
    let keep = 1. - rounding.ac_q7 as f32 / transform::ROUNDING_Q7_ONE as f32;
    let min_level = nc_encoder::planned_min_level(keep, headroom_step);
    let nonzero = nc_encoder::apply_planned_dead_zone(&mut levels[..tx.coded_len()], min_level);
    coeff::quantized_end_of_block(dsp, levels, tx, nonzero as u32)
}

/// The trellis λ per plane kind of a frame whose mode-decision λ is
/// `lambda`, with chroma squared error weighted by `chroma_weight`
/// ([`crate::chroma_weight`]). With the step-derived weight, the chroma λ
/// scales with the chroma step squared, as x264 and HM scale chroma λ by
/// the chroma QP offset (nc-av1's trellis, where the luma λ crushed chroma:
/// −2.9 dB U on crowd).
fn trellis_lambdas(
    options: nc_encoder::TrellisSettings,
    lambda: f64,
    chroma_weight: f64,
) -> TrellisLambdas {
    let luma = lambda as f32 * options.lambda_scale;
    TrellisLambdas {
        luma,
        chroma: options
            .chroma_scale
            .map(|scale| luma * scale / chroma_weight as f32),
        max_states: options.max_states,
        csf_tilt: options.csf_tilt,
    }
}

/// The end of block of `plane`'s quantized `levels` of a `(tx, tx_type)`
/// transform at `qindex` after making them decodable under the frame's
/// parity hiding at λ `hiding` ([`coeff::parity::conform`]; luma of lossy
/// frames only, unchanged otherwise).
fn conform_parity(
    hiding: Option<f64>,
    (plane, qindex): (PlaneIndex, transform::Qindices),
    (tx, tx_type): (TxSize, TxType),
    (levels, coefficients): (&mut [i32], &[i32]),
    eob: usize,
) -> usize {
    match hiding {
        Some(lambda) if plane == PlaneIndex::Y && qindex.ac != 0 => coeff::parity::conform(
            (levels, coefficients),
            tx,
            (tx_type, eob),
            lambda,
            (qindex.dc, qindex.ac),
        ),
        _ => eob,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform::QuantDeltas;

    /// Q7 rounding of the witnesses: half a step.
    const HALF_STEP_Q7: i32 = transform::ROUNDING_Q7_ONE / 2;
    /// The flat predictor every witness residual sits on.
    const MID_GREY: i16 = 128;

    fn quantizer(qindex: u8, qm_levels: [u8; 2], texture_scale: Option<f32>) -> Quantizer {
        let rounding = PlaneRounding {
            luma: [transform::Rounding::uniform(HALF_STEP_Q7); TxSize::ALL.len()],
            chroma: [transform::Rounding::uniform(HALF_STEP_Q7); TxSize::ALL.len()],
        };
        let settings = QuantizerSettings {
            qindex: PlaneQindex::new(qindex, QuantDeltas::NONE),
            trim: None,
            trellis: None,
            parity_hiding: None,
            tcq: None,
            headroom_step: 1.,
        };
        Quantizer::new(qindex, rounding, settings, true, texture_scale, qm_levels)
    }

    /// Nonzero levels the coder's transform and plain quantizer (matrix
    /// included) give `residual` in `plane` at `tx`: the oracle.
    fn coded_levels(
        quantizer: &Quantizer,
        plane: PlaneIndex,
        tx: TxSize,
        residual: &[i16],
    ) -> usize {
        let qindex = quantizer.qindex.of(plane);
        let mut coefficients = vec![0; tx.coded_len()];
        transform::forward_samples(
            &quantizer.dsp,
            (tx, TxType::DctDct),
            residual,
            qindex.ac,
            &mut coefficients,
        )
        .unwrap();
        let mut levels = vec![0; tx.coded_len()];
        let qm = qm_for(quantizer.qm_levels, plane, tx, TxType::DctDct, qindex);
        let rounding = quantizer.rounding.of(plane, tx);
        transform::quantize_with_qm(
            &quantizer.dsp,
            tx,
            &coefficients,
            (qindex, rounding),
            qm,
            &mut levels,
        );
        levels.iter().filter(|&&level| level != 0).count()
    }

    /// Whether the shared zero predicate (the coder's and the inter skip
    /// estimate's) takes `residual` as zero levels.
    fn zero_without_transform(
        quantizer: &Quantizer,
        plane: PlaneIndex,
        tx: TxSize,
        residual: &[i16],
    ) -> bool {
        let side = tx.width();
        let source: Vec<u8> = residual.iter().map(|&r| (MID_GREY + r) as u8).collect();
        let prediction = vec![MID_GREY as u8; side * side];
        let sse = residual
            .iter()
            .map(|&r| u64::from(r.unsigned_abs()).pow(2))
            .sum();
        quantizer.dct_zero_without_transform(
            plane,
            tx,
            || {
                (
                    PlaneView::new(&source, side, side, side).unwrap(),
                    PlaneView::new(&prediction, side, side, side).unwrap(),
                )
            },
            (sse, None),
        )
    }

    /// Review counterexample (2026-12-04): an 8x8 U residual of +1
    /// everywhere at qindex 114, half-step rounding, chroma matrix level 0
    /// codes a level (the matrix's DC weight 31 shrinks the step below the
    /// flat one). The predicate must not call it zero: under a matrix it
    /// never takes the SSE shortcut.
    #[test]
    fn a_chroma_matrix_keeps_a_unit_offset_from_the_zero_shortcut() {
        let residual = [1; 64];
        let matrix = quantizer(114, [transform::FLAT_QM_LEVEL, 0], None);
        assert!(coded_levels(&matrix, PlaneIndex::U, TxSize::Tx8, &residual) > 0);
        assert!(!zero_without_transform(
            &matrix,
            PlaneIndex::U,
            TxSize::Tx8,
            &residual
        ));
    }

    /// Review counterexample (2026-12-04): a 16x16 U residual whose rows
    /// are four +2, eight -2, four +2 has zero mean and SSE 256 in every
    /// 8x8, so a test judging 8x8 energies apart passes it, but its energy
    /// adds into one coefficient of the 16x16 DCT (232 at index 2), which
    /// codes at qindex 140. Without the texture heuristic the predicate is
    /// the SSE proof alone and must not call it zero.
    #[test]
    fn a_coherent_chroma_texture_is_not_proven_zero() {
        let row: Vec<i16> = (0..16)
            .map(|x| if (4..12).contains(&x) { -2 } else { 2 })
            .collect();
        let residual: Vec<i16> = row.iter().copied().cycle().take(256).collect();
        let flat = quantizer(140, [transform::FLAT_QM_LEVEL; 2], None);
        assert!(coded_levels(&flat, PlaneIndex::U, TxSize::Tx16, &residual) > 0);
        assert!(!zero_without_transform(
            &flat,
            PlaneIndex::U,
            TxSize::Tx16,
            &residual
        ));
    }

    /// Where the predicate's SSE proof alone decides (no texture test), a
    /// residual it calls zero codes no level, over offsets and sizes at
    /// both counterexamples' quantizers, flat and under a chroma matrix.
    #[test]
    fn the_sse_proof_never_calls_a_coded_residual_zero() {
        for qindex in [114, 140] {
            for qm in [transform::FLAT_QM_LEVEL, 0] {
                let quantizer = quantizer(qindex, [transform::FLAT_QM_LEVEL, qm], None);
                for tx in [TxSize::Tx4, TxSize::Tx8, TxSize::Tx16, TxSize::Tx32] {
                    for offset in 0..6 {
                        let residual = vec![offset; tx.width() * tx.width()];
                        let zero = zero_without_transform(&quantizer, PlaneIndex::U, tx, &residual);
                        let coded = coded_levels(&quantizer, PlaneIndex::U, tx, &residual);
                        assert!(!zero || coded == 0, "q{qindex} qm{qm} {tx:?} +{offset}");
                    }
                }
            }
        }
    }
}
