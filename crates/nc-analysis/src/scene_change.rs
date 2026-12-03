//! The scene's own change against a reconstruction, measured at the half
//! level: the input's level against the level of the reference's SOURCE,
//! which every reference slot keeps (`Analyzer`'s `ReconLevels`). No coding
//! error is in it and nothing is corrected, at any reference distance.
//! Pre-analysis runs [`ScenePass`] strip by strip beside its own
//! statistics; the static flags, the static share, rate control's temporal
//! hint and the motion search's gates read the result
//! ([`PreAnalysis::scene_sads`]).
//!
//! **One conversion, one static rule** ([`LevelSad`]). A level sample
//! covers four luma samples, so a level SAD `L` stands for at least `4 L`
//! of luma SAD. The level's averaging also hides part of an uncorrelated
//! change (noise, and whatever the mean's rounding swallows): that part
//! reaches the level divided by the averaging's shrink `k` (2 for the 2x2
//! mean), so it counts `k` times. How much of `L` can be such a change is
//! bounded by what the frame's static limit `T` allows of it, `T / (4 k)`:
//!
//! ```text
//! luma SAD = 4 L + 4 (k - 1) min(L, T / (4 k))
//! static   = 4 L <= T
//! ```
//!
//! **A block is static unless the level shows it changed**: where the
//! least luma SAD its level SAD stands for, `4 L`, is within `T`. The
//! stricter `luma SAD <= T` (`L <= T / (4 k)`: every part of `L` taken as
//! hidden noise) agrees best with source analysis' flag block by block
//! (below) but leaves a slowly moving camera's still blocks unflagged, a
//! smooth change of under one level step: `drone_c001`, HEVC slow, 44 % of
//! the area offered whole static blocks against 70 % on source analysis,
//! +18.5 % instructions. Fast loops against source analysis (12 DEV
//! clips, instructions, 2026-12-03), strict then this rule: H.264 veryfast
//! dJ +0.02 % / dCPU +0.45 % then -0.27 / -3.23; HEVC faster -0.04 / +2.74
//! then -0.31 / +1.81; HEVC slow +0.34 / +7.25 then +0.16 / +1.02.
//!
//! Fitted offline on recorded blocks (`tools/dev/fit_gate.py --decision
//! scene`, 2026-12-02: seven clips, HEVC medium, three forced layers so
//! reference distances 1, 2 and 4 occur, 10.9 M blocks; the label is source
//! analysis' own static flag, which also tests the luma quarters and
//! chroma):
//!
//! - the stricter rule's static, by area, false / missed against the label
//!   (the adopted rule's own agreement was not fitted; the nearest
//!   recorded scale is 5.66 below): fast motion 0.16 %
//!   / 4.98 %, moving camera 0.65 % / 9.23 %, still noisy 4.58 % / 3.58 %.
//!   No single scale `s L <= T` does better at four false blocks to a
//!   missed one (s 6.5: 0.72 / 3.66, 1.16 / 6.73, 5.68 / 2.75; 5.66: 1.63 /
//!   2.41, 2.62 / 3.58, 8.09 / 1.54), nor does a looser scale where the SAD
//!   against the reconstruction is small; a bound on the largest 2x2
//!   quarter gains 1.3 points of 13 and needs a second kernel. At the
//!   limit of 1 SAD per sample that compressed sources get, a block's
//!   level SAD is 0..16 in whole steps: the level does not hold more;
//! - the temporal hint (the sum of `1 + sqrt(luma SAD)`) reads 0.94-1.06
//!   of source analysis' on every clip, where any one scale reads from 0.86
//!   (still clips) to 1.17 (moving ones).
//!
//! The decimated and even-row levels take the same form with their own
//! shrink (1 and the square root of 2); unmeasured.

use nc_common::{Plane, PlaneView};
use nc_dsp::Dsp;

use crate::grid::Grid;
use crate::preanalysis::{BLOCK, BlockStats, static_block_limit};
use crate::pyramid::Downsample;

/// Luma samples under one half-level sample.
const LEVEL_AREA: u32 = 4;
/// Edge of a luma 8x8 block at the half level.
const LEVEL_BLOCK: usize = BLOCK / 2;
/// One, in the fixed point of [`LevelSad`]'s factors.
const FIXED: u32 = 1 << 8;
/// The square root of 2 in that fixed point.
const SQRT_2_FIXED: u32 = 362;
/// Blocks a kernel packet measures: a strip's 8x8 of level samples is two
/// blocks wide and two high.
const PAIR: usize = 2;

/// How a level SAD reads as a luma SAD in one frame (module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelSad {
    /// The level SAD of one block that may be uncorrelated change.
    hidden: u32,
    /// The largest level SAD of a static block.
    still: u32,
    /// What that part counts beyond [`LEVEL_AREA`], in [`FIXED`] units.
    gain: u32,
}

