//! The luma pyramid: half- and quarter-resolution copies of a frame for
//! hierarchical motion search (the search runs at quarter resolution; the
//! half level is the step in between).
//!
//! Each level is a 2x box-filtered downscale of the level above (odd edges
//! drop their last sample), with padded borders so searches can reach past
//! the picture edge exactly as at full resolution. Only HME level 1 reads
//! the half level's border, so it is extended on demand
//! ([`Pyramid::ensure_half_border`]): with level 1 off (the H.264 speed
//! presets) the border is never written, about 250 KB per 720p frame.

use nc_common::{Plane, Result};
use nc_dsp::Dsp;

/// Border of each pyramid level, in that level's samples. Covers the
/// hierarchical search reach at quarter resolution plus a block (see
/// `motion::HME_LIMIT`).
pub const LEVEL_BORDER: usize = 104;

/// Half- and quarter-resolution luma.
#[derive(Debug, Clone)]
pub struct Pyramid {
    half: Plane,
    quarter: Plane,
    /// Whether `half`'s border holds the current level's edge samples.
    half_border: bool,
    /// Levels holding the current frame's samples.
    built: Levels,
}

/// How much of a [`Pyramid`] holds the current frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Levels {
    None,
    Half,
    Both,
}

impl Pyramid {
    /// Empty levels for a `width` x `height` luma plane.
    ///
    /// # Errors
    ///
    /// If the picture is too small to have a quarter-resolution level
    /// (under 4 samples in either dimension).
    pub fn new(width: usize, height: usize) -> Result<Self> {
        Ok(Self {
            half: Plane::new(width / 2, height / 2, LEVEL_BORDER)?,
            quarter: Plane::new(width / 4, height / 4, LEVEL_BORDER)?,
            half_border: false,
            built: Levels::None,
        })
    }

    /// Forget the levels: `luma` holds a new frame.
    pub fn invalidate(&mut self) {
        self.built = Levels::None;
    }

    /// Whether every level holds the current frame.
    #[must_use]
    pub fn is_built(&self) -> bool {
        self.built == Levels::Both
    }

    /// The half level, for the caller to fill now with the 2x box means of
    /// this frame's luma (as `downscale_2x` would; pre-analysis does, a
    /// strip at a time), after which it counts as built.
    pub fn half_to_fill(&mut self) -> &mut Plane {
        self.half_border = false;
        self.built = Levels::Half;
        &mut self.half
    }

    /// Build every level from `luma` not yet holding this frame and extend
    /// the quarter level's border (the half level's waits for
    /// [`Self::ensure_half_border`]).
    ///
    /// # Panics
    ///
    /// If `luma` is not the size this pyramid was created for.
    pub fn build(&mut self, dsp: &Dsp, luma: &Plane) {
        if self.built == Levels::Both {
            return;
        }
        if self.built == Levels::None {
            assert_eq!(
                (luma.width() / 2, luma.height() / 2),
                (self.half.width(), self.half.height()),
                "pyramid built from a plane of a different size"
            );
            dsp.downscale_2x(&luma.view(), &mut self.half.view_mut());
            self.half_border = false;
        }
        dsp.downscale_2x(&self.half.view(), &mut self.quarter.view_mut());
        self.quarter.extend_borders();
        self.built = Levels::Both;
    }

    /// Extend the half level's border, if this build has not yet: before a
    /// search reads the half level ([`Self::half`]).
    pub fn ensure_half_border(&mut self) {
        if !self.half_border {
            self.half.extend_borders();
            self.half_border = true;
        }
    }

    /// Half resolution. Its border is valid only after
    /// [`Self::ensure_half_border`].
    #[must_use]
    pub fn half(&self) -> &Plane {
        &self.half
    }

    /// Quarter resolution.
    #[must_use]
    pub fn quarter(&self) -> &Plane {
        &self.quarter
    }
}

#[cfg(test)]
mod tests {
    use nc_common::Plane;
    use nc_dsp::Dsp;

    use super::Pyramid;

    #[test]
    fn levels_average_boxes() {
        let mut luma = Plane::new(16, 16, 8).unwrap();
        {
            let mut v = luma.view_mut();
            for y in 0..16 {
                for (x, s) in v.row_mut(y).iter_mut().enumerate() {
                    *s = if x < 8 { 0 } else { 200 };
                }
            }
        }
        let mut p = Pyramid::new(16, 16).unwrap();
        p.build(&Dsp::new(), &luma);
        assert!(p.is_built());
        assert_eq!(p.half().view().row(0), &[0, 0, 0, 0, 200, 200, 200, 200]);
        assert_eq!(p.quarter().view().row(1), &[0, 0, 200, 200]);
    }
}
