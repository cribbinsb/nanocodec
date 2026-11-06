//! Motion vector prediction for P slices with one reference picture and
//! temporal MV prediction disabled (`sps_temporal_mvp_enabled_flag = 0`):
//! the merge candidate list (HEVC §8.5.3.2.2–8.5.3.2.5) and the AMVP
//! predictor list (§8.5.3.2.6–8.5.3.2.7) of a 2Nx2N prediction unit.
//!
//! With a single reference, every available inter neighbour uses the same
//! reference picture: no AMVP scaling is ever needed, and two candidates
//! have the same motion exactly when their vectors are equal.

use nc_encoder::Mv;

use crate::grid::Grid;

/// `MaxNumMergeCand` signalled in every P slice header.
pub const MAX_MERGE_CANDIDATES: usize = 2;
/// AMVP lists always have two entries.
pub const AMVP_CANDIDATES: usize = 2;

/// The vector of the neighbour at `(xn, yn)` if it is available for the PU
/// at `(x, y)` and inter coded (§6.4.2).
fn neighbour_mv(grid: &Grid, x: usize, y: usize, xn: isize, yn: isize) -> Option<Mv> {
    grid.available(x, y, xn, yn)
        .filter(|c| !c.intra)
        .map(|c| c.mv)
}

/// The five spatial neighbours of a PU (§8.5.3.2.3, Figure 8-3).
struct Spatial {
    a0: Option<Mv>,
    a1: Option<Mv>,
    b0: Option<Mv>,
    b1: Option<Mv>,
    b2: Option<Mv>,
}

impl Spatial {
    fn of(grid: &Grid, x: usize, y: usize, size: usize) -> Self {
        let (xi, yi, s) = (x as isize, y as isize, size as isize);
        Self {
            a0: neighbour_mv(grid, x, y, xi - 1, yi + s),
            a1: neighbour_mv(grid, x, y, xi - 1, yi + s - 1),
            b0: neighbour_mv(grid, x, y, xi + s, yi - 1),
            b1: neighbour_mv(grid, x, y, xi + s - 1, yi - 1),
            b2: neighbour_mv(grid, x, y, xi - 1, yi - 1),
        }
    }
}

/// The merge candidate list of the 2Nx2N PU at `(x, y)`: spatial candidates
/// A1, B1, B0, A0, B2 with the specification's pruning, then zero vectors
/// (§8.5.3.2.5; the combined bi-predictive candidates are B-slice only).
#[must_use]
pub fn merge_candidates(
    grid: &Grid,
    x: usize,
    y: usize,
    size: usize,
) -> [Mv; MAX_MERGE_CANDIDATES] {
    let n = Spatial::of(grid, x, y, size);
    // §8.5.3.2.3: B1 is pruned against A1, B0 against B1, A0 against A1,
    // and B2 against A1 and B1 (and dropped when the other four exist).
    let differs = |c: Option<Mv>, other: Option<Mv>| c.filter(|&v| Some(v) != other);
    let a1 = n.a1;
    let b1 = differs(n.b1, n.a1);
    let b0 = differs(n.b0, n.b1);
    let a0 = differs(n.a0, n.a1);
    let four = [a1, b1, b0, a0].iter().filter(|c| c.is_some()).count() == 4;
    let b2 = if four {
        None
    } else {
        differs(differs(n.b2, n.a1), n.b1)
    };
    // Entries beyond the spatial candidates are zero candidates with
    // refIdx 0 (§8.5.3.2.5).
    let mut list = [Mv::ZERO; MAX_MERGE_CANDIDATES];
    for (slot, mv) in list
        .iter_mut()
        .zip([a1, b1, b0, a0, b2].into_iter().flatten())
    {
        *slot = mv;
    }
    list
}

/// The AMVP list of the 2Nx2N PU at `(x, y)` (§8.5.3.2.6).
#[must_use]
pub fn amvp_candidates(grid: &Grid, x: usize, y: usize, size: usize) -> [Mv; AMVP_CANDIDATES] {
    let nb = Spatial::of(grid, x, y, size);
    // §8.5.3.2.7: A is the first available of A0, A1; B the first of B0,
    // B1, B2. When neither A0 nor A1 is available (isScaledFlag 0), A takes
    // B's vector and B is re-derived — to the same value, as every
    // neighbour shares the one reference picture.
    let is_scaled = nb.a0.is_some() || nb.a1.is_some();
    let mv_b = nb.b0.or(nb.b1).or(nb.b2);
    let mv_a = if is_scaled { nb.a0.or(nb.a1) } else { mv_b };
    // A then B, B dropped if equal to A, zero vectors after.
    let mut list = [Mv::ZERO; AMVP_CANDIDATES];
    match (mv_a, mv_b) {
        (Some(a), Some(b)) if a != b => list = [a, b],
        (Some(only), _) | (None, Some(only)) => list[0] = only,
        (None, None) => {}
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::Cell;

    fn inter(mv: Mv) -> Cell {
        Cell {
            mv,
            ..Cell::default()
        }
    }

    #[test]
    fn merge_list_prunes_and_pads_with_zero() {
        let mut g = Grid::new(64, 64);
        let v = Mv { x: 4, y: -8 };
        // Left and above neighbours with the same vector: only one entry.
        g.fill(0, 8, 8, inter(v));
        g.fill(8, 0, 8, inter(v));
        assert_eq!(merge_candidates(&g, 8, 8, 8), [v, Mv::ZERO]);
    }

    #[test]
    fn amvp_uses_above_when_left_is_missing() {
        let mut g = Grid::new(64, 64);
        let v = Mv { x: 1, y: 2 };
        g.fill(0, 0, 16, inter(v));
        // Block (0, 8): no left neighbours, B0 = B1 = v; A takes B's vector
        // and the duplicate is removed.
        assert_eq!(amvp_candidates(&g, 0, 8, 8), [v, Mv::ZERO]);
    }

    #[test]
    fn intra_neighbours_are_unavailable() {
        let mut g = Grid::new(64, 64);
        g.fill(
            0,
            8,
            8,
            Cell {
                intra: true,
                ..Cell::default()
            },
        );
        assert_eq!(merge_candidates(&g, 8, 8, 8), [Mv::ZERO; 2]);
    }
}
