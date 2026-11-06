//! The HEVC [`CodecBackend`]: IDR pictures and P pictures of 2Nx2N CUs.
//!
//! Per frame: one access unit holding one slice segment that covers the
//! picture — an `IDR_W_RADL` I slice (preceded by VPS, SPS and PPS) or a
//! `TRAIL_R` P slice predicted from the previous picture. Per CTU,
//! `coding_quadtree()` (HEVC §7.3.8.4); per CU, `coding_unit()` (§7.3.8.5)
//! with a single 2Nx2N prediction unit:
//! - intra: `INTRA_DC`, chroma in DM mode;
//! - inter: skip (merge, no residual), merge with residual, or AMVP with a
//!   motion vector difference, one reference picture.
//!
//! Transform units equal the CU up to 32x32; a 64x64 CU is split into four
//! 32x32 transform units (the split is implied, §7.3.8.8). The deblocking
//! filter runs after the last CU; SAO is off.

use nc_common::{BitWriter, Picture, PlaneIndex, nal};
use nc_dsp::Dsp;
use nc_encoder::{
    Block, BlockDecision, CodecBackend, ConfigError, EncoderConfig, FramePlan, FrameType, Mv,
    PredictionMode,
};

use crate::cabac::CabacWriter;
use crate::contexts::{Contexts, SliceKind};
use crate::deblock::deblock;
use crate::grid::{Cell, Grid};
use crate::headers::{
    LOG2_CTB, LOG2_MAX_TB, LOG2_MIN_CB, NalType, POC_LSB_BITS, SIGN_DATA_HIDING, StreamInfo,
    idr_slice_header, level_idc, nal_header, p_slice_header, pps, sps, vps,
};
use crate::inter::{predict_chroma, predict_luma};
use crate::mvpred::{AMVP_CANDIDATES, MAX_MERGE_CANDIDATES, amvp_candidates, merge_candidates};
use crate::predict::predict_dc;
use crate::quant::{chroma_qp, dequantize, hide_signs, largest_zero_coefficient, quantize};
use crate::residual::write_residual;
use crate::scan::Scans;
use crate::transform::{MAX_COEFFS, forward, forward_bound, inverse};

/// Luma samples of the largest CU (the CTU).
const CTU_SAMPLES: usize = 1 << (2 * LOG2_CTB);
/// Largest leaf CU: the CTU.
const MAX_BLOCK_LOG2: u8 = LOG2_CTB as u8;
/// QP range of 8-bit HEVC.
const QP_MIN: u32 = 0;
const QP_MAX: u32 = 51;
/// `mpm_idx` truncated-rice binarisation of 1 (cMax 2): bins "10". With
/// every neighbour DC, inter or unavailable (all of which count as DC), the
/// candidate list is {Planar, DC, Angular 26} (HEVC §8.4.2), so DC is entry 1.
const MPM_IDX_DC_BINS: (u32, u32) = (0b10, 2);
/// `intra_chroma_pred_mode` 4 (DM: chroma follows luma) is the single bin 0.
const CHROMA_PRED_MODE_DM_BIN: bool = false;
/// Lagrange multiplier at QP 12 in squared-error units per bit; it doubles
/// every 3 QP (the HM model, λ = 0.57 · 2^((QP − 12) / 3)).
const LAMBDA_AT_QP12: f32 = 0.57;
/// Key frames are coded this many QP finer than the configured QP, which
/// applies to P frames. Key frames are referenced (directly or through the
/// chain) by every following frame, so their quality pays off many times
/// (SVT-AV1 CQP scales the key-frame quantiser step by 0.24, about −12 QP).
/// Measured on the quick suite: see the commit message.
const KEY_FRAME_QP_OFFSET: i32 = 12;
/// Exp-Golomb order of `abs_mvd_minus2` (§9.3.3.x, EG1).
const MVD_EG_ORDER: u32 = 1;

/// Approximate signalling cost of the CU-level syntax, in bits, for mode
/// ranking only.
mod cost {
    /// `cu_skip_flag` (P slices).
    pub const SKIP_FLAG: f32 = 1.0;
    /// `pred_mode_flag` + `part_mode`.
    pub const MODE_AND_PART: f32 = 2.0;
    /// `merge_flag` or `mvp_l0_flag`.
    pub const FLAG: f32 = 1.0;
    /// DC intra: MPM flag and index, chroma mode.
    pub const INTRA_DC: f32 = 4.0;
    /// `merge_idx` with two candidates: one bin.
    pub const MERGE_IDX: f32 = 1.0;
}

