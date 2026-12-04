//! The blocks the frame's kept coding coded: one engine record that the
//! terms reading a coded frame's decisions share (the reuse term,
//! `reuse.rs`: which cells changed and at what step; layer propagation,
//! `layer_propagation.rs`: which cells carried their reference, and along
//! what vector).
//!
//! The engine appends a block per coded leaf, skip run member and static
//! skip; a node trial that is undone or replaced truncates and refills the
//! tail (`engine_trial.rs`), so at the frame's end the record is the kept
//! coding's alone.

/// A block the engine coded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CodedBlock {
    /// Its top-left luma sample.
    pub origin: (usize, usize),
    /// Its luma width and height.
    pub extent: (usize, usize),
    /// A copy of its reference at the zero vector.
    pub copy: bool,
    /// Its sample-domain quantizer step.
    pub step: f64,
    /// What it carried of its references, when it predicted from them.
    pub carried: Option<Carry>,
}

/// What a block carried of its references.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Carry {
    /// Its vector (codec units) into the reference `from` names first.
    pub mv: (i16, i16),
    /// Which references it predicted from.
    pub from: CarrySource,
    /// The share of its reference that survives into it, `0..=1`: 1 for a
    /// block coded without a residual (a skip, the static skip, a skip
    /// run), else `1 - min(residual, intra) / intra` from the planner's
    /// residual energy at the search vector against the block's own energy
    /// (MB-tree's `1 - inter / intra`).
    pub share: f32,
}

impl CodedBlock {
    pub fn new(
        origin: (usize, usize),
        extent: (usize, usize),
        (copy, step): (bool, f64),
        carried: Option<Carry>,
    ) -> Self {
        Self {
            origin,
            extent,
            copy,
            step,
            carried,
        }
    }
}

/// The references a block predicted from ([`Carry`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CarrySource {
    /// The primary reference.
    Primary,
    /// The secondary reference (the last high-quality frame).
    Secondary,
    /// The equal-weight average of the primary (at [`Carry::mv`]) and the
    /// secondary (at this vector): each carries half.
    Compound((i16, i16)),
    /// The equal-weight average of the primary at [`Carry::mv`] and at this
    /// second vector (`ReferenceChoice::PrimaryPair`): each vector carries
    /// half, as for a compound block.
    Pair((i16, i16)),
}
