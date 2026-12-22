//! H.266 §8.7 DCT-II quantization and reconstruction through shared DSP.
//!
//! Normative arithmetic checked against `VVenC` Quant
//! (BSD-3-Clause-Clear; see `THIRD_PARTY.md`). Codec control is safe Rust; arithmetic uses shared DSP dispatch.
use crate::{chroma_qp::ChromaQpTable, headers::MAX_QP};
use nc_common::detmath::DetMath;
use nc_common::{Picture, PlaneIndex, PlaneView, PlaneViewMut, Source};
use nc_dsp::{BlockSize, HevcForwardMode, HevcForwardStaging, VvcQuantizer, VvcTransformKind};
use nc_encoder::CodedGroups;

/// Samples of the largest coded region (a 32x32 block's, a 64x64 one's).
const MAX_SAMPLES: usize = crate::transform_tree::MAX_TB_SAMPLES;
/// The side of a 64-point transform block (`nc_dsp::Dsp::vvc_forward64`).
const LARGE_SIDE: usize = 64;

/// HM's intra rounding offset, in 1/512 of a step (the default of
/// `vvc.intra_rounding`, as HEVC's `hevc.intra_rounding`).
pub(crate) const INTRA_ROUNDING_512THS: f32 = 171.;
/// Inter rounding offset (the default of `vvc.inter_rounding` and
/// `vvc.chroma_inter_rounding`): HEVC's 128, which keeps the small texture
/// coefficients a wider dead zone (HM 85) drops.
pub(crate) const INTER_ROUNDING_512THS: f32 = 128.;
/// Rounding units per quantiser step ([`Quant::rounding_512ths`]).
const ROUNDING_UNITS_PER_STEP: f32 = 512.;

/// One block's forward quantiser: the plane's QP and the encoder's rounding
/// offset (1/512 of a step; 256 rounds to nearest, smaller widens the dead
/// zone). Rounding is an encoder choice; the decoder only sees `qp`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Quant {
    pub(crate) qp: u32,
    pub(crate) rounding_512ths: i32,
    /// The residual-SAD zero bound's multiple of the largest zero
    /// coefficient, in percent: 100 is exact (only blocks proven to quantise
    /// to zero skip the transform); more also drops near-zero residuals.
    pub(crate) zero_bound_percent: u32,
    /// The texture zero test's AC energy allowance in percent of the squared
    /// zero limit ([`texture_quantises_to_zero`]; 0: off).
    pub(crate) zero_texture_percent: u32,
    /// [`shave_isolated_ones`]' minimum scan gap (0: never shave).
    pub(crate) shave_gap: usize,
    /// The 16- and 32-point forward DCT ([`EXACT_FORWARD`] or, with the
    /// trellis, [`HevcForwardMode::EXACT`]; or HEVC's staged rows:
    /// `vvc.fast_forward`).
    pub(crate) forward: HevcForwardMode,
    /// The block's primary transform (`mts.rs`): DCT-II unless MTS.
    pub(crate) transform: crate::mts::Selection,
    /// The luma secondary transform (`lfnst.rs`), after a DCT-II.
    pub(crate) secondary: Option<nc_dsp::VvcLfnst>,
    /// A chroma block of an LFNST CU in a single tree: its coefficients
    /// past the coded positions are zero before the levels are chosen
    /// (`lfnst::zero_out`), so the choice (sign hiding's parity, dependent
    /// quantisation's states) sees the levels the CU codes.
    pub(crate) lfnst_zero_out: bool,
    /// With `vvc.dep_quant_decide`, the channel and λ with which the
    /// decisions' blocks (no explicit [`LevelSearch`]) choose their levels
    /// by dependent quantisation's search, reconstructed as such: the
    /// decisions then weigh what the coded blocks will be.
    pub(crate) decide_dependent: Option<(usize, f32)>,
    /// The smallest level kept ([`nc_encoder::planned_min_level`]): 1
    /// normally; on a picture planned past QP 63 (`FramePlan::lambda_scale`)
    /// the smallest level a quantiser at the planned step would keep.
    pub(crate) planned_min_level: i32,
}

impl Quant {
    /// The inverse of the levels this quantiser chooses without an explicit
    /// [`LevelSearch`]: plain, or dependent ([`Quant::decide_dependent`]).
    pub(crate) fn scaling(self) -> Scaling {
        Scaling {
            qp: self.qp,
            dependent: self.decide_dependent.is_some(),
            transform: self.transform,
            secondary: self.secondary,
        }
    }
}

/// The default forward without the trellis: HEVC's exact passes, the
/// column pass skipping groups of eight horizontal frequencies whose
/// coefficients the bound proves quantise to zero (it writes zeros there).
/// The levels are those of the exact transform, and so is every
/// coefficient [`hide_signs`] reads: it only visits 4x4 groups holding a
/// nonzero level, which never lie in a skipped group. The trellis may raise
/// a zero level, so it keeps [`HevcForwardMode::EXACT`]. Crowd P frame
/// (x86 callgrind): 32-point forward 10.7M -> 9.1M, 16-point 5.2M -> 4.8M,
/// P -1.4%, key -1.6%; streams byte-identical.
pub(crate) const EXACT_FORWARD: HevcForwardMode = HevcForwardMode {
    staging: HevcForwardStaging::Exact,
    zero_columns: true,
    low_frequencies: false,
};

/// The staged forward of `vvc.fast_forward` 1: HEVC Default's
/// (`hevc.fast_forward16` / `hevc.fast_forward32` 1, exact columns that skip
/// proven-zero column groups).
pub(crate) const FAST_FORWARD: HevcForwardMode = HevcForwardMode {
    staging: HevcForwardStaging::Rows,
    zero_columns: true,
    low_frequencies: false,
};

/// [`Quant::zero_bound_percent`] of an exact bound.
pub(crate) const EXACT_ZERO_BOUND_PERCENT: u32 = 100;
/// The registered default of `vvc.pre_transform_zero_scale`: exact. VVC
/// Default sets HEVC Default's 2 (`DEFAULT_PARAMS`, screened in a bundle;
/// Jetson -2.5 / -2.1 / -1.9% cycles alone, x86 -1.2%).
pub(crate) const PRE_TRANSFORM_ZERO_SCALE: f32 = 1.;

/// The picture's forward quantisers by plane and prediction type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Quantizers {
    /// Luma (slice) and chroma QP.
    pub(crate) qp: [u32; 2],
    /// Intra rounding (every plane).
    pub(crate) intra_rounding: i32,
    /// Inter rounding: luma, chroma.
    pub(crate) inter_rounding: [i32; 2],
    /// Inter blocks' [`Quant::zero_bound_percent`] (intra stays exact).
    pub(crate) inter_zero_bound_percent: u32,
    /// Inter blocks' [`Quant::zero_texture_percent`] (intra never skips).
    pub(crate) inter_zero_texture_percent: u32,
    /// [`Quant::shave_gap`] of every block.
    pub(crate) shave_gap: usize,
    /// [`Quant::forward`] of every block.
    pub(crate) forward: HevcForwardMode,
    /// [`Quant::transform`] of intra luma blocks that are not sub-partitions:
    /// implicit MTS when the SPS enables MTS but not explicitly for intra.
    pub(crate) intra_luma: crate::mts::Selection,
    /// [`Quant::decide_dependent`]'s λ by channel (luma, chroma).
    pub(crate) decide_dependent: Option<[f32; 2]>,
    /// The planned step over the coded one: √`FramePlan::lambda_scale`, 1
    /// unless the picture is planned past QP 63.
    pub(crate) headroom_step: f32,
    /// The luma QP's [`ChromaLambdaScales`] entry.
    pub(crate) chroma_lambda_scale: f32,
}

/// (`step_C` / `step_Y`)² at every luma QP of a chroma QP table: the
/// quantisers are assembled several times per CU, the powers once per
/// encoder, or once per picture under a chroma policy that follows the
/// error ratio. The squared step doubles every 3 QP (§8.7.3).
#[derive(Debug)]
pub(crate) struct ChromaLambdaScales([f32; MAX_QP as usize + 1]);