/// One plane's quantised residual for a transform block.
struct PlaneResidual {
    log2: u8,
    levels: Vec<i32>,
    coded: bool,
}

/// The three residual blocks of one transform unit.
struct TransformUnit {
    x: usize,
    y: usize,
    log2: u8,
    luma: PlaneResidual,
    cb: PlaneResidual,
    cr: PlaneResidual,
}

impl TransformUnit {
    fn coded(&self) -> bool {
        self.luma.coded || self.cb.coded || self.cr.coded
    }
}

/// Predictor lists of the block the engine is currently deciding.
#[derive(Debug, Clone, Copy)]
struct Predictors {
    x: usize,
    y: usize,
    log2: u8,
    merge: [Mv; MAX_MERGE_CANDIDATES],
    amvp: [Mv; AMVP_CANDIDATES],
}

/// The HEVC backend.
#[derive(Debug)]
pub struct HevcBackend {
    info: StreamInfo,
    slice: SliceKind,
    /// QP of the current slice.
    qp: i32,
    /// Picture order count of the current picture (0 at each IDR).
    poc: u32,
    scans: Scans,
    contexts: Contexts,
    writer: CabacWriter,
    grid: Grid,
    /// The previous picture's grid: the collocated motion for TMVP.
    col_grid: Grid,
    next_cu: u32,
    next_tu: u32,
    /// CTUs started in the current slice, for `end_of_slice_segment_flag`.
    ctus_started: usize,
    current: Option<Predictors>,
    /// Pixel kernels (motion compensation), chosen for this CPU.
    dsp: Dsp,
    /// Inter prediction of the current CU, per plane (allocated once).
    inter_pred: [Vec<u8>; 3],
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
        Ok(Self {
            info,
            slice: SliceKind::Intra,
            qp,
            poc: 0,
            scans: Scans::new(),
            contexts: Contexts::for_slice(SliceKind::Intra, qp),
            writer: CabacWriter::new(),
            grid: Grid::new(config.width, config.height),
            col_grid: Grid::new(config.width, config.height),
            next_cu: 0,
            next_tu: 0,
            ctus_started: 0,
            current: None,
            dsp: Dsp::new(),
            inter_pred: [
                vec![0; CTU_SAMPLES],
                vec![0; CTU_SAMPLES / 4],
                vec![0; CTU_SAMPLES / 4],
            ],
        })
    }

    fn superblock_log2(&self) -> u8 {
        LOG2_CTB as u8
    }

    fn min_block_log2(&self) -> u8 {
        LOG2_MIN_CB as u8
    }

    fn supports_inter(&self) -> bool {
        true
    }

    fn lambda(&self) -> f32 {
        LAMBDA_AT_QP12 * 2f32.powf((self.qp - 12) as f32 / 3.0)
    }

    fn relative_quantizer(&self) -> f32 {
        self.qp as f32 / QP_MAX as f32
    }

    fn partition_bits(&self, node: &Block, split: bool) -> f32 {
        if self.split_flag_present(node) {
            self.contexts.split_cu_flag[self.split_ctx_inc(node)].bits(split)
        } else {
            0.0
        }
    }

    fn mv_candidates(&mut self, block: &Block, out: &mut Vec<Mv>) {
        let p = self.predictors(block);
        self.current = Some(p);
        // Merge candidates cost almost nothing to signal; AMVP predictors
        // cost only a zero vector difference.
        out.extend(p.merge.iter().chain(&p.amvp).copied());
    }

    fn mode_bits(&self, block: &Block, mode: &PredictionMode) -> f32 {
        let min_size = block.log2_size == LOG2_MIN_CB as u8;
        match *mode {
            PredictionMode::IntraDc => {
                // part_mode is only coded for minimum-size intra CUs.
                let part = if min_size { 0.0 } else { -1.0 };
                cost::SKIP_FLAG + cost::MODE_AND_PART + cost::INTRA_DC + part
            }
            PredictionMode::Inter(mv) => {
                let p = self
                    .current
                    .filter(|c| (c.x, c.y, c.log2) == (block.x, block.y, block.log2_size))
                    .unwrap_or_else(|| self.predictors(block));
                if p.merge.contains(&mv) {
                    // Skip, or merge with residual: `merge_idx` is one bin
                    // with two candidates.
                    cost::SKIP_FLAG + cost::MERGE_IDX
                } else {
                    let mvd = p
                        .amvp
                        .iter()
                        .map(|&pred| mvd_bits(mv, pred))
                        .fold(f32::INFINITY, f32::min);
                    cost::SKIP_FLAG + cost::MODE_AND_PART + 2.0 * cost::FLAG + mvd
                }
            }
        }
    }

    fn begin_frame(&mut self, plan: &FramePlan) {
        match plan.frame_type {
            FrameType::Key => {
                self.slice = SliceKind::Intra;
                self.poc = 0;
            }
            FrameType::Inter => {
                self.slice = SliceKind::Predicted;
                self.poc += 1;
            }
        }
        self.qp = match plan.frame_type {
            FrameType::Key => (plan.quantizer as i32 - KEY_FRAME_QP_OFFSET).max(QP_MIN as i32),
            FrameType::Inter => plan.quantizer as i32,
        };
        // Contexts are initialised at the start of every slice (§9.3.2.2).
        self.contexts = Contexts::for_slice(self.slice, self.qp);
        self.writer = CabacWriter::new();
        // The previous picture (the only reference) is the collocated
        // picture of the next one.
        std::mem::swap(&mut self.grid, &mut self.col_grid);
        self.grid.reset();
        self.next_cu = 0;
        self.next_tu = 0;
        self.ctus_started = 0;
        self.current = None;
    }

    fn begin_superblock(&mut self, _x: usize, _y: usize) {
        if self.ctus_started > 0 {
            // end_of_slice_segment_flag of the previous CTU (§7.3.8.1).
            self.writer.encode_terminate(false);
        }
        self.ctus_started += 1;
    }

    fn write_partition(&mut self, node: &Block, split: bool) {
        if self.split_flag_present(node) {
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
        reference: Option<&Picture>,
        recon: &mut Picture,
    ) {
        match decision.mode {
            PredictionMode::IntraDc => self.encode_intra_cu(block, source, recon),
            PredictionMode::Inter(mv) => {
                let reference = reference.expect("inter blocks need a reference picture");
                self.encode_inter_cu(block, mv, source, reference, recon);
            }
        }
        self.current = None;
    }

    fn loop_filter_frame(&mut self, recon: &mut Picture) {
        deblock(recon, &self.grid, self.qp);
    }

    fn end_frame(&mut self) -> Vec<u8> {
        // end_of_slice_segment_flag = 1 after the last CTU, then
        // rbsp_slice_segment_trailing_bits().
        let mut cabac = std::mem::take(&mut self.writer);
        cabac.encode_terminate(true);
        let mut data = cabac.finish();
        data.trailing_bits();

        let qp_delta = self.qp - self.info.init_qp;
        let mut header = BitWriter::new();
        let nal_type = match self.slice {
            SliceKind::Intra => {
                idr_slice_header(&mut header, qp_delta);
                NalType::IdrWRadl
            }
            SliceKind::Predicted => {
                let lsb = self.poc & ((1 << POC_LSB_BITS) - 1);
                p_slice_header(&mut header, lsb, qp_delta);
                NalType::TrailR
            }
        };
        let mut rbsp = header.into_bytes();
        rbsp.extend_from_slice(&data.into_bytes());

        let mut unit = Vec::with_capacity(rbsp.len() + 128);
        if self.slice == SliceKind::Intra {
            nal::write_nal_unit(&nal_header(NalType::Vps), &vps(&self.info), &mut unit);
            nal::write_nal_unit(&nal_header(NalType::Sps), &sps(&self.info), &mut unit);
            nal::write_nal_unit(&nal_header(NalType::Pps), &pps(&self.info), &mut unit);
        }
        nal::write_nal_unit(&nal_header(nal_type), &rbsp, &mut unit);
        unit
    }
}

