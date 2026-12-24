//! Motion of a B picture's coding units, in both reference lists (H.266
//! §8.5.2): the predictors' derivation, the per-8x8 record it reads, and the
//! motion side of deblocking.
//!
//! The encoder's B pictures lie between two others
//! (`nc_encoder::FrameReferences::secondary_follows`): list 0 holds the
//! preceding picture and list 1 the following one, one active entry each
//! (`references.rs`). A vector's list therefore names its reference
//! picture, no reference index is needed, and AMVP candidates never cross
//! from one list to the other (§8.5.2.10 compares pictures). Nothing
//! predicts from such a picture, so its motion is never a collocated field.
//!
//! The merge and AMVP rules are the P pictures' (`motion.rs`), over
//! [`ListMotion`]; a B picture alone pays for the second list. The
//! derivation agrees with the general decoder's
//! (`decoder_blocks/motion_candidates.rs`), which takes any lists.
use super::{
    AMVP_HISTORY_ENTRIES, AmvpLists, Amvr, CuSnapshot, GRID_SIZE, HISTORY_ENTRIES,
    MAX_MERGE_CANDIDATES, MergeList, MergeMotion, Motion, MotionGrid, Mv16, Predictors, amvp_list,
    merge_candidates, pairwise_average,
};
use nc_encoder::Block;

/// Lists a B picture's unit may predict from: 0 (preceding), 1 (following).
const LISTS: usize = 2;
/// The [`MergeList`] reference of a candidate predicting from both lists:
/// none a single-reference block can take.
const BOTH_LISTS: u8 = LISTS as u8;

/// A unit's vector into each list (`predFlagLX`, `MvLX`); at least one of an
/// inter unit's is present.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ListMotion {
    lists: [Option<Mv16>; LISTS],
}

impl ListMotion {
    /// The average of both pictures, at `mvs`.
    pub(crate) fn pair(mvs: [Mv16; LISTS]) -> Self {
        Self {
            lists: mvs.map(Some),
        }
    }

    /// `motion`, one vector of it into `list`.
    fn of(motion: &Motion, list: u8) -> Self {
        match *motion {
            Motion::Pair(mvs) => Self::pair(mvs),
            Motion::Vector(mv) => {
                let mut lists = [None; LISTS];
                lists[usize::from(list)] = Some(mv);
                Self { lists }
            }
            // `check_config` refuses affine motion with a frame of delay.
            Motion::Affine(_) => unreachable!("affine motion in a B picture"),
        }
    }

    /// Both vectors of a bi-predicted unit.
    fn both(self) -> Option<[Mv16; LISTS]> {
        Some([self.lists[0]?, self.lists[1]?])
    }

    /// Whether an edge between units of this motion and `other`'s has
    /// boundary strength 1 (§8.8.3.5): other pictures, or a vector half a
    /// sample or more away. The lists' pictures differ, so each list is
    /// compared with itself alone.
    fn apart_from(self, other: Self) -> bool {
        self.lists
            .into_iter()
            .zip(other.lists)
            .any(|sides| match sides {
                (Some(a), Some(b)) => a.far_from(b),
                (None, None) => false,
                _ => true,
            })
    }
}

impl MergeMotion for ListMotion {
    /// §8.5.2.4 per list: a list only one of the two uses keeps its vector.
    fn average(self, other: Self) -> Self {
        Self {
            lists: std::array::from_fn(|list| match (self.lists[list], other.lists[list]) {
                (Some(a), Some(b)) => Some(pairwise_average(a, b)),
                (a, b) => a.or(b),
            }),
        }
    }

    /// §8.5.2.5: a B slice's zero candidates are bi-predicted.
    fn zero(_index: usize, _references: usize) -> Self {
        Self::pair([Mv16::ZERO; LISTS])
    }
}

/// A unit's predictors in both lists of a B picture.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BiPredictors {
    /// The regular merge list, its first `len` entries.
    merge: [ListMotion; MAX_MERGE_CANDIDATES],
    len: usize,
    /// The AMVP predictors into each list's picture.
    pub(crate) amvp: [AmvpLists; LISTS],
}

impl BiPredictors {
    fn merge(&self) -> &[ListMotion] {
        &self.merge[..self.len]
    }

    /// The `merge_idx` of the first candidate averaging both pictures at
    /// `mvs`.
    pub(crate) fn pair_position(&self, mvs: [Mv16; LISTS]) -> Option<usize> {
        let pair = ListMotion::pair(mvs);
        self.merge().iter().position(|&candidate| candidate == pair)
    }

