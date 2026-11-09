//! H.266 §8.5.2 spatial merge/AMVP derivation for one-reference quadtree CUs.
//!
//! Derived from `VVenC` `UnitTools` (BSD-3-Clause-Clear; `THIRD_PARTY.md`).
//! No temporal MVP, affine, subblock prediction or multiple reference indices.
use crate::headers::CTU_SIZE;
use nc_encoder::Block;
const GRID_SIZE: usize = 8;
const CELLS_PER_CTU: usize = CTU_SIZE / GRID_SIZE;
use nc_encoder::{Mv, PredictionMode};

/// `MaxNumMergeCand`, signalled in the SPS (`sps_six_minus_max_num_merge_cand`).
/// Two, as HEVC's backend: the second candidate costs one context bin.
pub(crate) const MAX_MERGE_CANDIDATES: usize = 2;
/// §8.5.2.6: history candidates fill the list up to one short of its size;
/// they are compared with A1 and B1 only for the two most recent entries.
const HISTORY_PRUNED_ENTRIES: usize = 2;
/// §8.5.2.3: B2 is considered only while fewer spatial candidates than this
/// have entered the list.
const SPATIAL_BEFORE_B2: usize = 4;
// §8.5.2.4's pairwise average is appended only to a list holding two or
// more candidates and still short of its size; with two entries it never
// is, so the derivation below has no pairwise (or 1/16-sample) candidate,
// and `merge_idx` is a single bin (`syntax::merge_index`).
const _: () = assert!(MAX_MERGE_CANDIDATES == 2);

#[derive(Debug, Clone, Copy)]
pub(crate) struct Predictors {
    /// The regular merge list (§8.5.2.2), `merge_idx` order.
    pub merge: [Mv; MAX_MERGE_CANDIDATES],
    pub amvp: [Mv; 2],
    pub skip_ctx: usize,
    pub intra_ctx: usize,
    pub mpm: [u8; 6],
}
/// A two-entry candidate list (merge and AMVP both hold two), filled in
/// order and padded with zero vectors, without allocating.
#[derive(Debug, Default, Clone, Copy)]
struct Candidates {
    mvs: [Mv; 2],
    len: usize,
}
impl Candidates {
    fn push(&mut self, mv: Mv) {
        self.mvs[self.len] = mv;
        self.len += 1;
    }
    fn full(&self) -> bool {
        self.len == self.mvs.len()
    }
    fn first(&self) -> Option<Mv> {
        (self.len > 0).then_some(self.mvs[0])
    }
    /// The list, its unfilled entries the zero vector.
    fn padded(self) -> [Mv; 2] {
        self.mvs
    }
}

#[derive(Debug, Clone, Copy)]
struct Cell {
    mv: Option<Mv>,
    skip: bool,
    side: usize,
    intra_mode: u8,
    nonzero: [bool; 3],
}

