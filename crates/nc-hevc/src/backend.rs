//! The HEVC [`CodecBackend`]: IDR pictures of DC-predicted, DCT-coded CUs.
//!
//! Per frame: one access unit = VPS + SPS + PPS + one `IDR_W_RADL` slice
//! segment covering the picture. Per CTU, `coding_quadtree()` (HEVC
//! §7.3.8.4) with `split_cu_flag` where it is not inferred; per CU,
//! `coding_unit()` (§7.3.8.5) with a single 2Nx2N intra PU in `INTRA_DC`,
//! chroma in DM mode, and one transform unit equal to the CU
//! (`max_transform_hierarchy_depth_intra = 0`, CUs of at most 32x32).
//! Deblocking and SAO are off in this first stage.

use nc_common::{BitWriter, Picture, PlaneIndex, nal};
use nc_encoder::{
    Block, BlockDecision, CodecBackend, ConfigError, EncoderConfig, FramePlan, PredictionMode,
};

use crate::cabac::CabacWriter;
use crate::contexts::Contexts;
use crate::headers::{
    LOG2_CTB, LOG2_MIN_CB, NalType, StreamInfo, idr_slice_header, level_idc, nal_header, pps, sps,
    vps,
};
use crate::predict::predict_dc;
use crate::quant::{chroma_qp, dequantize, quantize};
use crate::residual::write_residual;
use crate::scan::Scans;
use crate::transform::{forward, inverse};

/// Largest leaf CU: the transform tree is not split, and the largest
/// transform is 32x32.
const MAX_BLOCK_LOG2: u8 = 5;
/// QP range of 8-bit HEVC.
const QP_MIN: u32 = 0;
const QP_MAX: u32 = 51;
/// `mpm_idx` of `INTRA_DC`: with every neighbour DC (or unavailable, which
/// also counts as DC), the candidate list is {Planar, DC, Angular 26}
/// (HEVC §8.4.2), so DC is entry 1.
const MPM_IDX_DC: u32 = 1;
/// `mpm_idx` truncated-rice binarisation of 1 (cMax 2): bins "10".
const MPM_IDX_DC_BINS: (u32, u32) = (0b10, 2);
/// `intra_chroma_pred_mode` 4 (DM: chroma follows luma) is the single bin 0.
const CHROMA_PRED_MODE_DM_BIN: bool = false;

/// One plane's quantised residual for a block.
struct PlaneResidual {
    log2: u8,
    levels: Vec<i32>,
    coded: bool,
}

/// The HEVC backend.
#[derive(Debug)]
pub struct HevcBackend {
    info: StreamInfo,
    luma_qp: i32,
    chroma_qp: i32,
    scans: Scans,
    contexts: Contexts,
    writer: CabacWriter,
    /// `CtDepth` per minimum CU (8x8), raster order, for `split_cu_flag`
    /// contexts.
    ct_depth: Vec<u8>,
    depth_cols: usize,
    /// CTUs started in the current slice, for `end_of_slice_segment_flag`.
    ctus_started: usize,
}

impl CodecBackend for HevcBackend {
    fn new(config: &EncoderConfig) -> Result<Self, ConfigError> {
        if !(QP_MIN..=QP_MAX).contains(&config.quantizer) {
            return Err(ConfigError::Quantizer {
                value: config.quantizer,
                min: QP_MIN,
                max: QP_MAX,
            });
        }
        if !(LOG2_MIN_CB as u8..=MAX_BLOCK_LOG2).contains(&config.block_log2) {
            return Err(ConfigError::BlockSize(config.block_log2));
        }
        let fps = f64::from(config.frame_rate.num) / f64::from(config.frame_rate.den.max(1));
        let qp = config.quantizer as i32;
        let info = StreamInfo {
            width: config.width,
            height: config.height,
            level_idc: level_idc(config.width, config.height, fps),
            init_qp: qp,
        };
        let depth_cols = config.width.div_ceil(1 << LOG2_MIN_CB);
        let depth_rows = config.height.div_ceil(1 << LOG2_MIN_CB);
        Ok(Self {
            info,
            luma_qp: qp,
            chroma_qp: chroma_qp(qp),
            scans: Scans::new(),
            contexts: Contexts::for_intra_slice(qp),
            writer: CabacWriter::new(),
            ct_depth: vec![0; depth_cols * depth_rows],
            depth_cols,
            ctus_started: 0,
        })
    }

