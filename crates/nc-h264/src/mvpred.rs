//! Motion vector prediction for macroblock partitions (H.264 §8.4.1.3) and
//! the `P_Skip` vector (§8.4.1.1). There is one reference picture, so every
//! inter neighbour has `refIdxL0 = 0`.
//!
//! Partitions are at least 8x8 (no sub-8x8 shapes), so neighbouring
//! partitions are located at 8x8 granularity: quadrant `(qx, qy)` of the
//! current macroblock, with `-1` / `2` reaching into the neighbouring
//! macroblocks (§6.4.11.7).

use nc_encoder::Mv;

use crate::mbinfo::{MbInfo, MbPartition, Neighbours};

/// A neighbouring partition as seen by MV prediction (§8.4.1.3.2): absent
/// (outside the picture or not yet decoded), intra (`refIdx = -1`, zero
/// vector), or an inter partition with reference 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Neighbour {
    Unavailable,
    Intra,
    Inter(Mv),
}

impl Neighbour {
    /// Quadrant `(qx, qy)` of a neighbouring macroblock.
    fn of(mb: Option<&MbInfo>, qx: usize, qy: usize) -> Self {
        match mb {
            None => Self::Unavailable,
            Some(mb) if mb.is_intra() => Self::Intra,
            Some(mb) => Self::Inter(mb.mvs[qy * 2 + qx]),
        }
    }

    /// `mvL0N`: zero unless an inter partition.
    fn mv(self) -> Mv {
        match self {
            Self::Inter(mv) => mv,
            _ => Mv::ZERO,
        }
    }

    fn has_ref0(self) -> bool {
        matches!(self, Self::Inter(_))
    }
}

/// The partition covering quadrant `(qx, qy)` relative to the current
/// macroblock, whose quadrants decoded so far have the vectors in `own`.
fn neighbour_at(nb: &Neighbours<'_>, own: &[Option<Mv>; 4], qx: isize, qy: isize) -> Neighbour {
    match (qx, qy) {
        (0..=1, 0..=1) => {
            own[(qy * 2 + qx) as usize].map_or(Neighbour::Unavailable, Neighbour::Inter)
        }
        (-1, 0..=1) => Neighbour::of(nb.left, 1, qy as usize),
        (0..=1, -1) => Neighbour::of(nb.above, qx as usize, 1),
        (2, -1) => Neighbour::of(nb.above_right, 0, 1),
        (-1, -1) => Neighbour::of(nb.above_left, 1, 1),
        // To the right of the macroblock: not decoded yet.
        _ => Neighbour::Unavailable,
    }
}

fn median(a: i16, b: i16, c: i16) -> i16 {
    a.max(b).min(a.min(b).max(c))
}

/// The predicted vector `mvpL0` of partition `part` of a macroblock of
/// shape `shape` (§8.4.1.3), given the vectors of the quadrants of this
/// macroblock decoded so far (`own`, `None` where not yet decoded).
pub fn predict_mv(
    nb: &Neighbours<'_>,
    own: &[Option<Mv>; 4],
    shape: MbPartition,
    part: usize,
) -> Mv {
    let (x8, y8, w8, _) = shape.rect(part);
    let (x8, y8, w8) = (x8 as isize, y8 as isize, w8 as isize);
    let a = neighbour_at(nb, own, x8 - 1, y8);
    let mut b = neighbour_at(nb, own, x8, y8 - 1);
    // C is replaced by D when C is not available (§6.4.11.7).
    let mut c = match neighbour_at(nb, own, x8 + w8, y8 - 1) {
        Neighbour::Unavailable => neighbour_at(nb, own, x8 - 1, y8 - 1),
        n => n,
    };
    // Directional prediction of 16x8 and 8x16 partitions (§8.4.1.3).
    let directional = match (shape, part) {
        (MbPartition::P16x8, 0) => Some(b),
        (MbPartition::P16x8, _) | (MbPartition::P8x16, 0) => Some(a),
        (MbPartition::P8x16, _) => Some(c),
        _ => None,
    };
    if let Some(n) = directional.filter(|n| n.has_ref0()) {
        return n.mv();
    }
    // Only A available: B and C take A's values (§8.4.1.3.1).
    if b == Neighbour::Unavailable && c == Neighbour::Unavailable && a != Neighbour::Unavailable {
        b = a;
        c = a;
    }
    let with_ref0 = [a, b, c].iter().filter(|n| n.has_ref0()).count();
    if with_ref0 == 1 {
        return [a, b, c]
            .into_iter()
            .find(|n| n.has_ref0())
            .expect("counted one")
            .mv();
    }
    let (a, b, c) = (a.mv(), b.mv(), c.mv());
    Mv {
        x: median(a.x, b.x, c.x),
        y: median(a.y, b.y, c.y),
    }
}

