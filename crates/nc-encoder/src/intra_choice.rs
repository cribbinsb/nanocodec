//! The axes of an intra leaf's coding among the alternatives its backend
//! offers (`CodecBackend::intra_alternatives`), searched by `leaf_rd.rs`;
//! part of the backend interface (`backend.rs`).

/// One intra leaf's coding among the alternatives its backend offers
/// (`leaf_rd.rs`), per axis: 0 is the backend's own choice, `k` its `k`-th
/// alternative. As the result of [`CodecBackend::intra_alternatives`]:
/// how many alternatives each axis has for the leaf.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IntraChoice {
    /// The luma prediction mode: the backend's ranked candidates after its
    /// own choice.
    pub luma: u8,
    /// The transform layout of the leaf (size, split or type).
    pub transform: u8,
    /// The chroma prediction mode.
    pub chroma: u8,
}

/// An axis of [`IntraChoice`], in the order the leaf search settles them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntraAxis {
    /// [`IntraChoice::luma`].
    Luma,
    /// [`IntraChoice::transform`].
    Transform,
    /// [`IntraChoice::chroma`].
    Chroma,
}

impl IntraAxis {
    /// Every axis, luma first: the transform and chroma choices depend on
    /// the luma mode far more than it depends on them.
    pub const ALL: [Self; 3] = [Self::Luma, Self::Transform, Self::Chroma];
}

impl IntraChoice {
    /// The value on `axis`.
    #[must_use]
    pub const fn get(self, axis: IntraAxis) -> u8 {
        match axis {
            IntraAxis::Luma => self.luma,
            IntraAxis::Transform => self.transform,
            IntraAxis::Chroma => self.chroma,
        }
    }

    /// This choice with `axis` set to `value`.
    #[must_use]
    pub const fn with(mut self, axis: IntraAxis, value: u8) -> Self {
        match axis {
            IntraAxis::Luma => self.luma = value,
            IntraAxis::Transform => self.transform = value,
            IntraAxis::Chroma => self.chroma = value,
        }
        self
    }
}