    /// The vectors of the bi-predicted merge candidates.
    pub(crate) fn merged_pairs(&self) -> impl Iterator<Item = [Mv16; LISTS]> + '_ {
        self.merge().iter().filter_map(|candidate| candidate.both())
    }

    /// The merge list as a block of one reference reads it: `ref_idx` is
    /// the list, and a bi-predicted candidate belongs to neither.
    fn single_reference_merge(&self) -> MergeList {
        let mut list = MergeList {
            mvs: [Mv16::ZERO; MAX_MERGE_CANDIDATES],
            refs: [BOTH_LISTS; MAX_MERGE_CANDIDATES],
            len: self.len as u8,
            multi: true,
        };
        for (index, candidate) in self.merge().iter().enumerate() {
            (list.mvs[index], list.refs[index]) = match candidate.lists {
                [Some(mv), None] => (mv, 0),
                [None, Some(mv)] => (mv, 1),
                _ => continue,
            };
        }
        list
    }
}

/// The current picture's record of both lists' motion, used in B pictures
/// only.
#[derive(Debug, Default)]
pub(super) struct BiPicture {
    /// The current picture is a B picture.
    pub(super) active: bool,
    /// `DiffPicOrderCnt(current, reference)` of each list's picture: the
    /// following one's is negative.
    distances: [i32; LISTS],
    /// Each 8x8 cell's motion, where the grid holds an inter unit.
    cells: Vec<ListMotion>,
    /// The history list (§8.5.2.16), oldest first.
    history: Vec<ListMotion>,
}

impl BiPicture {
    /// Start a picture: a B picture when it has a `following` one
    /// (distances in POC, the `preceding` one's backwards), over a grid of
    /// `cells` cells.
    pub(super) fn begin(&mut self, preceding: u32, following: Option<u32>, cells: usize) {
        self.active = following.is_some();
        if let Some(following) = following {
            self.distances = [preceding as i32, -(following as i32)];
            self.cells.resize(cells, ListMotion::default());
        }
    }

    pub(super) fn clear_history(&mut self) {
        self.history.clear();
    }
}

impl MotionGrid {
    /// The motion of the coded inter unit covering luma sample `(x, y)`.
    fn list_motion_at(&self, x: isize, y: isize) -> Option<ListMotion> {
        self.get(x, y)?.mv?;
        Some(self.bi.cells[self.cell_index(x, y)])
    }

    /// The predictors of `block` in both lists of the current B picture.
    pub(crate) fn bi_predictors(&self, block: &Block) -> BiPredictors {
        let at = |x, y| self.list_motion_at(x, y);
        // §8.5.2.3: B1, A1, B0, A0, B2.
        let [above, left, right, below, corner] = super::spatial_neighbours(block, at);
        let temporal = self.bi_temporal(block);
        let history = &self.bi.history;
        let merge = merge_candidates(
            [above, left, right, below, corner],
            temporal,
            history.iter().rev().copied(),
            (self.merge_candidates, 1),
        );
        let amvp = std::array::from_fn(|list| {
            let first = |group: &[Option<ListMotion>]| {
                group.iter().flatten().find_map(|motion| motion.lists[list])
            };
            let spatial = [first(&[below, left]), first(&[right, above, corner])];
            let temporal = temporal.and_then(|motion| motion.lists[list]);
            let oldest = history[..history.len().min(AMVP_HISTORY_ENTRIES)]
                .iter()
                .filter_map(|motion| motion.lists[list]);
            let mut lists = AmvpLists::default();
            for (entries, amvr) in lists.iter_mut().zip(Amvr::ALL) {
                *entries = amvp_list(spatial, temporal, oldest.clone(), amvr);
            }
            lists
        });
        BiPredictors {
            merge,
            len: self.merge_candidates,
            amvp,
        }
    }

    /// The collocated motion of `block`, scaled to each list's picture
    /// (§8.5.2.11-12): the following picture's vector, which crosses the
    /// current one.
    fn bi_temporal(&self, block: &Block) -> Option<ListMotion> {
        let scaled = |(mv, source, long_term): crate::temporal::Collocated| {
            debug_assert!(!long_term, "no long-term reference beside B pictures");
            let to = |target| crate::temporal::scale(mv, target, source as i32).ok();
            let [preceding, following] = self.bi.distances.map(to);
            Some(ListMotion::pair([preceding?, following?]))
        };
        self.temporal
            .then(|| self.collocated[self.collocated_slot].candidate(block, self.ctu_log2, scaled))
            .flatten()
    }

    /// The predictors of `block` for a block of one reference, the picture
    /// of `list`, from its predictors `both` in both lists.
    pub(crate) fn predictors_into_list(
        &self,
        block: &Block,
        both: &BiPredictors,
        list: u8,
    ) -> Predictors {
        self.with_contexts(
            block,
            both.single_reference_merge(),
            both.amvp[usize::from(list)],
            list,
        )
    }

    /// Record coded unit `block` of a B picture (`motion` `None` for intra,
    /// a single vector into `list`).
    pub(super) fn record_lists(&mut self, block: &Block, motion: Option<&Motion>, list: u8) {
        let Some(motion) = motion else {
            return;
        };
        let motion = ListMotion::of(motion, list);
        for row in self.cell_rows(block) {
            self.bi.cells[row].fill(motion);
        }
        let history = &mut self.bi.history;
        history.retain(|&old| old != motion);
        if history.len() == HISTORY_ENTRIES {
            history.remove(0);
        }
        history.push(motion);
    }

