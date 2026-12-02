//! What the engine tells a backend about a block it offers for a static
//! skip ([`StaticSkipTest`], [`crate::CodecBackend::try_static_skip`]), and
//! the reconstruction of an accepted one at the zero vector: a whole-sample
//! copy of the co-located reference samples, no interpolation. The test
//! itself is the engine's (`static_test.rs`, `encoder/static_skip.rs`).

use nc_common::{Picture, PlaneIndex, PlaneView};
use nc_dsp::Dsp;

use crate::partition::Block;

/// What the engine knows about a block it offers for a static skip
/// ([`crate::CodecBackend::try_static_skip`]).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StaticSkipTest {
    /// The shared static test's verdict on the block at the zero vector
    /// (`static_test::within_limits` against
    /// [`crate::CodecBackend::static_sad_limits`]), where the engine ran
    /// it: `Some(true)`, the backend should accept the block as a
    /// zero-vector skip with no residual; `Some(false)`, it must not accept
    /// it at the zero vector on a test of its own. `None`: not tested (the
    /// codec's skip vector is not zero, it reports no bounds, or the test
    /// does not cover the block), and the backend's own test, if it has
    /// one, decides.
    pub zero_residual: Option<bool>,
    /// The shared static test's bounds on this frame
    /// (`[luma 4x4, chroma 4x4, chroma DC]`, the codec's
    /// [`crate::CodecBackend::static_sad_limits`] at the preset's scale,
    /// `decision.static_skip`); `None` while the test is off. For a backend
    /// whose skip vector is not zero, which tests that vector's prediction
    /// against the same bounds itself.
    pub limits: Option<[u32; 3]>,
    /// The block's zero-vector residual is within what the camera's noise
    /// explains (`decision.noise_skip`): the backend should accept it as a
    /// zero-vector skip with no residual whatever its own test says.
    pub within_noise: bool,
    /// The block belongs to a repeat frame (`hold.code_skip`, `hold.rs`): a
    /// held frame coded as a copy of its reference. The backend should
    /// accept it as a zero-vector skip with no residual, in its cheapest
    /// syntax for that, whatever its own test says; one that cannot code
    /// such a block declines, and the block is decided as usual.
    pub repeat: bool,
}

impl StaticSkipTest {
    /// Whether a codec whose static skip codes the zero vector takes the
    /// block: the shared test passed it, the camera's noise explains its
    /// residual, or its frame is a repeat.
    pub(crate) fn accepts_zero_skip(&self) -> bool {
        self.within_noise || self.repeat || self.zero_residual == Some(true)
    }
}

/// Write the zero-vector prediction of `block` (the co-located `reference`
/// samples, every plane) into `recon`: the reconstruction of a block coded
/// with no residual.
pub(crate) fn copy_zero_vector_prediction(
    dsp: &Dsp,
    block: &Block,
    reference: &Picture,
    recon: &mut Picture,
) {
    for plane in PlaneIndex::ALL {
        let shift = usize::from(plane != PlaneIndex::Y);
        let n = block.size() >> shift;
        let mut dst = recon
            .plane_mut(plane)
            .region_mut(
                (block.x >> shift) as isize,
                (block.y >> shift) as isize,
                n,
                n,
            )
            .expect("block inside the reconstruction");
        dsp.copy_plane(&co_located(reference, plane, block), &mut dst);
    }
}

/// `block`'s samples of `plane` in `picture` (4:2:0).
fn co_located<'a>(picture: &'a Picture, plane: PlaneIndex, block: &Block) -> PlaneView<'a> {
    let shift = usize::from(plane != PlaneIndex::Y);
    let n = block.size() >> shift;
    picture
        .plane(plane)
        .region(
            (block.x >> shift) as isize,
            (block.y >> shift) as isize,
            n,
            n,
        )
        .expect("block inside the picture")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prediction_is_copied_in_every_plane() {
        let dsp = Dsp::new();
        let mut reference = Picture::new(64, 64, 0).unwrap();
        for plane in PlaneIndex::ALL {
            reference.plane_mut(plane).view_mut().fill(100);
        }
        let mut recon = Picture::new(64, 64, 0).unwrap();
        let block = Block::square(16, 16, 4);
        copy_zero_vector_prediction(&dsp, &block, &reference, &mut recon);
        assert_eq!(recon.plane(PlaneIndex::Y).view().row(16)[16], 100);
        assert_eq!(recon.plane(PlaneIndex::U).view().row(8)[8], 100);
        assert_eq!(recon.plane(PlaneIndex::Y).view().row(15)[16], 0);
    }
}
