//! Luma motion vector prediction of P macroblocks (§8.4.1.3) and the
//! `P_Skip` motion vector (§8.4.1.1), from the neighbouring partitions A, B
//! and C (or D) of §8.4.1.3.2.

use nc_encoder::Mv;

use super::mbstate::{MbState, Neighbours, Partition};

/// A neighbouring partition's motion: `None` when the partition is not
/// available; `ref_idx` -1 for intra macroblocks.
type Motion = Option<(Mv, i8)>;

fn motion_at(
    nb: &Neighbours<'_>,
    cur: &MbState,
    x4: isize,
    y4: isize,
    before: (usize, usize),
) -> Motion {
    nb.block(cur, x4, y4, before).map(|(m, x, y)| {
        if m.is_intra() {
            (Mv::ZERO, -1)
        } else {
            m.motion(x, y)
        }
    })
}

/// The predictor of the partition (`x4`, `y4`, `w4`, `h4`) of a P
/// macroblock with `partition`, `part` its `mbPartIdx`.
pub(super) fn predict(
    nb: &Neighbours<'_>,
    cur: &MbState,
    (x4, y4, w4, _h4): (usize, usize, usize, usize),
    partition: Partition,
    part: usize,
) -> Mv {
    let ref_idx = cur.ref_idx[(y4 / 2) * 2 + x4 / 2];
    let before = (x4, y4);
    let (left, top) = (x4 as isize, y4 as isize);
    let a = motion_at(nb, cur, left - 1, top, before);
    let b = motion_at(nb, cur, left, top - 1, before);
    let c = motion_at(nb, cur, left + w4 as isize, top - 1, before)
        .or_else(|| motion_at(nb, cur, left - 1, top - 1, before));
    // Directional prediction of 16x8 and 8x16 partitions (eqs. 8-200..8-203).
    let directional = match (partition, part) {
        (Partition::P16x8, 0) => b,
        (Partition::P16x8, _) | (Partition::P8x16, 0) => a,
        (Partition::P8x16, _) => c,
        _ => None,
    };
    if let Some((mv, r)) = directional
        && r == ref_idx
    {
        return mv;
    }
    median(a, b, c, ref_idx)
}

/// §8.4.1.3.1: B and C fall back to A when both are unavailable; a single
/// neighbour with the same reference index gives its vector, else the
/// component-wise median.
fn median(a: Motion, b: Motion, c: Motion, ref_idx: i8) -> Mv {
    let unavailable = (Mv::ZERO, -1);
    let (b, c) = if b.is_none() && c.is_none() && a.is_some() {
        (a, a)
    } else {
        (b, c)
    };
    let [a, b, c] = [a, b, c].map(|m| m.unwrap_or(unavailable));
    let matches = [a, b, c].iter().filter(|m| m.1 == ref_idx).count();
    if matches == 1 {
        return [a, b, c]
            .into_iter()
            .find(|m| m.1 == ref_idx)
            .map_or(Mv::ZERO, |m| m.0);
    }
    let med = |p: i16, q: i16, r: i16| p.max(q).min(p.min(q).max(r));
    Mv {
        x: med(a.0.x, b.0.x, c.0.x),
        y: med(a.0.y, b.0.y, c.0.y),
    }
}

/// The `P_Skip` vector (§8.4.1.1): zero when A or B is unavailable or
/// either is a zero vector on reference 0, else the 16x16 prediction.
pub(super) fn skip_mv(nb: &Neighbours<'_>, cur: &MbState) -> Mv {
    let before = (0, 0);
    let a = motion_at(nb, cur, -1, 0, before);
    let b = motion_at(nb, cur, 0, -1, before);
    let zero_on_first = |m: Motion| m.is_some_and(|(mv, r)| r == 0 && mv == Mv::ZERO);
    if a.is_none() || b.is_none() || zero_on_first(a) || zero_on_first(b) {
        return Mv::ZERO;
    }
    let c = motion_at(nb, cur, 4, -1, before).or_else(|| motion_at(nb, cur, -1, -1, before));
    median(a, b, c, 0)
}
