//! The AV1 [`CodecBackend`]: key frames of DC-predicted, DCT-coded blocks.
//!
//! Per frame: one temporal unit = temporal delimiter + sequence header +
//! `OBU_FRAME` (key frame header + one tile). Per block, the syntax of AV1
//! §5.11.5 (`decode_block`) for an intra frame with every optional tool off:
//! `skip`, `intra_frame_y_mode`, `uv_mode`, then the residual of Y, U, V
//! (one transform block each: `TX_MODE_LARGEST` and square blocks ≤ 16x16).

use nc_common::{BitWriter, Picture, PlaneIndex};
use nc_encoder::{
    Block, BlockDecision, CodecBackend, ConfigError, EncoderConfig, FramePlan, PredictionMode,
};

use crate::coeff::{CoeffCdfs, PlaneType, TxbContext, end_of_block, entropy_context};
use crate::obu::{KeyFrameHeader, ObuType, sequence_header, write_obu};
use crate::predict::predict_dc;
use crate::quant::{QuantSteps, dequantize, quantize};
use crate::range_coder::SymbolWriter;
use crate::tables::{
    CFL_ALLOWED, DC_PRED, INTRA_MODES, KF_Y_MODE_CDF, PARTITION_CDF, Partition, SKIP_CDF,
    UV_DC_PRED, UV_INTRA_MODES_CFL_ALLOWED, UV_MODE_CDF, coeff_cdf_q_ctx,
};
use crate::transform::{TxSize, forward_dct, inverse_dct_add};

/// 64x64 superblocks (`use_128x128_superblock = 0`).
const SUPERBLOCK_LOG2: u8 = 6;
/// Smallest leaf block. 4:2:0 chroma of an 8x8 block is 4x4, the smallest
/// AV1 transform; smaller luma blocks would need chroma merged across blocks.
const MIN_BLOCK_LOG2: u8 = 3;
/// Largest leaf block: 16x16 keeps every transform within the 16x16 DCT
/// implemented so far.
const MAX_BLOCK_LOG2: u8 = 4;
/// AV1 "mode info" unit: 4x4 luma samples.
const MI_LOG2: usize = 2;
/// Range of `base_q_idx`; 0 would make frames lossless (a different tool set).
const QINDEX_MIN: u32 = 1;
const QINDEX_MAX: u32 = 255;

/// Per-4x4 ("mode info") state of already coded blocks, used for contexts.
#[derive(Debug, Clone, Copy, Default)]
struct ModeInfo {
    /// log2 of the block width/height in 4x4 units (blocks are square).
    size_log2_mi: u8,
    /// The block's `skip` flag.
    skip: bool,
}

/// Coefficient entropy contexts (AV1 `AboveLevelContext` / `AboveDcContext`,
/// stored combined as in libaom), per plane, one byte per 4x4 unit.
#[derive(Debug)]
struct CoeffContexts {
    above: [Vec<u8>; 3],
    /// Left contexts of the current superblock row only.
    left: [Vec<u8>; 3],
}

/// The AV1 backend.
#[derive(Debug)]
pub struct Av1Backend {
    width: usize,
    height: usize,
    mi_cols: usize,
    mi_rows: usize,
    steps: QuantSteps,
    cdfs: CoeffCdfs,
    base_q_idx: u32,
    mode_info: Vec<ModeInfo>,
    contexts: CoeffContexts,
    writer: SymbolWriter,
}