impl HevcBackend {
    fn predictors(&self, block: &Block) -> Predictors {
        let size = block.size();
        Predictors {
            x: block.x,
            y: block.y,
            log2: block.log2_size,
            merge: merge_candidates(&self.grid, Some(&self.col_grid), block.x, block.y, size),
            amvp: amvp_candidates(&self.grid, Some(&self.col_grid), block.x, block.y, size),
        }
    }

    /// An intra DC CU: each transform unit is predicted from the
    /// reconstruction so far, then coded.
    fn encode_intra_cu(&mut self, block: &Block, source: &Picture, recon: &mut Picture) {
        let tus: Vec<TransformUnit> = transform_units(block)
            .into_iter()
            .map(|(x, y, log2)| {
                let [luma, cb, cr] = [PlaneIndex::Y, PlaneIndex::U, PlaneIndex::V].map(|plane| {
                    let (px, py, n) = plane_rect(plane, x, y, log2);
                    let mut pred = [0u8; MAX_COEFFS];
                    predict_dc(
                        recon.plane(plane),
                        px,
                        py,
                        n,
                        plane == PlaneIndex::Y,
                        &mut pred,
                    );
                    self.code_residual(plane, px, py, n, (&pred, n), source, recon, true)
                });
                TransformUnit {
                    x,
                    y,
                    log2,
                    luma,
                    cb,
                    cr,
                }
            })
            .collect();

        if self.slice == SliceKind::Predicted {
            let ctx_inc = self.skip_ctx_inc(block);
            self.writer
                .encode_bin(&mut self.contexts.cu_skip_flag[ctx_inc], false);
            self.writer
                .encode_bin(&mut self.contexts.pred_mode_flag, true); // MODE_INTRA
        }
        let ctx = &mut self.contexts;
        let w = &mut self.writer;
        if block.log2_size == LOG2_MIN_CB as u8 {
            w.encode_bin(&mut ctx.part_mode, true); // PART_2Nx2N
        }
        w.encode_bin(&mut ctx.prev_intra_luma_pred_flag, true);
        w.encode_bypass(MPM_IDX_DC_BINS.0, MPM_IDX_DC_BINS.1);
        w.encode_bin(&mut ctx.intra_chroma_pred_mode, CHROMA_PRED_MODE_DM_BIN);
        self.write_transform_tree(block, &tus, true);
        self.record_cu(
            block,
            Cell {
                intra: true,
                ..Cell::default()
            },
            &tus,
        );
    }