    /// Whether the inter units at luma samples `p` and `q` of a B picture
    /// give the edge between them boundary strength 1.
    pub(super) fn lists_move_apart(&self, p: (isize, isize), q: (isize, isize)) -> bool {
        let at = |(x, y): (isize, isize)| self.bi.cells[self.cell_index(x, y)];
        at(p).apart_from(at(q))
    }

    /// Note `block`'s motion in both lists, and the history, in `snapshot`.
    pub(super) fn save_lists(&self, block: &Block, snapshot: &mut CuSnapshot) {
        snapshot.lists.clear();
        for row in self.cell_rows(block) {
            snapshot.lists.extend_from_slice(&self.bi.cells[row]);
        }
        snapshot.list_history.clone_from(&self.bi.history);
    }

    /// Put back what [`Self::save_lists`] noted.
    pub(super) fn restore_lists(&mut self, block: &Block, snapshot: &CuSnapshot) {
        let saved = snapshot.lists.chunks_exact(block.width() / GRID_SIZE);
        for (row, saved) in self.cell_rows(block).zip(saved) {
            self.bi.cells[row].copy_from_slice(saved);
        }
        self.bi.history.clone_from(&snapshot.list_history);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mv(x: i32, y: i32) -> Mv16 {
        Mv16 { x, y }
    }

    fn into(list: usize, vector: Mv16) -> ListMotion {
        let mut motion = ListMotion::default();
        motion.lists[list] = Some(vector);
        motion
    }

    #[test]
    fn averages_run_per_list() {
        let (a, b) = (mv(16, -24), mv(8, 8));
        assert_eq!(into(0, a).average(into(0, b)), into(0, mv(12, -8)));
        // One list each: a pair of the two vectors.
        assert_eq!(into(0, a).average(into(1, b)), ListMotion::pair([a, b]));
        let pair = ListMotion::pair([a, b]);
        assert_eq!(into(1, a).average(pair), ListMotion::pair([a, mv(12, -8)]));
    }

    #[test]
    fn edges_compare_each_list_with_itself() {
        let (near, far) = (mv(7, -7), mv(8, 0));
        let zero = ListMotion::pair([Mv16::ZERO; 2]);
        assert!(!zero.apart_from(ListMotion::pair([near, near])));
        assert!(zero.apart_from(ListMotion::pair([near, far])));
        assert!(zero.apart_from(into(0, Mv16::ZERO)));
        assert!(into(0, Mv16::ZERO).apart_from(into(1, Mv16::ZERO)));
    }

    /// The encoder's lists are the general decoder's, over random coded
    /// neighbourhoods: units of either list, both or intra.
    #[test]
    fn the_lists_are_the_general_decoders() {
        let mut seed = 1u32;
        let mut random = |n: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) % n
        };
        for size in 1..=MAX_MERGE_CANDIDATES {
            let mut grid = MotionGrid::new(64, 64, 6, size);
            for _ in 0..40 {
                grid.select_references(0, super::super::ActiveReferences::SINGLE, Some(1));
                grid.reset(false);
                grid.begin_ctu(0);
                for y in (0..64).step_by(8) {
                    for x in (0..64).step_by(8) {
                        let block = Block::square(x, y, 3);
                        let mut vector = || mv(random(5) as i32 * 4 - 8, random(3) as i32 * 4 - 4);
                        let (a, b) = (vector(), vector());
                        let (motion, list) = match random(4) {
                            0 => (None, 0),
                            1 => (Some(Motion::Vector(a)), 0),
                            2 => (Some(Motion::Vector(a)), 1),
                            _ => (Some(Motion::Pair([a, b])), 0),
                        };
                        let found = grid.bi_predictors(&block);
                        let at = |x, y| grid.list_motion_at(x, y).map(|m| m.lists);
                        let neighbours = super::super::spatial_neighbours(&block, at);
                        let history: Vec<_> = grid.bi.history.iter().map(|m| m.lists).collect();
                        let (merge, amvp) =
                            crate::decoder_blocks::reference_lists(neighbours, &history, size);
                        let ours: Vec<_> = found.merge().iter().map(|m| m.lists).collect();
                        assert_eq!(ours, merge);
                        for list in 0..2 {
                            for amvr in Amvr::ALL {
                                assert_eq!(
                                    found.amvp[list][amvr as usize],
                                    amvp(list, amvr.shift())
                                );
                            }
                        }
                        let units = crate::transform_tree::coded_units(
                            &block,
                            None,
                            &Default::default(),
                            5,
                        );
                        grid.record(&block, motion.as_ref(), list, false, 0, &units);
                    }
                }
            }
        }
    }
}
