//! A block's match at its vector as the scene has it, against a
//! reconstruction: source against source at the half level, in luma SAD
//! units ([`LevelSad`]). [`crate::MotionAnalysis::scene_blocks`] reads it.
//!
//! The field's own SADs are measured against the reconstruction, so each
//! holds its reference's coding error: on a still textured block far more
//! than any frame-level allowance (HEVC slow, `layers.propagation` on,
//! against the reconstruction with a uniform allowance: `drone_c001` +7.63 %
//! J; with every block's match read here instead +1.33 %, four-clip
//! experiment of 2026-12-02, `docs/handoff/static-detect.md`). Nothing of
//! the reference's source is kept at full resolution, so the match is
//! measured at its half level, which every reference slot keeps.
//!
//! **Exact in phase.** A level sample of the reference stands for the luma
//! samples at an even position. Under a vector with an odd component the
//! input samples they are matched with lie at an odd position, which the
//! input's own level does not hold. So the reference's level is read at
//! whole positions only (the 4x4 nearest the matched block, inside the
//! level: no border is needed) and the input side is made for it from the
//! luma, the level's own arithmetic at each matched position (the input
//! samples that 4x4 stands for: the block itself, or the block one luma
//! sample on). Nothing is
//! interpolated: a mean of two level samples is a box four luma samples
//! wide, not the picture one sample on.
//!
//! **Only where it can change the answer.** A reader takes the smaller of
//! a block's zero term (`PreAnalysis::scene_sads`) and its match, so:
//!
//! - nothing is measured on a frame no reader asked for
//!   ([`crate::Analyzer::set_scene_matches`]);
//! - a zero vector's match is the zero term itself, and a zero term of 0
//!   cannot be beaten: neither is measured.
//!
//! **The input side is made a picture at a time** ([`PhaseLevels`]): the
//! input's level at each of the four phases a vector's parity asks for,
//! each built once for the frame if a block needs it, by the level's own
//! kernel. A block's match is then 16 samples of two planes.
//! Made block by block from the luma instead, the match cost about 890
//! instructions a moving block: 12.8 M an inter frame at HEVC slow on a
//! clip that moves everywhere, 6.6 % of the frame (`tools/dev/frame_cost.py`,
//! `ducks_take_off` 720p, 16 frames, 2026-12-03; 0.82 M on the mostly
//! still `drone_c001`). Only a block whose matched samples leave the
//! picture is still made from the luma, its edge samples repeated.

use nc_common::{Plane, PlaneView};
use nc_dsp::Dsp;

use crate::grid::Grid;
use crate::motion::MotionBlock;
use crate::mv::Mv;
use crate::preanalysis::{BLOCK, PreAnalysis};
use crate::pyramid::Downsample;
use crate::scene_change::LevelSad;

/// Edge of a luma 8x8 block at the half level.
const LEVEL_BLOCK: usize = BLOCK / 2;
/// Luma samples from one half-level sample to the next.
const LEVEL_STEP: usize = 2;

/// Whether an analyzer measures a frame's scene matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SceneMatching {
    /// No: no reader asked for this frame's.
    Off,
    /// For the frame analysed next.
    Measured,
}

/// An input and the source of its reference.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SourceLevels<'a> {
    /// The input's luma (the picture, no border).
    pub luma: PlaneView<'a>,
    /// The half level of the reference's source.
    pub reference: PlaneView<'a>,
    /// How that level was made.
    pub downsample: Downsample,
}

/// The input's level at each phase: the level samples its luma makes from
/// the positions (2i + x, 2j + y) for a phase (x, y) of 0 or 1 each way,
/// those wholly inside the picture. Scratch an analyzer keeps from frame
/// to frame; [`PhaseLevels::build`] makes a frame's.
#[derive(Debug, Default)]
pub(crate) struct PhaseLevels {
    /// By phase (`phase_of`); a plane that fits the picture is reused.
    planes: [Option<Plane>; PHASES],
}

/// Phases of a level sample on the luma grid.
const PHASES: usize = LEVEL_STEP * LEVEL_STEP;

/// A frame's phase levels as its blocks read them: by phase, `None` for
/// one no block asked for (or a picture too small to hold it).
type PhaseViews<'a> = [Option<PlaneView<'a>>; PHASES];

/// The phase of the level whose samples start at luma position (`x`, `y`).
fn phase_of(x: isize, y: isize) -> usize {
    let step = LEVEL_STEP as isize;
    (step * y.rem_euclid(step) + x.rem_euclid(step)) as usize
}