impl CodecBackend for Av1Backend {
    fn new(config: &EncoderConfig) -> Result<Self, ConfigError> {
        if !(QINDEX_MIN..=QINDEX_MAX).contains(&config.quantizer) {
            return Err(ConfigError::Quantizer {
                value: config.quantizer,
                min: QINDEX_MIN,
                max: QINDEX_MAX,
            });
        }
        if !(MIN_BLOCK_LOG2..=MAX_BLOCK_LOG2).contains(&config.block_log2) {
            return Err(ConfigError::BlockSize(config.block_log2));
        }
        let mi_cols = config.width >> MI_LOG2;
        let mi_rows = config.height >> MI_LOG2;
        let sb_mi = 1usize << (SUPERBLOCK_LOG2 as usize - MI_LOG2);
        Ok(Self {
            width: config.width,
            height: config.height,
            mi_cols,
            mi_rows,
            steps: QuantSteps::for_qindex(config.quantizer),
            cdfs: CoeffCdfs::new(coeff_cdf_q_ctx(config.quantizer)),
            base_q_idx: config.quantizer,
            mode_info: vec![ModeInfo::default(); mi_cols * mi_rows],
            contexts: CoeffContexts {
                above: [vec![0; mi_cols], vec![0; mi_cols / 2], vec![0; mi_cols / 2]],
                left: [vec![0; sb_mi], vec![0; sb_mi / 2], vec![0; sb_mi / 2]],
            },
            writer: SymbolWriter::new(),
        })
    }

    fn superblock_log2(&self) -> u8 {
        SUPERBLOCK_LOG2
    }

    fn min_block_log2(&self) -> u8 {
        MIN_BLOCK_LOG2
    }

    fn begin_frame(&mut self, _plan: &FramePlan) {
        // Key frame: every context starts from its default (AV1 §7.20
        // `setup_past_independence`); the tile starts with clear above contexts.
        self.writer = SymbolWriter::new();
        self.mode_info.fill(ModeInfo::default());
        for above in &mut self.contexts.above {
            above.fill(0);
        }
    }

    fn begin_superblock(&mut self, x: usize, _y: usize) {
        if x == 0 {
            // AV1 §5.11.2: left contexts are cleared at the start of every
            // superblock row of the tile.
            for left in &mut self.contexts.left {
                left.fill(0);
            }
        }
    }

    fn write_partition(&mut self, node: &Block, split: bool) {
        self.write_partition_symbol(
            node,
            if split {
                Partition::Split
            } else {
                Partition::None
            },
        );
    }

    fn encode_block(
        &mut self,
        block: &Block,
        decision: &BlockDecision,
        source: &Picture,
        recon: &mut Picture,
    ) {
        assert_eq!(
            decision.mode,
            PredictionMode::IntraDc,
            "only intra DC is implemented"
        );
        let residuals = [PlaneIndex::Y, PlaneIndex::U, PlaneIndex::V]
            .map(|p| self.code_plane(block, p, source, recon));
        let skip = residuals.iter().all(|r| r.eob == 0);

        let (mi_row, mi_col) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        let above_skip = mi_row > 0 && self.mode_info[(mi_row - 1) * self.mi_cols + mi_col].skip;
        let left_skip = mi_col > 0 && self.mode_info[mi_row * self.mi_cols + mi_col - 1].skip;
        self.writer.write_bool(
            skip,
            &SKIP_CDF[usize::from(above_skip) + usize::from(left_skip)],
        );
        // intra_frame_y_mode: every block is DC_PRED, so both neighbour mode
        // contexts are DC's context, 0 (AV1 Intra_Mode_Context).
        self.writer
            .write_symbol(DC_PRED, &KF_Y_MODE_CDF[0][0], INTRA_MODES);
        // uv_mode: CfL is allowed for blocks up to 32x32 (§5.11.24 is_cfl_allowed).
        self.writer.write_symbol(
            UV_DC_PRED,
            &UV_MODE_CDF[CFL_ALLOWED][DC_PRED],
            UV_INTRA_MODES_CFL_ALLOWED,
        );

        for (plane, residual) in residuals.iter().enumerate() {
            let tx = residual.tx;
            let (x4, y4, units) = Self::plane_units(block, plane);
            if !skip {
                let plane_type = if plane == 0 {
                    PlaneType::Luma
                } else {
                    PlaneType::Chroma
                };
                let (above, left) = self.context_slices(plane, x4, y4, units);
                // The transform always covers the whole plane block.
                let ctx = TxbContext::derive(plane_type, true, above, left);
                self.cdfs.write(
                    &mut self.writer,
                    tx,
                    plane_type,
                    ctx,
                    &residual.levels,
                    residual.eob,
                );
            }
            let value = if skip {
                0
            } else {
                entropy_context(tx, &residual.levels, residual.eob)
            };
            self.set_contexts(plane, x4, y4, units, value);
        }
        self.record_mode_info(block, skip);
    }