#[derive(Debug)]
pub(crate) struct MotionGrid {
    cols: usize,
    cells: Vec<Option<Cell>>,
    // Normative five-entry history, oldest first. AMVP examines up to four.
    history: Vec<Mv>,
}
impl MotionGrid {
    pub(crate) fn new(width: usize, height: usize) -> Self {
        let cols = width.div_ceil(CTU_SIZE) * CELLS_PER_CTU;
        Self {
            cols,
            cells: vec![None; cols * height.div_ceil(CTU_SIZE) * CELLS_PER_CTU],
            history: Vec::with_capacity(5),
        }
    }
    pub(crate) fn reset(&mut self) {
        self.cells.fill(None);
        self.history.clear();
    }
    pub(crate) fn begin_ctu(&mut self, x: usize) {
        // §8.5.2.16: history is reset at the start of each tile CTU row.
        if x == 0 {
            self.history.clear();
        }
    }
    fn get(&self, x: isize, y: isize) -> Option<Cell> {
        if x < 0 || y < 0 {
            return None;
        }
        let (col, row) = (x / GRID_SIZE as isize, y / GRID_SIZE as isize);
        if col as usize >= self.cols {
            return None;
        }
        self.cells
            .get(row as usize * self.cols + col as usize)
            .copied()
            .flatten()
    }
    pub(crate) fn available(&self, x: isize, y: isize) -> bool {
        self.get(x, y).is_some()
    }
    pub(crate) fn intra_mpm(&self, block: &Block) -> [u8; 6] {
        let (x, y, n) = (block.x as isize, block.y as isize, block.size() as isize);
        let mode = |c: Option<Cell>| {
            c.filter(|c| c.mv.is_none())
                .map_or(crate::intra::PLANAR, |c| c.intra_mode)
        };
        let left = mode(self.get(x - 1, y + n - 1));
        let above = if block.y.is_multiple_of(CTU_SIZE) {
            crate::intra::PLANAR
        } else {
            mode(self.get(x + n - 1, y - 1))
        };
        crate::intra::mpm(left, above)
    }
    /// Side of the coded block covering luma sample `(x, y)`, if any.
    pub(crate) fn block_side(&self, x: usize, y: usize) -> Option<usize> {
        self.get(x as isize, y as isize).map(|c| c.side)
    }
    pub(crate) fn deblocking_edge(
        &self,
        x: usize,
        y: usize,
        horizontal: bool,
    ) -> Option<([usize; 2], [u8; 3])> {
        let q = self.get(x as isize, y as isize)?;
        if !(if horizontal { y } else { x }).is_multiple_of(q.side) {
            return None;
        }
        let p = self.get(
            x as isize - isize::from(!horizontal),
            y as isize - isize::from(horizontal),
        )?;
        let strengths = if let (Some(before), Some(after)) = (p.mv, q.mv) {
            let motion = (i32::from(before.x) - i32::from(after.x)).abs() >= 2
                || (i32::from(before.y) - i32::from(after.y)).abs() >= 2;
            std::array::from_fn(|ch| {
                u8::from(p.nonzero[ch] || q.nonzero[ch] || (ch == 0 && motion))
            })
        } else {
            [2; 3]
        };
        Some(([p.side, q.side], strengths))
    }
    pub(crate) fn split_ctx(&self, block: &Block) -> usize {
        let (x, y) = (block.x as isize, block.y as isize);
        usize::from(self.get(x - 1, y).is_some_and(|c| c.side < block.size()))
            + usize::from(self.get(x, y - 1).is_some_and(|c| c.side < block.size()))
    }
    pub(crate) fn predictors(&self, block: &Block) -> Predictors {
        let (x, y, n) = (block.x as isize, block.y as isize, block.size() as isize);
        let left = self.get(x - 1, y + n - 1);
        let above = self.get(x + n - 1, y - 1);
        let right = self.get(x + n, y - 1);
        let below = self.get(x - 1, y + n);
        let corner = self.get(x - 1, y - 1);
        let mv = |cell: Option<Cell>| cell.and_then(|c| c.mv);
        let merge = self.merge_list([mv(above), mv(left), mv(right), mv(below), mv(corner)]);
        let mut candidates = Candidates::default();
        if let Some(v) = mv(below).or(mv(left)) {
            candidates.push(v);
        }
        if let Some(v) = mv(right).or(mv(above)).or(mv(corner))
            && candidates.first() != Some(v)
        {
            candidates.push(v);
        }
        // Normative HMVP-to-AMVP insertion does NOT deduplicate against spatial
        // predictors. Only already coded spatial cells are available.
        for &v in self.history.iter().take(4) {
            if candidates.full() {
                break;
            }
            candidates.push(v);
        }
        let candidates = candidates.padded();
        let left = self.get(x - 1, y);
        let above = self.get(x, y - 1);
        Predictors {
            mpm: self.intra_mpm(block),
            merge,
            amvp: candidates,
            skip_ctx: usize::from(left.is_some_and(|c| c.skip))
                + usize::from(above.is_some_and(|c| c.skip)),
            intra_ctx: usize::from(
                left.is_some_and(|c| c.mv.is_none()) || above.is_some_and(|c| c.mv.is_none()),
            ),
        }
    }
    /// §8.5.2.2-8.5.2.6: the regular merge list from the spatial neighbours'
    /// vectors `[B1, A1, B0, A0, B2]` (None: unavailable or intra), then
    /// history, then zero vectors. One reference picture: equal vectors are
    /// equal motion.
    fn merge_list(&self, [b1, a1, b0, a0, b2]: [Option<Mv>; 5]) -> [Mv; MAX_MERGE_CANDIDATES] {
        let differs =
            |candidate: Option<Mv>, other: Option<Mv>| candidate.filter(|&v| other != Some(v));
        let spatial = [b1, differs(a1, b1), differs(b0, b1), differs(a0, a1)];
        let b2 = (spatial.iter().flatten().count() < SPATIAL_BEFORE_B2)
            .then(|| differs(differs(b2, a1), b1))
            .flatten();
        let mut list = Candidates::default();
        for v in spatial.into_iter().chain([b2]).flatten() {
            if list.full() {
                break;
            }
            list.push(v);
        }
        for (age, &v) in self.history.iter().rev().enumerate() {
            if list.len >= MAX_MERGE_CANDIDATES - 1 {
                break;
            }
            if age >= HISTORY_PRUNED_ENTRIES || (a1 != Some(v) && b1 != Some(v)) {
                list.push(v);
            }
        }
        list.padded()
    }

    pub(crate) fn record(
        &mut self,
        block: &Block,
        mode: PredictionMode,
        skip: bool,
        intra_mode: u8,
        nonzero: [bool; 3],
    ) {
        let mv = match mode {
            PredictionMode::IntraDc => None,
            PredictionMode::Inter(mv) => Some(mv),
        };
        for y in block.y / GRID_SIZE..(block.y + block.size()) / GRID_SIZE {
            for x in block.x / GRID_SIZE..(block.x + block.size()) / GRID_SIZE {
                self.cells[y * self.cols + x] = Some(Cell {
                    mv,
                    skip,
                    side: block.size(),
                    intra_mode,
                    nonzero,
                });
            }
        }
        if let Some(mv) = mv {
            self.history.retain(|&old| old != mv);
            if self.history.len() == 5 {
                self.history.remove(0);
            }
            self.history.push(mv);
        }
    }
}
