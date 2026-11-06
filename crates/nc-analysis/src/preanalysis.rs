//! Per-block source statistics against the previous source frame.
//!
//! For every 8x8 luma block: its mean and variance, its SAD against the
//! co-located block of the previous frame, and whether it is *static*.
//! Static blocks are the fast path of the encoder (`DESIGN_NOTES.md` §6.2): they
//! are coded as skip unless a later, codec-level quality check objects.
//!
//! A block is static when, against the previous frame at zero motion:
//!
//! 1. the 8x8 luma SAD is small,
//! 2. no 4x4 quarter of it changed much on its own (catches a small object
//!    moving inside an otherwise still block), and
//! 3. neither 4x4 chroma block changed much (catches colour-only changes).
//!
//! "Small" scales with the measured noise level, so sensor noise on a still
//! scene does not read as motion. All thresholds are provisional: they are
//! named here so tuning (`ENCODER_PLAN.md` §4.6) has one place to change them.

use nc_common::{Picture, PlaneIndex};
use nc_dsp::{BlockSize, Dsp};

use crate::grid::Grid;

/// Edge of an analysis block, in luma samples.
pub const BLOCK: usize = 8;
const BLOCK_PIXELS: u32 = (BLOCK * BLOCK) as u32;
const SUB_BLOCK: usize = 4;
const SUB_BLOCK_PIXELS: u32 = (SUB_BLOCK * SUB_BLOCK) as u32;

/// Minimum static SAD per pixel, for noise-free (e.g. already compressed)
/// sources. Provisional.
const STATIC_MIN_SAD_PER_PIXEL: f32 = 1.0;
/// Expected |difference| of two independent samples with noise sigma s is
/// 2s/sqrt(pi) ~= 1.128 s; static blocks may exceed it by this factor.
/// Provisional.
const STATIC_NOISE_MARGIN: f32 = 1.5;
const MEAN_ABS_DIFF_PER_SIGMA: f32 = 1.128;
/// Maximum static SAD per pixel, however noisy the estimate says the source
/// is. The noise estimate is spatial and reads fine texture as noise; this
/// cap stops a textured, slowly moving scene from being declared static.
/// Provisional.
const STATIC_MAX_SAD_PER_PIXEL: f32 = 4.0;
/// A 4x4 quarter (or chroma block) may be this much busier per pixel than
/// the 8x8 limit before the block stops being static. Provisional.
const STATIC_SUB_BLOCK_FACTOR: f32 = 2.0;

/// Fraction of flattest blocks whose variance estimates the noise level.
const NOISE_FLAT_FRACTION: f32 = 0.1;

/// Statistics of one 8x8 luma block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BlockStats {
    /// Mean sample value.
    pub mean: u8,
    /// Sum of squared deviations from the mean (64 x the variance).
    pub sum_sq_dev: u32,
    /// SAD against the co-located block of the previous frame (`None` for
    /// the first frame).
    pub sad_prev: Option<u32>,
    /// Unchanged since the previous frame (see module docs).
    pub is_static: bool,
}

/// Frame-level results of pre-analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct PreAnalysis {
    /// Per-block statistics, on the 8x8 grid.
    pub blocks: Grid<BlockStats>,
    /// Estimated noise standard deviation, in luma sample units, from the
    /// variance of the flattest blocks. A crude estimate: real texture in
    /// the flattest blocks reads as noise, and already-compressed sources
    /// read close to zero.
    pub noise_sigma: f32,
    /// Fraction of blocks that are static.
    pub static_fraction: f32,
}

/// Thresholds for one frame, as SAD totals.
#[derive(Debug, Clone, Copy)]
struct StaticLimits {
    block: u32,
    sub_block: u32,
}

impl StaticLimits {
    fn for_noise(noise_sigma: f32) -> Self {
        let per_pixel = (STATIC_NOISE_MARGIN * MEAN_ABS_DIFF_PER_SIGMA * noise_sigma)
            .clamp(STATIC_MIN_SAD_PER_PIXEL, STATIC_MAX_SAD_PER_PIXEL);
        Self {
            block: (per_pixel * BLOCK_PIXELS as f32) as u32,
            sub_block: (STATIC_SUB_BLOCK_FACTOR * per_pixel * SUB_BLOCK_PIXELS as f32) as u32,
        }
    }
}

/// Analyse `cur` against `prev` (the previous source frame, if any).
/// `noise_sigma` sets the static thresholds; pass the previous frame's
/// estimate (noise changes slowly).
///
/// Both pictures must have borders of at least one block, so blocks that
/// overhang the right or bottom edge read replicated samples.
#[must_use]
pub fn analyze(dsp: &Dsp, cur: &Picture, prev: Option<&Picture>, noise_sigma: f32) -> PreAnalysis {
    let cols = cur.width().div_ceil(BLOCK);
    let rows = cur.height().div_ceil(BLOCK);
    let limits = StaticLimits::for_noise(noise_sigma);
    let mut blocks = Vec::with_capacity(cols * rows);
    for row in 0..rows {
        for col in 0..cols {
            blocks.push(block_stats(dsp, cur, prev, col, row, limits));
        }
    }
    let static_count = blocks.iter().filter(|b| b.is_static).count();
    let noise_sigma = estimate_noise(&blocks);
    PreAnalysis {
        static_fraction: static_count as f32 / blocks.len() as f32,
        blocks: Grid::from_cells(cols, rows, blocks),
        noise_sigma,
    }
}