/// The `P_Skip` vector (§8.4.1.1): zero at the picture's top or left edge or
/// next to a stationary inter neighbour (A: left of the top-left block, B:
/// above it), otherwise the 16x16 predicted vector.
pub fn skip_mv(nb: &Neighbours<'_>) -> Mv {
    skip_mv_from(nb, || predict_mv(nb, &[None; 4], MbPartition::P16x16, 0))
}

/// [`skip_mv`] for an encoder that already has the 16x16 predicted vector
/// `mvp16` of the macroblock: the same result without predicting it twice.
pub fn skip_mv_with(nb: &Neighbours<'_>, mvp16: Mv) -> Mv {
    skip_mv_from(nb, || mvp16)
}

fn skip_mv_from(nb: &Neighbours<'_>, mvp16: impl FnOnce() -> Mv) -> Mv {
    let none = [None; 4];
    let a = neighbour_at(nb, &none, -1, 0);
    let b = neighbour_at(nb, &none, 0, -1);
    if a == Neighbour::Unavailable || b == Neighbour::Unavailable {
        return Mv::ZERO;
    }
    if a == Neighbour::Inter(Mv::ZERO) || b == Neighbour::Inter(Mv::ZERO) {
        return Mv::ZERO;
    }
    mvp16()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mbinfo::MbKind;

    fn inter(mv: Mv) -> MbInfo {
        MbInfo {
            kind: MbKind::Inter,
            cbp_luma: 0,
            cbp_chroma: 0,
            luma_dc_coded: false,
            luma_coded: 0,
            chroma_dc_coded: [false; 2],
            chroma_ac_coded: [0; 2],
            mvs: [mv; 4],
            abs_mvd: [[0; 2]; 4],
            transform_8x8: false,
            chroma_pred_mode: crate::predict::ChromaMode::Dc,
            intra_4x4_modes: [2; 16],
        }
    }

    fn predict_16x16(nb: &Neighbours<'_>) -> Mv {
        predict_mv(nb, &[None; 4], MbPartition::P16x16, 0)
    }

    #[test]
    fn median_of_three_neighbours() {
        let (a, b, c) = (
            inter(Mv { x: 4, y: -8 }),
            inter(Mv { x: 12, y: 0 }),
            inter(Mv { x: 8, y: 4 }),
        );
        let nb = Neighbours {
            left: Some(&a),
            above: Some(&b),
            above_right: Some(&c),
            above_left: None,
        };
        assert_eq!(predict_16x16(&nb), Mv { x: 8, y: 0 });
    }

    #[test]
    fn top_row_uses_the_left_vector() {
        let a = inter(Mv { x: 5, y: 3 });
        let nb = Neighbours {
            left: Some(&a),
            ..Neighbours::default()
        };
        assert_eq!(predict_16x16(&nb), Mv { x: 5, y: 3 });
        assert_eq!(skip_mv(&nb), Mv::ZERO, "no B: skip vector is zero");
    }

    #[test]
    fn single_inter_neighbour_is_taken_directly() {
        let mut intra = inter(Mv::ZERO);
        intra.kind = MbKind::Intra16x16;
        let b = inter(Mv { x: -6, y: 2 });
        let nb = Neighbours {
            left: Some(&intra),
            above: Some(&b),
            above_right: Some(&intra),
            above_left: None,
        };
        assert_eq!(predict_16x16(&nb), Mv { x: -6, y: 2 });
    }

    #[test]
    fn partitions_predict_directionally() {
        let (a, b) = (inter(Mv { x: 4, y: 0 }), inter(Mv { x: 0, y: 8 }));
        let nb = Neighbours {
            left: Some(&a),
            above: Some(&b),
            ..Neighbours::default()
        };
        // 16x8: top from B, bottom from A.
        assert_eq!(
            predict_mv(&nb, &[None; 4], MbPartition::P16x8, 0),
            Mv { x: 0, y: 8 }
        );
        let own = [Some(Mv { x: 0, y: 8 }), Some(Mv { x: 0, y: 8 }), None, None];
        assert_eq!(
            predict_mv(&nb, &own, MbPartition::P16x8, 1),
            Mv { x: 4, y: 0 }
        );
        // 8x16: left from A; right from C, here unavailable, so D (above).
        assert_eq!(
            predict_mv(&nb, &[None; 4], MbPartition::P8x16, 0),
            Mv { x: 4, y: 0 }
        );
    }
}
