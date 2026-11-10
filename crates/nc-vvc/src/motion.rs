//! H.266 §8.5.2 spatial merge/AMVP derivation for one-reference CUs, and
//! the per-8x8 record of coded CUs that neighbour derivations, split
//! contexts and deblocking read.
//!
//! Derived from `VVenC` `UnitTools` (BSD-3-Clause-Clear; `THIRD_PARTY.md`).
//! No temporal MVP, affine, subblock prediction or multiple reference indices.
use nc_encoder::Block;
pub(crate) const GRID_SIZE: usize = 8;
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
    /// The AMVP predictors at each [`Amvr`] precision.
    pub amvp: [[Mv; 2]; Amvr::ALL.len()],
    pub skip_ctx: usize,
    pub intra_ctx: usize,
    pub mpm: [u8; 6],
}
/// The adaptive motion vector resolution of an AMVP CU's predictors and
/// difference (§7.4.11.5 `AmvrShift`; the half-sample precision, which
/// switches the interpolation filter, is not used).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Amvr {
    /// Quarter samples: `amvr_flag` 0 (or not coded with a zero MVD).
    #[default]
    Quarter,
    /// Whole samples: `amvr_precision_idx` 1.
    Integer,
    /// Four samples: `amvr_precision_idx` 2.
    FourSamples,
}

impl Amvr {
    pub(crate) const ALL: [Self; 3] = [Self::Quarter, Self::Integer, Self::FourSamples];

    /// log2 of the precision in quarter samples.
    pub(crate) fn shift(self) -> u32 {
        match self {
            Self::Quarter => 0,
            Self::Integer => 2,
            Self::FourSamples => 4,
        }
    }

    /// `v` rounded to the precision (§8.5.2.14, ties towards zero).
    fn round(self, v: Mv) -> Mv {
        let shift = self.shift();
        if shift == 0 {
            return v;
        }
        let round = |c: i16| {
            let c = i32::from(c);
            (((c + (1 << (shift - 1)) - i32::from(c >= 0)) >> shift) << shift) as i16
        };
        Mv {
            x: round(v.x),
            y: round(v.y),
        }
    }

    /// Whether `v` lies on the precision's grid.
    pub(crate) fn holds(self, v: Mv) -> bool {
        let mask = (1 << self.shift()) - 1;
        v.x & mask == 0 && v.y & mask == 0
    }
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
    /// The list, its unfilled entries the zero vector.
    fn padded(self) -> [Mv; 2] {
        self.mvs
    }
}

#[derive(Debug, Clone, Copy)]
struct Cell {
    mv: Option<Mv>,
    skip: bool,
    /// The CU (split contexts; its position is unused).
    cu: Block,
    /// The transform unit holding this cell (the deblocking walk's edges,
    /// §8.8.3: `transform_tree`); a CU whose intra sub-partitions are
    /// narrower than a cell is one unit here.
    tu: Block,
    /// The width and height of the luma transform blocks in this cell
    /// (deblocking filter lengths): `tu`'s, or a sub-partition's.
    transform: (usize, usize),
    /// The CU's intra sub-partitions: its chroma is one transform block
    /// (`cu`), and the edges between them are luma only.
    isp: Option<crate::isp::Split>,
    intra_mode: u8,
    /// Coded coefficients of this cell's transform unit, by plane.
    nonzero: [bool; 3],
}