    fn superblock_log2(&self) -> u8 {
        LOG2_CTB as u8
    }

    fn min_block_log2(&self) -> u8 {
        LOG2_MIN_CB as u8
    }

    fn begin_frame(&mut self, _plan: &FramePlan) {
        // Contexts are initialised at the start of every slice (§9.3.2.2).
        self.contexts = Contexts::for_intra_slice(self.luma_qp);
        self.writer = CabacWriter::new();
        self.ct_depth.fill(0);
        self.ctus_started = 0;
    }

    fn begin_superblock(&mut self, _x: usize, _y: usize) {
        if self.ctus_started > 0 {
            // end_of_slice_segment_flag of the previous CTU (§7.3.8.1).
            self.writer.encode_terminate(false);
        }
        self.ctus_started += 1;
    }

    fn write_partition(&mut self, node: &Block, split: bool) {
        // split_cu_flag is present only for nodes inside the picture and
        // above the minimum size (§7.3.8.4); otherwise it is inferred.
        let present =
            node.log2_size > LOG2_MIN_CB as u8 && node.is_inside(self.info.width, self.info.height);
        if present {
            let ctx_inc = self.split_ctx_inc(node);
            self.writer
                .encode_bin(&mut self.contexts.split_cu_flag[ctx_inc], split);
        }
    }

    fn encode_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Picture,
        _reference: Option<&Picture>,
        recon: &mut Picture,
    ) {
        assert_eq!(
            decision.mode,
            PredictionMode::IntraDc,
            "only intra DC is implemented"
        );
        let [luma, cb, cr] = [PlaneIndex::Y, PlaneIndex::U, PlaneIndex::V]
            .map(|p| self.code_plane(block, p, source, recon));
        let ctx = &mut self.contexts;
        let w = &mut self.writer;

        // coding_unit(): I slice, so no skip flag and no pred_mode_flag.
        if block.log2_size == LOG2_MIN_CB as u8 {
            w.encode_bin(&mut ctx.part_mode, true); // PART_2Nx2N
        }
        w.encode_bin(&mut ctx.prev_intra_luma_pred_flag, true);
        debug_assert_eq!(MPM_IDX_DC, 1);
        w.encode_bypass(MPM_IDX_DC_BINS.0, MPM_IDX_DC_BINS.1);
        w.encode_bin(&mut ctx.intra_chroma_pred_mode, CHROMA_PRED_MODE_DM_BIN);

        // transform_tree() at trafoDepth 0: split_transform_flag is
        // inferred 0, chroma flags are present because log2TrafoSize > 2.
        w.encode_bin(&mut ctx.cbf_chroma[0], cb.coded);
        w.encode_bin(&mut ctx.cbf_chroma[0], cr.coded);
        w.encode_bin(&mut ctx.cbf_luma[1], luma.coded);
        // transform_unit(): residuals in Y, Cb, Cr order (§7.3.8.10).
        for (residual, is_luma) in [(&luma, true), (&cb, false), (&cr, false)] {
            if residual.coded {
                write_residual(
                    w,
                    ctx,
                    self.scans.get(residual.log2),
                    &residual.levels,
                    is_luma,
                );
            }
        }
        self.record_depth(block);
    }

    fn end_frame(&mut self) -> Vec<u8> {
        // end_of_slice_segment_flag = 1 after the last CTU, then
        // rbsp_slice_segment_trailing_bits().
        let mut cabac = std::mem::take(&mut self.writer);
        cabac.encode_terminate(true);
        let mut data = cabac.finish();
        data.trailing_bits();

        let mut slice = BitWriter::new();
        idr_slice_header(&mut slice);
        let mut rbsp = slice.into_bytes();
        rbsp.extend_from_slice(&data.into_bytes());

        let mut unit = Vec::with_capacity(rbsp.len() + 128);
        nal::write_nal_unit(&nal_header(NalType::Vps), &vps(&self.info), &mut unit);
        nal::write_nal_unit(&nal_header(NalType::Sps), &sps(&self.info), &mut unit);
        nal::write_nal_unit(&nal_header(NalType::Pps), &pps(&self.info), &mut unit);
        nal::write_nal_unit(&nal_header(NalType::IdrWRadl), &rbsp, &mut unit);
        unit
    }
}