    /// An inter CU predicted with `mv` from `reference`.
    fn encode_inter_cu(
        &mut self,
        block: &Block,
        mv: Mv,
        source: &Picture,
        reference: &Picture,
        recon: &mut Picture,
    ) {
        let predictors = self
            .current
            .filter(|c| (c.x, c.y, c.log2) == (block.x, block.y, block.log2_size))
            .unwrap_or_else(|| self.predictors(block));
        predict_cu(&self.dsp, block, mv, reference, &mut self.inter_pred);
        let tus: Vec<TransformUnit> = transform_units(block)
            .into_iter()
            .map(|(x, y, log2)| {
                let [luma, cb, cr] = [PlaneIndex::Y, PlaneIndex::U, PlaneIndex::V].map(|plane| {
                    let (px, py, size) = plane_rect(plane, x, y, log2);
                    // The transform unit's part of the CU prediction.
                    let (cu_x, cu_y, cu_n) = plane_rect(plane, block.x, block.y, block.log2_size);
                    let start = (py - cu_y) * cu_n + px - cu_x;
                    let pred = &self.inter_pred[plane as usize][start..];
                    self.code_residual(plane, px, py, size, (pred, cu_n), source, recon, false)
                });
                TransformUnit {
                    x,
                    y,
                    log2,
                    luma,
                    cb,
                    cr,
                }
            })
            .collect();
        let residual = tus.iter().any(TransformUnit::coded);
        let merge_idx = predictors.merge.iter().position(|&m| m == mv);

        let skip_ctx = self.skip_ctx_inc(block);
        let ctx = &mut self.contexts;
        let w = &mut self.writer;
        let skip = merge_idx.is_some() && !residual;
        w.encode_bin(&mut ctx.cu_skip_flag[skip_ctx], skip);
        if let (true, Some(idx)) = (skip, merge_idx) {
            write_merge_idx(w, ctx, idx);
        } else {
            w.encode_bin(&mut ctx.pred_mode_flag, false); // MODE_INTER
            w.encode_bin(&mut ctx.part_mode, true); // PART_2Nx2N
            // prediction_unit() (§7.3.8.6).
            w.encode_bin(&mut ctx.merge_flag, merge_idx.is_some());
            if let Some(idx) = merge_idx {
                write_merge_idx(w, ctx, idx);
            } else {
                let (mvp_idx, pred) = predictors
                    .amvp
                    .iter()
                    .copied()
                    .enumerate()
                    .min_by(|a, b| mvd_bits(mv, a.1).total_cmp(&mvd_bits(mv, b.1)))
                    .expect("two AMVP candidates");
                write_mvd(w, ctx, mv, pred);
                w.encode_bin(&mut ctx.mvp_flag, mvp_idx == 1);
                // rqt_root_cbf: a merged 2Nx2N CU always has a residual.
                w.encode_bin(&mut ctx.rqt_root_cbf, residual);
            }
            if residual {
                self.write_transform_tree(block, &tus, false);
            }
        }
        let cell = Cell {
            skip,
            mv,
            ..Cell::default()
        };
        self.record_cu(block, cell, &tus);
    }

