//! The samples a screen of a block's intra prediction may read when the
//! block is predicted in several transform blocks (the final decision
//! stage's intra screens in HEVC and VP9, `final_cost.rs`).
//!
//! The coder predicts each later transform block from the reconstruction of
//! the earlier ones, which a screen run before the block is coded does not
//! have: the reconstruction inside the block still holds whatever an earlier
//! coding (another trial, a re-code, a size probe) left there, so reading it
//! made a decision depend on that history rather than on the picture
//! (`debug.recode_identity` changed HEVC Slower streams). A [`ScreenPlane`]
//! holds the reconstruction that borders the block (already coded, so
//! legal) and the source inside it, the stand-in for what the coder will
//! reconstruct there; the screen gathers every transform block's neighbours
//! from it at picture coordinates.

use nc_common::{Plane, PlaneView};

/// A plane holding a block's bordering reconstruction and its source
/// samples; only those positions are written, so only those are read.
#[derive(Debug, Clone, Default)]
pub struct ScreenPlane {
    plane: Option<Plane>,
}

impl ScreenPlane {
    /// Stage the `side` x `side` block at `(x, y)`: `recon`'s row above it
    /// (from the above-left sample to `reach` samples past its right edge)
    /// and column left of it (down to `reach` samples past its bottom edge),
    /// each clipped to the picture, and `source` (the block's source
    /// samples) inside it. The plane is returned with `recon`'s size.
    ///
    /// # Panics
    ///
    /// If `source` is not `side` x `side`, or the block leaves `recon`.
    pub fn stage(
        &mut self,
        recon: &Plane,
        source: &PlaneView<'_>,
        (x, y, side): (usize, usize, usize),
        reach: usize,
    ) -> &Plane {
        let (width, height) = (recon.width(), recon.height());
        if self
            .plane
            .as_ref()
            .is_none_or(|plane| (plane.width(), plane.height()) != (width, height))
        {
            self.plane = Some(Plane::new(width, height, 0).expect("recon's own dimensions"));
        }
        let plane = self.plane.as_mut().expect("allocated above");
        let copy = |plane: &mut Plane, (left, top): (usize, usize), (w, h): (usize, usize)| {
            let src = recon
                .region(at(left), at(top), w, h)
                .expect("inside the picture");
            plane
                .region_mut(at(left), at(top), w, h)
                .expect("inside the picture")
                .copy_from(&src);
        };
        if y > 0 {
            let left = x.saturating_sub(1);
            copy(
                plane,
                (left, y - 1),
                ((x + side + reach).min(width) - left, 1),
            );
        }
        if x > 0 {
            copy(plane, (x - 1, y), (1, (y + side + reach).min(height) - y));
        }
        plane
            .region_mut(at(x), at(y), side, side)
            .expect("the block lies inside the picture")
            .copy_from(source);
        plane
    }
}

/// A picture coordinate as [`Plane::region`] takes it.
fn at(coordinate: usize) -> isize {
    isize::try_from(coordinate).expect("picture coordinate")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(width: usize, height: usize, value: impl Fn(usize, usize) -> u8) -> Plane {
        let mut plane = Plane::new(width, height, 0).expect("test size");
        let mut view = plane.view_mut();
        for row in 0..height {
            for (col, sample) in view.row_mut(row).iter_mut().enumerate() {
                *sample = value(col, row);
            }
        }
        plane
    }

    #[test]
    fn staged_plane_holds_bordering_recon_and_inside_source() {
        let recon = filled(32, 32, |x, y| (x + 3 * y) as u8);
        let source = filled(8, 8, |x, y| 200 + (x ^ y) as u8);
        let mut staged = ScreenPlane::default();
        // A stale coding left different samples: staging must not keep them.
        staged.stage(&filled(32, 32, |_, _| 7), &source.view(), (8, 8, 8), 4);
        let plane = staged.stage(&recon, &source.view(), (8, 8, 8), 4);
        let view = plane.view();
        for col in 7..20 {
            assert_eq!(
                view.row(7)[col],
                recon.view().row(7)[col],
                "above, column {col}"
            );
        }
        for row in 8..20 {
            assert_eq!(
                view.row(row)[7],
                recon.view().row(row)[7],
                "left, row {row}"
            );
        }
        for row in 0..8 {
            assert_eq!(
                &view.row(8 + row)[8..16],
                source.view().row(row),
                "inside, row {row}"
            );
        }
    }

    #[test]
    fn staging_clips_to_the_picture() {
        let recon = filled(16, 16, |x, y| (x + y) as u8);
        let source = filled(8, 8, |_, _| 99);
        let mut staged = ScreenPlane::default();
        let plane = staged.stage(&recon, &source.view(), (8, 8, 8), 8);
        assert_eq!(plane.view().row(7)[15], recon.view().row(7)[15]);
        let plane = staged.stage(&recon, &source.view(), (0, 0, 8), 8);
        assert_eq!(plane.view().row(0)[0], 99);
    }
}