impl HevcBackend {
    /// Predict, transform, quantise and reconstruct one plane of a CU.
    fn code_plane(
        &self,
        block: &Block,
        plane: PlaneIndex,
        source: &Picture,
        recon: &mut Picture,
    ) -> PlaneResidual {
        let is_luma = plane == PlaneIndex::Y;
        let shift = usize::from(!is_luma);
        let (x0, y0) = (block.x >> shift, block.y >> shift);
        let log2 = block.log2_size - shift as u8;
        let n = 1usize << log2;
        let qp = if is_luma {
            self.luma_qp
        } else {
            self.chroma_qp
        };

        let mut pred = vec![0u8; n * n];
        predict_dc(recon.plane(plane), x0, y0, n, is_luma, &mut pred);
        let src = source.plane(plane).view();
        let residual: Vec<i16> = (0..n * n)
            .map(|i| i16::from(src.row(y0 + i / n)[x0 + i % n]) - i16::from(pred[i]))
            .collect();
        let mut levels = vec![0i32; n * n];
        forward(log2, &residual, &mut levels);
        quantize(&mut levels, qp, log2);
        let coded = levels.iter().any(|&l| l != 0);

        let mut out = recon.plane_mut(plane).view_mut();
        if coded {
            let mut scaled = vec![0i32; n * n];
            dequantize(&levels, qp, log2, &mut scaled);
            let mut decoded = vec![0i32; n * n];
            inverse(log2, &scaled, &mut decoded);
            for row in 0..n {
                let dst = &mut out.row_mut(y0 + row)[x0..x0 + n];
                let span = row * n..(row + 1) * n;
                for ((d, &p), &res) in dst.iter_mut().zip(&pred[span.clone()]).zip(&decoded[span]) {
                    *d = (i32::from(p) + res).clamp(0, 255) as u8;
                }
            }
        } else {
            for row in 0..n {
                out.row_mut(y0 + row)[x0..x0 + n].copy_from_slice(&pred[row * n..(row + 1) * n]);
            }
        }
        PlaneResidual {
            log2,
            levels,
            coded,
        }
    }

    /// `ctxInc` of `split_cu_flag` (HEVC §9.3.4.2.2): one for each of the
    /// left and above neighbours that is available and deeper than `node`.
    fn split_ctx_inc(&self, node: &Block) -> usize {
        let depth = LOG2_CTB as u8 - node.log2_size;
        let (col, row) = (node.x >> LOG2_MIN_CB, node.y >> LOG2_MIN_CB);
        let left = col > 0 && self.ct_depth[row * self.depth_cols + col - 1] > depth;
        let above = row > 0 && self.ct_depth[(row - 1) * self.depth_cols + col] > depth;
        usize::from(left) + usize::from(above)
    }

    /// Store `CtDepth` of a coded CU for later neighbours.
    fn record_depth(&mut self, block: &Block) {
        let depth = LOG2_CTB as u8 - block.log2_size;
        let side = block.size() >> LOG2_MIN_CB;
        let (col0, row0) = (block.x >> LOG2_MIN_CB, block.y >> LOG2_MIN_CB);
        for row in row0..row0 + side {
            let start = row * self.depth_cols + col0;
            self.ct_depth[start..start + side].fill(depth);
        }
    }
}
