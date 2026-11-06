//! The H.264 [`CodecBackend`]: IDR pictures of `I_16x16` DC macroblocks and
//! P pictures of `P_L0_16x16`, `P_Skip` and `I_16x16` macroblocks, each with
//! one slice, CABAC, and the deblocking filter on.
//!
//! Per frame one access unit: SPS + PPS + IDR slice for key frames (NAL
//! unit types 7, 8, 5; parameter sets have constant ids and content), a
//! non-IDR P slice (type 1) otherwise, predicted from the previous picture.
//! The engine walks 16x16 "superblocks", which are exactly the macroblocks in
//! raster (= decoding) order.

use nc_common::Picture;
use nc_common::nal::write_nal_unit;
use nc_dsp::Dsp;
use nc_encoder::{
    Block, BlockDecision, CodecBackend, ConfigError, EncoderConfig, FramePlan, FrameType, Mv,
    PredictionMode,
};

use crate::cabac::{CabacEncoder, SliceKind};
use crate::deblock::deblock_picture;
use crate::intra4x4::code_intra_4x4;
use crate::macroblock::{
    MbQuantizers, ResidualKind, choose_inter_transform, intra_4x4_residual, predict_inter,
    predict_intra, reconstruct_macroblock, transform_macroblock, write_prediction,
};
use crate::mbinfo::{MbInfo, Neighbours};
use crate::mvpred::{predict_mv, skip_mv};
use crate::params::{
    MAX_FRAME_NUM, StreamParams, idr_slice_header, p_slice_header, picture_parameter_set,
    sequence_parameter_set,
};
use crate::syntax::{CodedMb, write_macroblock};

/// Macroblock size.
const MB_LOG2: u8 = 4;
const MB_SIZE: usize = 1 << MB_LOG2;
/// QP range (8-bit video: 0..=51).
const QP_MAX: u32 = 51;

/// Key frames are coded this many QP steps finer than inter frames. With
/// long intra periods a key frame is the reference every later frame
/// predicts from (directly or through skips), so its quality is paid for
/// once and inherited many times; finer key frames lower the rate of the
/// whole period at equal quality.
const KEYFRAME_QP_OFFSET: u8 = 6;

/// NAL unit headers (§7.3.1): `nal_ref_idc` and the unit type. Every
/// picture is a reference picture.
const NAL_SPS: u8 = 0x67;
const NAL_PPS: u8 = 0x68;
const NAL_IDR_SLICE: u8 = 0x65;
const NAL_NON_IDR_SLICE: u8 = 0x41;

/// The reference encoder's mode-decision multiplier for squared error,
/// `λ = 0.85 · 2^((QP − 12) / 3)`.
const LAMBDA_SCALE: f32 = 0.85;

/// Rough signalling cost estimates (bits) for mode ranking, from the
/// binarizations of §9.3.2 with typical context probabilities. Provisional.
const SKIP_BITS: f32 = 1.0;
const INTER_16X16_OVERHEAD_BITS: f32 = 4.0; // skip flag, mb_type, a cheap cbp
const INTRA_16X16_BITS: f32 = 9.0; // skip flag, prefix, mb_type, chroma mode

/// The H.264 backend.
#[derive(Debug)]
pub struct H264Backend {
    /// Pixel kernels, chosen for this CPU.
    dsp: Dsp,
    params: StreamParams,
    /// The configured QP, used for inter frames.
    base_qp: u8,
    /// QP of the current frame (finer for key frames).
    qp: u8,
    /// Quantisers at the current frame's QP.
    quantizers: MbQuantizers,
    /// State of every coded macroblock of the current picture.
    mbs: Vec<Option<MbInfo>>,
    slice: SliceKind,
    /// `frame_num` of the next P picture (0 after an IDR picture has
    /// `frame_num` 0, so the first P picture is 1).
    next_frame_num: u32,
    /// `idr_pic_id`, alternating so consecutive IDR pictures differ (§7.4.3).
    idr_pic_id: u32,
    cabac: Option<CabacEncoder>,
    access_unit: Vec<u8>,
}

impl H264Backend {
    fn mb_index(block: &Block) -> (usize, usize) {
        (block.x / MB_SIZE, block.y / MB_SIZE)
    }

    fn neighbours(&self, block: &Block) -> Neighbours<'_> {
        let (col, row) = Self::mb_index(block);
        Neighbours::of(&self.mbs, self.params.mb_cols, col, row)
    }
}

