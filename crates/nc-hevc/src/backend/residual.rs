//! Residual coding: the forward transform and quantisation of each transform
//! unit (with RD trimming and the trellis), level storage and reconstruction,
//! and the transform-unit layout helpers.

use super::inter_coding::copy_prediction;
use super::quantization::TransformQuantization;
use super::{HevcBackend, Predicted, QP_MAX, QSTEP_UNIT_QP, Quantisation, Scratch};
use crate::contexts::SliceKind;
use crate::headers::SIGN_DATA_HIDING;
use crate::quant;
use crate::quant::{hide_signs, shave_isolated_ones};
use crate::residual_trellis::{BlockQuantizer, RateModel, TrellisQuantizer};
use crate::scan::{Scan, ScanKind, coded_sub_blocks_counted};
use crate::syntax::{MAX_TUS, PlaneResidual};
use crate::transform::inverse_dc;
use nc_common::detmath::DetMath;
use nc_common::{Picture, PlaneIndex, PlaneView, PlaneViewMut, Source};
use nc_dsp::{BlockSize, Dsp, HevcForwardStaging, HevcScaling, HevcTransform, Residual16};
use nc_encoder::{Block, CodecBackend, CodedGroups, QuantParams, TrellisSettings};
use std::cell::RefCell;

/// The registered trellis controls (`nc_encoder::QuantParams`) and the
/// search's buffers.
#[derive(Debug)]
pub(super) struct TrellisQuant {
    settings: TrellisSettings,
    search: RefCell<TrellisQuantizer>,
}

impl TrellisQuant {
    pub(super) fn from_params(quant: &QuantParams) -> Option<Self> {
        TrellisSettings::from_params(quant).map(|settings| Self {
            settings,
            search: RefCell::default(),
        })
    }
}

impl HevcBackend {
    // Optional staged rows approximate forward coefficients; normative inverse
    // reconstruction is unchanged. Packed16+32 alone saved 3.28%/1.70% native
    // bodycam/crowd CPU, with +0.05% PSNR/+0.10% V1 BD-rate on natural TRAIN.
    // Evidence: docs/handoff/overnight.md (hevc-row-narrow-agent).
    fn forward_residual(
        &self,
        transform: HevcTransform,
        intra: bool,
        residual: &[i16],
        limit: u32,
        out: &mut [i16],
    ) -> bool {
        let n = transform.side();
        // Intra residuals and block-QP refinements (the reuse term restoring
        // the detail a degraded reference lost) keep every frequency.
        let partial = !intra
            && !self.refining_block()
            && nc_encoder::WorkGate::partial_transform(&self.gates)
                .admits_quantizer(self.qp as f32 / QP_MAX as f32);
        let mode = self.fast_forward.mode(n, partial);
        if mode.staging != HevcForwardStaging::Exact || mode.low_frequencies {
            self.dsp
                .hevc_forward_staged_unless_zero(transform, residual, n, limit, mode, out)
        } else if n >= 16 {
            self.dsp
                .hevc_forward_unless_zero(transform, residual, n, limit, out)
        } else {
            self.dsp.hevc_forward(transform, residual, n, out);
            true
        }
    }

