//! Motion vector prediction for 16x16 partitions (H.264 §8.4.1.3) and the
//! `P_Skip` vector (§8.4.1.1). There is one reference picture, so every
//! inter neighbour has `refIdxL0 = 0`.

use nc_encoder::Mv;

use crate::mbinfo::{MbInfo, Neighbours};

/// A neighbouring partition as seen by MV prediction (§8.4.1.3.2): absent
/// (outside the picture), intra (`refIdx = -1`, zero vector), or an inter
/// partition with reference 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Neighbour {
    Unavailable,
    Intra,
    Inter(Mv),
}

impl Neighbour {
    fn from(mb: Option<&MbInfo>) -> Self {
        match mb {
            None => Self::Unavailable,
            Some(mb) if mb.is_intra() => Self::Intra,
            Some(mb) => Self::Inter(mb.mv),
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

fn median(a: i16, b: i16, c: i16) -> i16 {
    a.max(b).min(a.min(b).max(c))
}

/// The predicted vector `mvpL0` of a 16x16 partition (§8.4.1.3, 8.4.1.3.1).
pub fn predict_mv(nb: &Neighbours<'_>) -> Mv {
    let a = Neighbour::from(nb.left);
    let mut b = Neighbour::from(nb.above);
    // C is replaced by D when C is not available (§6.4.11.7).
    let mut c = match Neighbour::from(nb.above_right) {
        Neighbour::Unavailable => Neighbour::from(nb.above_left),
        n => n,
    };
    // Only A available (top picture row): B and C take A's values.
    if b == Neighbour::Unavailable && c == Neighbour::Unavailable && a != Neighbour::Unavailable {
        b = a;
        c = a;
    }
    let with_ref0: Vec<Neighbour> = [a, b, c].into_iter().filter(|n| n.has_ref0()).collect();
    if let [only] = with_ref0[..] {
        return only.mv();
    }
    let (a, b, c) = (a.mv(), b.mv(), c.mv());
    Mv {
        x: median(a.x, b.x, c.x),
        y: median(a.y, b.y, c.y),
    }
}

/// The `P_Skip` vector (§8.4.1.1): zero at the picture's top or left edge or
/// next to a stationary inter neighbour, otherwise the predicted vector.
pub fn skip_mv(nb: &Neighbours<'_>) -> Mv {
    let (Some(left), Some(above)) = (nb.left, nb.above) else {
        return Mv::ZERO;
    };
    let zero_ref0 = |mb: &MbInfo| !mb.is_intra() && mb.mv == Mv::ZERO;
    if zero_ref0(left) || zero_ref0(above) {
        return Mv::ZERO;
    }
    predict_mv(nb)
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
            mv,
            abs_mvd: [0; 2],
            transform_8x8: false,
            chroma_pred_mode: crate::predict::ChromaMode::Dc,
            intra_4x4_modes: [2; 16],
        }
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
        assert_eq!(predict_mv(&nb), Mv { x: 8, y: 0 });
    }

    #[test]
    fn top_row_uses_the_left_vector() {
        let a = inter(Mv { x: 5, y: 3 });
        let nb = Neighbours {
            left: Some(&a),
            ..Neighbours::default()
        };
        assert_eq!(predict_mv(&nb), Mv { x: 5, y: 3 });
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
        assert_eq!(predict_mv(&nb), Mv { x: -6, y: 2 });
    }
}