impl CodecBackend for H264Backend {
    fn new(config: &EncoderConfig) -> Result<Self, ConfigError> {
        if config.quantizer > QP_MAX {
            return Err(ConfigError::Quantizer {
                value: config.quantizer,
                min: 0,
                max: QP_MAX,
            });
        }
        if config.block_log2 != MB_LOG2 {
            return Err(ConfigError::BlockSize(config.block_log2));
        }
        let qp = config.quantizer as u8;
        let params = StreamParams::new(config.width, config.height, config.frame_rate);
        Ok(Self {
            dsp: Dsp::new(),
            mbs: vec![None; params.mb_count()],
            params,
            base_qp: qp,
            qp,
            quantizers: MbQuantizers::new(qp),
            slice: SliceKind::I,
            next_frame_num: 0,
            idr_pic_id: 0,
            cabac: None,
            access_unit: Vec::new(),
        })
    }

    fn superblock_log2(&self) -> u8 {
        MB_LOG2
    }

    fn min_block_log2(&self) -> u8 {
        MB_LOG2
    }

    fn coded_size(&self, width: usize, height: usize) -> (usize, usize) {
        // Pictures are whole macroblocks; the SPS cropping window hides the
        // padding (§7.4.2.1.1, frame_cropping_flag).
        (
            width.next_multiple_of(MB_SIZE),
            height.next_multiple_of(MB_SIZE),
        )
    }

    fn supports_inter(&self) -> bool {
        true
    }

    fn lambda(&self) -> f32 {
        LAMBDA_SCALE * 2f32.powf((f32::from(self.qp) - 12.0) / 3.0)
    }

    fn relative_quantizer(&self) -> f32 {
        f32::from(self.qp) / QP_MAX as f32
    }

    fn mv_candidates(&mut self, block: &Block, out: &mut Vec<Mv>) {
        let nb = self.neighbours(block);
        out.push(skip_mv(&nb));
        out.push(predict_mv(&nb));
    }

    fn mode_bits(&self, block: &Block, mode: &PredictionMode) -> f32 {
        match *mode {
            PredictionMode::IntraDc => INTRA_16X16_BITS,
            PredictionMode::Inter(mv) => {
                let nb = self.neighbours(block);
                if mv == skip_mv(&nb) {
                    return SKIP_BITS;
                }
                let mvp = predict_mv(&nb);
                INTER_16X16_OVERHEAD_BITS
                    + mvd_bits(i32::from(mv.x) - i32::from(mvp.x))
                    + mvd_bits(i32::from(mv.y) - i32::from(mvp.y))
            }
        }
    }

    fn begin_frame(&mut self, plan: &FramePlan) {
        self.access_unit.clear();
        self.qp = match plan.frame_type {
            FrameType::Key => self.base_qp.saturating_sub(KEYFRAME_QP_OFFSET),
            FrameType::Inter => self.base_qp,
        };
        self.quantizers = MbQuantizers::new(self.qp);
        let header = match plan.frame_type {
            FrameType::Key => {
                write_nal_unit(
                    &[NAL_SPS],
                    &sequence_parameter_set(&self.params),
                    &mut self.access_unit,
                );
                write_nal_unit(&[NAL_PPS], &picture_parameter_set(), &mut self.access_unit);
                let header = idr_slice_header(self.idr_pic_id, self.qp);
                self.idr_pic_id ^= 1;
                self.next_frame_num = 1;
                self.slice = SliceKind::I;
                header
            }
            FrameType::Inter => {
                let header = p_slice_header(self.next_frame_num, self.qp);
                self.next_frame_num = (self.next_frame_num + 1) % MAX_FRAME_NUM;
                self.slice = SliceKind::P;
                header
            }
        };
        self.cabac = Some(CabacEncoder::new(header, self.slice, self.qp));
        self.mbs.fill(None);
    }

    fn begin_superblock(&mut self, _x: usize, _y: usize) {}

    fn write_partition(&mut self, _node: &Block, _split: bool) {
        // Macroblocks have no partition syntax at this level.
    }