    /// Transform, quantise and reconstruct one plane of a transform block
    /// whose prediction is `pred` (samples, row stride). Scratch is reused;
    /// a coded block's levels are appended to the picture's level store for
    /// the syntax writer.
    pub(super) fn code_residual(
        &self,
        plane: PlaneIndex,
        x: usize,
        y: usize,
        n: usize,
        (pred, pred_stride): (&[u8], usize),
        source: &Source<'_>,
        recon: &mut Picture,
        predicted: Predicted,
        scan: ScanKind,
        quantisation: Quantisation,
    ) -> PlaneResidual {
        let intra = predicted == Predicted::Intra;
        let log2 = n.trailing_zeros() as u8;
        let quantization = &self.frame_quantization.planes[usize::from(plane != PlaneIndex::Y)]
            .transforms[usize::from(intra)][usize::from(log2 - 2)];
        let size = BlockSize::new(n, n).expect("transform sizes 4..32");
        let src_block = source.plane(plane).block(x, y, n, n);
        let pred_block =
            PlaneView::new(pred, pred_stride, n, n).expect("prediction covers the block");
        // Most blocks are proven zero by the SAD bound below, so the SAD is
        // taken first and they return before any transform set-up (scratch,
        // quantiser, reconstruction view): the zero path runs for most
        // transform blocks of every P frame. Exact; HEVC Faster x86
        // instructions -1.7% (callgrind, chart clips, fixed QP 150 f).
        //
        // On the default exact transform path, scale1 proves no coefficient
        // survives quantisation. Larger inter thresholds deliberately discard
        // near-zero detail. Scale2 together with packed rows and SAO row4 saved
        // 12.71%/8.97% native bodycam/crowd CPU at +0.81% PSNR/+0.84% V1 BD-rate
        // over natural TRAIN; these are joint, not isolated, threshold results.
        // See docs/handoff/overnight.md (control-fulltrain).
        let abs_sum = self.dsp.sad(size, &src_block, &pred_block);
        if abs_sum < quantization.pre_transform_sad_limit {
            if predicted != Predicted::InterInPlace {
                let mut out = recon.plane_mut(plane).view_mut();
                copy_square(&mut out, (x, y), n, pred, pred_stride);
            }
            return PlaneResidual {
                log2,
                scan,
                ..PlaneResidual::default()
            };
        }
        let qp = self.frame_quantization.planes[usize::from(plane != PlaneIndex::Y)].qp;
        let mut scratch = self.scratch.borrow_mut();
        let Scratch {
            residual,
            levels,
            coeffs,
            scaled,
            decoded,
            ..
        } = &mut *scratch;
        // 4x4 intra luma uses the DST (§8.6.4.2).
        let transform = crate::transform::kind(log2, intra && plane == PlaneIndex::Y)
            .expect("transform sizes 4..32");
        let levels = &mut levels[..n * n];
        self.dsp
            .residual(size, &src_block, &pred_block, &mut residual[..], n);
        let residual = &residual[..n * n];
        // A second exact bound after the row pass skips column work
        // and quantisation on proven-zero blocks. Including the bound,
        // bodycam/crowd P instructions fall3.44%/3.04% at QP28/39.
        let transformed = self.forward_residual(
            transform,
            intra,
            residual,
            quantization.column_zero_limit,
            &mut coeffs[..n * n],
        );
        let (nonzero, sub_blocks) = if transformed {
            self.quantise_levels(
                plane,
                (&coeffs[..n * n], levels),
                quantization,
                self.scans.get(log2, scan),
                quantisation,
            )
        } else {
            (0, CodedGroups::default())
        };
        let coded = nonzero > 0;
        // Parity adjustment never zeroes or creates a coded block, so an
        // all-zero block (most transformed inter blocks) skips it.
        // A lone DC has no sign-hiding span and, under a DCT, reconstructs
        // to a constant (the DST's first basis is not flat).
        // Exact shortcut: bodycam/crowd P instructions fall 3.79%/0.99%
        // at QP28/39, with unchanged streams and reconstruction.
        let dc_only = nonzero == 1 && levels[0] != 0 && transform != HevcTransform::Dst4;
        if coded && SIGN_DATA_HIDING && !dc_only {
            hide_signs(
                &coeffs[..n * n],
                (levels, sub_blocks),
                self.scans.get(log2, scan),
                qp,
                quantization.scaling.as_deref(),
            );
        }

        let mut out = recon.plane_mut(plane).view_mut();
        if coded {
            let residual = self.decode_levels(
                transform,
                quantization,
                levels,
                dc_only,
                (&mut scaled[..n * n], &mut decoded[..n * n]),
            );
            let mut block = out
                .sub_view_mut(x, y, n, n)
                .expect("block inside the picture");
            self.dsp
                .reconstruct_i16(size, &pred_block, residual, &mut block);
        } else if predicted != Predicted::InterInPlace {
            copy_square(&mut out, (x, y), n, pred, pred_stride);
        }
        let entry = coded.then(|| self.store_levels(levels, sub_blocks));
        PlaneResidual {
            log2,
            scan,
            levels: entry.unwrap_or(0),
            coded,
        }
    }