impl LevelSad {
    /// The conversion for a level made by `downsample` in a frame whose
    /// static limit of a luma 8x8 SAD is `block_limit`.
    #[must_use]
    pub fn new(downsample: Downsample, block_limit: u32) -> Self {
        let shrink = match downsample {
            Downsample::Filtered => 2 * FIXED,
            Downsample::EvenRowsMean => SQRT_2_FIXED,
            Downsample::Decimated => FIXED,
        };
        Self {
            still: block_limit / LEVEL_AREA,
            hidden: block_limit * FIXED / (LEVEL_AREA * shrink),
            gain: LEVEL_AREA * (shrink - FIXED),
        }
    }

    /// The largest level SAD of a static block.
    #[must_use]
    pub fn static_limit(self) -> u32 {
        self.still
    }

    /// The luma SAD of a level SAD summed over `blocks` blocks (a level
    /// SAD is at most 255 a sample, so over a superblock's 1024 level
    /// samples the products stay under 32 bits).
    #[must_use]
    pub fn luma(self, level_sad: u32, blocks: u32) -> u32 {
        LEVEL_AREA * level_sad + self.gain * level_sad.min(self.hidden * blocks) / FIXED
    }
}

/// The reference's SOURCE at the half level, for a frame analysed against a
/// reconstruction. Neither the block's quarters (no 2x2 quadrant-SAD kernel
/// exists) nor chroma (nothing of the reference's source chroma is kept)
/// are tested.
#[derive(Debug, Clone, Copy)]
pub struct SceneReference<'a> {
    /// The half level of the source of the frame in the reference slot.
    /// Never a level built from a reconstruction.
    pub half: &'a Plane,
    /// The source's noise, without the quantizer-relative floor of the
    /// test against the reconstruction.
    pub noise_sigma: f32,
}

/// A frame's scene change being measured.
#[derive(Debug)]
pub(crate) struct ScenePass {
    /// The frame's conversion.
    pub scale: LevelSad,
    /// A strip's level SADs, a pair of blocks an entry.
    quads: Vec<[u16; 4]>,
    /// A last strip's level lines of both pictures, padded to a whole
    /// strip.
    scratch: Vec<u8>,
}

impl ScenePass {
    /// A pass over a grid `cols` blocks wide whose level was made by
    /// `downsample`, against `scene`.
    pub(crate) fn new(cols: usize, downsample: Downsample, scene: &SceneReference<'_>) -> Self {
        let scale = LevelSad::new(downsample, static_block_limit(scene.noise_sigma));
        Self {
            scale,
            quads: vec![[0; 4]; cols.div_ceil(PAIR)],
            scratch: Vec::new(),
        }
    }

    /// Measure `strip`'s two block rows between the two levels and set
    /// their blocks' static flags from it: the strip is one row of 8x8
    /// blocks at the half level, whose four 4x4 quadrants are the strip's
    /// luma blocks, so one quadrant-SAD call measures it. Blocks the levels
    /// do not wholly hold (a last odd column, a last strip of fewer lines)
    /// read the samples they have, scaled to a whole block. Each block's
    /// change goes into `sads` (the frame's grid, raster order) as a luma
    /// SAD. Returns how many blocks became static and how many stopped
    /// being.
    pub(crate) fn strip(
        &mut self,
        dsp: &Dsp,
        (current, reference): (&Plane, &Plane),
        strip: usize,
        (blocks, sads): (&mut Grid<BlockStats>, &mut [u16]),
    ) -> (usize, usize) {
        let (cols, rows) = (blocks.cols(), blocks.rows());
        let whole = self.measure(dsp, (current, reference), strip);
        let (mut gained, mut lost) = (0, 0);
        for half in 0..PAIR {
            let row = PAIR * strip + half;
            if row >= rows {
                break;
            }
            let out = blocks.row_mut(row);
            let sads = &mut sads[row * cols..(row + 1) * cols];
            let (pairs, _) = out.as_chunks_mut::<PAIR>();
            let (pair_sads, _) = sads.as_chunks_mut::<PAIR>();
            let measured = pairs.iter_mut().zip(pair_sads).zip(&self.quads[..whole]);
            for ((pair, sads), quads) in measured {
                let levels = [quads[PAIR * half], quads[PAIR * half + 1]];
                for ((block, sad), level) in pair.iter_mut().zip(sads).zip(levels) {
                    let (was, is) = set(block, sad, u32::from(level), self.scale);
                    gained += usize::from(is && !was);
                    lost += usize::from(was && !is);
                }
            }
            for col in PAIR * whole..cols {
                let level = partial_level_sad((current, reference), col, row);
                let (was, is) = set(&mut out[col], &mut sads[col], level, self.scale);
                gained += usize::from(is && !was);
                lost += usize::from(was && !is);
            }
        }
        (gained, lost)
    }