impl PhaseLevels {
    /// Make the `needed` levels from the input's luma, by the level's own
    /// kernel, and lend them.
    fn build(
        &mut self,
        dsp: &Dsp,
        levels: &SourceLevels<'_>,
        needed: [bool; PHASES],
    ) -> PhaseViews<'_> {
        let luma = &levels.luma;
        for (phase, plane) in self.planes.iter_mut().enumerate() {
            let (x, y) = (phase % LEVEL_STEP, phase / LEVEL_STEP);
            let (width, height) = (
                luma.width().saturating_sub(x) / LEVEL_STEP,
                luma.height().saturating_sub(y) / LEVEL_STEP,
            );
            let from = luma.sub_view(x, y, LEVEL_STEP * width, LEVEL_STEP * height);
            let Some(from) = from.filter(|_| needed[phase] && width * height > 0) else {
                continue;
            };
            let fits = |plane: &Plane| plane.width() == width && plane.height() == height;
            if !plane.as_ref().is_some_and(fits) {
                *plane = Plane::new(width, height, 0).ok();
            }
            if let Some(plane) = plane.as_mut() {
                levels.downsample.fill(dsp, &from, &mut plane.view_mut());
            }
        }
        core::array::from_fn(|phase| {
            let plane = self.planes[phase].as_ref().filter(|_| needed[phase]);
            plane.map(Plane::view)
        })
    }
}

/// Each block of `fine` matched at its vector on `levels`, as a luma SAD in
/// `fine`'s order: the match where it is under the block's zero term
/// (`pre`'s `scene_sads`), else the zero term (module docs; so is a block
/// the reference's level does not wholly hold). `None` where `pre` holds no
/// scene grid for this field. `phases` is the frame's scratch.
pub(crate) fn scene_matches(
    fine: &Grid<MotionBlock>,
    pre: &PreAnalysis,
    levels: &SourceLevels<'_>,
    (dsp, phases): (&Dsp, &mut PhaseLevels),
) -> Option<Vec<u16>> {
    let zero = pre.scene_sads.as_deref()?;
    let scale = pre.scene_scale?;
    if zero.len() != fine.cells().len() {
        return None;
    }
    // A zero vector's match is the zero term, and a zero term of 0 cannot
    // be beaten.
    let measured = |block: &MotionBlock, zero: u16| block.mv != Mv::ZERO && zero != 0;
    let mut needed = [false; PHASES];
    for (block, &zero) in fine.cells().iter().zip(zero) {
        if measured(block, zero) {
            // The matched input samples lie a whole level step from the
            // vector's opposite.
            needed[phase_of(-isize::from(block.mv.x), -isize::from(block.mv.y))] = true;
        }
    }
    let views = phases.build(dsp, levels, needed);
    let cols = fine.cols();
    let rows = fine.cells().chunks(cols).zip(zero.chunks(cols)).enumerate();
    // A row at a time into one vector: a chain flattened over the rows
    // re-tests its state at every block.
    let mut matches = Vec::with_capacity(zero.len());
    for (row, (blocks, zeros)) in rows {
        let row_blocks = blocks.iter().zip(zeros).enumerate();
        matches.extend(row_blocks.map(|(col, (block, &zero))| {
            if measured(block, zero) {
                levels.matched_under(&views, (col, row), block.mv, (scale, zero))
            } else {
                zero
            }
        }));
    }
    Some(matches)
}

/// The level block whose first sample the input's luma makes from (`left`,
/// `top`), from the frame's phase levels: `None` where its samples leave
/// the picture.
fn phase_block(
    views: &PhaseViews<'_>,
    (left, top): (isize, isize),
) -> Option<[[u8; LEVEL_BLOCK]; LEVEL_BLOCK]> {
    let level = views[phase_of(left, top)].as_ref()?;
    let (column, line) = (
        usize::try_from(left).ok()? / LEVEL_STEP,
        usize::try_from(top).ok()? / LEVEL_STEP,
    );
    let inside = column + LEVEL_BLOCK <= level.width() && line + LEVEL_BLOCK <= level.height();
    inside.then(|| level_block(level, column, line))
}

