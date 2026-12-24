//! CABAC initialization of B slices (`initType` 2 without `sh_cabac_init_flag`,
//! H.266 §9.3.2.2): the values that differ from a P slice's, for the encoder's
//! pictures between two others and the general decoder. The windows are those
//! of every slice type (`contexts.rs`, `coeff_contexts.rs`).
//!
//! Numeric tables from pinned BSD-Clear `VVdeC` `Contexts.cpp`; see `THIRD_PARTY.md`.
use crate::{
    coding_tree::TreeContexts,
    coeff_contexts::CoeffContexts,
    contexts::{Context, Contexts},
};

/// The contexts of a B slice at `qp`.
pub(crate) fn contexts(qp: u32) -> Contexts {
    let one = |init, window| Context::new(init, window, qp);
    Contexts {
        sao_merge: one(2, 0),
        sao_type: one(2, 4),
        alf_ctb: row([33, 52, 46], [0; 3], qp),
        tree: TreeContexts {
            split: row(
                [18, 27, 15, 18, 28, 45, 26, 7, 23],
                [12, 13, 8, 8, 13, 12, 5, 9, 9],
                qp,
            ),
            quad: row([26, 36, 38, 18, 34, 21], [0, 8, 8, 12, 12, 8], qp),
            direction: row([43, 42, 37, 42, 44], [9, 8, 9, 8, 5], qp),
            binary: row([28, 29, 28, 29], [12, 13, 12, 13], qp),
        },
        skip: row([57, 60, 46], [5, 4, 8], qp),
        merge: one(6, 4),
        merge_idx: one(18, 4),
        inter_direction: row([14, 13, 5, 4, 3, 40], [0, 0, 1, 4, 4, 0], qp),
        mvd: row([51, 36], [9, 5], qp),
        ref_idx: row([5, 35], [0, 4], qp),
        amvr_not_half: one(38, 4),
        amvr_four: one(26, 5),
        subblock_merge: row([25, 58, 45], [4; 3], qp),
        affine: row([19, 13, 6], [4, 0, 0], qp),
        subblock_merge_idx: one(4, 0),
        root_cbf: one(12, 4),
        mpm: one(44, 6),
        planar: row([13, 6], [1, 5], qp),
        isp_split: one(43, 2),
        cbf_y: one(15, 5),
        mts_idx: row([45, 25, 27, 0], [8, 0, 9, 0], qp),
        cclm: row([26, 27], [4, 9], qp),
        mip: row([56, 57, 50, 26], [9, 10, 9, 6], qp),
        lfnst_idx: row([52, 37, 27], [9, 9, 10], qp),
        cbf_y_isp: row([5, 14], [8, 9], qp),
        cbf_cr: row([9, 36], [2, 1], qp),
        coeff: coefficients(qp),
        ..Contexts::new(qp, true)
    }
}

/// `values` (padded with unused contexts) as contexts at `qp`.
fn row<const N: usize, const M: usize>(values: [u8; M], windows: [u8; M], qp: u32) -> [Context; N] {
    let mut result = [Context::UNUSED; N];
    for ((out, value), window) in result.iter_mut().zip(values).zip(windows) {
        *out = Context::new(value, window, qp);
    }
    result
}

/// The coefficient contexts of a B slice at `qp`.
pub(crate) fn coefficients(qp: u32) -> CoeffContexts {
    let mut result = CoeffContexts::new(qp, true);
    significance(&mut result, qp);
    levels(&mut result, qp);
    last_position(&mut result, qp);
    result
}