    /// Transform, quantise and reconstruct one plane of a transform block
    /// whose prediction is `pred` (samples, row stride). Scratch lives on the
    /// stack; only a coded block's levels are kept (on the heap) for the
    /// syntax writer.
    fn code_residual(
        &self,
        plane: PlaneIndex,
        x: usize,
        y: usize,
        n: usize,
        (pred, pred_stride): (&[u8], usize),
        source: &Picture,
        recon: &mut Picture,
        intra: bool,
    ) -> PlaneResidual {
        let log2 = n.trailing_zeros() as u8;
        let qp = if plane == PlaneIndex::Y {
            self.qp
        } else {
            chroma_qp(self.qp)
        };
        let pred_row = |row: usize| &pred[row * pred_stride..row * pred_stride + n];
        let src = source.plane(plane).view();
        let mut residual = [0i16; MAX_COEFFS];
        for row in 0..n {
            let src_row = &src.row(y + row)[x..x + n];
            for ((r, &s), &p) in residual[row * n..(row + 1) * n]
                .iter_mut()
                .zip(src_row)
                .zip(pred_row(row))
            {
                *r = i16::from(s) - i16::from(p);
            }
        }
        let residual = &residual[..n * n];
        let mut levels = [0i32; MAX_COEFFS];
        let levels = &mut levels[..n * n];
        // Skip the transform when no coefficient could survive quantisation
        // (a provable bound, so the output is identical; it saves most of
        // the transform work on well-predicted inter blocks).
        let abs_sum: u64 = residual.iter().map(|r| u64::from(r.unsigned_abs())).sum();
        if forward_bound(log2, abs_sum) > largest_zero_coefficient(qp, log2, intra) {
            forward(log2, residual, levels);
            let mut coeffs = [0i32; MAX_COEFFS];
            coeffs[..n * n].copy_from_slice(levels);
            quantize(levels, qp, log2, intra);
            if SIGN_DATA_HIDING {
                hide_signs(&coeffs[..n * n], levels, self.scans.get(log2), qp, intra);
            }
        }
        let coded = levels.iter().any(|&l| l != 0);

        let mut out = recon.plane_mut(plane).view_mut();
        if coded {
            let mut scaled = [0i32; MAX_COEFFS];
            dequantize(levels, qp, log2, &mut scaled[..n * n]);
            let mut decoded = [0i32; MAX_COEFFS];
            inverse(log2, &scaled[..n * n], &mut decoded[..n * n]);
            for row in 0..n {
                let dst = &mut out.row_mut(y + row)[x..x + n];
                for ((d, &p), &r) in dst.iter_mut().zip(pred_row(row)).zip(&decoded[row * n..]) {
                    *d = (i32::from(p) + r).clamp(0, 255) as u8;
                }
            }
        } else {
            for row in 0..n {
                out.row_mut(y + row)[x..x + n].copy_from_slice(pred_row(row));
            }
        }
        PlaneResidual {
            log2,
            levels: if coded { levels.to_vec() } else { Vec::new() },
            coded,
        }
    }