    /// Fill `quads` with the strip's level SADs through the kernel and
    /// return how many pairs of block columns it measured: all the levels
    /// wholly hold, where the strip has all 8 level lines or its first
    /// block row alone (4, measured through a padded copy); none otherwise
    /// (a level of odd size goes block by block).
    fn measure(
        &mut self,
        dsp: &Dsp,
        (current, reference): (&Plane, &Plane),
        strip: usize,
    ) -> usize {
        let (width, height) = (
            current.width().min(reference.width()),
            current.height().min(reference.height()),
        );
        let top = strip * BLOCK;
        let lines = BLOCK.min(height.saturating_sub(top));
        let whole = match lines {
            BLOCK | LEVEL_BLOCK => width / BLOCK,
            _ => 0,
        };
        let span = whole * BLOCK;
        if whole == 0 {
            return 0;
        }
        let quads = &mut self.quads[..whole];
        if lines == BLOCK {
            dsp.sad_quads_8x8_row(
                &level_strip(current, top, span),
                &level_strip(reference, top, span),
                quads,
            );
            return whole;
        }
        // Both copies end in the same zero lines, which add nothing.
        self.scratch.clear();
        self.scratch.resize(2 * BLOCK * span, 0);
        let (ours, theirs) = self.scratch.split_at_mut(BLOCK * span);
        for (level, copy) in [(current, &mut *ours), (reference, &mut *theirs)] {
            let view = level.view();
            for line in 0..lines {
                copy[line * span..(line + 1) * span].copy_from_slice(&view.row(top + line)[..span]);
            }
        }
        let (ours, theirs) = (
            PlaneView::new(&*ours, span, span, BLOCK).expect("a strip of the level"),
            PlaneView::new(&*theirs, span, span, BLOCK).expect("a strip of the level"),
        );
        dsp.sad_quads_8x8_row(&ours, &theirs, quads);
        whole
    }
}

/// Give `block` its scene change: `sad` the luma SAD of level SAD `level`
/// (at most 16 * 255, so its luma SAD stays under 16 bits) and the static
/// flag of it. Returns the flag before and after.
#[inline]
fn set(block: &mut BlockStats, sad: &mut u16, level: u32, scale: LevelSad) -> (bool, bool) {
    let (was, is) = (block.is_static(), level <= scale.static_limit());
    *sad = scale.luma(level, 1) as u16;
    *block = block.with_static(is);
    (was, is)
}

/// The [`BLOCK`] lines from line `top` of a level, `width` samples wide.
fn level_strip(level: &Plane, top: usize, width: usize) -> PlaneView<'_> {
    level
        .view()
        .sub_view(0, top, width, BLOCK)
        .expect("the level holds the strip")
}

/// The level SAD of luma block (`col`, `row`) where the levels do not hold
/// its whole 4x4: over the samples they have, scaled to 16 (0 for none).
fn partial_level_sad((current, reference): (&Plane, &Plane), col: usize, row: usize) -> u32 {
    let (width, height) = (
        current.width().min(reference.width()),
        current.height().min(reference.height()),
    );
    let (x, y) = (col * LEVEL_BLOCK, row * LEVEL_BLOCK);
    let samples = LEVEL_BLOCK.min(width.saturating_sub(x));
    let lines = LEVEL_BLOCK.min(height.saturating_sub(y));
    if samples * lines == 0 {
        return 0;
    }
    let (current, reference) = (current.view(), reference.view());
    let sad: u32 = (y..y + lines)
        .map(|line| {
            let a = &current.row(line)[x..x + samples];
            let b = &reference.row(line)[x..x + samples];
            a.iter()
                .zip(b)
                .map(|(&a, &b)| u32::from(a.abs_diff(b)))
                .sum::<u32>()
        })
        .sum();
    sad * (LEVEL_BLOCK * LEVEL_BLOCK) as u32 / (samples * lines) as u32
}

#[cfg(test)]
mod tests {
    use super::LevelSad;
    use crate::pyramid::Downsample;

    #[test]
    fn the_hidden_part_counts_by_the_shrink_and_the_rest_by_the_area() {
        // The 2x2 mean, limit 64: up to 8 of level SAD may be uncorrelated
        // change and counts 8 times, the rest 4 times.
        let scale = LevelSad::new(Downsample::Filtered, 64);
        assert_eq!(scale.static_limit(), 16);
        assert_eq!(
            [0, 5, 8, 9, 100].map(|level| scale.luma(level, 1)),
            [0, 40, 64, 68, 432]
        );
        // Over four blocks the hidden part is four blocks'.
        assert_eq!(scale.luma(40, 4), 4 * 40 + 4 * 32);
        // A block is static where the least luma SAD its level SAD stands
        // for is within the limit.
        for level in 0..40 {
            assert_eq!(level <= scale.static_limit(), 4 * level <= 64);
        }
        // A decimated level hides nothing.
        let plain = LevelSad::new(Downsample::Decimated, 64);
        assert_eq!((plain.static_limit(), plain.luma(10, 1)), (16, 40));
    }
}