    fn encode_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Picture,
        reference: Option<&Picture>,
        recon: &mut Picture,
    ) {
        debug_assert_eq!(block.log2_size, MB_LOG2);
        let (x, y) = (block.x, block.y);
        let (col, row) = Self::mb_index(block);
        let index = row * self.params.mb_cols + col;
        let nb = Neighbours::of(&self.mbs, self.params.mb_cols, col, row);
        let mut intra_modes = None;
        let mut intra_4x4 = None;
        let (pred, mv) = match decision.mode {
            PredictionMode::IntraDc => {
                let (pred, modes) = predict_intra(&self.dsp, source, recon, x, y);
                // Try Intra_4x4 (it reconstructs the luma as it goes); keep it
                // if its SATD + mode bits beat the best Intra_16x16 SATD.
                // Lambda is in the squared-error domain, SATD is not.
                let top_right_mb = row > 0 && col + 1 < self.params.mb_cols;
                let i4 = code_intra_4x4(
                    &self.dsp,
                    source,
                    recon,
                    (x, y),
                    top_right_mb,
                    self.quantizers.luma_intra(),
                    self.lambda().sqrt(),
                    |bx, by, own| nb.predicted_intra_4x4_mode(bx, by, own),
                );
                if i4.cost < modes.luma_satd as f32 {
                    intra_4x4 = Some(i4);
                }
                intra_modes = Some(modes);
                (pred, None)
            }
            PredictionMode::Inter(mv) => {
                let reference = reference.expect("inter blocks need a reference picture");
                (predict_inter(&self.dsp, reference, x, y, mv), Some(mv))
            }
        };
        let residual = match (&intra_4x4, mv) {
            (Some(i4), _) => {
                intra_4x4_residual(&self.dsp, source, &pred, x, y, &self.quantizers, &i4.levels)
            }
            (None, None) => transform_macroblock(
                &self.dsp,
                source,
                &pred,
                x,
                y,
                ResidualKind::Intra16x16,
                &self.quantizers,
            ),
            (None, Some(_)) => {
                let kind = choose_inter_transform(&self.dsp, source, &pred, x, y);
                transform_macroblock(&self.dsp, source, &pred, x, y, kind, &self.quantizers)
            }
        };
        let coded = match mv {
            None => {
                let modes = intra_modes.expect("intra macroblocks have modes");
                match &intra_4x4 {
                    Some(i4) => CodedMb::Intra4x4 {
                        luma_modes: i4.modes,
                        chroma: modes.chroma,
                        residual: &residual,
                    },
                    None => CodedMb::Intra16x16 {
                        modes,
                        residual: &residual,
                    },
                }
            }
            // P_Skip: the skip vector and nothing to code (§7.4.4).
            Some(mv) if mv == skip_mv(&nb) && residual.is_empty() => CodedMb::Skip(mv),
            Some(mv) => {
                let mvp = predict_mv(&nb);
                CodedMb::Inter {
                    mv,
                    mvd: Mv {
                        x: mv.x - mvp.x,
                        y: mv.y - mvp.y,
                    },
                    residual: &residual,
                }
            }
        };
        if matches!(coded, CodedMb::Skip(_)) {
            write_prediction(recon, &pred, x, y);
        } else {
            reconstruct_macroblock(&self.dsp, recon, &pred, x, y, &residual, &self.quantizers);
        }

        let cabac = self.cabac.as_mut().expect("encode_block outside a frame");
        let info = write_macroblock(cabac, self.slice, &coded, &nb);
        // end_of_slice_flag (§7.3.4): the single slice ends after the last
        // macroblock of the picture.
        cabac.encode_terminate(index + 1 == self.params.mb_count());
        self.mbs[index] = Some(info);
    }

    fn loop_filter_frame(&mut self, recon: &mut Picture) {
        deblock_picture(recon, &self.mbs, self.params.mb_cols, self.qp);
    }

    fn end_frame(&mut self) -> Vec<u8> {
        let cabac = self.cabac.take().expect("end_frame without begin_frame");
        let nal = if self.slice == SliceKind::I {
            NAL_IDR_SLICE
        } else {
            NAL_NON_IDR_SLICE
        };
        write_nal_unit(&[nal], &cabac.finish(), &mut self.access_unit);
        std::mem::take(&mut self.access_unit)
    }
}

/// Approximate bits of one `mvd` component (UEG3 with a 9-bin unary prefix,
/// §9.3.2.3; context-coded prefix bins counted as one bit each).
fn mvd_bits(d: i32) -> f32 {
    let a = d.unsigned_abs();
    if a == 0 {
        return 1.0;
    }
    let prefix = a.min(9) as f32 + if a < 9 { 1.0 } else { 0.0 };
    let suffix = if a >= 9 {
        2.0 * ((a - 9) / 8 + 1).ilog2() as f32 + 4.0
    } else {
        0.0
    };
    prefix + suffix + 1.0 // sign
}
