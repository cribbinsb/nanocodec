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
        })
    }

    /// Rebuild every level from `luma` and extend the quarter level's
    /// border (the half level's waits for [`Self::ensure_half_border`]).
    ///
    /// # Panics
    ///
    /// If `luma` is not the size this pyramid was created for.
    pub fn build(&mut self, dsp: &Dsp, luma: &Plane) {
        assert_eq!(
            (luma.width() / 2, luma.height() / 2),
            (self.half.width(), self.half.height()),
            "pyramid built from a plane of a different size"
        );
        dsp.downscale_2x(&luma.view(), &mut self.half.view_mut());
        self.half_border = false;
        dsp.downscale_2x(&self.half.view(), &mut self.quarter.view_mut());
        self.quarter.extend_borders();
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
        assert_eq!(p.half().view().row(0), &[0, 0, 0, 0, 200, 200, 200, 200]);
        assert_eq!(p.quarter().view().row(1), &[0, 0, 200, 200]);
    }
}