    /// Quantise a transformed block's `coeffs` into `levels` (the dead
    /// zone, shaving and, for final blocks, the trellis); returns the
    /// number of non-zero levels (or an upper bound once shaving dropped
    /// some; 0 exactly when every level is zero) and the coded sub-blocks.
    fn quantise_levels(
        &self,
        plane: PlaneIndex,
        (coeffs, levels): (&[i16], &mut [i16]),
        quantization: &TransformQuantization,
        scan: &Scan,
        quantisation: Quantisation,
    ) -> (u32, CodedGroups) {
        let mut nonzero = quantization.quantize(&self.dsp, coeffs, levels);
        if nonzero == 0 {
            return (0, CodedGroups::default());
        }
        let mut sub_blocks = quantised_sub_blocks(levels, nonzero, scan);
        // A lone level is the block's first and is never shaved;
        // skipping the shave there (most coded inter blocks: a DC)
        // saves its search for the last level. Exact: HEVC Faster x86
        // instructions -0.6% (callgrind, chart clips, CBR 600).
        if self.shave_gap > 0 && nonzero > 1 {
            sub_blocks = shave_isolated_ones(levels, scan, sub_blocks, self.shave_gap);
        }
        let trellis = (quantisation == Quantisation::Final)
            .then(|| self.trellis_for(plane))
            .flatten();
        if let Some(trellis) = trellis {
            nonzero = self.trellis_quantize(
                trellis,
                plane,
                coeffs,
                scan.log2,
                scan.kind,
                quantization.scaling.as_deref(),
                levels,
            );
            sub_blocks = quantised_sub_blocks(levels, nonzero, scan);
        } else if let Some(trim) = self
            .rd_trim_for(plane)
            .filter(|_| quantisation == Quantisation::Final)
        {
            nonzero = self.rate_trim(
                trim,
                coeffs,
                (scan, quantization.scaling.as_deref()),
                (levels, nonzero, sub_blocks),
            );
            sub_blocks = quantised_sub_blocks(levels, nonzero, scan);
        }
        (nonzero, sub_blocks)
    }

    /// The rate-aware trimming for a transform block of `plane` in this
    /// slice: luma only (chroma keeps the plain quantiser, as the trellis
    /// does by default), and only while the trellis is off.
    fn rd_trim_for(&self, plane: PlaneIndex) -> Option<&nc_encoder::RateTrim> {
        if self.trellis.is_some() || plane != PlaneIndex::Y {
            return None;
        }
        self.rd_trim
            .as_ref()
            .filter(|t| t.covers(self.slice == SliceKind::Intra))
    }

    /// `quant.rd_trim` on one luma block: the shared rules
    /// (`nc_encoder::trim_levels`), with distortion in quantiser steps as
    /// the trellis prices it (`trellis_quantize`), from the plain levels'
    /// `nonzero` count (or bound) and coded sub-blocks. Returns the number
    /// of non-zero levels, or a bound on it as `quantise_levels` does.
    fn rate_trim(
        &self,
        trim: &nc_encoder::RateTrim,
        coeffs: &[i16],
        (scan, scaling): (&Scan, Option<&HevcScaling>),
        (levels, nonzero, sub_blocks): (&mut [i16], u32, CodedGroups),
    ) -> u32 {
        // A lone DC above one is untouched by the ±1 rules: only the
        // whole-block rule could change it.
        if nonzero == 1 && levels[0].unsigned_abs() > 1 && !trim.block {
            return nonzero;
        }
        let Some(last) = quant::previous_nonzero(levels, scan, sub_blocks, scan.positions.len())
        else {
            return 0;
        };
        let qp = self.frame_quantization.planes[0].qp;
        let (qbits, scale) = quant::step_terms(qp, scan.log2);
        let step_sse = 2f64.det_powf(f64::from(qp - QSTEP_UNIT_QP) / 3.0);
        // 2^-qbits: exact, so multiplying equals dividing by 2^qbits.
        let unit = 1.0 / (1_i64 << qbits) as f64;
        let eob = nc_encoder::trim_levels(
            trim,
            levels,
            &scan.positions,
            last + 1,
            f64::from(self.lambda()),
            |p, magnitude| {
                // In the position's own steps under a scaling list, as
                // `trellis_quantize` prices them (`quant.rs` module docs).
                let ratio = scaling.map_or(1.0, |s| s.step_ratio(p));
                let value = (i64::from(coeffs[p].unsigned_abs()) * scale) as f64 * unit / ratio;
                nc_encoder::level_removal_sse(value, magnitude, step_sse)
            },
        );
        // A bound, as `quantise_levels` returns: trimming only removes
        // levels, and an end of block of one is the DC alone.
        match eob {
            0 | 1 => eob as u32,
            _ => nonzero,
        }
    }