impl ChromaLambdaScales {
    /// The shares never exceed `cap` (`ChromaPolicy::lambda_share_cap`;
    /// infinite without the policy).
    pub(crate) fn new(chroma_qp: &ChromaQpTable, cap: f32) -> Self {
        Self(std::array::from_fn(|luma| {
            let chroma = chroma_qp.map(luma as u32);
            2f32.det_powf((chroma as f32 - luma as f32) / 3.).min(cap)
        }))
    }

    pub(crate) fn at(&self, luma_qp: u32) -> f32 {
        self.0[luma_qp as usize]
    }
}

impl Quantizers {
    /// λ for decisions that weigh chroma error against bits alone (chroma
    /// intra directions, chroma SAO): the luma `lambda` scaled by the chroma
    /// step's share, (`step_C` / `step_Y`)², as HM's chroma weight and the AV2
    /// backend's `chroma_rd_by_step`. λ follows the squared step; at the luma
    /// λ a finer chroma QP would buy detail that chroma's own decisions then
    /// trade away for bits.
    pub(crate) fn chroma_lambda(&self, lambda: f32) -> f32 {
        lambda * self.chroma_lambda_scale
    }

    /// The inter dead zones `[luma, chroma]`: the largest orthonormal-DCT
    /// coefficient, in residual sample units, that quantises to level 0.
    /// The core transform of a `2^log2` block scales orthonormal
    /// coefficients by `2^(15 − BitDepth − log2)` (H.266 §8.7.4.1, as HEVC),
    /// the same limit for every size up to integer rounding; taken at 8x8.
    pub(crate) fn inter_dead_zones(&self) -> [f32; 2] {
        const LOG2: u8 = 3;
        const GAIN_8X8: f32 = 16.0;
        [0, 1].map(|chroma| {
            let quantizer = VvcQuantizer::rect_with_rounding(
                self.qp[chroma] as u8,
                LOG2,
                LOG2,
                self.inter_rounding[chroma],
            );
            quantizer.largest_zero_coefficient() as f32 / GAIN_8X8
        })
    }

    pub(crate) fn plane(&self, plane: PlaneIndex, intra: bool) -> Quant {
        let chroma = usize::from(plane != PlaneIndex::Y);
        let rounding_512ths = if intra {
            self.intra_rounding
        } else {
            self.inter_rounding[chroma]
        };
        let keep = 1. - rounding_512ths as f32 / ROUNDING_UNITS_PER_STEP;
        Quant {
            qp: self.qp[chroma],
            rounding_512ths,
            // Past QP 63 an inter block is proven zero against the planned
            // step (as HEVC's pre-transform bound); intra stays exact.
            zero_bound_percent: if intra {
                EXACT_ZERO_BOUND_PERCENT
            } else {
                (self.inter_zero_bound_percent as f32 * self.headroom_step) as u32
            },
            zero_texture_percent: if intra {
                0
            } else {
                self.inter_zero_texture_percent
            },
            shave_gap: self.shave_gap,
            forward: self.forward,
            transform: if intra && chroma == 0 {
                self.intra_luma
            } else {
                crate::mts::Selection::Dct2
            },
            secondary: None,
            lfnst_zero_out: false,
            decide_dependent: self
                .decide_dependent
                .map(|lambdas| (chroma, lambdas[chroma])),
            planned_min_level: nc_encoder::planned_min_level(keep, self.headroom_step),
        }
    }
}

#[cfg(test)]
impl Quantizers {
    /// The default dead zones at `qp`, chroma at the luma QP.
    pub(crate) fn defaults(qp: u32) -> Self {
        Self {
            qp: [qp; 2],
            intra_rounding: INTRA_ROUNDING_512THS as i32,
            inter_rounding: [INTER_ROUNDING_512THS as i32; 2],
            inter_zero_bound_percent: EXACT_ZERO_BOUND_PERCENT,
            inter_zero_texture_percent: 0,
            shave_gap: 0,
            forward: EXACT_FORWARD,
            intra_luma: crate::mts::Selection::Dct2,
            decide_dependent: None,
            headroom_step: 1.,
            chroma_lambda_scale: 1.,
        }
    }
}

/// The encoder forward modes exist for the 16- and 32-point DCTs only.
const STAGED_MIN_SIDE: usize = 16;

/// Largest DCT-II basis magnitude (the 8-bit `transMatrix` entries are <= 90).
const MAX_BASIS: u64 = 90;

/// An upper bound on every coefficient magnitude of the forward DCT of a
/// residual of `2^log2_area` samples whose absolute values sum to `abs_sum`:
/// each pass sums at most `MAX_BASIS` times its input magnitudes and
/// rounds, then shifts by `log2(width) - 1` and `log2(height) + 6` (8-bit);
/// the rounding adds at most 4.
fn forward_bound(log2_area: u32, abs_sum: u64) -> u64 {
    ((MAX_BASIS * MAX_BASIS * abs_sum) >> (log2_area + 5)) + 4
}

/// A VVC forward quantizer depends on QP, rounding, and the area exponent
/// (H.266 §8.7.3). Its square/rectangular scale row is set by that exponent.
const MAX_FORWARD_LOG2_AREA: usize = 2 * LARGE_SIDE.ilog2() as usize;
const FORWARD_AREAS: usize = MAX_FORWARD_LOG2_AREA - MIN_FORWARD_LOG2_AREA + 1;
const MIN_FORWARD_LOG2_AREA: usize = 4;

#[derive(Clone, Copy)]
struct ForwardQuant {
    qp: u8,
    rounding: i32,
    quantizer: VvcQuantizer,
    zero_limit: u32,
}

/// Working memory of [`quantize`] sized for the largest transform block,
/// owned by its caller and reused: the residual, coefficients and levels are
/// fully overwritten for each block, so no call zeroes or allocates them
/// (zeroing them per call was 1.4% of a crowd P frame, x86 callgrind).
pub(crate) struct QuantScratch {
    forward: [Option<ForwardQuant>; FORWARD_AREAS],
    residual: [i16; MAX_SAMPLES],
    coefficients: [i16; MAX_SAMPLES],
    levels: [i32; MAX_SAMPLES],
    /// Dependent quantisation's search buffers.
    dependent: crate::dep_quant::Scratch,
    /// The coefficient contexts the decisions' dependent quantisation
    /// prices with ([`Quant::decide_dependent`]): the picture's initial ones.
    decision_contexts: Option<Box<crate::coeff_contexts::CoeffContexts>>,
}

impl Default for QuantScratch {
    fn default() -> Self {
        Self {
            forward: [None; FORWARD_AREAS],
            residual: [0; MAX_SAMPLES],
            coefficients: [0; MAX_SAMPLES],
            levels: [0; MAX_SAMPLES],
            dependent: crate::dep_quant::Scratch::default(),
            decision_contexts: None,
        }
    }
}

impl QuantScratch {
    /// Price the decisions' dependent quantisation with `contexts` (the
    /// picture's initial ones; `None` when the decisions do not use it).
    pub(crate) fn set_decision_contexts(
        &mut self,
        contexts: Option<&crate::coeff_contexts::CoeffContexts>,
    ) {
        self.decision_contexts = contexts.map(|c| Box::new(c.clone()));
        self.dependent.forget_rates();
    }

    /// Reuse the recent forward parameters of this area. Different AQ QPs
    /// and intra/inter rounding select their own exact arithmetic on misses.
    #[inline]
    fn forward_quant(&mut self, quant: Quant, width_log2: u8, height_log2: u8) -> ForwardQuant {
        let area = usize::from(width_log2 + height_log2);
        let slot = &mut self.forward[area - MIN_FORWARD_LOG2_AREA];
        let qp = quant.qp as u8;
        let rounding = quant.rounding_512ths;
        if let Some(cached) = *slot
            && cached.qp == qp
            && cached.rounding == rounding
        {
            return cached;
        }
        let quantizer = VvcQuantizer::rect_with_rounding(qp, width_log2, height_log2, rounding);
        let params = ForwardQuant {
            qp,
            rounding,
            quantizer,
            zero_limit: quantizer.largest_zero_coefficient(),
        };
        *slot = Some(params);
        params
    }
}

/// Temporary samples and coefficients are overwritten per block.
impl std::fmt::Debug for QuantScratch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuantScratch").finish_non_exhaustive()
    }
}