    /// `transform_tree()` (§7.3.8.8) of a CU whose transform units are
    /// `tus`: one unit at depth 0, or four 32x32 units at depth 1 for a
    /// 64x64 CU (the split is implied by the 32x32 maximum).
    fn write_transform_tree(&mut self, block: &Block, tus: &[TransformUnit], intra: bool) {
        let ctx = &mut self.contexts;
        let w = &mut self.writer;
        if let [tu] = tus {
            // Depth 0; chroma flags are present as log2TrafoSize > 2.
            w.encode_bin(&mut ctx.cbf_chroma[0], tu.cb.coded);
            w.encode_bin(&mut ctx.cbf_chroma[0], tu.cr.coded);
            // cbf_luma is inferred 1 for an inter unit without chroma
            // (rqt_root_cbf says something is coded).
            if intra || tu.cb.coded || tu.cr.coded {
                w.encode_bin(&mut ctx.cbf_luma[1], tu.luma.coded);
            } else {
                debug_assert!(tu.luma.coded);
            }
            write_tu_residuals(w, ctx, &self.scans, tu);
            return;
        }
        debug_assert_eq!(block.log2_size, LOG2_MAX_TB as u8 + 1);
        let cb = tus.iter().any(|t| t.cb.coded);
        let cr = tus.iter().any(|t| t.cr.coded);
        w.encode_bin(&mut ctx.cbf_chroma[0], cb);
        w.encode_bin(&mut ctx.cbf_chroma[0], cr);
        for tu in tus {
            if cb {
                w.encode_bin(&mut ctx.cbf_chroma[1], tu.cb.coded);
            }
            if cr {
                w.encode_bin(&mut ctx.cbf_chroma[1], tu.cr.coded);
            }
            // At trafoDepth 1, cbf_luma is always present (ctxInc 0).
            w.encode_bin(&mut ctx.cbf_luma[0], tu.luma.coded);
            write_tu_residuals(w, ctx, &self.scans, tu);
        }
    }

    /// Store what later CUs and the deblocking filter need about a CU.
    fn record_cu(&mut self, block: &Block, mut cell: Cell, tus: &[TransformUnit]) {
        cell.depth = LOG2_CTB as u8 - block.log2_size;
        cell.cu = self.next_cu;
        self.next_cu += 1;
        self.grid.fill(block.x, block.y, block.size(), cell);
        for tu in tus {
            self.grid
                .set_transform(tu.x, tu.y, 1 << tu.log2, self.next_tu, tu.luma.coded);
            self.next_tu += 1;
        }
    }

    /// `split_cu_flag` is present only for nodes inside the picture and
    /// above the minimum size (§7.3.8.4); otherwise it is inferred.
    fn split_flag_present(&self, node: &Block) -> bool {
        node.log2_size > LOG2_MIN_CB as u8 && node.is_inside(self.info.width, self.info.height)
    }

    /// `ctxInc` of `split_cu_flag` (§9.3.4.2.2): one for each available
    /// left / above neighbour that is deeper than `node`.
    fn split_ctx_inc(&self, node: &Block) -> usize {
        let depth = LOG2_CTB as u8 - node.log2_size;
        let deeper = |xn: isize, yn: isize| {
            self.grid
                .available(node.x, node.y, xn, yn)
                .is_some_and(|c| c.depth > depth)
        };
        let (x, y) = (node.x as isize, node.y as isize);
        usize::from(deeper(x - 1, y)) + usize::from(deeper(x, y - 1))
    }

    /// `ctxInc` of `cu_skip_flag` (§9.3.4.2.2): skipped available neighbours.
    fn skip_ctx_inc(&self, block: &Block) -> usize {
        let skipped = |xn: isize, yn: isize| {
            self.grid
                .available(block.x, block.y, xn, yn)
                .is_some_and(|c| c.skip)
        };
        let (x, y) = (block.x as isize, block.y as isize);
        usize::from(skipped(x - 1, y)) + usize::from(skipped(x, y - 1))
    }
}

/// The transform units of a CU, `(x, y, log2)` in luma samples, in coding
/// (z) order.
fn transform_units(block: &Block) -> Vec<(usize, usize, u8)> {
    if block.log2_size <= LOG2_MAX_TB as u8 {
        vec![(block.x, block.y, block.log2_size)]
    } else {
        block
            .quadrants()
            .iter()
            .map(|q| (q.x, q.y, q.log2_size))
            .collect()
    }
}

