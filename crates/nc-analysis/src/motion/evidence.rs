//! What one searched superblock's full-pel results say about the scene's
//! motion, counted where the search produces them (no pass of its own):
//! the evidence the frame's motion scalars (`motion_analysis.rs`) sum.
//!
//! Two observations are kept apart (external design review, 2026-12-04):
//!
//! - **Prediction cost**: the zero-vector SAD against the reference and the
//!   best SAD the search found, which `SbStats` already holds (`zz_sad`,
//!   `me_dist`). A low gain has two explanations, stationary noise or
//!   motion the search did not resolve, so it is no vote on its own.
//! - **Motion evidence**, counted here: on textured 8x8 blocks of a
//!   superblock the search actually ran on, a block *moves* where its best
//!   vector is not zero, removes at least [`MIN_GAIN_PERCENT`] % of its zero-vector
//!   SAD, and at least [`COHERENT_NEIGHBOURS`] of its four neighbours in
//!   the superblock moved the same way (within a sample): noise matches
//!   are isolated, real motion is coherent. A textured searched block that
//!   does not move is *stationary support*. A superblock a zero-vector gate
//!   bypassed casts no vote either way: nothing was searched there.
//!
//! Measured (H.264 slower, 800 kbps, distance-1 frames; coherent moving
//! share of all blocks, mean): neda_manor (drone pan, 2 samples a frame)
//! 0.43, earth_to_space (orchestra, crowd) 0.13, crowd_mot17_09 0.05,
//! rva_jaani (slow drone) 0.03, static_otw_homes390 (noisy still) 0.001,
//! fit_static_otw283 0.001, meva_hospital 0.000. Without the coherence
//! test homes390 read 0.047 and rva_jaani 0.10: no margin.

use super::{BLOCKS_PER_SB, MotionBlock};
use crate::mv::Mv;
use crate::preanalysis::PreAnalysis;

/// Smallest 8x8 luma variance (per sample) of a block whose vector is read
/// as evidence: on flatter blocks every vector matches about as well (a
/// flat sky under a pan), so the winner says nothing about motion.
const MIN_TEXTURE_VARIANCE: u32 = 16;
/// Share of its zero-vector SAD a moving block's best vector must remove.
/// Both SADs are the reconstruction's at full resolution; the best is the
/// search's even-row estimate (doubled), whose minimum over the window's
/// positions sits a little under the exact zero SAD on pure noise (gain
/// 0.04 on homes390), well under this.
const MIN_GAIN_PERCENT: u32 = 20;
/// Neighbours (of four, inside the superblock) that must move with a block
/// for its motion to count.
const COHERENT_NEIGHBOURS: u8 = 2;
/// Two vectors move together when each component differs by at most this
/// (luma samples).
const COHERENT_TOLERANCE: i16 = 1;

/// One superblock's motion evidence (module docs). Counts of 8x8 blocks;
/// all zero for a bypassed superblock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SbEvidence {
    /// Textured blocks that move coherently.
    pub moving: u8,
    /// Textured searched blocks that do not move: stationary support.
    pub stationary: u8,
    /// The scene's level SAD (`PreAnalysis::scene_sads`) summed over the
    /// stationary blocks: the residual on the support.
    pub stationary_change: u32,
}

impl SbEvidence {
    /// The evidence of the superblock whose first 8x8 block is `first` on
    /// `pre`'s grid, from `block(i)`: its 8x8 block `i`'s (raster order in
    /// the superblock) best vector and SAD.
    pub(super) fn of(
        pre: &PreAnalysis,
        first: (usize, usize),
        block: impl Fn(usize) -> MotionBlock,
    ) -> Self {
        let (c0, r0) = first;
        let cols = BLOCKS_PER_SB.min(pre.blocks.cols().saturating_sub(c0));
        let rows = BLOCKS_PER_SB.min(pre.blocks.rows().saturating_sub(r0));
        let scene = pre.scene_sads.as_deref();
        // Each visible block's vector where it moves (`None`: it does not)
        // and whether it is textured.
        let mut moved = [None::<Mv>; BLOCKS_PER_SB * BLOCKS_PER_SB];
        let mut textured = [false; BLOCKS_PER_SB * BLOCKS_PER_SB];
        let mut evidence = Self::default();
        for r in 0..rows {
            for c in 0..cols {
                let stats = pre.blocks.get(c0 + c, r0 + r);
                let i = r * BLOCKS_PER_SB + c;
                let best = block(i);
                let zero = u32::from(stats.sad_prev().unwrap_or(0));
                let gains =
                    best.mv != Mv::ZERO && 100 * best.sad <= (100 - MIN_GAIN_PERCENT) * zero;
                if gains {
                    moved[i] = Some(best.mv);
                }
                textured[i] = stats.sum_sq_dev >= MIN_TEXTURE_VARIANCE * 64;
            }
        }
        for r in 0..rows {
            for c in 0..cols {
                let i = r * BLOCKS_PER_SB + c;
                if !textured[i] {
                    continue;
                }
                if moved[i].is_some_and(|mv| coherent(&moved, (c, r), (cols, rows), mv)) {
                    evidence.moving += 1;
                } else {
                    evidence.stationary += 1;
                    let at = (r0 + r) * pre.blocks.cols() + c0 + c;
                    evidence.stationary_change += scene.map_or(0, |s| u32::from(s[at]));
                }
            }
        }
        evidence
    }
}

/// Whether at least [`COHERENT_NEIGHBOURS`] of the block at `at`'s four
/// neighbours (inside the superblock's visible `size`) moved with `mv`.
fn coherent(
    moved: &[Option<Mv>; BLOCKS_PER_SB * BLOCKS_PER_SB],
    (c, r): (usize, usize),
    (cols, rows): (usize, usize),
    mv: Mv,
) -> bool {
    let near = |other: Mv| {
        (other.x - mv.x).abs() <= COHERENT_TOLERANCE && (other.y - mv.y).abs() <= COHERENT_TOLERANCE
    };
    let neighbours = [
        (c > 0).then(|| (c - 1, r)),
        (c + 1 < cols).then(|| (c + 1, r)),
        (r > 0).then(|| (c, r - 1)),
        (r + 1 < rows).then(|| (c, r + 1)),
    ];
    let with = neighbours
        .into_iter()
        .flatten()
        .filter(|&(x, y)| moved[y * BLOCKS_PER_SB + x].is_some_and(near))
        .count();
    with >= usize::from(COHERENT_NEIGHBOURS)
}
