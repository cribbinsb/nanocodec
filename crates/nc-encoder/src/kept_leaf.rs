//! What the kept coding of a leaf made of it: the facts a backend reports
//! (`CodecBackend::kept_leaf`) and what the engine derives from them.

use crate::mv::Mv;

/// What the kept coding of one leaf made of it
/// (`CodecBackend::kept_leaf`): the facts the codec knows as it codes the
/// leaf, after any refinement of its own, from which the engine derives
/// what it needs once ([`KeptLeaf::zero_copy`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeptLeaf {
    /// The inter prediction; `None` for an intra leaf.
    pub inter: Option<KeptInter>,
    /// Whether any luma residual was coded.
    pub luma_residual: bool,
    /// Whether any chroma residual was coded.
    pub chroma_residual: bool,
}

/// The inter prediction of a [`KeptLeaf`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptInter {
    /// Whether the leaf is predicted from the primary reference alone, at
    /// one vector over the whole leaf, as a translation of its samples (not
    /// a second reference, compound, warped or scaled prediction).
    pub primary: bool,
    /// The final vector (after any refinement the codec makes past the
    /// engine's decision), in the engine's quarter samples, a finer
    /// component rounded away from zero (a vector off zero is never
    /// reported as zero); with several vectors, the first.
    pub mv: Mv,
}

impl KeptLeaf {
    /// Whether the leaf's luma is the primary reference's at the zero
    /// vector, before the loop filters: predicted from it alone at the
    /// zero vector, no luma residual. The one derivation of "a zero-vector
    /// copy" the engine's readers take (the static evidence's neighbours,
    /// the reuse term's clean cells and the label dump).
    #[must_use]
    pub fn zero_copy(&self) -> bool {
        matches!(self.inter, Some(KeptInter { primary: true, mv }) if mv == Mv::ZERO)
            && !self.luma_residual
    }
}
