//! The still part of the picture's change, counted once a frame: the level
//! SADs of the blocks in superblocks whose zero vector the search accepted
//! ([`crate::MotionAnalysis::still_changes`]), counted for their median.
//!
//! Two readers want that set of SADs: the running noise estimate
//! (`noise::frame_sigma`, on a frame matched against its predecessor) and
//! rate control's temporal noise (`quality_cap::residual_sigma`, every
//! frame). Each walked the still blocks on its own; on a frame where the
//! noise estimate runs, its pass now counts them too and rate control reads
//! the counts ([`crate::MotionAnalysis::still_change_counts`]). Walking the
//! still blocks a third time cost an H.264 veryfast disposable frame of a
//! static clip about 0.4 M instructions (callgrind, 2026-12-03).

/// Level SADs below this are counted per value; the rare larger ones are
/// kept for a selection that runs only when the median lies among them: 4
/// per level sample, far above any still block's noise.
const COUNTED_SADS: usize = 64;

/// The still blocks' level SADs, counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StillChangeCounts {
    /// Blocks per SAD value, below [`COUNTED_SADS`].
    counted: [u32; COUNTED_SADS],
    /// The SADs of [`COUNTED_SADS`] or more.
    large: Vec<u32>,
    /// Blocks counted.
    still: usize,
}

impl Default for StillChangeCounts {
    fn default() -> Self {
        Self {
            counted: [0; COUNTED_SADS],
            large: Vec::new(),
            still: 0,
        }
    }
}

impl StillChangeCounts {
    /// The counts of `sads`.
    #[must_use]
    pub fn of(sads: impl Iterator<Item = u32>) -> Self {
        let mut counts = Self::default();
        for sad in sads {
            counts.add(sad);
        }
        counts
    }

    /// Count one block of level SAD `sad`.
    #[inline]
    pub fn add(&mut self, sad: u32) {
        self.still += 1;
        match self.counted.get_mut(sad as usize) {
            Some(count) => *count += 1,
            None => self.large.push(sad),
        }
    }

    /// Blocks counted.
    #[must_use]
    pub fn still(&self) -> usize {
        self.still
    }

    /// The median SAD (the value at rank `still / 2`), or `None` when
    /// nothing is counted. Exact: the same rank of the same values as a
    /// selection over all of them.
    #[must_use]
    pub fn median(&self) -> Option<u32> {
        if self.still == 0 {
            return None;
        }
        let middle = self.still / 2;
        value_at_rank(&self.counted, middle).or_else(|| {
            let mut large = self.large.clone();
            let counted_blocks = self.still - large.len();
            let (_, &mut median, _) = large.select_nth_unstable(middle - counted_blocks);
            Some(median)
        })
    }
}

/// The value at 0-based `rank` among the values `counts` counts
/// (`counts[v]` of value `v`), or `None` when fewer are counted.
fn value_at_rank(counts: &[u32], rank: usize) -> Option<u32> {
    let mut below = 0usize;
    for (value, &count) in counts.iter().enumerate() {
        below += count as usize;
        if rank < below {
            return Some(value as u32);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::StillChangeCounts;

    /// The counted median is the selected one, whichever side of
    /// `COUNTED_SADS` it falls on.
    #[test]
    fn the_median_is_the_selected_one() {
        let mut state = 0x2545_f491u32;
        let mut next = |range: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) % range
        };
        for (count, range) in [
            (1, 300),
            (2, 300),
            (97, 64),
            (500, 600),
            (501, 4000),
            (64, 2),
        ] {
            let sads: Vec<u32> = (0..count).map(|_| next(range)).collect();
            let mut sorted = sads.clone();
            sorted.sort_unstable();
            let counts = StillChangeCounts::of(sads.iter().copied());
            assert_eq!(counts.median(), Some(sorted[sorted.len() / 2]));
            assert_eq!(counts.still(), sads.len());
        }
        assert_eq!(StillChangeCounts::default().median(), None);
    }
}