    fn end_frame(&mut self) -> Vec<u8> {
        let tile = std::mem::take(&mut self.writer).finish();
        let mut frame = BitWriter::new();
        KeyFrameHeader {
            width: self.width,
            height: self.height,
            base_q_idx: self.base_q_idx,
        }
        .write(&mut frame);
        // tile_group_obu() with one tile: no tile_start_and_end_present_flag,
        // and the last tile carries no size field (AV1 §5.11.1).
        frame.put_bytes(&tile);

        let mut unit = Vec::with_capacity(tile.len() + 64);
        write_obu(&mut unit, ObuType::TemporalDelimiter, &[]);
        write_obu(
            &mut unit,
            ObuType::SequenceHeader,
            &sequence_header(self.width, self.height),
        );
        write_obu(&mut unit, ObuType::Frame, &frame.into_bytes());
        unit
    }
}

/// One plane's quantised residual for a block.
struct PlaneResidual {
    tx: TxSize,
    levels: Vec<i32>,
    eob: usize,
}

impl Av1Backend {
    /// Predict, transform, quantise and reconstruct one plane of a block.
    fn code_plane(
        &self,
        block: &Block,
        plane: PlaneIndex,
        source: &Picture,
        recon: &mut Picture,
    ) -> PlaneResidual {
        let shift = usize::from(plane != PlaneIndex::Y);
        let (x, y) = (block.x >> shift, block.y >> shift);
        let log2 = block.log2_size - shift as u8;
        let tx = TxSize::from_log2(log2).expect("block sizes map to supported transforms");
        let n = tx.size();

        let mut pred = vec![0u8; n * n];
        predict_dc(recon.plane(plane), x, y, n, y > 0, x > 0, &mut pred);
        let src = source.plane(plane).view();
        let residual: Vec<i16> = (0..n * n)
            .map(|i| i16::from(src.row(y + i / n)[x + i % n]) - i16::from(pred[i]))
            .collect();
        let mut levels = vec![0i32; n * n];
        forward_dct(tx, &residual, &mut levels);
        quantize(&mut levels, self.steps);
        let eob = end_of_block(tx, &levels);
        if eob > 0 {
            let mut dequant = vec![0i32; n * n];
            dequantize(&levels, self.steps, &mut dequant);
            inverse_dct_add(tx, &dequant, &mut pred, n);
        }
        let mut out = recon.plane_mut(plane).view_mut();
        for r in 0..n {
            out.row_mut(y + r)[x..x + n].copy_from_slice(&pred[r * n..(r + 1) * n]);
        }
        PlaneResidual { tx, levels, eob }
    }

    /// Position (in 4x4 units of the plane) and side length of a block's
    /// transform: column within the frame, row within the superblock.
    fn plane_units(block: &Block, plane: usize) -> (usize, usize, usize) {
        let shift = MI_LOG2 + usize::from(plane > 0);
        let sb_rows_mask = (1usize << (SUPERBLOCK_LOG2 as usize - shift)) - 1;
        let units = 1usize << (usize::from(block.log2_size) - shift);
        (block.x >> shift, (block.y >> shift) & sb_rows_mask, units)
    }

    fn context_slices(&self, plane: usize, x4: usize, y4: usize, units: usize) -> (&[u8], &[u8]) {
        (
            &self.contexts.above[plane][x4..x4 + units],
            &self.contexts.left[plane][y4..y4 + units],
        )
    }

    fn set_contexts(&mut self, plane: usize, x4: usize, y4: usize, units: usize, value: u8) {
        self.contexts.above[plane][x4..x4 + units].fill(value);
        self.contexts.left[plane][y4..y4 + units].fill(value);
    }

