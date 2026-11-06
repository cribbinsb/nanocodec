//! The H.264 [`CodecBackend`]: IDR pictures of `I_16x16` DC macroblocks.
//!
//! Per frame: one access unit = SPS + PPS + one IDR slice (NAL unit types
//! 7, 8 and 5, H.264 Table 7-1), every macroblock coded with CABAC. The
//! engine walks 16x16 "superblocks", which are exactly the macroblocks in
//! raster (= decoding) order.

use nc_common::Picture;
use nc_common::nal::write_nal_unit;
use nc_encoder::{
    Block, BlockDecision, CodecBackend, ConfigError, EncoderConfig, FramePlan, PredictionMode,
};

use crate::cabac::CabacEncoder;
use crate::macroblock::{MbInfo, Neighbours, code_macroblock, write_macroblock};
use crate::params::{
    StreamParams, idr_slice_header, picture_parameter_set, sequence_parameter_set,
};
use crate::tables::chroma_qp;
use crate::transform::Quantizer;

/// Macroblock size.
const MB_LOG2: u8 = 4;
const MB_SIZE: usize = 1 << MB_LOG2;
/// QP range (8-bit video: 0..=51).
const QP_MAX: u32 = 51;

/// NAL unit headers (§7.3.1): `nal_ref_idc` 3 and the unit type.
const NAL_SPS: u8 = 0x67;
const NAL_PPS: u8 = 0x68;
const NAL_IDR_SLICE: u8 = 0x65;

/// The H.264 backend.
#[derive(Debug)]
pub struct H264Backend {
    params: StreamParams,
    qp: u8,
    luma_q: Quantizer,
    chroma_q: Quantizer,
    /// Context state of every coded macroblock of the current picture.
    mbs: Vec<Option<MbInfo>>,
    /// `idr_pic_id`, alternating so consecutive IDR pictures differ (§7.4.3).
    idr_pic_id: u32,
    cabac: Option<CabacEncoder>,
    access_unit: Vec<u8>,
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
            mbs: vec![None; params.mb_count()],
            params,
            qp,
            luma_q: Quantizer::new(qp),
            chroma_q: Quantizer::new(chroma_qp(qp)),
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

    fn begin_frame(&mut self, _plan: &FramePlan) {
        // Every frame is an IDR picture, preceded by its parameter sets.
        self.access_unit.clear();
        write_nal_unit(
            &[NAL_SPS],
            &sequence_parameter_set(&self.params),
            &mut self.access_unit,
        );
        write_nal_unit(&[NAL_PPS], &picture_parameter_set(), &mut self.access_unit);
        let header = idr_slice_header(self.idr_pic_id, self.qp);
        self.idr_pic_id ^= 1;
        self.cabac = Some(CabacEncoder::new(header, self.qp));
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
        _reference: Option<&Picture>,
        recon: &mut Picture,
    ) {
        debug_assert_eq!(block.log2_size, MB_LOG2);
        debug_assert_eq!(decision.mode, PredictionMode::IntraDc);
        let (col, row) = (block.x / MB_SIZE, block.y / MB_SIZE);
        let levels = code_macroblock(source, recon, block.x, block.y, self.luma_q, self.chroma_q);

        let cols = self.params.mb_cols;
        let index = row * cols + col;
        let neighbours = Neighbours {
            left: (col > 0).then(|| self.mbs[index - 1].as_ref()).flatten(),
            above: (row > 0).then(|| self.mbs[index - cols].as_ref()).flatten(),
        };
        let cabac = self.cabac.as_mut().expect("encode_block outside a frame");
        let info = write_macroblock(cabac, &levels, neighbours);
        // end_of_slice_flag (§7.3.4): the single slice ends after the last
        // macroblock of the picture.
        cabac.encode_terminate(index + 1 == self.params.mb_count());
        self.mbs[index] = Some(info);
    }

    fn end_frame(&mut self) -> Vec<u8> {
        let cabac = self.cabac.take().expect("end_frame without begin_frame");
        write_nal_unit(&[NAL_IDR_SLICE], &cabac.finish(), &mut self.access_unit);
        std::mem::take(&mut self.access_unit)
    }
}