fn block_stats(
    dsp: &Dsp,
    cur: &Picture,
    prev: Option<&Picture>,
    col: usize,
    row: usize,
    limits: StaticLimits,
) -> BlockStats {
    let (x, y) = ((col * BLOCK) as isize, (row * BLOCK) as isize);
    let luma = cur.plane(PlaneIndex::Y);
    let block = luma
        .region(x, y, BLOCK, BLOCK)
        .expect("block inside padded plane");
    let moments = dsp.moments_8x8(&block);
    let mut stats = BlockStats {
        mean: moments.mean_8x8(),
        sum_sq_dev: moments.sum_sq_dev_8x8(),
        sad_prev: None,
        is_static: false,
    };
    if let Some(prev) = prev {
        let prev_block = prev
            .plane(PlaneIndex::Y)
            .region(x, y, BLOCK, BLOCK)
            .expect("block inside padded plane");
        let sad = dsp.sad(size(BLOCK), &block, &prev_block);
        stats.sad_prev = Some(sad);
        // Only blocks passing the cheap 8x8 test pay for the finer checks.
        stats.is_static = sad <= limits.block
            && sub_blocks_static(dsp, cur, prev, x, y, limits)
            && chroma_static(dsp, cur, prev, x / 2, y / 2, limits);
    }
    stats
}

fn sub_blocks_static(
    dsp: &Dsp,
    cur: &Picture,
    prev: &Picture,
    x: isize,
    y: isize,
    limits: StaticLimits,
) -> bool {
    let (cur, prev) = (cur.plane(PlaneIndex::Y), prev.plane(PlaneIndex::Y));
    let step = SUB_BLOCK as isize;
    [(0, 0), (step, 0), (0, step), (step, step)]
        .iter()
        .all(|&(dx, dy)| {
            let a = cur.region(x + dx, y + dy, SUB_BLOCK, SUB_BLOCK);
            let b = prev.region(x + dx, y + dy, SUB_BLOCK, SUB_BLOCK);
            let (a, b) = (
                a.expect("inside padded plane"),
                b.expect("inside padded plane"),
            );
            dsp.sad(size(SUB_BLOCK), &a, &b) <= limits.sub_block
        })
}

fn chroma_static(
    dsp: &Dsp,
    cur: &Picture,
    prev: &Picture,
    x: isize,
    y: isize,
    limits: StaticLimits,
) -> bool {
    [PlaneIndex::U, PlaneIndex::V].iter().all(|&plane| {
        let a = cur.plane(plane).region(x, y, SUB_BLOCK, SUB_BLOCK);
        let b = prev.plane(plane).region(x, y, SUB_BLOCK, SUB_BLOCK);
        let (a, b) = (
            a.expect("inside padded plane"),
            b.expect("inside padded plane"),
        );
        dsp.sad(size(SUB_BLOCK), &a, &b) <= limits.sub_block
    })
}

fn estimate_noise(blocks: &[BlockStats]) -> f32 {
    let mut variances: Vec<u32> = blocks.iter().map(|b| b.sum_sq_dev).collect();
    let flat = ((variances.len() as f32 * NOISE_FLAT_FRACTION) as usize).max(1);
    variances.select_nth_unstable(flat - 1);
    let mean_sum_sq_dev =
        variances[..flat].iter().map(|&v| f64::from(v)).sum::<f64>() / flat as f64;
    (mean_sum_sq_dev / f64::from(BLOCK_PIXELS)).sqrt() as f32
}

fn size(edge: usize) -> BlockSize {
    BlockSize::new(edge, edge).expect("analysis block sizes are valid")
}

#[cfg(test)]
mod tests {
    use nc_common::{Picture, PlaneIndex};
    use nc_dsp::Dsp;

    use super::analyze;

    fn textured(width: usize, height: usize, phase: usize) -> Picture {
        let mut p = Picture::new(width, height, 16).unwrap();
        for plane in PlaneIndex::ALL {
            let mut v = p.plane_mut(plane).view_mut();
            for y in 0..v.height() {
                for (x, s) in v.row_mut(y).iter_mut().enumerate() {
                    *s = ((x * 37 + y * 11 + phase) % 251) as u8;
                }
            }
        }
        p.extend_borders();
        p
    }

    #[test]
    fn identical_frames_are_static_and_changes_are_not() {
        let dsp = Dsp::new();
        let a = textured(64, 32, 0);
        let mut b = a.clone();
        // Change one 4x4 corner of block (2, 1) only.
        {
            let mut v = b.plane_mut(PlaneIndex::Y).view_mut();
            for y in 8..12 {
                v.row_mut(y)[16..20].fill(255);
            }
        }
        let first = analyze(&dsp, &a, None, 0.0);
        assert!(
            first
                .blocks
                .cells()
                .iter()
                .all(|s| s.sad_prev.is_none() && !s.is_static)
        );

        let same = analyze(&dsp, &a, Some(&a), 0.0);
        assert!(same.blocks.cells().iter().all(|s| s.is_static));
        assert!((same.static_fraction - 1.0).abs() < f32::EPSILON);

        let changed = analyze(&dsp, &b, Some(&a), 0.0);
        assert!(!changed.blocks.get(2, 1).is_static);
        assert!(changed.blocks.get(3, 1).is_static);
    }

    #[test]
    fn noise_estimate_reads_flat_block_variance() {
        let dsp = Dsp::new();
        let mut p = Picture::new(64, 64, 16).unwrap();
        // Alternating 100/104 has standard deviation 2.
        {
            let mut v = p.plane_mut(PlaneIndex::Y).view_mut();
            for y in 0..64 {
                for (x, s) in v.row_mut(y).iter_mut().enumerate() {
                    *s = if (x + y) % 2 == 0 { 100 } else { 104 };
                }
            }
        }
        p.extend_borders();
        let a = analyze(&dsp, &p, None, 0.0);
        assert!((a.noise_sigma - 2.0).abs() < 0.01, "{}", a.noise_sigma);
    }
}