impl SourceLevels<'_> {
    /// The luma SAD (`scale`'s) of luma block (`col`, `row`) matched at
    /// `mv`, where it is under `limit`; else `limit`.
    fn matched_under(
        &self,
        views: &PhaseViews<'_>,
        (col, row): (usize, usize),
        mv: Mv,
        (scale, limit): (LevelSad, u16),
    ) -> u16 {
        let (x, y) = (col * LEVEL_BLOCK, row * LEVEL_BLOCK);
        let (width, height) = (self.reference.width(), self.reference.height());
        if x + LEVEL_BLOCK > width || y + LEVEL_BLOCK > height {
            return limit;
        }
        let (rx, left) = nearest(x, mv.x, (width, self.luma.width()));
        let (ry, top) = nearest(y, mv.y, (height, self.luma.height()));
        let ours = phase_block(views, (left, top)).unwrap_or_else(|| {
            core::array::from_fn(|line| self.level_line(left, top + (line * LEVEL_STEP) as isize))
        });
        // Whole blocks of constant size: the sum is one vector SAD.
        let moved = level_block(&self.reference, rx, ry);
        let pairs = ours.as_flattened().iter().zip(moved.as_flattened());
        let level_sad: u32 = pairs.map(|(&a, &b)| u32::from(a.abs_diff(b))).sum();
        // The smaller is under `limit`, so within 16 bits.
        scale.luma(level_sad, 1).min(u32::from(limit)) as u16
    }

    /// One line of level samples the input's luma makes from luma position
    /// (`x`, `y`), as [`Downsample`] makes the level's own (which lie at
    /// even positions): any position.
    fn level_line(&self, x: isize, y: isize) -> [u8; LEVEL_BLOCK] {
        let upper = self.luma_span(x, y);
        let pair = |line: &[u8; BLOCK], i: usize| {
            u16::from(line[LEVEL_STEP * i]) + u16::from(line[LEVEL_STEP * i + 1])
        };
        match self.downsample {
            // Each the rounded mean `Downsample::fill`'s kernel takes.
            Downsample::Filtered => {
                let lower = self.luma_span(x, y + 1);
                core::array::from_fn(|i| ((pair(&upper, i) + pair(&lower, i) + 2) / 4) as u8)
            }
            Downsample::EvenRowsMean => core::array::from_fn(|i| pair(&upper, i).div_ceil(2) as u8),
            Downsample::Decimated => core::array::from_fn(|i| upper[LEVEL_STEP * i]),
        }
    }

    /// The [`BLOCK`] luma samples from (`x`, `y`), held inside the picture
    /// (its edge samples repeat past it).
    fn luma_span(&self, x: isize, y: isize) -> [u8; BLOCK] {
        let (width, height) = (self.luma.width() as isize, self.luma.height() as isize);
        let line = self.luma.row(y.clamp(0, height - 1) as usize);
        let inside = usize::try_from(x)
            .ok()
            .and_then(|x| line.get(x..x + BLOCK)?.first_chunk());
        match inside {
            Some(span) => *span,
            None => core::array::from_fn(|i| line[(x + i as isize).clamp(0, width - 1) as usize]),
        }
    }
}

/// The block of `level` whose first sample is at (`column`, `line`), which
/// the level wholly holds.
#[inline]
fn level_block(
    level: &PlaneView<'_>,
    column: usize,
    line: usize,
) -> [[u8; LEVEL_BLOCK]; LEVEL_BLOCK] {
    core::array::from_fn(|i| {
        *level.row(line + i)[column..]
            .first_chunk()
            .expect("a block inside the level")
    })
}

