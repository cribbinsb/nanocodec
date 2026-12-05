//! The scene's own change against a reconstruction, measured at the half
//! level: the input's level against the level of the reference's SOURCE,
//! which every reference slot keeps (`Analyzer`'s `SlotLevels`). No coding
//! error is in it and nothing is corrected, at any reference distance.
//! Pre-analysis runs [`ScenePass`] strip by strip beside its own
//! statistics; the static flags, the static share, rate control's temporal
//! hint and the motion search's gates read the result
//! ([`PreAnalysis::scene_sads`]).
//!
//! **The level is the unit** (owner, 2026-12-03). Every scene SAD is a
//! level SAD: the sum of absolute differences of a luma 8x8 block's 4x4
//! half-level samples, at most `16 * 255`. Nothing converts it to a
//! full-resolution luma SAD. The conversion this replaced counted the part
//! of a level SAD under an eighth of the frame's static limit twice, as
//! noise the 2x2 mean had halved, and the static limit came from the noise
//! estimate, which was measured from the converted SADs: a loop that
//! settled a moving flat block's change at twice its value
//! (`pool_ducks_take_off`, HEVC medium: sigma 4.9 on every frame against
//! 2.4 before, the static limit doubled, the static share 0.35 for 0.07).
//! At the half level a change cannot be told correlated (motion, which the
//! mean keeps) from uncorrelated (noise, which it halves), so no reading
//! in luma units is right for both; the level's own reading assumes
//! neither. The noise estimate is a level-sample sigma (`noise.rs`), the
//! static rule compares a level SAD with a level limit
//! ([`static_level_limit`]) and every scene limit is stated at the level.
//! A reader that meets a full-resolution quantity (a quantizer step, a
//! coded error, the input's own variance) states its one factor where it
//! meets it.
//!
//! **A block is static unless the level shows it changed**: where its
//! level SAD is within the limit. (Fitted against the analysis on source
//! frames this replaced, in the luma units of that time: a stricter rule
//! agreed best block by block but left a slowly moving camera's still
//! blocks unflagged, `drone_c001`, HEVC slow, 44 % of the area offered
//! whole static blocks against 70 %; docs/handoff/static-detect.md.)

use nc_common::{Plane, PlaneView};
use nc_dsp::Dsp;

use crate::grid::Grid;
use crate::noise::MEAN_ABS_DIFF_PER_SIGMA;
use crate::preanalysis::{BLOCK, BlockStats};

/// Edge of a luma 8x8 block at the half level.
const LEVEL_BLOCK: usize = BLOCK / 2;
/// Level samples of a block.
pub const LEVEL_SAMPLES: u32 = (LEVEL_BLOCK * LEVEL_BLOCK) as u32;
/// Blocks a kernel packet measures: a strip's 8x8 of level samples is two
/// blocks wide and two high.
const PAIR: usize = 2;

/// Least static limit per level sample, for noise-free (already
/// compressed) sources. Provisional.
pub(crate) const STATIC_MIN_PER_SAMPLE: f32 = 1.0;
/// A static block may differ from its reference's source by this multiple
/// of the mean difference its level's noise alone produces. Provisional.
pub(crate) const STATIC_NOISE_MARGIN: f32 = 3.0;
/// Largest static limit per level sample, however noisy the estimate says
/// the source is: beyond it a textured block moving by a sample would
/// pass. Provisional.
pub(crate) const STATIC_MAX_PER_SAMPLE: f32 = 10.0;

/// The level SAD at or under which a block whose source's level noise is
/// `noise_sigma` counts as static: the one static limit.
#[must_use]
pub fn static_level_limit(noise_sigma: f32) -> u32 {
    let per_sample = (STATIC_NOISE_MARGIN * MEAN_ABS_DIFF_PER_SIGMA * noise_sigma)
        .clamp(STATIC_MIN_PER_SAMPLE, STATIC_MAX_PER_SAMPLE);
    (per_sample * LEVEL_SAMPLES as f32) as u32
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
    /// The source's level noise (a level-sample sigma).
    pub noise_sigma: f32,
}

/// A frame's scene change being measured.
#[derive(Debug)]
pub(crate) struct ScenePass {
    /// The largest level SAD of a static block in this frame.
    static_limit: u32,
    /// A strip's level SADs, a pair of blocks an entry.
    quads: Vec<[u16; 4]>,
    /// A last strip's level lines of both pictures, padded to a whole
    /// strip.
    scratch: Vec<u8>,
}

impl ScenePass {
    /// The largest level SAD of a static block in this frame.
    pub(crate) fn static_limit(&self) -> u32 {
        self.static_limit
    }

    /// A pass over a grid `cols` blocks wide, against `scene`.
    pub(crate) fn new(cols: usize, scene: &SceneReference<'_>) -> Self {
        Self {
            static_limit: static_level_limit(scene.noise_sigma),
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
    /// level SAD goes into `sads` (the frame's grid, raster order).
    /// Returns how many of the strip's blocks are static.
    pub(crate) fn strip(
        &mut self,
        dsp: &Dsp,
        (current, reference): (&Plane, &Plane),
        strip: usize,
        (blocks, sads): (&mut Grid<BlockStats>, &mut [u16]),
    ) -> usize {
        let (cols, rows) = (blocks.cols(), blocks.rows());
        let whole = self.measure(dsp, (current, reference), strip);
        let mut still = 0;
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
                    still += usize::from(set(block, sad, u32::from(level), self.static_limit));
                }
            }
            for col in PAIR * whole..cols {
                let level = partial_level_sad((current, reference), col, row);
                still += usize::from(set(&mut out[col], &mut sads[col], level, self.static_limit));
            }
        }
        still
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

/// Give `block` its scene change: its level SAD `level` (at most 16 * 255)
/// and the static flag of it against `static_limit`, the only place a
/// block's flag is set. Returns the flag.
#[inline]
fn set(block: &mut BlockStats, sad: &mut u16, level: u32, static_limit: u32) -> bool {
    let is = level <= static_limit;
    *sad = level as u16;
    *block = block.with_static(is);
    is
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
    use super::{LEVEL_SAMPLES, static_level_limit};

    #[test]
    fn the_static_limit_follows_the_level_noise_between_its_bounds() {
        // No noise: one level step a sample. Then three mean noise
        // differences a sample, up to ten steps.
        assert_eq!(static_level_limit(0.0), LEVEL_SAMPLES);
        assert_eq!(static_level_limit(1.0), (3.0 * 1.128 * 16.0) as u32);
        assert_eq!(static_level_limit(50.0), 10 * LEVEL_SAMPLES);
    }
}
