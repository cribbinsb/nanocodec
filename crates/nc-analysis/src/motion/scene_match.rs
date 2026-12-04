//! A match's SAD as the scene has it, against a reconstruction: the half
//! level of the input against the half level of the reference's *source*
//! at the matched vector, a level SAD (the level is the unit,
//! `scene_change.rs`).
//!
//! The search's own SADs are measured against the reconstruction, so they
//! hold the reference's coding error, and they are luma SADs. Limits that
//! ask how well the scene itself is matched (the full-pel window's early
//! exit, the quadrant search's entry) are level limits and read this:
//! pre-analysis measured the frame's scene change
//! ([`PreAnalysis::scene_sads`], so both half levels come from inputs).
//!
//! **Not measured is not under a limit.** The match exists where
//! pre-analysis has the scene grid (the reference's source levels are
//! kept: otherwise the search reads its reconstruction's) and the vector is
//! even, where the input's own half level is the matched one (an
//! odd vector would need the input side made again from the luma at the
//! matched phase; the level is never interpolated). Elsewhere the block is
//! not exempted and the search's SAD never stands in (it is no level
//! quantity and holds the coding error the limit is not about): the
//! window is searched, the quadrant looks for its vector.
//!
//! [`PreAnalysis::scene_sads`]: crate::preanalysis::PreAnalysis::scene_sads

use nc_common::PlaneView;
use nc_dsp::{BlockSize, Dsp};

use super::{HALF_BLOCK, Level, SbSearchContext};
use crate::mv::Mv;

impl SbSearchContext<'_, '_> {
    /// Whether the `side`-square half-level block at half-level position
    /// `at` (`side` at most an SB's half level), matched at luma vector
    /// `mv`, is measured on the scene and under `per_sample` a level
    /// sample over its samples inside the picture (module docs).
    pub(super) fn scene_match_under(
        &self,
        (at, side): ((usize, usize), usize),
        mv: Mv,
        per_sample: f32,
    ) -> bool {
        let level = self
            .inputs
            .pre
            .scene_sads
            .as_ref()
            .and_then(|_| level_sad_at(self.dsp, self.half, at, side, mv));
        measured_under(level, per_sample)
    }
}

/// A level SAD and the level samples it sums.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LevelSad {
    sad: u32,
    samples: usize,
}

/// Whether `level` was measured and is under `per_sample` a level sample
/// over the samples it sums.
fn measured_under(level: Option<LevelSad>, per_sample: f32) -> bool {
    level.is_some_and(|level| (level.sad as f32) < per_sample * level.samples as f32)
}