/// Where the block at level position `at`, displaced by luma vector
/// component `component`, is matched along one axis of a level `level`
/// samples long over `luma` luma samples: the level position of the 4
/// level samples nearest the displaced block, inside the level, and the
/// luma position in the input they stand for.
///
/// An odd displacement lies midway between two level positions. The one
/// after is taken, unless its input samples would leave the picture and
/// the one before's do not: a block at the picture's right or bottom edge
/// then reads its own samples, not the edge repeated.
fn nearest(at: usize, component: i16, (level, luma): (usize, usize)) -> (usize, isize) {
    let (step, component) = (LEVEL_STEP as isize, isize::from(component));
    let displaced = at as isize * step + component;
    let input = |position: isize| position * step - component;
    let leaves = |position: isize| input(position) + BLOCK as isize > luma as isize;
    let after = (displaced + 1)
        .div_euclid(step)
        .clamp(0, (level - LEVEL_BLOCK) as isize);
    let midway = displaced.rem_euclid(step) != 0;
    let position = if midway && after > 0 && leaves(after) {
        after - 1
    } else {
        after
    };
    (position as usize, input(position))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preanalysis::{BlockStats, macroblock_energies};
    use crate::pyramid::Pyramid;
    use crate::row_sample::RowSample;
    use nc_common::Plane;
    use nc_dsp::Dsp;

    const WIDTH: usize = 96;
    const HEIGHT: usize = 64;
    const COLS: usize = WIDTH / BLOCK;
    const ROWS: usize = HEIGHT / BLOCK;
    /// A block well inside the picture, and its raster index.
    const INSIDE: (usize, usize) = (5, 4);
    const INSIDE_CELL: usize = INSIDE.1 * COLS + INSIDE.0;
    const KINDS: [Downsample; 3] = [
        Downsample::Filtered,
        Downsample::EvenRowsMean,
        Downsample::Decimated,
    ];

    /// A texture with no two alike neighbourhoods, at any integer position.
    fn texture(x: i32, y: i32, seed: u32) -> u8 {
        let mut h = (x as u32).wrapping_mul(0x9E37_79B9) ^ (y as u32).wrapping_mul(0x85EB_CA6B);
        h = (h ^ seed ^ (h >> 15)).wrapping_mul(0xC2B2_AE35);
        (h >> 24) as u8
    }

    /// A luma plane holding `texture` moved by `shift` luma samples.
    fn luma(shift: Mv, seed: u32) -> Plane {
        let mut plane = Plane::new(WIDTH, HEIGHT, 0).unwrap();
        let mut view = plane.view_mut();
        for y in 0..HEIGHT {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let moved = (x as i32 - i32::from(shift.x), y as i32 - i32::from(shift.y));
                *sample = texture(moved.0, moved.1, seed);
            }
        }
        plane
    }

    /// `luma`'s levels, the half level made by `downsample`.
    fn levels_of(luma: &Plane, downsample: Downsample) -> Pyramid {
        let mut pyramid = Pyramid::new(WIDTH, HEIGHT).unwrap();
        pyramid.set_downsample(downsample);
        pyramid.build(&Dsp::new(), luma);
        pyramid
    }

    /// `levels`' match of `block` at `mv` under `limit`, on fresh scratch.
    fn matched(levels: &SourceLevels<'_>, block: (usize, usize), mv: Mv, limit: u16) -> u16 {
        let mut phases = PhaseLevels::default();
        let views = phases.build(&Dsp::new(), levels, [true; PHASES]);
        levels.matched_under(&views, block, mv, (plain(), limit))
    }

    /// [`scene_matches`] on fresh scratch.
    fn all_matched(
        fine: &Grid<MotionBlock>,
        pre: &PreAnalysis,
        levels: &SourceLevels<'_>,
    ) -> Option<Vec<u16>> {
        scene_matches(
            fine,
            pre,
            levels,
            (&Dsp::new(), &mut PhaseLevels::default()),
        )
    }

    /// A conversion that counts a level SAD four times: nothing hidden.
    fn plain() -> LevelSad {
        LevelSad::new(Downsample::Decimated, 0)
    }

    /// A pre-analysis of the test picture whose blocks' zero terms are
    /// `scene`.
    fn pre(scene: Option<Vec<u16>>, scale: Option<LevelSad>) -> PreAnalysis {
        let blocks = Grid::filled(COLS, ROWS, BlockStats::new(0, 0, Some(0), false));
        PreAnalysis {
            macroblock_energy: macroblock_energies(&blocks),
            blocks,
            static_fraction: 0.0,
            sample: RowSample::ALL,
            row_marks: None,
            scene_sads: scene,
            scene_scale: scale,
        }
    }

    #[test]
    fn a_displaced_block_reads_its_true_match_at_even_and_odd_vectors() {
        // The reference's source is the input moved by the vector, so the
        // match is exact: at an odd vector only if the input side is made
        // at the matched phase, by the level's own arithmetic.
        let input = luma(Mv::ZERO, 1);
        let vectors = [(-6, 4), (-5, 3), (7, -2), (0, 1), (1, 0), (-9, -7)];
        for downsample in KINDS {
            for mv in vectors.map(|(x, y)| Mv::new(x, y)) {
                let reference = levels_of(&luma(mv, 1), downsample);
                let levels = SourceLevels {
                    luma: input.view(),
                    reference: reference.half().view(),
                    downsample,
                };
                let at = |mv| matched(&levels, INSIDE, mv, u16::MAX);
                assert_eq!(at(mv), 0, "{downsample:?} {mv:?}");
                assert!(at(Mv::new(mv.x + 2, mv.y)) > 0, "{downsample:?} {mv:?}");
                assert!(at(Mv::new(mv.x + 1, mv.y)) > 0, "{downsample:?} {mv:?}");
            }
        }
    }

    #[test]
    fn an_odd_vector_at_the_far_edges_stays_inside_the_picture() {
        // The last block each way, the source moved by an odd vector: the
        // level position before the displaced corner is read, whose input
        // samples the picture holds.
        let (input, mv) = (luma(Mv::ZERO, 1), Mv::new(-3, -5));
        let reference = levels_of(&luma(mv, 1), Downsample::Filtered);
        let levels = SourceLevels {
            luma: input.view(),
            reference: reference.half().view(),
            downsample: Downsample::Filtered,
        };
        let last = (COLS - 1, ROWS - 1);
        assert_eq!(matched(&levels, last, mv, u16::MAX), 0);
        assert_eq!(nearest(44, -3, (48, 96)), (42, 87));
        assert_eq!(nearest(20, -3, (48, 96)), (19, 41));
        assert_eq!(nearest(20, -4, (48, 96)), (18, 40));
    }

    #[test]
    fn an_even_vector_reads_the_inputs_own_level() {
        // Two unrelated pictures: the SAD of the input's own level block
        // against the reference's level block half the vector away.
        let (input, other) = (luma(Mv::ZERO, 1), luma(Mv::ZERO, 2));
        let mv = Mv::new(4, -2);
        for downsample in KINDS {
            let (ours, theirs) = (levels_of(&input, downsample), levels_of(&other, downsample));
            let (ours, theirs) = (ours.half().view(), theirs.half().view());
            let (x, y) = (INSIDE.0 * LEVEL_BLOCK, INSIDE.1 * LEVEL_BLOCK);
            let expected: u32 = (0..LEVEL_BLOCK)
                .flat_map(|j| (0..LEVEL_BLOCK).map(move |i| (i, j)))
                .map(|(i, j)| {
                    let moved = theirs.row(y + j - 1)[x + i + 2];
                    u32::from(ours.row(y + j)[x + i].abs_diff(moved))
                })
                .sum();
            let levels = SourceLevels {
                luma: input.view(),
                reference: theirs,
                downsample,
            };
            let whole = matched(&levels, INSIDE, mv, u16::MAX);
            assert_eq!(u32::from(whole), plain().luma(expected, 1));
            // At or past a limit the match is the limit.
            assert_eq!(matched(&levels, INSIDE, mv, whole), whole);
            assert_eq!(matched(&levels, INSIDE, mv, 7), 7);
        }
    }

    #[test]
    fn a_vector_past_the_picture_reads_the_nearest_block_inside() {
        let input = luma(Mv::ZERO, 1);
        let reference = levels_of(&input, Downsample::Filtered);
        let levels = SourceLevels {
            luma: input.view(),
            reference: reference.half().view(),
            downsample: Downsample::Filtered,
        };
        for mv in [Mv::new(-300, -300), Mv::new(300, 300), Mv::new(-41, 300)] {
            assert!(matched(&levels, INSIDE, mv, u16::MAX) > 0);
        }
    }

    #[test]
    fn only_a_block_that_can_beat_its_zero_term_is_matched() {
        // A still source: the reference's source is the input.
        let input = luma(Mv::ZERO, 1);
        let reference = levels_of(&input, Downsample::Filtered);
        let levels = SourceLevels {
            luma: input.view(),
            reference: reference.half().view(),
            downsample: Downsample::Filtered,
        };
        // Vectors the reconstruction's coding error made up, everywhere but
        // one block.
        let mut fine = Grid::filled(
            COLS,
            ROWS,
            MotionBlock {
                mv: Mv::new(3, -2),
                sad: 900,
            },
        );
        *fine.get_mut(0, 0) = MotionBlock::default();
        let mut zero = vec![40u16; COLS * ROWS];
        zero[1] = 0;
        let matched = all_matched(&fine, &pre(Some(zero.clone()), Some(plain())), &levels);
        // No made-up vector matches the still texture better than staying.
        assert_eq!(matched.as_ref(), Some(&zero));

        // The same field on a source that did move by it: the match is
        // exact wherever the level holds it, and a zero vector's or a zero
        // term's block is left at its zero term.
        let moved = levels_of(&luma(Mv::new(3, -2), 1), Downsample::Filtered);
        let levels = SourceLevels {
            reference: moved.half().view(),
            ..levels
        };
        let matched = all_matched(&fine, &pre(Some(zero.clone()), Some(plain())), &levels)
            .expect("both grids");
        assert_eq!(matched[INSIDE_CELL], 0);
        assert_eq!((matched[0], matched[1]), (40, 0));

        // No scene grid, or one of another field: nothing to read.
        assert_eq!(all_matched(&fine, &pre(None, Some(plain())), &levels), None);
        assert_eq!(all_matched(&fine, &pre(Some(zero), None), &levels), None);
        let short = pre(Some(vec![40; COLS]), Some(plain()));
        assert_eq!(all_matched(&fine, &short, &levels), None);
    }
}