    /// The decoded residual of a coded block's `levels` (`scaled` and
    /// `decoded` are scratch of the block's size). A lone DC (`dc_only`)
    /// dequantises alone and decodes to one constant: exact, as the other
    /// levels are zero and dequantise to zero, and it skips scaling and
    /// filling the whole block for most coded inter blocks.
    fn decode_levels<'a>(
        &self,
        transform: HevcTransform,
        quantization: &TransformQuantization,
        levels: &[i16],
        dc_only: bool,
        (scaled, decoded): (&mut [i16], &'a mut [i16]),
    ) -> Residual16<'a> {
        if dc_only {
            self.dsp
                .hevc_dequantize(&levels[..1], &quantization.quantizer, &mut scaled[..1]);
            return Residual16::Constant(inverse_dc(scaled[0]));
        }
        quantization.dequantize(&self.dsp, levels, scaled);
        self.dsp.hevc_inverse(transform, scaled, decoded);
        Residual16::Samples(decoded)
    }

    /// Append a coded block's levels and coded sub-blocks to the picture's
    /// level store; returns the block's entry.
    ///
    /// Levels are 16-bit throughout (§7.4.9.11): coefficients are at most
    /// 2^15 in magnitude (`nc_dsp::txfm::h26x` ranges), the quantiser scale
    /// at most 2^15 and its shift at least 16 at 8 bits, so `|level| <=
    /// 2^14`, and sign hiding and the trellis move a level by one.
    fn store_levels(&self, levels: &[i16], sub_blocks: CodedGroups) -> u32 {
        self.level_store.borrow_mut().push(levels, sub_blocks)
    }

    /// The trellis settings for a transform block of `plane` in this
    /// slice, with that plane's λ multiple, or `None` while it is off.
    pub(super) fn trellis_for(&self, plane: PlaneIndex) -> Option<(&TrellisQuant, f32)> {
        let trellis = self
            .trellis
            .as_ref()
            .filter(|t| t.settings.covers(self.slice == SliceKind::Intra))?;
        let settings = &trellis.settings;
        let base_scale = settings.lambda_scale_for(self.slice == SliceKind::Intra);
        let scale = if plane == PlaneIndex::Y {
            base_scale
        } else if self.info.chroma_policy.is_some() {
            // The policy weighs chroma error: chroma λ is luma's over it.
            base_scale * settings.chroma_scale? * self.chroma.lambda_ratio as f32
        } else {
            base_scale * settings.chroma_scale?
        };
        Some((trellis, scale))
    }

    /// Trellis quantisation (`quant.trellis`) of one transform block's
    /// coefficients `coeffs`, starting from the plain quantiser's `levels`
    /// and priced with the slice's contexts as they stand. Returns the
    /// number of non-zero levels. λ is per sample SSE, and a level step of
    /// the plane's QP costs `Qstep² = 2^((qp − 4) / 3)` of it (HEVC
    /// scaling keeps transform coefficients orthonormal in step units), so
    /// chroma at its own QP is traded at its own step, as luma is.
    #[allow(clippy::too_many_arguments)]
    fn trellis_quantize(
        &self,
        (trellis, lambda_scale): (&TrellisQuant, f32),
        plane: PlaneIndex,
        coeffs: &[i16],
        log2: u8,
        scan: ScanKind,
        scaling: Option<&HevcScaling>,
        levels: &mut [i16],
    ) -> u32 {
        let luma = plane == PlaneIndex::Y;
        let qp = self.frame_quantization.planes[usize::from(!luma)].qp;
        let (qbits, scale) = quant::step_terms(qp, log2);
        let quantizer = BlockQuantizer {
            step_sse: 2f32.det_powf((qp - QSTEP_UNIT_QP) as f32 / 3.0),
            scale,
            qbits,
            scaling,
        };
        let scan = self.scans.get(log2, scan);
        let mut model = RateModel::new(&self.contexts, &self.bin_costs, scan, luma);
        let lambda = self.lambda() * lambda_scale;
        trellis.search.borrow_mut().quantize(
            &mut model,
            coeffs,
            quantizer,
            (
                lambda,
                trellis.settings.max_states,
                trellis.settings.csf_tilt,
            ),
            levels,
        )
    }
}

/// Fixed row lengths let the compiler use short vector copies rather than a
/// dynamic memcpy call per row. This only changes all-zero TU reconstruction;
/// prediction samples and the surrounding plane padding remain unchanged.
/// Three native150f pairs save0.76% body/0.98% crowd/0.70% lowlight CPU with
/// exact packets/reconstruction (docs/handoff/hevc.md). On x86 the per-row
/// memcpy call measured ~35 instructions per row (callgrind, `lowlight_city_night`).
/// Skipped CUs copy whole CU predictions the same way.
#[inline]
pub(super) fn copy_square(
    out: &mut PlaneViewMut<'_>,
    (x, y): (usize, usize),
    n: usize,
    pred: &[u8],
    stride: usize,
) {
    match n {
        4 => copy_prediction::<4>(out, x, y, pred, stride),
        8 => copy_prediction::<8>(out, x, y, pred, stride),
        16 => copy_prediction::<16>(out, x, y, pred, stride),
        32 => copy_prediction::<32>(out, x, y, pred, stride),
        64 => copy_prediction::<64>(out, x, y, pred, stride),
        _ => unreachable!("block sides are powers of two from 4 to 64"),
    }
}

