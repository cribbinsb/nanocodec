//! H.266 §8.5.2 spatial merge/AMVP derivation for one-reference 32x32 CUs.
//!
//! Derived from `VVenC` `UnitTools` (BSD-3-Clause-Clear; `THIRD_PARTY.md`).
//! No temporal MVP, affine, subblock prediction or multiple reference indices.
use crate::headers::CTU_SIZE;
use nc_encoder::{Mv, PredictionMode};

/// With one merge candidate, spatial derivation stops at the first inter CU;
/// history merge candidates and pairwise averaging cannot enter the list.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Predictors {
    pub merge: Mv,
    pub amvp: [Mv; 2],
    pub skip_ctx: usize,
    pub intra_ctx: usize,
}
#[derive(Debug, Clone, Copy)]
struct Cell {
    mv: Option<Mv>,
    skip: bool,
}

#[derive(Debug)]
pub(crate) struct MotionGrid {
    cols: usize,
    cells: Vec<Option<Cell>>,
    // AMVP examines only the two most recent distinct history entries.
    history: Vec<Mv>,
}
impl MotionGrid {
    pub(crate) fn new(width: usize, height: usize) -> Self {
        let cols = width.div_ceil(CTU_SIZE);
        Self {
            cols,
            cells: vec![None; cols * height.div_ceil(CTU_SIZE)],
            history: Vec::with_capacity(2),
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
    fn get(&self, col: isize, row: isize) -> Option<Cell> {
        if col < 0 || row < 0 || col as usize >= self.cols {
            return None;
        }
        self.cells
            .get(row as usize * self.cols + col as usize)
            .copied()
            .flatten()
    }
    pub(crate) fn predictors(&self, x: usize, y: usize) -> Predictors {
        let (col, row) = ((x / CTU_SIZE) as isize, (y / CTU_SIZE) as isize);
        let left = self.get(col - 1, row);
        let above = self.get(col, row - 1);
        let right = self.get(col + 1, row - 1);
        let corner = self.get(col - 1, row - 1);
        let mv = |cell: Option<Cell>| cell.and_then(|c| c.mv);
        let merge = mv(above)
            .or(mv(left))
            .or(mv(right))
            .or(mv(corner))
            .unwrap_or(Mv::ZERO);
        let mut candidates = Vec::with_capacity(2);
        if let Some(v) = mv(left) {
            candidates.push(v);
        }
        if let Some(v) = mv(right).or(mv(above)).or(mv(corner))
            && candidates.first() != Some(&v)
        {
            candidates.push(v);
        }
        // Normative HMVP-to-AMVP insertion does NOT deduplicate against spatial
        // predictors. Below-left is unavailable with one whole CU per CTU.
        for &v in &self.history {
            if candidates.len() == 2 {
                break;
            }
            candidates.push(v);
        }
        candidates.resize(2, Mv::ZERO);
        Predictors {
            merge,
            amvp: [candidates[0], candidates[1]],
            skip_ctx: usize::from(left.is_some_and(|c| c.skip))
                + usize::from(above.is_some_and(|c| c.skip)),
            intra_ctx: usize::from(
                left.is_some_and(|c| c.mv.is_none()) || above.is_some_and(|c| c.mv.is_none()),
            ),
        }
    }
    pub(crate) fn record(&mut self, x: usize, y: usize, mode: PredictionMode, skip: bool) {
        let mv = match mode {
            PredictionMode::IntraDc => None,
            PredictionMode::Inter(mv) => Some(mv),
        };
        self.cells[y / CTU_SIZE * self.cols + x / CTU_SIZE] = Some(Cell { mv, skip });
        if let Some(mv) = mv {
            self.history.retain(|&old| old != mv);
            self.history.insert(0, mv);
            self.history.truncate(2);
        }
    }
}