#[derive(Debug)]
pub(crate) struct MotionGrid {
    ctu_log2: u8,
    cols: usize,
    cells: Vec<Option<Cell>>,
    // Normative five-entry history, oldest first. AMVP examines up to four.
    history: Vec<Mv>,
}
impl MotionGrid {
    /// A grid for a `width` x `height` coded picture of `1 << ctu_log2` CTUs.
    pub(crate) fn new(width: usize, height: usize, ctu_log2: u8) -> Self {
        let cols = width.div_ceil(GRID_SIZE);
        Self {
            ctu_log2,
            cols,
            cells: vec![None; cols * height.div_ceil(GRID_SIZE)],
            history: Vec::with_capacity(5),
        }
    }
    pub(crate) fn ctu_size(&self) -> usize {
        1 << self.ctu_log2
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

    /// For each CTU in raster order, whether every CU coded in it is a skip
    /// CU (merge, no residual: `vvc.sao_skip_unchanged`).
    pub(crate) fn skipped_ctus(&self) -> Vec<bool> {
        let side = self.ctu_size() / GRID_SIZE;
        let rows = self.cells.len() / self.cols;
        let ctu_cols = self.cols.div_ceil(side);
        (0..rows.div_ceil(side) * ctu_cols)
            .map(|index| {
                let (col0, row0) = ((index % ctu_cols) * side, (index / ctu_cols) * side);
                (row0..(row0 + side).min(rows)).all(|row| {
                    let start = row * self.cols + col0;
                    let end = row * self.cols + (col0 + side).min(self.cols);
                    self.cells[start..end].iter().flatten().all(|c| c.skip)
                })
            })
            .collect()
    }
    pub(crate) fn intra_mpm(&self, block: &Block) -> [u8; 6] {
        let (x, y) = (block.x as isize, block.y as isize);
        let (w, h) = (block.width() as isize, block.height() as isize);
        let mode = |c: Option<Cell>| {
            c.filter(|c| c.mv.is_none())
                .map_or(crate::intra::PLANAR, |c| c.intra_mode)
        };
        let left = mode(self.get(x - 1, y + h - 1));
        // §8.4.2: the above candidate is not taken from the CTU row above.
        let above = if block.y.is_multiple_of(self.ctu_size()) {
            crate::intra::PLANAR
        } else {
            mode(self.get(x + w - 1, y - 1))
        };
        crate::intra::mpm(left, above)
    }
    /// The transform unit covering luma sample `(x, y)`, if coded
    /// (deblocking edges are TU edges, §8.8.3).
    pub(crate) fn transform_unit(&self, x: usize, y: usize) -> Option<Block> {
        self.get(x as isize, y as isize).map(|c| c.tu)
    }

    /// The intra sub-partitions of the CU at luma sample `(x, y)`, if it
    /// is coded with sub-partitions narrower than a cell (the deblocking
    /// walk filters the edges between them itself).
    pub(crate) fn narrow_sub_partitions(&self, x: usize, y: usize) -> Option<crate::isp::Split> {
        self.get(x as isize, y as isize)
            .filter(|c| c.tu == c.cu)
            .and_then(|c| c.isp)
    }
    pub(crate) fn deblocking_edge(
        &self,
        x: usize,
        y: usize,
        horizontal: bool,
    ) -> Option<([[usize; 2]; 2], [u8; 3])> {
        let q = self.get(x as isize, y as isize)?;
        if if horizontal { y != q.tu.y } else { x != q.tu.x } {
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
        } else if q.isp.is_some() && p.cu == q.cu {
            // Between sub-partitions: no chroma edge (§8.8.3.3).
            [2, 0, 0]
        } else {
            [2; 3]
        };
        // The transform blocks across the edge set the filter lengths:
        // luma's, and chroma's (a sub-partitioned CU's chroma is the CU's).
        let across = |(w, h): (usize, usize)| if horizontal { h } else { w };
        let chroma = |c: Cell| {
            let block = if c.isp.is_some() { c.cu } else { c.tu };
            across((block.width(), block.height()))
        };
        Some((
            [
                [across(p.transform), across(q.transform)],
                [chroma(p), chroma(q)],
            ],
            strengths,
        ))
    }
    /// The neighbour-dependent contexts of coding-tree `node`'s split bins
    /// (§9.3.4.2.2): its left (x − 1, y) and above (x, y − 1) CUs.
    pub(crate) fn split_contexts(
        &self,
        node: &crate::coding_tree::Node,
        allowed: crate::coding_tree::Allowed,
    ) -> crate::coding_tree::SplitContexts {
        let (x, y) = (node.block.x as isize, node.block.y as isize);
        let neighbour = |cell: Option<Cell>| {
            cell.map(|c| crate::coding_tree::NeighbourCu {
                width: c.cu.width(),
                height: c.cu.height(),
                qt_depth: self.qt_depth(&c.cu),
            })
        };
        crate::coding_tree::SplitContexts::new(
            node,
            self.qt_depth(&node.block),
            allowed,
            [neighbour(self.get(x - 1, y)), neighbour(self.get(x, y - 1))],
        )
    }
    /// `CqtDepth` of a CU or node: quadtree nodes are square, and a
    /// multi-type tree leaf's longer side is its quadtree parent's.
    fn qt_depth(&self, block: &Block) -> u8 {
        self.ctu_log2 - block.log2_width.max(block.log2_height)
    }
    pub(crate) fn predictors(&self, block: &Block) -> Predictors {
        let (x, y) = (block.x as isize, block.y as isize);
        let (w, h) = (block.width() as isize, block.height() as isize);
        // §8.5.2.3: A1 (left), B1 (above), B0 (above right), A0 (below left).
        let left = self.get(x - 1, y + h - 1);
        let above = self.get(x + w - 1, y - 1);
        let right = self.get(x + w, y - 1);
        let below = self.get(x - 1, y + h);
        let corner = self.get(x - 1, y - 1);
        let mv = |cell: Option<Cell>| cell.and_then(|c| c.mv);
        let merge = self.merge_list([mv(above), mv(left), mv(right), mv(below), mv(corner)]);
        let spatial = [
            mv(below).or(mv(left)),
            mv(right).or(mv(above)).or(mv(corner)),
        ];
        let amvp = Amvr::ALL.map(|amvr| self.amvp_list(spatial, amvr));
        let left = self.get(x - 1, y);
        let above = self.get(x, y - 1);
        Predictors {
            mpm: self.intra_mpm(block),
            merge,
            amvp,
            skip_ctx: usize::from(left.is_some_and(|c| c.skip))
                + usize::from(above.is_some_and(|c| c.skip)),
            intra_ctx: usize::from(
                left.is_some_and(|c| c.mv.is_none()) || above.is_some_and(|c| c.mv.is_none()),
            ),
        }
    }
    /// §8.5.2.8-8.5.2.9: the AMVP list from the left (A) and above (B)
    /// spatial predictors at precision `amvr`: both rounded to it, B dropped
    /// when equal to A, then history (rounded, not deduplicated), then zero.
    fn amvp_list(&self, [a, b]: [Option<Mv>; 2], amvr: Amvr) -> [Mv; 2] {
        let mut candidates = Candidates::default();
        let (a, b) = (a.map(|v| amvr.round(v)), b.map(|v| amvr.round(v)));
        if let Some(v) = a {
            candidates.push(v);
        }
        if let Some(v) = b
            && a != Some(v)
        {
            candidates.push(v);
        }
        // Only already coded spatial cells are available.
        for &v in self.history.iter().take(4) {
            if candidates.full() {
                break;
            }
            candidates.push(amvr.round(v));
        }
        candidates.padded()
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

    /// Record coded CU `block` and its transform units `units`.
    pub(crate) fn record(
        &mut self,
        block: &Block,
        mode: PredictionMode,
        skip: bool,
        intra_mode: u8,
        units: &crate::transform_tree::CodedUnits,
    ) {
        let mv = match mode {
            PredictionMode::IntraDc => None,
            PredictionMode::Inter(mv) => Some(mv),
        };
        // Sub-partitions narrower than a cell are recorded as their CU.
        let narrow = units
            .as_slice()
            .iter()
            .any(|(tu, _)| tu.width().min(tu.height()) < GRID_SIZE);
        let whole = [(
            *block,
            [units.as_slice().iter().any(|(_, f)| f[0]), false, false],
        )];
        let cells = if narrow { &whole[..] } else { units.as_slice() };
        let transform = units.as_slice()[0].0;
        for &(tu, nonzero) in cells {
            let transform = if narrow { transform } else { tu };
            for y in tu.y / GRID_SIZE..(tu.y + tu.height()) / GRID_SIZE {
                for x in tu.x / GRID_SIZE..(tu.x + tu.width()) / GRID_SIZE {
                    self.cells[y * self.cols + x] = Some(Cell {
                        mv,
                        skip,
                        cu: *block,
                        tu,
                        transform: (transform.width(), transform.height()),
                        isp: units.isp(),
                        intra_mode,
                        nonzero,
                    });
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amvr_rounding_ties_towards_zero() {
        let mv = |x, y| Mv { x, y };
        assert_eq!(Amvr::Integer.round(mv(2, -2)), mv(0, 0));
        assert_eq!(Amvr::Integer.round(mv(3, -3)), mv(4, -4));
        assert_eq!(Amvr::Integer.round(mv(6, -6)), mv(4, -4));
        assert_eq!(Amvr::FourSamples.round(mv(8, -9)), mv(0, -16));
        assert_eq!(Amvr::Quarter.round(mv(5, -7)), mv(5, -7));
        assert!(Amvr::Integer.holds(mv(-8, 12)) && !Amvr::Integer.holds(mv(-8, 13)));
    }
}