/// The coded sub-blocks of `levels` holding `nonzero` non-zero levels: a
/// lone DC (most coded inter blocks) without a scan.
fn quantised_sub_blocks(levels: &[i16], nonzero: u32, scan: &Scan) -> CodedGroups {
    match nonzero {
        0 => CodedGroups::default(),
        1 if levels[0] != 0 => CodedGroups::FIRST,
        _ => coded_sub_blocks_counted(levels, scan, nonzero),
    }
}

/// The residual statistics of the four 8x8 quadrants of a 16x16 chroma TU,
/// in raster order.
pub(super) fn chroma_quadrants(
    dsp: &Dsp,
    src: &PlaneView<'_>,
    pred: &PlaneView<'_>,
) -> [nc_dsp::Variance; 4] {
    let mut quads = [nc_dsp::Variance::default(); 4];
    let (top, bottom) = quads.split_at_mut(2);
    dsp.variance_8x8_row(src, pred, top);
    let lower_src = src.sub_view(0, 8, 16, 8).expect("lower quadrants");
    let lower_pred = pred.sub_view(0, 8, 16, 8).expect("lower quadrants");
    dsp.variance_8x8_row(&lower_src, &lower_pred, bottom);
    quads
}

/// Energy captured by the four 8x8 residual means of one 16x16 chroma TU
/// (its [`chroma_quadrants`]), and the TU's SSE.
pub(super) fn coarse_energy(quads: &[nc_dsp::Variance; 4]) -> (u64, u64) {
    quads.iter().fold((0, 0), |(coarse, sse), stats| {
        let sum = i64::from(stats.sum);
        (coarse + (sum * sum) as u64, sse + u64::from(stats.sse))
    })
}

/// The transform units of a CU, `(x, y, log2)` in luma samples, in coding
/// (z) order; of half a CU, which has none of its own, those of its two
/// squares (what pricing the half alone transforms).
pub(super) fn transform_units(block: &Block, max_log2: u8) -> TuPositions {
    fn append(block: &Block, max_log2: u8, out: &mut TuPositions) {
        if !block.is_square() {
            let log2 = block.log2_width.min(block.log2_height);
            let side = 1 << log2;
            let second = (
                block.x + block.width() - side,
                block.y + block.height() - side,
            );
            for (x, y) in [(block.x, block.y), second] {
                append(&Block::square(x, y, log2), max_log2, out);
            }
        } else if block.log2_size() <= max_log2 {
            out.push((block.x, block.y, block.log2_size()));
        } else {
            for child in block.quadrants() {
                append(&child, max_log2, out);
            }
        }
    }
    let mut out = TuPositions::default();
    append(block, max_log2, &mut out);
    out
}

/// Positions of a CU's transform units (no heap allocation), as 16-bit
/// coordinates (a picture side is at most 16888, §A.4.1): it is returned by
/// value for every CU.
#[derive(Debug, Default)]
pub(super) struct TuPositions {
    positions: [(u16, u16, u8); MAX_TUS],
    len: usize,
}

impl TuPositions {
    pub(super) fn push(&mut self, (x, y, log2): (usize, usize, u8)) {
        self.positions[self.len] = (x as u16, y as u16, log2);
        self.len += 1;
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    /// The units' `(x, y, log2)`, in coding order.
    pub(super) fn iter(&self) -> impl Iterator<Item = (usize, usize, u8)> + '_ {
        let units = self.positions[..self.len].iter();
        units.map(|&(x, y, log2)| (usize::from(x), usize::from(y), log2))
    }
}

/// Position, width and height of the part of `plane` that luma `block`
/// covers.
pub(super) fn plane_area(plane: PlaneIndex, block: &Block) -> (usize, usize, usize, usize) {
    let shift = usize::from(plane != PlaneIndex::Y);
    (
        block.x >> shift,
        block.y >> shift,
        block.width() >> shift,
        block.height() >> shift,
    )
}

/// Position and side of a luma transform block's area in `plane`.
pub(super) fn plane_rect(plane: PlaneIndex, x: usize, y: usize, log2: u8) -> (usize, usize, usize) {
    let shift = usize::from(plane != PlaneIndex::Y);
    (x >> shift, y >> shift, 1 << (usize::from(log2) - shift))
}
