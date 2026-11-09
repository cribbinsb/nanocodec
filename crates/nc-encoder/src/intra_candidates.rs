//! Intra mode candidates shared by the backends' intra searches.
//!
//! Every codec costs a short list of intra modes for a block and codes the
//! cheapest: the list is the codec-independent part of that search, chosen
//! by one registered parameter per codec (AV1 `av1.keyframe_intra_modes`,
//! AV2 `av2.intra_modes`). Codecs map these modes onto their own (AV2's
//! vertical and horizontal are its zero-delta directional modes) and may add
//! the modes of already coded neighbours ([`with_neighbours`]), which are
//! likely and cheap to signal in mode-list syntax. [`shortlist_intra`] also
//! provides codec-independent proxy ranking and a bounded full-RD candidate list
//! for directional searches; VVC supplies its prediction and syntax costs.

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

/// Retain the mandatory intra modes and add the lowest proxy-cost alternatives.
///
/// The codec supplies its prediction/signalling proxy through `rough_cost`;
/// the shared engine owns deduplication, budgeting and deterministic ranking.
/// Every alternative is scored once, ties keep input order, and mandatory
/// modes cannot be displaced. The caller performs its full RD evaluation on
/// the returned list. A budget covering all alternatives avoids proxy work.
#[must_use]
pub fn shortlist_intra<T: Copy + PartialEq>(
    mandatory: impl IntoIterator<Item = T>,
    alternatives: impl IntoIterator<Item = T>,
    extra_budget: usize,
    mut rough_cost: impl FnMut(T) -> f32,
) -> Vec<T> {
    let mut selected = with_neighbours(std::iter::empty(), mandatory);
    if extra_budget == 0 {
        return selected;
    }
    let mut rest = with_neighbours(std::iter::empty(), alternatives);
    rest.retain(|m| !selected.contains(m));
    if extra_budget >= rest.len() {
        selected.extend(rest);
        return selected;
    }
    let mut ranked: Vec<_> = rest.into_iter().map(|m| (m, rough_cost(m))).collect();
    ranked.sort_by(|a, b| a.1.total_cmp(&b.1));
    selected.extend(ranked.into_iter().take(extra_budget).map(|(m, _)| m));
    selected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortlist_preserves_required_modes_and_stable_ties() {
        let mut evaluated = Vec::new();
        let selected = shortlist_intra([0, 1, 0], [1, 2, 3, 4, 2], 2, |m| {
            evaluated.push(m);
            if m == 3 { 0. } else { 1. }
        });
        assert_eq!(selected, [0, 1, 3, 2]);
        assert_eq!(evaluated, [2, 3, 4]);
        assert_eq!(
            shortlist_intra([0, 1], [2, 3], 0, |_| panic!("no proxy needed")),
            [0, 1]
        );
        assert_eq!(
            shortlist_intra([0, 1], [1, 2, 3], 2, |_| panic!("exhaustive")),
            [0, 1, 2, 3]
        );
    }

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
