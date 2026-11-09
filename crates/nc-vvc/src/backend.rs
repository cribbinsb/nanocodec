//! VVC backend callbacks for the ordinary shared-engine partition walk.
use crate::{
    cabac::CabacWriter, contexts::Contexts, headers, inter, motion::MotionGrid, recon, syntax,
};
use nc_common::{Picture, PlaneIndex};
use nc_dsp::{Dsp, Filter};
use nc_encoder::{
    Block, BlockDecision, Codec, CodecBackend, ConfigError, EncoderConfig, FramePlan, FrameType,
    Mv, PredictionMode, StreamSignal,
};

/// Experimental VVC backend: one intra or forward-inter CU per 32x32 CTU.
///
/// The shared engine owns traversal, frame planning, rate control and padding.
/// Residuals currently retain only DCT-II DC; expect visibly coarse pictures.
#[derive(Debug)]
pub struct VvcBackend {
    width: usize,
    height: usize,
    qp: u32,
    inter: bool,
    poc: u8,
    next_poc: u8,
    lambda: f32,
    dsp: Dsp,
    motion: MotionGrid,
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
            contexts: Contexts::new(config.quantizer, false),
            inter: false,
            poc: 0,
            next_poc: 0,
            lambda: 1.,
            dsp: Dsp::new(),
            motion: MotionGrid::new(config.width, config.height),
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
    fn supports_inter(&self) -> bool {
        true
    }
    fn luma_filter(&self) -> Option<Filter> {
        Some(Filter::HevcLuma)
    }
    fn lambda(&self) -> f32 {
        self.lambda
    }
    fn mv_candidates(&mut self, block: &Block, out: &mut Vec<Mv>) {
        let p = self.motion.predictors(block.x, block.y);
        out.push(p.merge);
        out.extend(p.amvp);
    }
    fn skip_vector(&mut self, block: &Block) -> Option<Mv> {
        Some(self.motion.predictors(block.x, block.y).merge)
    }
    fn mode_bits(&self, block: &Block, mode: &PredictionMode) -> f32 {
        let p = self.motion.predictors(block.x, block.y);
        let c = &self.contexts;
        match *mode {
            PredictionMode::IntraDc => {
                c.skip[p.skip_ctx].bits(false)
                    + c.intra[p.intra_ctx].bits(true)
                    + c.mpm.bits(true)
                    + c.planar.bits(true)
                    + 1.
                    + c.chroma_mode.bits(false)
            }
            PredictionMode::Inter(mv) if mv == p.merge => c.skip[p.skip_ctx].bits(true),
            PredictionMode::Inter(mv) => {
                c.skip[p.skip_ctx].bits(false)
                    + c.intra[p.intra_ctx].bits(false)
                    + c.merge.bits(false)
                    + p.amvp
                        .iter()
                        .enumerate()
                        .map(|(i, &pred)| syntax::mvd_bits(c, mv, pred) + c.mvp.bits(i != 0))
                        .fold(f32::INFINITY, f32::min)
            }
        }
    }
    fn relative_quantizer(&self) -> f32 {
        self.qp as f32 / headers::MAX_QP as f32
    }
    fn begin_frame(&mut self, plan: &FramePlan) {
        self.qp = plan.quantizer;
        self.cabac = CabacWriter::new();
        self.inter = plan.frame_type == FrameType::Inter;
        self.poc = if self.inter { self.next_poc } else { 0 };
        // Conventional QP-domain Lagrangian model, also used by the HEVC backend.
        self.lambda = 0.57 * 2f32.powf((self.qp as f32 - 12.) / 3.) * plan.lambda_scale;
        self.contexts = Contexts::new(self.qp, self.inter);
        self.motion.reset();
    }
    fn begin_superblock(&mut self, x: usize, _y: usize) {
        self.motion.begin_ctu(x);
    }
    fn write_partition(&mut self, _node: &Block, split: bool) {
        assert!(!split, "VVC minimum QT is one CTU");
    }
    fn encode_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Picture,
        reference: Option<&Picture>,
        reconstruction: &mut Picture,
    ) {
        let mut levels = [0; 3];
        for plane in PlaneIndex::ALL {
            let shift = usize::from(plane != PlaneIndex::Y);
            let (x, y) = (block.x >> shift, block.y >> shift);
            let prediction = match decision.mode {
                PredictionMode::IntraDc => recon::prediction(reconstruction, plane, x, y),
                PredictionMode::Inter(mv) => {
                    let side = headers::CTU_SIZE >> shift;
                    let mut prediction = vec![0; side * side];
                    let ref_plane = reference.expect("inter frame reference").plane(plane);
                    if plane == PlaneIndex::Y {
                        inter::predict_luma(
                            &self.dsp,
                            ref_plane,
                            x,
                            y,
                            side,
                            side,
                            mv,
                            &mut prediction,
                        );
                    } else {
                        inter::predict_chroma(
                            &self.dsp,
                            ref_plane,
                            x,
                            y,
                            side,
                            side,
                            mv,
                            &mut prediction,
                        );
                    }
                    prediction
                }
            };
            let level = recon::choose_level(source, plane, x, y, &prediction, self.qp);
            recon::store(reconstruction, plane, x, y, &prediction, level, self.qp);
            levels[plane as usize] = level;
        }
        let p = self.motion.predictors(block.x, block.y);
        let (merge, mvp) = match decision.mode {
            PredictionMode::IntraDc => (false, 0),
            PredictionMode::Inter(mv) => (
                mv == p.merge,
                usize::from(
                    syntax::mvd_bits(&self.contexts, mv, p.amvp[1]) + self.contexts.mvp.bits(true)
                        < syntax::mvd_bits(&self.contexts, mv, p.amvp[0])
                            + self.contexts.mvp.bits(false),
                ),
            ),
        };
        let skip = merge && levels == [0; 3];
        syntax::block(
            &mut self.cabac,
            &mut self.contexts,
            self.inter,
            &p,
            syntax::Coding {
                mode: decision.mode,
                levels,
                merge,
                skip,
                mvp,
            },
        );
        self.motion.record(block.x, block.y, decision.mode, skip);
    }
    fn commit_frame(&mut self) {
        // Recode attempts and dropped frames must not advance the reference POC.
        self.next_poc = self.poc.wrapping_add(1);
    }
    fn end_frame(&mut self) -> Vec<u8> {
        self.cabac.encode_terminate(true);
        let mut coded = std::mem::take(&mut self.cabac).finish();
        coded.trailing_bits();
        let mut slice = headers::slice(self.qp, self.inter, self.poc);
        slice.extend(coded.into_bytes());
        let mut out = Vec::new();
        if !self.inter {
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
        }
        headers::nal(
            if self.inter {
                headers::TRAIL_NUT
            } else {
                headers::IDR_N_LP
            },
            &slice,
            &mut out,
        );
        out
    }
}
