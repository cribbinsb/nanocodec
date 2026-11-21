//! What each frame-level filter search ended up deciding, per unit (CTB or
//! superblock): the cheap counters behind a usage-driven search density.
//!
//! A codec's filter search (HEVC/VVC SAO, VVC ALF, AV1/AV2 CDEF) gathers
//! statistics on every unit it searches. When the unit then ends with the
//! filter off, or with the same parameters as the co-located unit of the
//! previous picture, those statistics bought nothing a cheaper rule (reuse,
//! or skip) would not have. The backend counts its units by outcome
//! ([`CodecBackend::filter_outcomes`](crate::CodecBackend::filter_outcomes));
//! the engine sums the committed frames by frame role
//! ([`Encoder::filter_outcome_stats`](crate::Encoder::filter_outcome_stats)).

use std::collections::BTreeMap;

/// A frame-level filter whose parameters the encoder searches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FilterTool {
    /// Sample adaptive offset (HEVC, VVC).
    Sao,
    /// Adaptive loop filter (VVC).
    Alf,
    /// Constrained directional enhancement filter (AV1, AV2).
    Cdef,
}

impl FilterTool {
    /// Lower-case name for reports.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Sao => "sao",
            Self::Alf => "alf",
            Self::Cdef => "cdef",
        }
    }
}

/// One picture's (or a sum of pictures') units by search outcome.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FilterOutcome {
    /// Every unit of the picture.
    pub units: u64,
    /// Units whose statistics were gathered.
    pub searched: u64,
    /// Searched units that ended with the filter off.
    pub searched_off: u64,
    /// Searched units that ended on, with the co-located unit's parameters
    /// of the previous picture.
    pub searched_unchanged: u64,
}

impl FilterOutcome {
    /// Count one unit: whether it was searched, whether the filter is on,
    /// and whether its parameters equal the previous picture's co-located
    /// unit's.
    pub fn count(&mut self, searched: bool, on: bool, unchanged: bool) {
        self.units += 1;
        if searched {
            self.searched += 1;
            if !on {
                self.searched_off += 1;
            } else if unchanged {
                self.searched_unchanged += 1;
            }
        }
    }

    fn add(&mut self, other: &Self) {
        self.units += other.units;
        self.searched += other.searched;
        self.searched_off += other.searched_off;
        self.searched_unchanged += other.searched_unchanged;
    }
}

/// A backend's outcome counter for one filter: each picture's units against
/// the last committed picture's, under the recode contract (a re-coded or
/// discarded picture does not become the previous one). `T` is what makes
/// two co-located units' parameters equal.
#[derive(Debug, Clone)]
pub struct OutcomeTracker<T> {
    previous: Vec<T>,
    pending: Option<Vec<T>>,
    frame: Option<FilterOutcome>,
}

impl<T> Default for OutcomeTracker<T> {
    fn default() -> Self {
        Self {
            previous: Vec::new(),
            pending: None,
            frame: None,
        }
    }
}

impl<T: PartialEq> OutcomeTracker<T> {
    /// Forget the last coding of the picture (a new picture, or a recode).
    pub fn begin_picture(&mut self) {
        self.pending = None;
        self.frame = None;
    }

    /// The picture's decided `units` (raster order): `searched(i)` whether
    /// unit `i`'s statistics were gathered, `on(unit)` whether its filter is
    /// on.
    pub fn observe(
        &mut self,
        units: Vec<T>,
        searched: impl Fn(usize) -> bool,
        on: impl Fn(&T) -> bool,
    ) {
        let mut outcome = FilterOutcome::default();
        for (index, unit) in units.iter().enumerate() {
            let unchanged = self.previous.get(index) == Some(unit);
            outcome.count(searched(index), on(unit), unchanged);
        }
        self.frame = Some(outcome);
        self.pending = Some(units);
    }

    /// The committed picture's units become the previous ones.
    pub fn commit(&mut self) {
        if let Some(units) = self.pending.take() {
            self.previous = units;
        }
    }

    /// This picture's outcome, if its filter was searched.
    #[must_use]
    pub fn frame(&self) -> Option<FilterOutcome> {
        self.frame
    }
}

/// The role a frame's outcomes are summed under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OutcomeRole {
    /// Key frames.
    Key,
    /// Base inter frames of the effort cadence.
    Base,
    /// The other inter frames.
    NonBase,
}

impl OutcomeRole {
    /// Lower-case name for reports.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Base => "base",
            Self::NonBase => "nonbase",
        }
    }
}

/// The committed frames' outcomes, by tool and role.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilterOutcomeStats(BTreeMap<(FilterTool, OutcomeRole), FilterOutcome>);

impl FilterOutcomeStats {
    pub(crate) fn add(&mut self, role: OutcomeRole, frame: &[(FilterTool, FilterOutcome)]) {
        for (tool, outcome) in frame {
            self.0.entry((*tool, role)).or_default().add(outcome);
        }
    }

    /// Every (tool, role) total, in order.
    pub fn iter(&self) -> impl Iterator<Item = (FilterTool, OutcomeRole, &FilterOutcome)> {
        self.0
            .iter()
            .map(|(&(tool, role), outcome)| (tool, role, outcome))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_by_outcome_and_sums_by_role() {
        let mut frame = FilterOutcome::default();
        frame.count(false, false, false);
        frame.count(true, false, true);
        frame.count(true, true, true);
        frame.count(true, true, false);
        assert_eq!(
            frame,
            FilterOutcome {
                units: 4,
                searched: 3,
                searched_off: 1,
                searched_unchanged: 1
            }
        );
        let mut stats = FilterOutcomeStats::default();
        stats.add(OutcomeRole::Base, &[(FilterTool::Sao, frame)]);
        stats.add(OutcomeRole::Base, &[(FilterTool::Sao, frame)]);
        let (tool, role, total) = stats.iter().next().unwrap();
        assert_eq!(
            (tool, role, total.units, total.searched_off),
            (FilterTool::Sao, OutcomeRole::Base, 8, 2)
        );
    }
}
