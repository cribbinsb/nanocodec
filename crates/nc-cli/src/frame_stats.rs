//! `--frame-stats FILE`: a research capture of what the encoder saw and coded in every frame,
//! for the layer-decision feature study (`docs/handoff/layer-decision-model.md`). Each coded
//! frame's label records (`nc_encoder::labels`, the same records `--label-dump` writes) are
//! taken as the frame finishes and written as one compact little-endian binary record, then
//! dropped, so memory stays one frame deep. The stream is the preset's own (the labels
//! guarantee it). The reader is `tools/dev/layer_capture.py`, which reduces the records to
//! per-frame statistics.
//!
//! Record per frame: a header (`FRAME_FIELDS`), then per superblock `SB_FIELDS`, then per
//! superblock its motion grid's valid cells (`grid` x `grid` of best 8x8 SAD per sample and
//! the vector in luma samples), then per final leaf `LEAF_FIELDS`.

use std::io::Write;
use std::path::Path;

use nc_encoder::labels::{FrameLabels, LabelConfig, MOTION_GRID, cell_stats};
use nc_encoder::{CodecBackend, Encoder};

use crate::stdio::{self, Output};

/// The record format; the reader checks it.
const FORMAT: u32 = 1;
/// The cell statistics pooled per superblock (mean over its valid cells).
const CELL_POOLED: [usize; 6] = [
    cell_stats::VARIANCE,
    cell_stats::GRADIENT,
    cell_stats::ZERO_SAD,
    cell_stats::VECTOR_SAD,
    cell_stats::RESIDUAL_ENERGY,
    cell_stats::NOISE_FLOOR,
];

/// The capture, when `--frame-stats` asked for one.
pub(crate) struct FrameStats(Option<Output>);

impl FrameStats {
    /// Turn the encoder's labels on and open the capture at `path`; nothing without a path.
    pub(crate) fn start<B: CodecBackend>(
        path: Option<&Path>,
        encoder: &mut Encoder<B>,
    ) -> Result<Self, String> {
        let Some(path) = path else {
            return Ok(Self(None));
        };
        encoder.enable_labels(LabelConfig {
            clock: || 0,
            tools: Vec::new(),
            intra_trials: false,
            static_trials: false,
            cells: false,
            plan_terms: false,
            node_tool: None,
        })?;
        let mut out = stdio::create(path)?;
        out.write_all(&FORMAT.to_le_bytes())
            .map_err(|e| e.to_string())?;
        Ok(Self(Some(out)))
    }

    /// Write and drop the records of every frame finished so far.
    pub(crate) fn drain<B: CodecBackend>(&mut self, encoder: &mut Encoder<B>) -> Result<(), String> {
        let Some(out) = &mut self.0 else {
            return Ok(());
        };
        for frame in encoder.take_labels() {
            let mut buf = Vec::new();
            encode_frame(&frame, &mut buf);
            out.write_all(&buf).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Flush the capture.
    pub(crate) fn finish(&mut self) -> Result<(), String> {
        self.0
            .as_mut()
            .map_or(Ok(()), |out| out.flush().map_err(|e| e.to_string()))
    }
}

fn put_f32(buf: &mut Vec<u8>, values: &[f32]) {
    for v in values {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

fn put_u32(buf: &mut Vec<u8>, values: &[u32]) {
    for v in values {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

/// Side of a superblock's valid motion-grid square: one cell per 8x8 block, pooled 2x2 above
/// 64-sample superblocks (`labels::MOTION_GRID`).
fn grid_side(superblock_log2: u8) -> usize {
    ((1usize << superblock_log2) / cell_stats::CELL).clamp(1, MOTION_GRID)
}

/// One frame's record (module doc).
fn encode_frame(frame: &FrameLabels, buf: &mut Vec<u8>) {
    let c = &frame.context;
    let grid = grid_side(c.superblock_log2);
    let index = u32::try_from(c.index).unwrap_or(u32::MAX);
    let counts = [frame.superblocks.len(), frame.leaves.len()]
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX));
    // FRAME_FIELDS: u32 index, key, temporal_layer, quantizer, width, height, superblock_log2,
    // key_distance, reference_distance, grid, superblocks, leaves; f32 step, lambda,
    // noise_sigma, rate[4].
    put_u32(
        buf,
        &[
            index,
            u32::from(c.key),
            u32::from(c.temporal_layer),
            c.quantizer,
            c.width,
            c.height,
            u32::from(c.superblock_log2),
            c.key_distance,
            c.reference_distance,
            grid as u32,
            counts[0],
            counts[1],
        ],
    );
    put_f32(buf, &[c.step, c.lambda, c.noise_sigma]);
    put_f32(buf, &c.rate);
    for s in &frame.superblocks {
        let f = &s.features;
        // SB_FIELDS: u32 x, y, inside; f32 luma_variance, gradient[2], coherence,
        // block_variance[2], static_share, still[2], zero_sad, best_sad, motion[4],
        // residual_energy, second_residual[2], search_vector[2] (quarter samples), then the
        // CELL_POOLED means.
        put_u32(buf, &[s.x, s.y, u32::from(s.inside)]);
        put_f32(
            buf,
            &[
                f.luma_variance,
                f.gradient[0],
                f.gradient[1],
                f.coherence,
                f.block_variance[0],
                f.block_variance[1],
                f.static_share,
                f.still[0],
                f.still[1],
                f.zero_sad,
                f.best_sad,
                f.motion[0],
                f.motion[1],
                f.motion[2],
                f.motion[3],
                f.residual_energy,
                f.second_residual[0],
                f.second_residual[1],
                f32::from(f.search_vector[0]),
                f32::from(f.search_vector[1]),
            ],
        );
        let cells = s.cell_stats.iter().take(grid).flat_map(|row| row.iter().take(grid));
        let mut sums = [0f32; CELL_POOLED.len()];
        for cell in cells {
            for (sum, &feature) in sums.iter_mut().zip(&CELL_POOLED) {
                *sum += f32::from(cell[feature]);
            }
        }
        put_f32(buf, &sums.map(|v| v / (grid * grid) as f32));
    }
    for s in &frame.superblocks {
        for y in 0..grid {
            for x in 0..grid {
                let v = s.features.block_mv[y][x];
                put_f32(buf, &[s.features.block_sad[y][x], v[0], v[1]]);
            }
        }
    }
    for l in &frame.leaves {
        // LEAF_FIELDS: u16 x, y; u8 log2 w, h, mode, skip; i16 mv[2] (quarter samples),
        // qp_offset; u16 positions.
        buf.extend_from_slice(&u16::try_from(l.x).unwrap_or(u16::MAX).to_le_bytes());
        buf.extend_from_slice(&u16::try_from(l.y).unwrap_or(u16::MAX).to_le_bytes());
        buf.extend_from_slice(&[l.log2[0], l.log2[1], l.mode, u8::from(l.skip)]);
        for v in [l.mv[0], l.mv[1], l.qp_offset] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        buf.extend_from_slice(&l.positions.to_le_bytes());
    }
}