/// The SAD of the `side`-square block of `level`'s input at (`hx`, `hy`)
/// against its reference displaced by luma vector `mv`, for a half level
/// (one level sample per two luma samples), over the block's samples inside
/// the picture: `None` for an odd vector, which lies between the level's
/// samples.
///
/// Only samples inside the picture are summed, and the limit counts the
/// same samples (the visible-cell rule the zero-vector gates follow): past
/// the edge both sides are copies of the edge, which a uniform residual
/// would count again for every copied row (the last SB row of 720p has 8 of
/// its 32 level rows inside, so four times the error per sample). The
/// reference is read from the picture only, gathered where the block
/// reaches past it (`Level::gathered`): the level's border holds the edge
/// only where HME level 1 extended it this frame
/// (`Pyramid::ensure_half_border`), and with level 1 off it holds whatever
/// an earlier frame left there.
fn level_sad_at(
    dsp: &Dsp,
    level: &Level<'_>,
    (hx, hy): (usize, usize),
    side: usize,
    mv: Mv,
) -> Option<LevelSad> {
    if mv.x % 2 != 0 || mv.y % 2 != 0 {
        return None;
    }
    let size = BlockSize::new(side, side)?;
    let (width, height) = level.visible_size();
    let inside = (
        side.min(width.saturating_sub(hx)),
        side.min(height.saturating_sub(hy)),
    );
    let samples = inside.0 * inside.1;
    if samples == 0 {
        return None;
    }
    let (x, y) = (hx as isize, hy as isize);
    let corner = (x + isize::from(mv.x / 2), y + isize::from(mv.y / 2));
    let src = level.source(x, y, side);
    let whole = inside == (side, side);
    if whole && let Some(position) = level.picture_position(corner, side, side) {
        let sad = dsp.sad_at(size, &src, &level.reference, position);
        return Some(LevelSad { sad, samples });
    }
    let mut reference = [0u8; HALF_BLOCK * HALF_BLOCK];
    let reference = &mut reference[..side * side];
    level.gathered(corner, side, reference);
    let sad = if whole {
        let view = PlaneView::new(reference, side, side, side)?;
        dsp.sad_at(size, &src, &view, (0, 0))
    } else {
        // Samples outside the picture are zero on both sides: they add
        // nothing.
        let mut source = [0u8; HALF_BLOCK * HALF_BLOCK];
        let source = &mut source[..side * side];
        let rows = source
            .chunks_exact_mut(side)
            .zip(reference.chunks_exact_mut(side));
        for (r, (source_row, reference_row)) in rows.enumerate() {
            let columns = if r < inside.1 { inside.0 } else { 0 };
            source_row[..columns].copy_from_slice(&src.row(r)[..columns]);
            reference_row[columns..].fill(0);
        }
        let source = PlaneView::new(source, side, side, side)?;
        let view = PlaneView::new(reference, side, side, side)?;
        dsp.sad_at(size, &source, &view, (0, 0))
    };
    Some(LevelSad { sad, samples })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::Plane;

    /// A half level `width` x `height` with a border of `border`, its
    /// samples a texture shifted right by `shift` level samples.
    fn level_plane(shift: usize, border: usize) -> Plane {
        let (width, height) = (96, 64);
        let mut plane = Plane::new(width, height, border).unwrap();
        let mut view = plane.view_mut();
        for y in 0..height {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                *sample = ((x + shift) * 37 + y * 11 + ((x + shift) / 3) * 5) as u8;
            }
        }
        plane.extend_borders();
        plane
    }

    #[test]
    fn an_even_vector_matches_at_half_its_length_and_an_odd_one_is_not_measured() {
        // The reference is the input moved 3 level samples (6 luma) left.
        let (input, reference) = (level_plane(0, 16), level_plane(3, 16));
        let level = Level::from_plane(&input, &reference);
        let dsp = Dsp::new();
        let at = |mv| level_sad_at(&dsp, &level, (32, 16), 32, mv).map(|level| level.sad);
        assert_eq!(at(Mv::new(-6, 0)), Some(0));
        assert!(at(Mv::ZERO).unwrap() > 0);
        assert_eq!(at(Mv::new(-5, 0)), None);
        assert_eq!(at(Mv::new(-6, 1)), None);
        // A 16-square quadrant block likewise.
        assert_eq!(
            level_sad_at(&dsp, &level, (48, 32), 16, Mv::new(-6, 0)),
            Some(LevelSad {
                sad: 0,
                samples: 16 * 16
            })
        );
    }

    #[test]
    fn a_match_that_is_not_measured_is_under_no_limit() {
        // The window exit and the quadrant entry both ask this: a measured
        // match under the limit takes the cheap path.
        let level = |sad| Some(LevelSad { sad, samples: 200 });
        assert!(measured_under(level(99), 0.5));
        assert!(!measured_under(level(100), 0.5));
        // An odd vector has no scene match: whatever the limit, the block
        // is not exempted (no SAD of the search stands in).
        assert!(!measured_under(None, 0.5));
        assert!(!measured_under(None, f32::INFINITY));
    }

    #[test]
    fn a_match_past_the_border_is_gathered() {
        // A border of one block: a block displaced past it reads the
        // picture's edge samples, as a wide border would hold them.
        let (input, narrow, wide) = (level_plane(0, 16), level_plane(3, 16), level_plane(3, 256));
        let dsp = Dsp::new();
        let near = Level::from_plane(&input, &narrow);
        let far = Level::from_plane(&input, &wide);
        // Level displacements past the narrow border each way.
        let (out_x, out_y) = (narrow.border_x() as i16 + 8, narrow.border_y() as i16 + 8);
        let vectors = [
            Mv::new(-2 * out_x, -2 * out_y),
            Mv::new(2 * (96 + out_x), 40),
            Mv::new(-6, -2 * out_y),
        ];
        for mv in vectors {
            let corner = (isize::from(mv.x / 2), isize::from(mv.y / 2));
            assert!(near.region_position(corner, 32, 32).is_none());
            assert!(far.region_position(corner, 32, 32).is_some());
            assert_eq!(
                level_sad_at(&dsp, &near, (0, 0), 32, mv),
                level_sad_at(&dsp, &far, (0, 0), 32, mv),
                "{mv:?}"
            );
        }
    }

    /// A 720p frame's half level (640 x 360, its border of 32 written
    /// `border`: `None` extends the edge, a value poisons it), its samples
    /// a texture raised by `offset`.
    fn level_720p(offset: u8, border: Option<u8>) -> Plane {
        let (width, height, edge) = (640, 360, 32);
        let mut plane = Plane::new(width, height, edge).unwrap();
        if let Some(poison) = border {
            let e = edge as isize;
            let mut padded = plane
                .region_mut(-e, -e, width + 2 * edge, height + 2 * edge)
                .unwrap();
            for y in 0..height + 2 * edge {
                padded.row_mut(y).fill(poison);
            }
        }
        let mut view = plane.view_mut();
        for y in 0..height {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                *sample = ((x * 37 + y * 11 + (x / 3) * 5) % 200) as u8 + offset;
            }
        }
        if border.is_none() {
            plane.extend_borders();
        }
        plane
    }

    #[test]
    fn a_partial_superblock_is_judged_on_its_samples_inside_the_picture() {
        // A uniform residual of 2 per level sample: the last SB row of
        // 720p (8 of its 32 level rows inside) reads 2 per sample, as an
        // SB inside does, and passes the same limit (on f4eff38a2 it
        // summed the 32 rows over the 8 rows' samples: 8 per sample).
        let (input, reference) = (level_720p(0, None), level_720p(2, None));
        let level = Level::from_plane(&input, &reference);
        let dsp = Dsp::new();
        let inside = level_sad_at(&dsp, &level, (0, 320), 32, Mv::ZERO).unwrap();
        let edge = level_sad_at(&dsp, &level, (0, 352), 32, Mv::ZERO).unwrap();
        assert_eq!(
            inside,
            LevelSad {
                sad: 2 * 32 * 32,
                samples: 32 * 32
            }
        );
        assert_eq!(
            edge,
            LevelSad {
                sad: 2 * 32 * 8,
                samples: 32 * 8
            }
        );
        assert!(measured_under(Some(edge), 3.0));
        assert!(!measured_under(Some(edge), 2.0));
        // The right edge likewise (640 is 20 SBs: a corner block of 16
        // columns inside, as a 1/4 SB).
        let corner = level_sad_at(&dsp, &level, (624, 352), 32, Mv::ZERO).unwrap();
        assert_eq!(
            corner,
            LevelSad {
                sad: 2 * 16 * 8,
                samples: 16 * 8
            }
        );
    }

    #[test]
    fn a_match_across_the_edge_never_reads_the_border() {
        // HME level 1 off: the half levels' borders are never written, so
        // they hold whatever is left there. A pan across the left, top and
        // bottom edges must judge the same whatever the border holds, as
        // the picture's edge extended (on f4eff38a2 the poisons read
        // 75538 and 83378 at (-8, 0)).
        let extended = (level_720p(0, None), level_720p(0, None));
        let poisoned = [
            (level_720p(0, Some(0)), level_720p(0, Some(255))),
            (level_720p(0, Some(255)), level_720p(0, Some(0))),
        ];
        let dsp = Dsp::new();
        let cases = [
            ((0, 64), Mv::new(-8, 0)),
            ((32, 0), Mv::new(4, -6)),
            ((96, 320), Mv::new(-2, 40)),
            ((0, 352), Mv::new(-16, 4)),
        ];
        for (at, mv) in cases {
            let level = Level::from_plane(&extended.0, &extended.1);
            let wanted = level_sad_at(&dsp, &level, at, 32, mv);
            assert!(wanted.is_some());
            for (input, reference) in &poisoned {
                let level = Level::from_plane(input, reference);
                assert_eq!(
                    level_sad_at(&dsp, &level, at, 32, mv),
                    wanted,
                    "{at:?} {mv:?}"
                );
            }
        }
    }
}
