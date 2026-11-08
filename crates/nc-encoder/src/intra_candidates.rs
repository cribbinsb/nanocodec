//! Intra mode candidates shared by the backends' intra searches.
//!
//! Every codec costs a short list of intra modes for a block and codes the
//! cheapest: the list is the codec-independent part of that search, chosen
//! by one registered parameter per codec (AV1 `av1.keyframe_intra_modes`,
//! AV2 `av2.intra_modes`). Codecs map these modes onto their own (AV2's
//! vertical and horizontal are its zero-delta directional modes) and may add
//! the modes of already coded neighbours ([`with_neighbours`]), which are
//! likely and cheap to signal in mode-list syntax.

use nc_dsp::intra_prediction::IntraMode;

/// The intra modes a block's search costs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntraModeSet {
    /// DC only: no search.
    DcOnly,
    /// DC, the three smooth modes and Paeth.
    NonDirectional,
    /// The non-directional modes plus vertical and horizontal.
    Extended,
}

impl IntraModeSet {
    /// The set selected by a registered parameter value: 0 DC only,
    /// 1 non-directional, 2 extended (rounded; values above 2 select the
    /// extended set).
    #[must_use]
    pub fn from_param(value: f32) -> Self {
        match value.round() as i32 {
            i32::MIN..=0 => Self::DcOnly,
            1 => Self::NonDirectional,
            _ => Self::Extended,
        }
    }

    /// The set's modes, in the order searches visit them (ties keep the
    /// earlier mode).
    #[must_use]
    pub fn modes(self) -> &'static [IntraMode] {
        match self {
            Self::DcOnly => &[IntraMode::Dc],
            Self::NonDirectional => &IntraMode::NON_DIRECTIONAL,
            Self::Extended => &IntraMode::EXTENDED,
        }
    }
}

/// `set` followed by the `neighbours` it does not already contain, each once.
#[must_use]
pub fn with_neighbours<T: Copy + PartialEq>(
    set: impl IntoIterator<Item = T>,
    neighbours: impl IntoIterator<Item = T>,
) -> Vec<T> {
    let mut candidates: Vec<T> = set.into_iter().collect();
    for mode in neighbours {
        if !candidates.contains(&mode) {
            candidates.push(mode);
        }
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameter_values_select_growing_sets() {
        assert_eq!(IntraModeSet::from_param(0.0).modes(), &[IntraMode::Dc]);
        assert_eq!(
            IntraModeSet::from_param(1.0).modes(),
            &IntraMode::NON_DIRECTIONAL
        );
        assert_eq!(IntraModeSet::from_param(2.0).modes(), &IntraMode::EXTENDED);
        assert_eq!(IntraModeSet::from_param(3.0), IntraModeSet::Extended);
    }

    #[test]
    fn neighbours_extend_the_set_once_each() {
        assert_eq!(with_neighbours([1, 2], [2, 5, 5, 7]), vec![1, 2, 5, 7]);
    }
}