/// DCT-II uses the existing shared DSP implementation (same integer matrix and
/// pass scaling as HEVC for 8-bit square transforms). VVC QP extends to 63.
///
/// `search`, for the coded (winning) block only, re-chooses the levels by
/// rate and distortion: the trellis (before sign hiding), or dependent
/// quantisation's state search (instead of the plain quantiser).
///
/// Returns the levels in raster order (borrowed from `scratch`), or an empty
/// slice when every level is zero (most inter blocks at our rates). Square
/// blocks in the tests; the coders use [`quantize_rect`].
#[cfg(test)]
pub(crate) fn quantize<'a>(
    dsp: &nc_dsp::Dsp,
    source: &Source<'_>,
    plane: PlaneIndex,
    x: usize,
    y: usize,
    pred: &[u8],
    quant: Quant,
    search: Option<LevelSearch<'_>>,
    scratch: &'a mut QuantScratch,
) -> &'a [i32] {
    let side = pred.len().isqrt();
    quantize_rect(
        dsp,
        source,
        plane,
        (x, y, side),
        pred,
        quant,
        search,
        scratch,
    )
}

/// Quantise the residual of a block `width` samples wide (`pred.len() /
/// width` high) at `(x, y)`, its levels chosen by `search` when given: see
/// `quantize` (the tests' square form) for the transform and the levels.
pub(crate) fn quantize_rect<'a>(
    dsp: &nc_dsp::Dsp,
    source: &Source<'_>,
    plane: PlaneIndex,
    (x, y, width): (usize, usize, usize),
    pred: &[u8],
    quant: Quant,
    search: Option<LevelSearch<'_>>,
    scratch: &'a mut QuantScratch,
) -> &'a [i32] {
    let height = pred.len() / width;
    let source = source.plane(plane).block(x, y, width, height);
    let prediction = PlaneView::new(pred, width, width, height).unwrap();
    quantize_view(dsp, &source, &prediction, quant, search, scratch)
}

/// Quantize from plane views so a pricing trial can read a transform unit
/// directly out of the larger prediction.
pub(crate) fn quantize_view<'a>(
    dsp: &nc_dsp::Dsp,
    source: &PlaneView<'_>,
    prediction: &PlaneView<'_>,
    quant: Quant,
    search: Option<LevelSearch<'_>>,
    scratch: &'a mut QuantScratch,
) -> &'a [i32] {
    if quantize_into(dsp, source, prediction, quant, search, scratch) {
        let samples = crate::transform_tree::coded_samples(prediction.width(), prediction.height());
        &scratch.levels[..samples]
    } else {
        &[]
    }
}

/// The forward coefficients of the block `width` samples wide
/// (`pred.len() / width` high) at `(x, y)` by `quant.transform`, and their
/// plain dead-zone levels (no sign hiding, no shaving), borrowed from
/// `scratch`: the inputs of transform-domain estimates (`mts::choose`).
pub(crate) fn transform_levels<'a>(
    dsp: &nc_dsp::Dsp,
    source: &Source<'_>,
    (x, y, width): (usize, usize, usize),
    pred: &[u8],
    quant: Quant,
    scratch: &'a mut QuantScratch,
) -> (&'a [i16], &'a [i32]) {
    let height = pred.len() / width;
    let samples = width * height;
    let source = source.plane(PlaneIndex::Y).block(x, y, width, height);
    let prediction = PlaneView::new(pred, width, width, height).unwrap();
    let residual = &mut scratch.residual[..samples];
    let size = BlockSize::new(width, height).unwrap();
    dsp.residual(size, &source, &prediction, residual, width);
    let coefficients = &mut scratch.coefficients[..samples];
    forward_selected(
        dsp,
        quant.transform,
        (width, height),
        residual,
        coefficients,
    );
    let quantizer = VvcQuantizer::rect_with_rounding(
        quant.qp as u8,
        width.ilog2() as u8,
        height.ilog2() as u8,
        quant.rounding_512ths,
    );
    let levels = &mut scratch.levels[..samples];
    dsp.vvc_quantize_from(coefficients, &quantizer, levels);
    (&scratch.coefficients[..samples], &scratch.levels[..samples])
}

/// Trellis quantisation of one block: the search's buffers and its inputs.
pub(crate) struct Trellis<'a> {
    pub(crate) search: &'a mut crate::trellis::TrellisQuantizer,
    pub(crate) block: crate::trellis::BlockTrellis<'a>,
}

