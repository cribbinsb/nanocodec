//! What a codec predicts of a skip for the engine to test before it is coded
//! ([`CodecBackend::predict_at`](super::CodecBackend::predict_at),
//! [`CodecBackend::code_pair_skip`](super::CodecBackend::code_pair_skip)).

use nc_common::{PlaneIndex, PlaneView};

/// The engine's test of a skip that averages two references. The codec
/// predicts a plane at a time in a buffer of its own, luma first, and asks; at
/// the first `false` the block is not that skip.
pub type PairTest<'a> = dyn FnMut(PlaneIndex, &PlaneView<'_>) -> bool + 'a;

/// The planes [`CodecBackend::predict_at`] predicts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipPlanes {
    /// Luma only.
    Luma,
    /// Both chroma planes.
    Chroma,
}

impl SkipPlanes {
    /// The planes named.
    #[must_use]
    pub fn planes(self) -> &'static [PlaneIndex] {
        match self {
            Self::Luma => &[PlaneIndex::Y],
            Self::Chroma => &[PlaneIndex::U, PlaneIndex::V],
        }
    }
}
