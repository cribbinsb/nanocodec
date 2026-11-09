//! VVC backend callbacks for the ordinary shared-engine partition walk.
use crate::{cabac::CabacWriter, contexts::Contexts, headers, recon, syntax};
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Block, BlockDecision, Codec, CodecBackend, ConfigError, EncoderConfig, FramePlan, StreamSignal,
};

/// Experimental all-intra VVC backend: one DC-predicted CU per 32x32 CTU.
///
/// The shared engine owns traversal, frame planning, rate control and padding.
/// Residuals currently retain only DCT-II DC; expect visibly coarse pictures.
#[derive(Debug)]
pub struct VvcBackend {
    width: usize,
    height: usize,
    qp: u32,
    cabac: CabacWriter,
    contexts: Contexts,
}
impl CodecBackend for VvcBackend {
    const RECODE: bool = true;
    fn new(config: &EncoderConfig) -> Result<Self, ConfigError> {
        if config.codec != Codec::Vvc {
            return Err(ConfigError::Unsupported("VvcBackend requires Codec::Vvc"));
        }
        if config.width > headers::MAX_DIMENSION || config.height > headers::MAX_DIMENSION {
            return Err(ConfigError::Unsupported(
                "experimental VVC dimensions are limited to 4096",
            ));
        }
        if config.quantizer > headers::MAX_QP {
            return Err(ConfigError::Quantizer {
                value: config.quantizer,
                min: 0,
                max: headers::MAX_QP,
            });
        }
        if config.signal != StreamSignal::default() {
            return Err(ConfigError::Unsupported(
                "experimental VVC has no colour/timing VUI yet",
            ));
        }
        if config.key_qp_offset.is_some() {
            return Err(ConfigError::Unsupported(
                "experimental VVC has no key QP offset",
            ));
        }
        Ok(Self {
            width: config.width,
            height: config.height,
            qp: config.quantizer,
            cabac: CabacWriter::new(),
            contexts: Contexts::new(config.quantizer),
        })
    }
    fn superblock_log2(&self) -> u8 {
        headers::CTU_LOG2
    }
    fn min_block_log2(&self) -> u8 {
        headers::CTU_LOG2
    }
    fn coded_size(&self, width: usize, height: usize) -> (usize, usize) {
        headers::coded_size(width, height)
    }
    fn loop_filter_reach(&self) -> usize {
        0
    }
    fn relative_quantizer(&self) -> f32 {
        self.qp as f32 / headers::MAX_QP as f32
    }
    fn begin_frame(&mut self, plan: &FramePlan) {
        self.qp = plan.quantizer;
        self.cabac = CabacWriter::new();
        self.contexts = Contexts::new(self.qp);
    }
    fn begin_superblock(&mut self, _x: usize, _y: usize) {}
    fn write_partition(&mut self, _node: &Block, split: bool) {
        assert!(!split, "VVC minimum QT is one CTU");
    }
    fn encode_block(
        &mut self,
        block: &Block,
        _decision: &BlockDecision,
        source: &Picture,
        _reference: Option<&Picture>,
        reconstruction: &mut Picture,
    ) {
        let mut levels = [0; 3];
        for plane in PlaneIndex::ALL {
            let shift = usize::from(plane != PlaneIndex::Y);
            let (x, y) = (block.x >> shift, block.y >> shift);
            let prediction = recon::prediction(reconstruction, plane, x, y);
            let level = recon::choose_level(source, plane, x, y, &prediction, self.qp);
            recon::store(reconstruction, plane, x, y, &prediction, level, self.qp);
            levels[plane as usize] = level;
        }
        syntax::block(&mut self.cabac, &mut self.contexts, levels);
    }
    fn end_frame(&mut self) -> Vec<u8> {
        self.cabac.encode_terminate(true);
        let mut coded = std::mem::take(&mut self.cabac).finish();
        coded.trailing_bits();
        let mut slice = headers::slice(self.qp);
        slice.extend(coded.into_bytes());
        let mut out = Vec::new();
        headers::nal(
            headers::SPS_NUT,
            &headers::sps(self.width, self.height),
            &mut out,
        );
        headers::nal(
            headers::PPS_NUT,
            &headers::pps(self.width, self.height),
            &mut out,
        );
        headers::nal(headers::IDR_N_LP, &slice, &mut out);
        out
    }
}