/// Position and side of a luma transform block's area in `plane`.
fn plane_rect(plane: PlaneIndex, x: usize, y: usize, log2: u8) -> (usize, usize, usize) {
    let shift = usize::from(plane != PlaneIndex::Y);
    (x >> shift, y >> shift, 1 << (usize::from(log2) - shift))
}

/// `transform_unit()` residuals in Y, Cb, Cr order (§7.3.8.10).
fn write_tu_residuals(w: &mut CabacWriter, ctx: &mut Contexts, scans: &Scans, tu: &TransformUnit) {
    for (residual, luma) in [(&tu.luma, true), (&tu.cb, false), (&tu.cr, false)] {
        if residual.coded {
            write_residual(
                w,
                ctx,
                scans.get(residual.log2),
                &residual.levels,
                luma,
                SIGN_DATA_HIDING,
            );
        }
    }
}

/// `merge_idx` (§9.3.3.x): truncated rice with cMax `MaxNumMergeCand − 1`,
/// first bin context coded, the rest bypass.
fn write_merge_idx(w: &mut CabacWriter, ctx: &mut Contexts, idx: usize) {
    if MAX_MERGE_CANDIDATES < 2 {
        return;
    }
    w.encode_bin(&mut ctx.merge_idx, idx > 0);
    let c_max = MAX_MERGE_CANDIDATES - 1;
    let mut bin = 1;
    while bin < c_max && idx >= bin {
        w.encode_bypass(u32::from(idx > bin), 1);
        bin += 1;
    }
}

/// `mvd_coding()` (§7.3.8.9) of `mv − pred`.
fn write_mvd(w: &mut CabacWriter, ctx: &mut Contexts, mv: Mv, pred: Mv) {
    let d = [
        i32::from(mv.x) - i32::from(pred.x),
        i32::from(mv.y) - i32::from(pred.y),
    ];
    for v in d {
        w.encode_bin(&mut ctx.abs_mvd_greater0, v != 0);
    }
    for v in d {
        if v != 0 {
            w.encode_bin(&mut ctx.abs_mvd_greater1, v.abs() > 1);
        }
    }
    for v in d {
        if v != 0 {
            if v.abs() > 1 {
                write_exp_golomb(w, v.unsigned_abs() - 2, MVD_EG_ORDER);
            }
            w.encode_bypass(u32::from(v < 0), 1);
        }
    }
}

/// k-th order Exp-Golomb bypass bins (§9.3.3.3).
fn write_exp_golomb(w: &mut CabacWriter, mut value: u32, mut k: u32) {
    while value >= (1 << k) {
        w.encode_bypass(1, 1);
        value -= 1 << k;
        k += 1;
    }
    w.encode_bypass(0, 1);
    w.encode_bypass(value, k);
}

/// Bits of `mvd_coding()` for `mv − pred` (exact count of its bins).
fn mvd_bits(mv: Mv, pred: Mv) -> f32 {
    let component = |d: i32| -> u32 {
        match d.unsigned_abs() {
            0 => 1,
            1 => 3, // greater0, greater1, sign
            a => {
                let mut value = a - 2;
                let mut k = MVD_EG_ORDER;
                let mut bins = 0;
                while value >= (1 << k) {
                    value -= 1 << k;
                    k += 1;
                    bins += 1;
                }
                3 + bins + 1 + k
            }
        }
    };
    (component(i32::from(mv.x) - i32::from(pred.x))
        + component(i32::from(mv.y) - i32::from(pred.y))) as f32
}

/// Motion-compensated prediction of all three planes of `block` from
/// `reference` with `mv`, into `planes` (row-major, one per plane, each at
/// least the CU's size; reused across CUs).
fn predict_cu(dsp: &Dsp, block: &Block, mv: Mv, reference: &Picture, planes: &mut [Vec<u8>; 3]) {
    for (plane, pred) in [PlaneIndex::Y, PlaneIndex::U, PlaneIndex::V]
        .into_iter()
        .zip(planes)
    {
        let (x, y, n) = plane_rect(plane, block.x, block.y, block.log2_size);
        let predict = if plane == PlaneIndex::Y {
            predict_luma
        } else {
            predict_chroma
        };
        predict(
            dsp,
            reference.plane(plane),
            x,
            y,
            n,
            n,
            mv,
            &mut pred[..n * n],
        );
    }
}
