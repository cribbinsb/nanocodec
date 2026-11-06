//! Motion vectors as the engine sees them.
//!
//! The engine works in quarter luma samples: the precision H.264 and HEVC
//! signal. AV1 signals eighths and its backend scales by two. During inter
//! bring-up every vector the engine chooses is whole-sample; sub-sample
//! refinement comes later, in the same type.

/// Quarter-sample units per luma sample.
pub const MV_UNITS_PER_SAMPLE: i32 = 4;

/// A motion vector in quarter luma samples.
///
/// Positive `x` means the reference block lies to the right of the current
/// block, positive `y` below it (the convention of all three codecs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Mv {
    /// Horizontal displacement, quarter luma samples.
    pub x: i16,
    /// Vertical displacement, quarter luma samples.
    pub y: i16,
}

impl Mv {
    /// The zero vector.
    pub const ZERO: Mv = Mv { x: 0, y: 0 };

    /// A vector from whole-sample components.
    #[must_use]
    pub fn from_full_pel(x: i32, y: i32) -> Self {
        let unit = |v: i32| (v * MV_UNITS_PER_SAMPLE) as i16;
        Self {
            x: unit(x),
            y: unit(y),
        }
    }

    /// True if both components are whole samples.
    #[must_use]
    pub fn is_full_pel(self) -> bool {
        i32::from(self.x) % MV_UNITS_PER_SAMPLE == 0 && i32::from(self.y) % MV_UNITS_PER_SAMPLE == 0
    }

    /// The whole-sample displacement `(x, y)`, rounding towards minus
    /// infinity for sub-sample vectors.
    #[must_use]
    pub fn full_pel(self) -> (i32, i32) {
        (
            i32::from(self.x).div_euclid(MV_UNITS_PER_SAMPLE),
            i32::from(self.y).div_euclid(MV_UNITS_PER_SAMPLE),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_pel_round_trip() {
        let mv = Mv::from_full_pel(-3, 7);
        assert_eq!(mv, Mv { x: -12, y: 28 });
        assert!(mv.is_full_pel());
        assert_eq!(mv.full_pel(), (-3, 7));
        assert!(!Mv { x: 1, y: 0 }.is_full_pel());
    }
}