    fn record_mode_info(&mut self, block: &Block, skip: bool) {
        let size_log2_mi = block.log2_size - MI_LOG2 as u8;
        let (row0, col0) = (block.y >> MI_LOG2, block.x >> MI_LOG2);
        let side = 1usize << size_log2_mi;
        for row in row0..(row0 + side).min(self.mi_rows) {
            for col in col0..(col0 + side).min(self.mi_cols) {
                self.mode_info[row * self.mi_cols + col] = ModeInfo { size_log2_mi, skip };
            }
        }
    }

    /// `partition` (AV1 §5.11.4) for a square node, including the reduced
    /// forms used where the frame edge cuts the node (libaom `write_partition`).
    fn write_partition_symbol(&mut self, node: &Block, partition: Partition) {
        let size_log2_mi = node.log2_size - MI_LOG2 as u8;
        let (mi_row, mi_col) = (node.y >> MI_LOG2, node.x >> MI_LOG2);
        let half = 1usize << (size_log2_mi - 1);
        let has_rows = mi_row + half < self.mi_rows;
        let has_cols = mi_col + half < self.mi_cols;
        // Context: whether the above / left neighbours are smaller than this node.
        let above = mi_row > 0
            && self.mode_info[(mi_row - 1) * self.mi_cols + mi_col].size_log2_mi < size_log2_mi;
        let left = mi_col > 0
            && self.mode_info[mi_row * self.mi_cols + mi_col - 1].size_log2_mi < size_log2_mi;
        let bsl = usize::from(node.log2_size - MIN_BLOCK_LOG2);
        let cdf = &PARTITION_CDF[bsl * 4 + usize::from(left) * 2 + usize::from(above)];
        match (has_rows, has_cols) {
            (true, true) => {
                let nsyms = if node.log2_size == MIN_BLOCK_LOG2 {
                    4
                } else {
                    10
                };
                self.writer.write_symbol(partition as usize, cdf, nsyms);
            }
            (false, true) => {
                // Bottom half outside: only HORZ or SPLIT are possible; libaom
                // gathers the "vertical-alike" probabilities for this case.
                assert!(matches!(partition, Partition::Split | Partition::Horz));
                let gathered = gather(cdf, &VERT_ALIKE);
                self.writer
                    .write_bool(partition == Partition::Split, &gathered);
            }
            (true, false) => {
                // Right half outside: only VERT or SPLIT are possible.
                assert!(matches!(partition, Partition::Split | Partition::Vert));
                let gathered = gather(cdf, &HORZ_ALIKE);
                self.writer
                    .write_bool(partition == Partition::Split, &gathered);
            }
            (false, false) => assert_eq!(partition, Partition::Split, "split is implied"),
        }
    }
}

/// Partitions summed for `split_or_horz` (libaom `partition_gather_vert_alike`;
/// the 4-way split is included because superblocks are never 128x128).
const VERT_ALIKE: [Partition; 6] = [
    Partition::Vert,
    Partition::Split,
    Partition::HorzA,
    Partition::VertA,
    Partition::VertB,
    Partition::Vert4,
];
/// Partitions summed for `split_or_vert` (libaom `partition_gather_horz_alike`).
const HORZ_ALIKE: [Partition; 6] = [
    Partition::Horz,
    Partition::Split,
    Partition::HorzA,
    Partition::HorzB,
    Partition::VertA,
    Partition::Horz4,
];

/// A boolean inverse CDF whose "1" probability is the summed probability of
/// `parts` in the partition CDF (libaom `partition_gather_{horz,vert}_alike`;
/// AV1 §8.3.2 `split_or_horz` / `split_or_vert`).
fn gather(icdf: &[u16], parts: &[Partition]) -> [u16; 2] {
    let prob = |p: Partition| -> u32 {
        let i = p as usize;
        let before = if i > 0 {
            u32::from(icdf[i - 1])
        } else {
            1 << 15
        };
        before - u32::from(icdf[i])
    };
    let sum: u32 = parts.iter().map(|&p| prob(p)).sum();
    [sum as u16, 0]
}