/// How the coded (winning) block's levels are chosen beyond the plain
/// dead-zone quantiser.
pub(crate) enum LevelSearch<'a> {
    /// The trellis, then sign hiding.
    Trellis(Trellis<'a>),
    /// Dependent quantisation's four-state search (`dep_quant.rs`): no
    /// sign hiding, no shaving.
    Dependent(crate::dep_quant::DepQuant<'a>),
    /// The shared rate-aware trimming (`nc_encoder::trim_levels`, luma at
    /// its λ), then sign hiding: the trellis's cheap substitute.
    RateTrim(&'a LevelTrim, f64),
}

/// The shared trimming rules with this codec's distortion scale.
#[derive(Debug)]
pub(crate) struct LevelTrim {
    pub(crate) rules: nc_encoder::RateTrim,
    /// The sample SSE of one squared quantisation step at each QP,
    /// tabulated once per encoder: every trimmed block reads it.
    step_sse: [f64; MAX_QP as usize + 1],
}

impl LevelTrim {
    pub(crate) fn new(rules: nc_encoder::RateTrim) -> Self {
        let unit = f64::from(crate::trellis::QSTEP_UNIT_QP);
        Self {
            rules,
            step_sse: std::array::from_fn(|qp| 2f64.det_powf((qp as f64 - unit) / 3.0)),
        }
    }
}

/// [`quantize_rect`] into `scratch.levels`; false when every level is zero.
fn quantize_into(
    dsp: &nc_dsp::Dsp,
    source: &PlaneView<'_>,
    prediction: &PlaneView<'_>,
    quant: Quant,
    search: Option<LevelSearch<'_>>,
    scratch: &mut QuantScratch,
) -> bool {
    let (width, height) = (prediction.width(), prediction.height());
    let (log2_w, log2_h) = (width.ilog2(), height.ilog2());
    let params = scratch.forward_quant(quant, log2_w as u8, log2_h as u8);
    let zero_limit = params.zero_limit;
    // Most inter blocks are proven zero from the residual's SAD alone, before
    // any residual or transform work (HEVC's `pre_transform_zero_limit`);
    // narrow intra sub-partitions have no SAD kernel. A 64x64 block's
    // (approximate, `forward_large`) coefficients are bounded likewise: its
    // 2x2 means sum to a quarter of the SAD, give or take their rounding,
    // and its 32-point forward shifts two bits less.
    if let Some(size) = BlockSize::new(width, height) {
        let sad = u64::from(dsp.sad(size, source, prediction));
        if forward_bound(log2_w + log2_h, sad) * 100
            <= u64::from(zero_limit) * u64::from(quant.zero_bound_percent)
        {
            return false;
        }
    }
    if quant.zero_texture_percent > 0
        && texture_quantises_to_zero(
            dsp,
            (source, prediction),
            zero_limit,
            quant.zero_texture_percent,
        )
    {
        return false;
    }
    let coded = if width == LARGE_SIDE {
        forward_large(dsp, (source, prediction), quant, zero_limit, scratch)
    } else {
        forward(dsp, (source, prediction), quant, zero_limit, scratch)
    };
    coded
        && choose_levels(
            dsp,
            quant,
            &params.quantizer,
            search,
            (width, height),
            scratch,
        )
}

/// Square sides the texture zero test takes: whole 8x8 sub-blocks, without
/// the 64-point transform's different coefficient scale.
const TEXTURE_TEST_SIDES: std::ops::RangeInclusive<usize> = 8..=32;
/// The 8-bit forward transform's gain over the orthonormal DCT is
/// `TRANSFORM_GAIN_NUMERATOR / sqrt(area)` (`2^(15 - 8 - log2 n)` for an
/// `n`-square block, §8.7.4.4 with the encoder's matching shifts).
const TRANSFORM_GAIN_NUMERATOR: f32 = 128.;
/// Percent per unit of a texture scale.
const PERCENT: f32 = 100.;

/// The block side from which a sub-block's texture allowance grows with the
/// block's area: an 8x8 sub-block's energy reaches an `n`-point coefficient
/// through at most `(16 / n)²` of its weight (the basis is at most `2 / n`
/// per sample over 64 samples), so above 16 the allowance grows by
/// `(n / 16)²` while the bound per sub-block stays the same.
const TEXTURE_GROWTH_SIDE: usize = 16;

/// Speed heuristic (`vvc.zero_residual_texture`): whether a square inter
/// block's residual is predicted to quantise to all-zero levels from its
/// energy alone ([`nc_encoder::residual_quantises_to_zero_scaled`], as AV2's
/// `av2.zero_test_texture_scale`): the DC, every 8x8 sub-block's
/// mean-removed energy (allowance grown with the block,
/// [`TEXTURE_GROWTH_SIDE`]) and the sub-block means' spread (the gradient)
/// against the orthonormal zero limit. It skips the forward transform,
/// quantisation and trellis of blocks the residual-SAD bound could not
/// settle; safe where each part's energy is below its limit, as no
/// coefficient then gathers a level from one part (energy spread over
/// parts may still add up: a heuristic). Win rate at scale 1 (chart clips,
/// 60 f, CBR 600, P pictures; docs/handoff/vvc.md "vvc-default-prune"): of
/// the 32x32 luma blocks past the SAD bound (77% code nothing) it flags
/// 46%, saving 22% of the full transforms, and zeroes 0.5% of the coded
/// ones; 16x16 luma 8% (0.3% wrong); 16x16 chroma 47% (3%, single ±1
/// levels). VVC Default, Jetson cycles (chart clips, 150 f, CBR 600) /
/// L1 J (2026-11-14 draw, 24 clips): 0.5 0.0% / 0.00%, 1 -2.4% / -0.15%
/// [-0.33, +0.10], 1.25 -4.1% / +0.06% [-0.10, +0.34], 1.5 -4.7% / +0.54%
/// [+0.16, +0.77].
fn texture_quantises_to_zero(
    dsp: &nc_dsp::Dsp,
    (source, prediction): (&PlaneView<'_>, &PlaneView<'_>),
    zero_limit: u32,
    percent: u32,
) -> bool {
    let side = prediction.width();
    if side != prediction.height() || !TEXTURE_TEST_SIDES.contains(&side) {
        return false;
    }
    let gain = TRANSFORM_GAIN_NUMERATOR / side as f32;
    let limit = zero_limit as f32 / gain;
    let limits = nc_encoder::ZeroLimits {
        dc: limit,
        ac: limit,
    };
    let scale = percent as f32 / PERCENT;
    let growth = (side as f32 / TEXTURE_GROWTH_SIDE as f32)
        .max(1.)
        .det_powi(2);
    let scales = nc_encoder::TextureScales {
        sub_block: scale * growth,
        gradient: scale,
    };
    nc_encoder::residual_quantises_to_zero_scaled(dsp, side, source, prediction, limits, scales)
}

/// The encoder's forward 64-point DCT-II (`nc_dsp::Dsp::vvc_forward64`, an
/// approximation: it steers the levels, the reconstruction is exact) of the
/// 64x64 block into `scratch.coefficients` (its 32x32 coded region); false
/// when every coefficient provably quantises to zero. Only the DCT-II has
/// 64 points (§8.7.4.1: implicit MTS keeps it from 32; `mts_idx` needs
/// sides up to 32).
fn forward_large(
    dsp: &nc_dsp::Dsp,
    (source, prediction): (&PlaneView<'_>, &PlaneView<'_>),
    quant: Quant,
    zero_limit: u32,
    scratch: &mut QuantScratch,
) -> bool {
    debug_assert_eq!(
        quant.transform.kinds((LARGE_SIDE, LARGE_SIDE)),
        [VvcTransformKind::Dct2; 2]
    );
    dsp.vvc_forward64(
        source,
        prediction,
        zero_limit,
        quant.forward,
        &mut scratch.coefficients,
    )
}

/// The forward transform of a block of up to 32x32 (or a narrow intra
/// sub-partition) into `scratch.coefficients`; false when every
/// coefficient provably quantises to zero.
fn forward(
    dsp: &nc_dsp::Dsp,
    (source, prediction): (&PlaneView<'_>, &PlaneView<'_>),
    quant: Quant,
    zero_limit: u32,
    scratch: &mut QuantScratch,
) -> bool {
    let (width, height) = (prediction.width(), prediction.height());
    let square = width == height;
    let samples = width * height;
    let residual = &mut scratch.residual[..samples];
    if let Some(size) = BlockSize::new(width, height) {
        dsp.residual(size, source, prediction, residual, width);
    } else {
        narrow_residual(source, prediction, residual);
    }
    let side = width;
    // Square blocks only (narrow intra sub-partitions have no HEVC size).
    let tx = || nc_dsp::HevcTransform::dct(side.ilog2() as u8).unwrap();
    // Exact: when every coefficient provably quantises to zero the forward
    // transform stops after its first pass and the levels stay zero.
    let coefficients = &mut scratch.coefficients[..samples];
    if quant.lfnst_zero_out {
        forward_selected(
            dsp,
            crate::mts::Selection::Dct2,
            (width, height),
            residual,
            coefficients,
        );
        crate::lfnst::zero_out(coefficients, (width, height));
        true
    } else if let Some(lfnst) = quant.secondary {
        forward_selected(
            dsp,
            crate::mts::Selection::Dct2,
            (width, height),
            residual,
            coefficients,
        );
        dsp.vvc_forward_lfnst((width, height), lfnst, coefficients);
        true
    } else if quant.transform != crate::mts::Selection::Dct2 {
        forward_selected(
            dsp,
            quant.transform,
            (width, height),
            residual,
            coefficients,
        );
        true
    } else if !square {
        dsp.vvc_forward_dct(width, height, residual, coefficients);
        true
    } else if side >= STAGED_MIN_SIDE && quant.forward != HevcForwardMode::EXACT {
        dsp.hevc_forward_staged_unless_zero(
            tx(),
            residual,
            side,
            zero_limit,
            quant.forward,
            coefficients,
        )
    } else {
        dsp.hevc_forward_unless_zero(tx(), residual, side, zero_limit, coefficients)
    }
}

/// The levels of the coefficients in `scratch` of a transform block of
/// `sides` (their coded region, `transform_tree::coded_samples`) into
/// `scratch.levels`, chosen by `search` when given; false when every level
/// is zero.
fn choose_levels(
    dsp: &nc_dsp::Dsp,
    quant: Quant,
    quantizer: &VvcQuantizer,
    search: Option<LevelSearch<'_>>,
    sides: (usize, usize),
    scratch: &mut QuantScratch,
) -> bool {
    let size = (
        sides.0.min(crate::transform_tree::MAX_CODED_SIDE),
        sides.1.min(crate::transform_tree::MAX_CODED_SIDE),
    );
    let samples = size.0 * size.1;
    let coefficients = &scratch.coefficients[..samples];
    let levels = &mut scratch.levels[..samples];
    let decision = match (&search, quant.decide_dependent) {
        (Some(LevelSearch::Dependent(search)), _) => Some(*search),
        (None, Some((ch, lambda))) => {
            scratch
                .decision_contexts
                .as_deref()
                .map(|contexts| crate::dep_quant::DepQuant {
                    contexts,
                    ch,
                    lambda,
                    fixed_contexts: true,
                })
        }
        _ => None,
    };
    if let Some(search) = decision {
        // Speed heuristic: a block the plain dead-zone quantiser zeroes is
        // left uncoded without the search. The search could keep a level
        // there only where a coefficient lies between the dead zone and
        // half of dependent quantisation's coarser step, which rarely pays
        // its last position and flags; it skips the search of most P-frame
        // blocks.
        if planned_levels(dsp, coefficients, quantizer, quant, levels) == 0 {
            return false;
        }
        let nearest =
            VvcQuantizer::rect(quant.qp as u8, sides.0.ilog2() as u8, sides.1.ilog2() as u8);
        let scratch = &mut scratch.dependent;
        return crate::dep_quant::quantize(
            dsp,
            &search,
            coefficients,
            &nearest,
            quant.qp,
            levels,
            sides,
            scratch,
        );
    }
    let mut coded = match planned_levels(dsp, coefficients, quantizer, quant, levels) {
        0 => return false,
        // As in HEVC, the quantizer already counted all nonzero levels.
        1 if levels[0] != 0 => CodedGroups::FIRST,
        _ => coded_groups(levels, size),
    };
    if quant.shave_gap > 0 && !shave_isolated_ones(levels, size, coded, quant.shave_gap) {
        return false;
    }
    if let Some(LevelSearch::Trellis(Trellis { search, block })) = search {
        let Some(last) = previous_nonzero(levels, size, coded, samples) else {
            return false;
        };
        let Some(chosen) = search.quantize(
            block,
            coefficients,
            quantizer,
            quant.qp,
            levels,
            sides,
            last,
        ) else {
            return false;
        };
        coded = chosen;
    } else if let Some(LevelSearch::RateTrim(trim, lambda)) = search {
        let Some(last) = previous_nonzero(levels, size, coded, samples) else {
            return false;
        };
        let positions = crate::scan::rect_positions(size.0, size.1);
        let step_sse = trim.step_sse[quant.qp as usize];
        let eob = nc_encoder::trim_levels(
            &trim.rules,
            levels,
            positions,
            last + 1,
            lambda,
            |p, magnitude| {
                nc_encoder::level_removal_sse(
                    quantizer.magnitude_in_steps(coefficients[p]),
                    magnitude,
                    step_sse,
                )
            },
        );
        if eob == 0 {
            return false;
        }
        coded = coded_groups(levels, size);
    }
    hide_signs(coefficients, levels, size, coded, quantizer);
    true
}

/// The plain dead-zone quantiser's levels of `coefficients`, thinned to
/// those a quantiser at the planned step would keep (past QP 63,
/// [`Quant::planned_min_level`]; `nc_encoder::planned_dead_zone`) before
/// any later stage (shaving, trellis, sign hiding) reads them; returns how
/// many are non-zero.
fn planned_levels(
    dsp: &nc_dsp::Dsp,
    coefficients: &[i16],
    quantizer: &VvcQuantizer,
    quant: Quant,
    levels: &mut [i32],
) -> usize {
    let nonzero = dsp.vvc_quantize_from(coefficients, quantizer, levels);
    if quant.planned_min_level > 1 && nonzero > 0 {
        nc_encoder::apply_planned_dead_zone(levels, quant.planned_min_level)
    } else {
        nonzero as usize
    }
}

/// The residual of the one- or two-sample-wide luma blocks of intra
/// sub-partitions, which the dispatched kernels do not take (a few small
/// blocks per such CU).
#[inline(never)]
fn narrow_residual(source: &PlaneView<'_>, prediction: &PlaneView<'_>, residual: &mut [i16]) {
    let width = prediction.width();
    for (y, out) in residual.chunks_exact_mut(width).enumerate() {
        for ((out, &s), &p) in out.iter_mut().zip(source.row(y)).zip(prediction.row(y)) {
            *out = i16::from(s) - i16::from(p);
        }
    }
}

/// The forward transform of a block by `selection` (one resolving to a
/// square DCT-II, as implicit MTS on 32x32, takes the exact HEVC forward).
/// Out of line: the DCT-II blocks' path through [`quantize_into`] stays as
/// it was without MTS.
#[inline(never)]
fn forward_selected(
    dsp: &nc_dsp::Dsp,
    selection: crate::mts::Selection,
    size: (usize, usize),
    residual: &[i16],
    coefficients: &mut [i16],
) {
    let kinds = selection.kinds(size);
    if kinds == [VvcTransformKind::Dct2; 2] && size.0 == size.1 {
        let tx = nc_dsp::HevcTransform::dct(size.0.ilog2() as u8).unwrap();
        dsp.hevc_forward(tx, residual, size.0, coefficients);
    } else if size.0.min(size.1) < MIN_KERNEL_SIDE {
        // Intra sub-partitions 1 or 2 wide: DCT-II only (`isp::supported`).
        debug_assert_eq!(kinds, [VvcTransformKind::Dct2; 2]);
        dsp.vvc_forward_dct(size.0, size.1, residual, coefficients);
    } else {
        dsp.vvc_forward_primary(size, kinds, residual, coefficients);
    }
}

/// λ in squared quantiser steps: the HM λ, 0.57 · 2^((QP − 12) / 3), over
/// the squared step 2^((QP − 4) / 3) (§8.7.3), the same at every QP.
const LAMBDA_PER_SQUARED_STEP: f64 = 0.57 / 6.349_604_207_872_798; // 2^(8/3)
/// Approximate bins a one-step level change adds: a new ±1 pays its
/// significance, greater-than-one and sign bins; a larger level about one
/// more greater-than / remainder bin.
const NEW_LEVEL_BITS: f64 = 4.0;
const LARGER_LEVEL_BITS: f64 = 1.0;

/// Give every coefficient group that hides a sign (§7.3.11.11, more than
/// `SIGN_HIDING_THRESHOLD` scan positions between its first and last
/// nonzero level) the parity the decoder infers the sign from: the group's
/// level sum is odd exactly when its first (lowest scan position) level is
/// negative. Where it is not, the one-step change of a level inside the
/// span that adds the least squared error plus λ times its approximate
/// bins is made (HM's sign bit hiding adjustment, which also prices the
/// change's rate), never zeroing the
/// span's first or last level (that would move the span). `coefficients`
/// are the transform coefficients before quantisation, raster order.
pub(crate) fn hide_signs(
    coefficients: &[i16],
    levels: &mut [i32],
    (width, height): (usize, usize),
    coded: CodedGroups,
    quantizer: &VvcQuantizer,
) {
    use crate::{coeff::SIGN_HIDING_THRESHOLD, scan::GROUP_SIZE};
    let spans = crate::scan::rect_positions(width, height)
        .as_chunks::<GROUP_SIZE>()
        .0;
    for span in coded.iter().map(|index| &spans[index]) {
        let nonzero = |n: &usize| levels[span[*n]] != 0;
        let (Some(first), Some(last)) = (
            (0..GROUP_SIZE).find(nonzero),
            (0..GROUP_SIZE).rfind(nonzero),
        ) else {
            continue;
        };
        if last - first <= SIGN_HIDING_THRESHOLD {
            continue;
        }
        let sum: u32 = span.iter().map(|&p| levels[p].unsigned_abs()).sum();
        if (sum % 2 == 1) == (levels[span[first]] < 0) {
            continue;
        }
        // (added squared error in steps², position, change of magnitude)
        let mut best: Option<(f64, usize, i32)> = None;
        for (n, &p) in span.iter().enumerate().take(last + 1).skip(first) {
            let magnitude = levels[p].unsigned_abs();
            let level = f64::from(magnitude);
            let value = quantizer.magnitude_in_steps(coefficients[p]);
            let mut consider = |cost: f64, delta: i32| {
                if best.is_none_or(|(c, _, _)| cost < c) {
                    best = Some((cost, p, delta));
                }
            };
            let bits = if magnitude == 0 {
                NEW_LEVEL_BITS
            } else {
                LARGER_LEVEL_BITS
            };
            consider(
                2.0 * (level - value) + 1.0 + LAMBDA_PER_SQUARED_STEP * bits,
                1,
            );
            if magnitude > 1 || (magnitude == 1 && n != first && n != last) {
                let bits = if magnitude == 1 {
                    NEW_LEVEL_BITS
                } else {
                    LARGER_LEVEL_BITS
                };
                consider(
                    2.0 * (value - level) + 1.0 - LAMBDA_PER_SQUARED_STEP * bits,
                    -1,
                );
            }
        }
        let (_, p, delta) = best.expect("the span has at least one level");
        let magnitude = levels[p].unsigned_abs() as i32 + delta;
        // A new level takes its coefficient's sign (positive for zero).
        let negative = if levels[p] != 0 {
            levels[p] < 0
        } else {
            coefficients[p] < 0
        };
        levels[p] = if negative { -magnitude } else { magnitude };
    }
}

/// Drop trailing ±1 levels that stand at least `min_gap` scan positions
/// after the previous nonzero level, from the end of the block backwards
/// (SVT-AV1's `shave_coeff`, as HEVC's `hevc.shave_gap`: an isolated
/// high-frequency ±1 pays its last-position and significance bins for
/// almost no distortion; it is mostly noise). The block's first nonzero
/// level is always kept. `levels` are raster order, scanned in the §9.3
/// grouped diagonal order the syntax codes. Returns whether any level
/// remains.
pub(crate) fn shave_isolated_ones(
    levels: &mut [i32],
    size: (usize, usize),
    coded: CodedGroups,
    min_gap: usize,
) -> bool {
    let positions = crate::scan::rect_positions(size.0, size.1);
    nc_encoder::shave_isolated_ones(levels, positions, min_gap, |levels, end| {
        previous_nonzero(levels, size, coded, end)
    }) != 0
}

/// The side of a coefficient group of a block at least 4 a side, and the
/// widest coded block.
const GROUP_SIDE: usize = 4;
const MAX_SIDE: usize = 32;

/// The coefficient groups ([`CodedGroups`]) that may hold a nonzero level
/// of the raster `levels` of a `width` x `height` block. Built once per
/// block from each group's contiguous raster rows, which is much cheaper
/// than walking scan positions; a set bit may go stale when a level is
/// zeroed (walks then simply find nothing).
pub(crate) fn coded_groups(levels: &[i32], (width, height): (usize, usize)) -> CodedGroups {
    if width < GROUP_SIDE || height < GROUP_SIDE {
        return coded_groups_narrow(levels, (width, height));
    }
    let columns = width / GROUP_SIDE;
    // Each band of four rows ORs its rows together (contiguous, so it
    // vectorises, with no early exit to defeat that), then each group of
    // the band tests its four columns; the raster group bits are then put
    // in coding order.
    let mut raster = 0u64;
    for (band, rows) in levels[..width * height]
        .chunks_exact(GROUP_SIDE * width)
        .enumerate()
    {
        let mut any = [0i32; MAX_SIDE];
        for row in rows.chunks_exact(width) {
            for (any, &level) in any.iter_mut().zip(row) {
                *any |= level;
            }
        }
        for (column, group) in any[..width].as_chunks::<GROUP_SIDE>().0.iter().enumerate() {
            let coded = group.iter().fold(0, |a, &v| a | v) != 0;
            raster |= u64::from(coded) << (band * columns + column);
        }
    }
    let mask = crate::scan::rect_groups(width, height)
        .iter()
        .enumerate()
        .fold(0, |mask, (index, &group)| {
            mask | (raster >> group & 1) << index
        });
    CodedGroups::from_scan_mask(mask)
}

/// [`coded_groups`] for the one- or two-sample-wide blocks of intra
/// sub-partitions, from the scan (few and small).
fn coded_groups_narrow(levels: &[i32], (width, height): (usize, usize)) -> CodedGroups {
    let positions = crate::scan::rect_positions(width, height);
    let mask = positions
        .as_chunks::<{ crate::scan::GROUP_SIZE }>()
        .0
        .iter()
        .enumerate()
        .fold(0, |mask, (index, group)| {
            mask | u64::from(group.iter().any(|&p| levels[p] != 0)) << index
        });
    CodedGroups::from_scan_mask(mask)
}

/// The highest scan index below `end` whose level is nonzero; groups not in
/// `coded` are skipped whole.
fn previous_nonzero(
    levels: &[i32],
    (width, height): (usize, usize),
    coded: CodedGroups,
    end: usize,
) -> Option<usize> {
    use crate::scan::GROUP_SIZE;
    let positions = crate::scan::rect_positions(width, height);
    let mut end = end;
    while let Some(index) = coded.last_below(end.div_ceil(GROUP_SIZE)) {
        let start = index * GROUP_SIZE;
        let stop = end.min(start + GROUP_SIZE);
        if let Some(i) = (start..stop).rev().find(|&i| levels[positions[i]] != 0) {
            return Some(i);
        }
        end = start;
    }
    None
}

/// The inverse quantiser of a picture's coded levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scaling {
    pub qp: u32,
    /// `sh_dep_quant_used_flag`: levels pass through the quantiser state
    /// machine (§8.7.3), see [`add_dependent`].
    pub dependent: bool,
    /// The luma primary transform rule (`mts.rs`; chroma: DCT-II).
    pub transform: crate::mts::Selection,
    /// The luma secondary transform (`lfnst.rs`).
    pub secondary: Option<nc_dsp::VvcLfnst>,
}

/// Store the reconstruction of the block `width` samples wide
/// (`pred.len() / width` high) at `(x, y)`: `pred` plus the inverse
/// transform of `levels`.
pub(crate) fn store(
    dsp: &nc_dsp::Dsp,
    picture: &mut Picture,
    plane: PlaneIndex,
    (x, y, width): (usize, usize, usize),
    pred: &[u8],
    levels: &[i32],
    scaling: Scaling,
) {
    let height = pred.len() / width;
    let mut view = picture
        .plane_mut(plane)
        .region_mut(x as isize, y as isize, width, height)
        .unwrap();
    // The shared block-copy rows (one checked rectangle; the per-row
    // `memcpy` calls this replaced were 1.3% of a Jetson Default encode).
    let stride = view.stride();
    dsp.block_copies()
        .copy_rect(pred, width, view.data_mut(), stride, (width, height), false);
    add(dsp, &mut view, levels, scaling);
}

/// [`add`] of a luma block with a secondary transform (`lfnst.rs`, at most
/// 32x32): the inverse LFNST, then the DCT-II. Out of line, as
/// [`forward_selected`].
#[inline(never)]
fn add_secondary(
    dsp: &nc_dsp::Dsp,
    prediction: &mut PlaneViewMut<'_>,
    levels: &[i32],
    scaling: Scaling,
    lfnst: nc_dsp::VvcLfnst,
) {
    if levels.iter().all(|&level| level == 0) {
        return;
    }
    let (width, height) = (prediction.width(), prediction.height());
    let samples = width * height;
    let indices;
    let levels = if scaling.dependent {
        indices = dependent_indices::<MAX_SAMPLES>(levels, (width, height));
        &indices[..samples]
    } else {
        levels
    };
    let mut residual = [0; MAX_SAMPLES];
    dsp.vvc_inverse_lfnst(
        (width, height),
        lfnst,
        levels,
        scaling.qp as u8,
        scaling.dependent,
        &mut residual[..samples],
    );
    let size = BlockSize::new(width, height).expect("LFNST blocks are at least 4x4");
    dsp.add_residual(size, prediction, &residual[..samples], width);
}

/// [`add`] of a block of other kinds (MTS): its levels, or their
/// dependent reconstruction indices. Out of line, as [`forward_selected`].
#[inline(never)]
fn add_primary(
    dsp: &nc_dsp::Dsp,
    prediction: &mut PlaneViewMut<'_>,
    levels: &[i32],
    scaling: Scaling,
    kinds: [VvcTransformKind; 2],
) {
    if levels.iter().all(|&level| level == 0) {
        return;
    }
    add_rect_scaled(
        dsp,
        prediction,
        levels,
        scaling.qp,
        scaling.dependent,
        kinds,
    );
}

/// [`add`] of dependently quantised DCT-II `levels` (§8.7.3): each level `k`
/// reconstructs at index 2k in quantiser states 0 and 1 and 2k − sgn(k)
/// in states 2 and 3 (states from 0 at the last level, along the reverse
/// scan, `coeff::next_state`), scaled at QP + 1 with one more shift.
fn add_dependent(dsp: &nc_dsp::Dsp, prediction: &mut PlaneViewMut<'_>, levels: &[i32], qp: u32) {
    if levels.iter().all(|&level| level == 0) {
        return;
    }
    let (width, height) = (prediction.width(), prediction.height());
    if width != height {
        add_rect_scaled(
            dsp,
            prediction,
            levels,
            qp,
            true,
            [VvcTransformKind::Dct2; 2],
        );
        return;
    }
    let log2 = width.ilog2() as u8;
    let quantizer = VvcQuantizer::rect_dependent(qp as u8, log2, log2);
    let dependent = Some((width, height));
    match levels.len() {
        16 => add_sized::<16>(dsp, prediction, levels, &quantizer, dependent),
        64 => add_sized::<64>(dsp, prediction, levels, &quantizer, dependent),
        256 => add_sized::<256>(dsp, prediction, levels, &quantizer, dependent),
        MAX_SAMPLES => add_sized::<MAX_SAMPLES>(dsp, prediction, levels, &quantizer, dependent),
        other => unreachable!("{other} levels: not a VVC transform block"),
    }
}

/// The reconstruction indices of dependently quantised `levels` of a
/// `width` x `height` block (raster order, at most `N` samples), as
/// [`add_dependent`] scales. Sized to the block: zeroing the largest
/// block's indices for every 4x4 block cost more than its transform.
fn dependent_indices<const N: usize>(levels: &[i32], (width, height): (usize, usize)) -> [i32; N] {
    let scan = crate::scan::rect_positions(width, height);
    let mut indices = [0; N];
    let Some(last) = scan.iter().rposition(|&p| levels[p] != 0) else {
        return indices;
    };
    let mut state = 0;
    for &p in scan[..=last].iter().rev() {
        let k = levels[p];
        indices[p] = 2 * k - k.signum() * i32::from(state > 1);
        state = crate::coeff::next_state(state, k.unsigned_abs());
    }
    indices
}

/// Add the inverse transform of `levels` (scaled by `scaling`) to the
/// predicted block `prediction`.
pub(crate) fn add(
    dsp: &nc_dsp::Dsp,
    prediction: &mut PlaneViewMut<'_>,
    levels: &[i32],
    scaling: Scaling,
) {
    if let Some(lfnst) = scaling.secondary {
        add_secondary(dsp, prediction, levels, scaling, lfnst);
    } else if prediction.width() == LARGE_SIDE {
        add_large(dsp, prediction, levels, scaling);
    } else if scaling.transform != crate::mts::Selection::Dct2 {
        let kinds = scaling
            .transform
            .kinds((prediction.width(), prediction.height()));
        add_primary(dsp, prediction, levels, scaling, kinds);
    } else if scaling.dependent {
        add_dependent(dsp, prediction, levels, scaling.qp);
    } else {
        add_plain(dsp, prediction, levels, scaling.qp);
    }
}

/// [`add`] of a 64x64 block (a DCT-II: [`forward_large`]) from the levels
/// of its 32x32 coded region. Out of line, as [`forward_selected`].
#[inline(never)]
fn add_large(
    dsp: &nc_dsp::Dsp,
    prediction: &mut PlaneViewMut<'_>,
    levels: &[i32],
    scaling: Scaling,
) {
    const AREA: usize = LARGE_SIDE * LARGE_SIDE;
    if levels.iter().all(|&level| level == 0) {
        return;
    }
    let coded = crate::transform_tree::MAX_CODED_SIDE;
    let indices;
    let levels = if scaling.dependent {
        indices = dependent_indices::<MAX_SAMPLES>(levels, (coded, coded));
        &indices[..]
    } else {
        levels
    };
    let mut residual = [0; AREA];
    dsp.vvc_inverse_dct64(levels, scaling.qp as u8, scaling.dependent, &mut residual);
    dsp.add_residual(
        BlockSize::new(LARGE_SIDE, LARGE_SIDE).unwrap(),
        prediction,
        &residual,
        LARGE_SIDE,
    );
}

/// [`add`] of the DCT-II blocks' plain levels through the shared
/// residual-add kernel.
fn add_plain(dsp: &nc_dsp::Dsp, prediction: &mut PlaneViewMut<'_>, levels: &[i32], qp: u32) {
    if levels.iter().all(|&level| level == 0) {
        return; // no residual: the reconstruction is the prediction
    }
    if prediction.width() != prediction.height() {
        add_rect_scaled(
            dsp,
            prediction,
            levels,
            qp,
            false,
            [VvcTransformKind::Dct2; 2],
        );
        return;
    }
    // Scratch sized to the block: zeroing a 32x32 buffer for every 8x8
    // block cost more than the inverse transform itself.
    let side = prediction.width().ilog2() as u8;
    let quantizer = VvcQuantizer::new(qp as u8, side);
    match levels.len() {
        16 => add_sized::<16>(dsp, prediction, levels, &quantizer, None),
        64 => add_sized::<64>(dsp, prediction, levels, &quantizer, None),
        256 => add_sized::<256>(dsp, prediction, levels, &quantizer, None),
        MAX_SAMPLES => add_sized::<MAX_SAMPLES>(dsp, prediction, levels, &quantizer, None),
        other => unreachable!("{other} levels: not a VVC transform block"),
    }
}

/// [`add`] for square DCT-II blocks of `N` samples: inverse scaling by
/// `quantizer` and transform, then the residual added to the prediction.
/// `dependent` (the block's size) when `levels` are dependently quantised
/// levels, to be mapped to their reconstruction indices first.
fn add_sized<const N: usize>(
    dsp: &nc_dsp::Dsp,
    prediction: &mut PlaneViewMut<'_>,
    levels: &[i32],
    quantizer: &VvcQuantizer,
    dependent: Option<(usize, usize)>,
) {
    let side = N.isqrt();
    let indices;
    let levels = match dependent {
        Some(size) => {
            indices = dependent_indices::<N>(levels, size);
            &indices[..]
        }
        None => levels,
    };
    if levels[1..].iter().all(|&level| level == 0) {
        dsp.add_constant(prediction, dc_residual(dsp, levels[0], quantizer));
        return;
    }
    let mut scaled = [0; N];
    dsp.vvc_dequantize(levels, quantizer, &mut scaled);
    let tx = nc_dsp::HevcTransform::dct(side.ilog2() as u8).unwrap();
    let mut residual = [0; N];
    // Within the shared add contract: the inverse DCT-II's residual is at
    // most about 2^14 in magnitude (`Dsp::hevc_inverse`).
    dsp.hevc_inverse(tx, &scaled, &mut residual);
    dsp.add_residual(
        BlockSize::new(side, side).unwrap(),
        prediction,
        &residual,
        side,
    );
}

/// The DCT-II's DC basis value (every tap of its first row).
const DCT_DC_TAP: i32 = 64;
/// §8.7.4.1: the first (vertical) stage's shift, and the 16-bit range its
/// outputs are clipped to.
const FIRST_STAGE_SHIFT: u32 = 7;
const STAGE_RANGE: std::ops::RangeInclusive<i32> = -(1 << 15)..=(1 << 15) - 1;
/// §8.7.4.1: the second stage's shift at 8 bits (`bdShift` = 20 − 8).
const RESIDUAL_SHIFT: u32 = 12;

/// The residual of a DCT-II block whose only non-zero level is the DC
/// `level`: the same at every sample, since both one-dimensional stages see
/// a single DC input (§8.7.4.1, two roundings and the 16-bit clip between).
fn dc_residual(dsp: &nc_dsp::Dsp, level: i32, quantizer: &VvcQuantizer) -> i32 {
    // The scaling of one level does not depend on its neighbours: scale a
    // 4x4 block holding only the DC.
    let mut levels = [0; 16];
    levels[0] = level;
    let mut scaled = [0; 16];
    dsp.vvc_dequantize(&levels, quantizer, &mut scaled);
    let first = ((DCT_DC_TAP * i32::from(scaled[0]) + (1 << (FIRST_STAGE_SHIFT - 1)))
        >> FIRST_STAGE_SHIFT)
        .clamp(*STAGE_RANGE.start(), *STAGE_RANGE.end());
    (DCT_DC_TAP * first + (1 << (RESIDUAL_SHIFT - 1))) >> RESIDUAL_SHIFT
}

/// [`add`] through the normative inverse scaling and primary transform of
/// `kinds` (§8.7.3, §8.7.4): rectangular DCT-II blocks and MTS, of plain
/// levels or of dependent reconstruction indices; then the residual added.
fn add_rect_scaled(
    dsp: &nc_dsp::Dsp,
    prediction: &mut PlaneViewMut<'_>,
    levels: &[i32],
    qp: u32,
    dependent: bool,
    kinds: [VvcTransformKind; 2],
) {
    // Buffers sized to the block, as `add` does for squares.
    let scaled = (qp, dependent, kinds);
    let samples = prediction.width() * prediction.height();
    if samples <= SMALL_SAMPLES {
        add_rect_sized::<SMALL_SAMPLES>(dsp, prediction, levels, scaled);
    } else if samples <= MEDIUM_SAMPLES {
        add_rect_sized::<MEDIUM_SAMPLES>(dsp, prediction, levels, scaled);
    } else {
        add_rect_sized::<MAX_SAMPLES>(dsp, prediction, levels, scaled);
    }
}

/// Buffer sizes of [`add_rect_sized`] below the largest block's.
const SMALL_SAMPLES: usize = 64;
const MEDIUM_SAMPLES: usize = 256;

/// [`add_rect_scaled`] with buffers of `N` samples, at least the block's.
/// The narrowest side the dispatched transform and residual kernels take.
const MIN_KERNEL_SIDE: usize = 4;

fn add_rect_sized<const N: usize>(
    dsp: &nc_dsp::Dsp,
    prediction: &mut PlaneViewMut<'_>,
    levels: &[i32],
    (qp, dependent, kinds): (u32, bool, [VvcTransformKind; 2]),
) {
    let (width, height) = (prediction.width(), prediction.height());
    let samples = width * height;
    let indices;
    let levels = if dependent {
        indices = dependent_indices::<N>(levels, (width, height));
        &indices[..samples]
    } else {
        levels
    };
    let mut residual = [0; N];
    dsp.vvc_inverse_primary(
        (width, height),
        kinds,
        levels,
        qp as u8,
        dependent,
        &mut residual[..samples],
    );
    let Some(size) = BlockSize::new(width, height) else {
        // Intra sub-partitions 1 or 2 wide: a few samples, in scalar.
        for (y, residual) in residual[..samples].chunks_exact(width).enumerate() {
            for (sample, &r) in prediction.row_mut(y).iter_mut().zip(residual) {
                *sample = (i32::from(*sample) + i32::from(r)).clamp(0, 255) as u8;
            }
        }
        return;
    };
    // Within the add contract as for squares (`add_sized`).
    dsp.add_residual(size, prediction, &residual[..samples], width);
}

#[cfg(test)]
mod tests {
    use super::{coded_groups, dc_residual, shave_isolated_ones};
    use nc_dsp::{HevcTransform, VvcQuantizer};

    /// The DC-only shortcut equals the full inverse scaling and transform
    /// at every sample, for every square DCT-II size, QP and both
    /// quantisers, over a sweep of DC levels.
    #[test]
    fn dc_residual_matches_the_inverse() {
        let dsp = nc_dsp::Dsp::new();
        for log2 in 2..=5u8 {
            let n = 1usize << log2;
            let transform = HevcTransform::dct(log2).unwrap();
            for qp in (0..=63u8).step_by(7) {
                for dependent in [false, true] {
                    let quantizer = if dependent {
                        VvcQuantizer::rect_dependent(qp, log2, log2)
                    } else {
                        VvcQuantizer::new(qp, log2)
                    };
                    for level in (-40_000..=40_000).step_by(373).chain([-1, 1, 2]) {
                        let mut levels = vec![0; n * n];
                        levels[0] = level;
                        let mut scaled = vec![0; n * n];
                        dsp.vvc_dequantize(&levels, &quantizer, &mut scaled);
                        let mut residual = vec![0; n * n];
                        dsp.hevc_inverse(transform, &scaled, &mut residual);
                        let constant = dc_residual(&dsp, level, &quantizer);
                        assert!(
                            residual.iter().all(|&r| i32::from(r) == constant),
                            "{n}x{n} qp {qp} dependent {dependent} level {level}"
                        );
                    }
                }
            }
        }
    }

    /// The chroma block of an LFNST CU codes no level past the coded
    /// positions, and its sign-hiding groups keep the parity the decoder
    /// infers their first sign from. (Dropping levels after the choice broke
    /// that parity: P-frame recon mismatches in landing conformance,
    /// 2026-12-01.)
    #[test]
    fn lfnst_chroma_levels_are_codable_and_keep_hidden_signs() {
        use crate::{coeff::SIGN_HIDING_THRESHOLD, scan::GROUP_SIZE};
        let dsp = nc_dsp::Dsp::new();
        let scan = crate::scan::rect_positions(8, 8);
        let mut scratch = super::QuantScratch::default();
        for seed in 0..400usize {
            let mut source = nc_common::Picture::new(16, 16, 0).unwrap();
            let mut view = source.plane_mut(nc_common::PlaneIndex::U).view_mut();
            for y in 0..8 {
                for (x, p) in view.row_mut(y).iter_mut().enumerate() {
                    *p = (128 + (x * 37 + y * 11 + seed * 13) % (16 + seed % 97)) as u8;
                }
            }
            let quant = super::Quant {
                qp: 22 + (seed % 20) as u32,
                rounding_512ths: 171,
                zero_bound_percent: super::EXACT_ZERO_BOUND_PERCENT,
                zero_texture_percent: 0,
                shave_gap: 0,
                forward: nc_dsp::HevcForwardMode::EXACT,
                transform: crate::mts::Selection::Dct2,
                secondary: None,
                lfnst_zero_out: true,
                decide_dependent: None,
                planned_min_level: 1,
            };
            let prediction = [128u8; 64];
            let levels = super::quantize_rect(
                &dsp,
                &nc_common::Source::from(&source),
                nc_common::PlaneIndex::U,
                (0, 0, 8),
                &prediction,
                quant,
                None,
                &mut scratch,
            );
            if levels.is_empty() {
                continue;
            }
            assert!(scan[8..].iter().all(|&p| levels[p] == 0), "seed {seed}");
            for span in scan.as_chunks::<GROUP_SIZE>().0 {
                let nonzero: Vec<usize> =
                    (0..GROUP_SIZE).filter(|&n| levels[span[n]] != 0).collect();
                let (Some(&first), Some(&last)) = (nonzero.first(), nonzero.last()) else {
                    continue;
                };
                if last - first > SIGN_HIDING_THRESHOLD {
                    let sum: u32 = span.iter().map(|&p| levels[p].unsigned_abs()).sum();
                    assert_eq!(sum % 2 == 1, levels[span[first]] < 0, "seed {seed}");
                }
            }
        }
    }

    #[test]
    fn coded_groups_mark_exactly_the_groups_with_levels() {
        let sizes = [
            (4, 4),
            (8, 4),
            (4, 32),
            (16, 8),
            (32, 32),
            (2, 8),
            (16, 2),
            (1, 32),
        ];
        for &(width, height) in &sizes {
            let groups = crate::scan::rect_groups(width, height);
            let (gw, gh) = crate::scan::group_shape(width, height);
            for seed in 0..40u32 {
                let mut state = seed.wrapping_mul(2_654_435_761) | 1;
                let levels: Vec<i32> = (0..width * height)
                    .map(|_| {
                        state ^= state << 13;
                        state ^= state >> 17;
                        state ^= state << 5;
                        if state % 23 == 0 {
                            (state >> 8) as i32 % 5 - 2
                        } else {
                            0
                        }
                    })
                    .collect();
                let coded = coded_groups(&levels, (width, height));
                for (index, &group) in groups.iter().enumerate() {
                    let (x, y) = (group % (width / gw) * gw, group / (width / gw) * gh);
                    let nonzero = (y..y + gh)
                        .any(|row| levels[row * width + x..][..gw].iter().any(|&v| v != 0));
                    assert_eq!(coded.contains(index), nonzero, "{width}x{height} {seed}");
                }
            }
        }
    }

    #[test]
    fn isolated_trailing_ones_are_dropped_and_the_first_level_kept() {
        let positions = crate::scan::positions(8);
        let mut levels = [0i32; 64];
        levels[positions[0]] = 3;
        levels[positions[20]] = -1;
        levels[positions[40]] = 1;
        let coded = coded_groups(&levels, (8, 8));
        assert!(shave_isolated_ones(&mut levels, (8, 8), coded, 8));
        assert_eq!(levels.iter().filter(|&&v| v != 0).count(), 1);
        assert_eq!(levels[positions[0]], 3);

        // A ±1 close to its predecessor, or a larger level, stops the shave.
        let mut levels = [0i32; 64];
        levels[positions[0]] = 1;
        levels[positions[5]] = 2;
        levels[positions[30]] = 1;
        levels[positions[33]] = -1;
        let coded = coded_groups(&levels, (8, 8));
        assert!(shave_isolated_ones(&mut levels, (8, 8), coded, 8));
        assert_eq!(levels.iter().filter(|&&v| v != 0).count(), 4);

        let mut lone = [0i32; 64];
        lone[positions[63]] = 1;
        let coded = coded_groups(&lone, (8, 8));
        assert!(shave_isolated_ones(&mut lone, (8, 8), coded, 8));
        assert_eq!(lone[positions[63]], 1);
    }
}
