//! A match's SAD as the scene has it, against a reconstruction: the half
//! level of the input against the half level of the reference's *source*
//! at the matched vector, in luma SAD units
//! ([`crate::scene_change::LevelSad`]).
//!
//! The search's own SADs are measured against the reconstruction, so they
//! hold the reference's coding error. Thresholds that ask how well the
//! scene itself is matched (the full-pel window's early exit, the quadrant
//! search's entry) read this instead where it exists: pre-analysis measured
//! the frame's scene change ([`PreAnalysis::scene_sads`], so both half
//! levels come from inputs), and the vector is even, where the input's own
//! half level is the matched one (an odd vector would need the input side
//! made again from the luma at the matched phase; the level is never
//! interpolated). Elsewhere the caller keeps its measured SAD.
//!
//! [`PreAnalysis::scene_sads`]: crate::preanalysis::PreAnalysis::scene_sads

use nc_common::PlaneView;
use nc_dsp::{BlockSize, Dsp};

use super::{HALF_BLOCK, Level, SbSearchContext};
use crate::mv::Mv;

impl SbSearchContext<'_, '_> {
    /// The scene's SAD, in luma units, of the `side`-square half-level block
    /// at half-level (`hx`, `hy`) (`side` at most an SB's half level)
    /// matched at luma vector `mv`; `None` where it is not measured (module
    /// docs).
    pub(super) fn scene_sad_at(&self, at: (usize, usize), side: usize, mv: Mv) -> Option<u32> {
        let scale = self.inputs.pre.scene_scale?;
        let level_sad = level_sad_at(self.dsp, self.half, at, side, mv)?;
        let blocks = (side / LEVEL_BLOCK).pow(2) as u32;
        Some(scale.luma(level_sad, blocks))
    }
}

/// Edge of a luma 8x8 analysis block at the half level.
const LEVEL_BLOCK: usize = crate::preanalysis::BLOCK / 2;

/// The SAD of the `side`-square block of `level`'s input at (`hx`, `hy`)
/// against its reference displaced by luma vector `mv`, for a half level
/// (one level sample per two luma samples): `None` for an odd vector, which
/// lies between the level's samples.
fn level_sad_at(
    dsp: &Dsp,
    level: &Level<'_>,
    (hx, hy): (usize, usize),
    side: usize,
    mv: Mv,
) -> Option<u32> {
    if mv.x % 2 != 0 || mv.y % 2 != 0 {
        return None;
    }
    let size = BlockSize::new(side, side)?;
    let (x, y) = (hx as isize, hy as isize);
    let corner = (x + isize::from(mv.x / 2), y + isize::from(mv.y / 2));
    let src = level.source(x, y, side);
    // Past the level's border the block is gathered (`Level::gathered`).
    if let Some(position) = level.region_position(corner, side, side) {
        return Some(dsp.sad_at(size, &src, &level.reference, position));
    }
    let mut gathered = [0u8; HALF_BLOCK * HALF_BLOCK];
    let block = &mut gathered[..side * side];
    level.gathered(corner, side, block);
    let view = PlaneView::new(block, side, side, side)?;
    Some(dsp.sad_at(size, &src, &view, (0, 0)))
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
        let at = |mv| level_sad_at(&dsp, &level, (32, 16), 32, mv);
        assert_eq!(at(Mv::new(-6, 0)), Some(0));
        assert!(at(Mv::ZERO).unwrap() > 0);
        assert_eq!(at(Mv::new(-5, 0)), None);
        assert_eq!(at(Mv::new(-6, 1)), None);
        // A 16-square quadrant block likewise.
        assert_eq!(
            level_sad_at(&dsp, &level, (48, 32), 16, Mv::new(-6, 0)),
            Some(0)
        );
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
}
