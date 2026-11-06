//! The luma pyramid: half-, quarter- and eighth-resolution copies of a
//! frame for hierarchical motion search.
//!
//! Each level is a 2x box-filtered downscale of the level above (odd edges
//! drop their last sample), with padded borders so searches can reach past
//! the picture edge exactly as at full resolution.

use nc_common::{Plane, Result};
use nc_dsp::Dsp;

/// Border of each pyramid level, in that level's samples. Covers the coarse
/// search range at quarter resolution plus a block (see `motion`).
pub const LEVEL_BORDER: usize = 64;

/// Half-, quarter- and eighth-resolution luma.
#[derive(Debug, Clone)]
pub struct Pyramid {
    half: Plane,
    quarter: Plane,
    eighth: Plane,
}

impl Pyramid {
    /// Empty levels for a `width` x `height` luma plane.
    ///
    /// # Errors
    ///
    /// If the picture is too small to have an eighth-resolution level
    /// (under 8 samples in either dimension).
    pub fn new(width: usize, height: usize) -> Result<Self> {
        Ok(Self {
            half: Plane::new(width / 2, height / 2, LEVEL_BORDER)?,
            quarter: Plane::new(width / 4, height / 4, LEVEL_BORDER)?,
            eighth: Plane::new(width / 8, height / 8, LEVEL_BORDER)?,
        })
    }

    /// Rebuild every level from `luma` and extend their borders.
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
        self.half.extend_borders();
        dsp.downscale_2x(&self.half.view(), &mut self.quarter.view_mut());
        self.quarter.extend_borders();
        dsp.downscale_2x(&self.quarter.view(), &mut self.eighth.view_mut());
        self.eighth.extend_borders();
    }

    /// Half resolution.
    #[must_use]
    pub fn half(&self) -> &Plane {
        &self.half
    }

    /// Quarter resolution.
    #[must_use]
    pub fn quarter(&self) -> &Plane {
        &self.quarter
    }

    /// Eighth resolution.
    #[must_use]
    pub fn eighth(&self) -> &Plane {
        &self.eighth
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
        assert_eq!(p.eighth().view().row(1), &[0, 200]);
    }
}