fn significance(result: &mut CoeffContexts, qp: u32) {
    result.group = [row([25, 45], [8, 5], qp), row([25, 14], [5, 8], qp)];
    result.dependent_sig = [
        [
            row(
                [26, 45, 53, 46, 49, 54, 61, 39, 35, 39, 39, 39],
                [9, 13, 8, 8, 8, 8, 8, 5, 8, 0, 0, 0],
                qp,
            ),
            row(
                [34, 45, 38, 31, 58, 39, 39, 39],
                [8, 12, 12, 8, 4, 0, 0, 0],
                qp,
            ),
        ],
        [
            row(
                [19, 54, 39, 39, 50, 39, 39, 39, 0, 39, 39, 39],
                [8, 8, 8, 8, 8, 0, 4, 4, 0, 0, 0, 0],
                qp,
            ),
            row(
                [34, 38, 54, 39, 41, 39, 39, 39],
                [8, 8, 8, 8, 4, 0, 0, 0],
                qp,
            ),
        ],
    ];
    result.sig = [
        row(
            [17, 41, 49, 36, 1, 49, 50, 37, 48, 51, 58, 45],
            [12, 9, 9, 10, 9, 9, 9, 10, 8, 8, 8, 10],
            qp,
        ),
        row(
            [9, 49, 50, 36, 48, 59, 59, 38],
            [12, 12, 9, 13, 4, 5, 8, 9],
            qp,
        ),
    ];
}

fn levels(result: &mut CoeffContexts, qp: u32) {
    result.parity = [
        row(
            [
                33, 40, 25, 41, 26, 42, 25, 33, 26, 34, 27, 25, 41, 42, 42, 35, 33, 27, 35, 42, 43,
            ],
            [
                8, 9, 12, 13, 13, 13, 10, 13, 13, 13, 13, 13, 13, 13, 13, 13, 10, 13, 13, 13, 13,
            ],
            qp,
        ),
        row(
            [33, 25, 26, 34, 19, 27, 33, 42, 43, 35, 43],
            [8, 12, 12, 12, 13, 13, 13, 13, 13, 13, 13],
            qp,
        ),
    ];
    result.gt1 = [
        row(
            [
                0, 0, 33, 34, 35, 21, 25, 34, 35, 28, 29, 40, 42, 43, 29, 30, 49, 36, 37, 45, 38,
            ],
            [
                9, 5, 10, 13, 13, 10, 9, 10, 13, 13, 13, 9, 10, 10, 10, 13, 8, 9, 10, 10, 13,
            ],
            qp,
        ),
        row(
            [0, 40, 34, 43, 36, 37, 57, 52, 45, 38, 46],
            [8, 8, 9, 12, 12, 10, 5, 9, 9, 9, 13],
            qp,
        ),
    ];
    result.gt2 = [
        row(
            [
                25, 0, 0, 17, 25, 26, 0, 9, 25, 33, 19, 0, 25, 33, 26, 20, 25, 33, 27, 35, 22,
            ],
            [
                1, 5, 9, 9, 9, 6, 5, 9, 10, 10, 9, 9, 9, 9, 9, 9, 6, 8, 9, 9, 10,
            ],
            qp,
        ),
        row(
            [25, 1, 25, 33, 26, 12, 25, 33, 27, 28, 37],
            [1, 5, 8, 8, 9, 6, 6, 9, 8, 8, 9],
            qp,
        ),
    ];
}

fn last_position(result: &mut CoeffContexts, qp: u32) {
    result.last_x = [
        row(
            [
                6, 6, 12, 14, 6, 4, 14, 7, 6, 4, 29, 7, 6, 6, 12, 28, 7, 13, 13, 35,
            ],
            [8, 5, 4, 5, 4, 4, 5, 4, 1, 0, 4, 1, 0, 0, 0, 0, 1, 0, 0, 0],
            qp,
        ),
        row([19, 5, 4], [5, 4, 4], qp),
    ];
    result.last_y = [
        row(
            [
                5, 5, 20, 13, 13, 19, 21, 6, 12, 12, 14, 14, 5, 4, 12, 13, 7, 13, 12, 41,
            ],
            [8, 5, 8, 5, 5, 4, 5, 5, 4, 0, 5, 4, 1, 0, 0, 1, 4, 0, 0, 0],
            qp,
        ),
        row([11, 5, 27], [6, 5, 5], qp),
    ];
}
