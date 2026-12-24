//! General-slice CABAC initialization, including B/P bank switching (§9.3.2).
//! Numeric tables from pinned BSD-Clear `VVdeC` `Contexts.cpp`; see `THIRD_PARTY.md`.
use crate::{
    coeff_contexts::CoeffContexts,
    contexts::{Context, Contexts},
};

pub(super) fn bank<const N: usize, const M: usize>(
    rows: [[u8; M]; 3],
    windows: [u8; M],
    qp: u32,
    kind: u8,
) -> [Context; N] {
    let mut result = [Context::UNUSED; N];
    for ((out, value), window) in result.iter_mut().zip(rows[usize::from(kind)]).zip(windows) {
        *out = Context::new(value, window, qp);
    }
    result
}

pub(super) fn contexts(qp: u32, kind: u8) -> Contexts {
    if kind == 0 {
        return crate::bi_contexts::contexts(qp);
    }
    let mut result = Contexts::new(qp, kind != 2);
    if kind == 2 {
        // An I slice reads these only for IBC CUs (H.266 Tables 62, 64-66,
        // 81 and 87, initType 0), which the shared intra tables leave out.
        result.skip = bank(
            [[57, 60, 46], [57, 59, 45], [0, 26, 28]],
            [5, 4, 8],
            qp,
            kind,
        );
        result.merge = bank::<1, 1>([[6], [21], [26]], [4], qp, kind)[0];
        result.merge_idx = bank::<1, 1>([[18], [20], [34]], [4], qp, kind)[0];
        result.mvd = bank([[51, 36], [44, 43], [14, 45]], [9, 5], qp, kind);
        result.mvp = bank::<1, 1>([[34], [34], [42]], [12], qp, kind)[0];
        result.root_cbf = bank::<1, 1>([[12], [5], [6]], [4], qp, kind)[0];
    }
    result
}

pub(super) fn coefficients(qp: u32, kind: u8) -> CoeffContexts {
    if kind == 0 {
        crate::bi_contexts::coefficients(qp)
    } else {
        CoeffContexts::new(qp, kind != 2)
    }
}
