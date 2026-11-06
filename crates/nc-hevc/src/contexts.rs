//! The CABAC context variables used by intra slices, with their initial
//! values for `initType` 0 (I slices; HEVC §9.3.2.2, Tables 9-5 to 9-37).
//!
//! Initial values as tabulated in kvazaar's `context.c` (BSD-3-Clause, see
//! `THIRD_PARTY.md`), which follows the specification.

use crate::cabac::Context;

const SPLIT_CU_FLAG: [u8; 3] = [139, 141, 157];
const PART_MODE: u8 = 184;
const PREV_INTRA_LUMA_PRED_FLAG: u8 = 184;
const INTRA_CHROMA_PRED_MODE: u8 = 63;
const CBF_LUMA: [u8; 2] = [111, 141];
const CBF_CHROMA: [u8; 4] = [94, 138, 182, 154];
/// `last_sig_coeff_{x,y}_prefix`: 15 luma contexts then 3 chroma contexts.
const LAST_SIG_COEFF_PREFIX: [u8; 18] = [
    110, 110, 124, 125, 140, 153, 125, 127, 140, 109, 111, 143, 127, 111, 79, 108, 123, 63,
];
/// `coded_sub_block_flag`: 2 luma then 2 chroma contexts.
const CODED_SUB_BLOCK_FLAG: [u8; 4] = [91, 171, 134, 141];
/// `sig_coeff_flag`: 27 luma then 15 chroma contexts.
const SIG_COEFF_FLAG: [u8; 42] = [
    111, 111, 125, 110, 110, 94, 124, 108, 124, 107, 125, 141, 179, 153, 125, 107, 125, 141, 179,
    153, 125, 107, 125, 141, 179, 153, 125, 140, 139, 182, 182, 152, 136, 152, 136, 153, 136, 139,
    111, 136, 139, 111,
];
/// `coeff_abs_level_greater1_flag`: 16 luma then 8 chroma contexts.
const GREATER1_FLAG: [u8; 24] = [
    140, 92, 137, 138, 140, 152, 138, 139, 153, 74, 149, 92, 139, 107, 122, 152, 140, 179, 166,
    182, 140, 227, 122, 197,
];
/// `coeff_abs_level_greater2_flag`: 4 luma then 2 chroma contexts.
const GREATER2_FLAG: [u8; 6] = [138, 153, 136, 167, 152, 152];

/// Number of luma `sig_coeff_flag` contexts; chroma contexts follow them.
pub const SIG_CHROMA_OFFSET: usize = 27;
/// Number of luma `last_sig_coeff_*_prefix` contexts.
pub const LAST_CHROMA_OFFSET: usize = 15;
/// Number of luma `coeff_abs_level_greater1_flag` contexts.
pub const GREATER1_CHROMA_OFFSET: usize = 16;
/// Number of luma `coeff_abs_level_greater2_flag` contexts.
pub const GREATER2_CHROMA_OFFSET: usize = 4;
/// Number of luma `coded_sub_block_flag` contexts.
pub const CODED_SUB_BLOCK_CHROMA_OFFSET: usize = 2;

/// Every context variable of an intra slice segment.
#[derive(Debug, Clone)]
pub struct Contexts {
    /// `split_cu_flag`, by `ctxInc` 0..2.
    pub split_cu_flag: [Context; 3],
    /// `part_mode` bin 0.
    pub part_mode: Context,
    /// `prev_intra_luma_pred_flag`.
    pub prev_intra_luma_pred_flag: Context,
    /// `intra_chroma_pred_mode` bin 0.
    pub intra_chroma_pred_mode: Context,
    /// `cbf_luma`, by `ctxInc` (`trafoDepth == 0`).
    pub cbf_luma: [Context; 2],
    /// `cbf_cb` and `cbf_cr` (shared), by `trafoDepth`.
    pub cbf_chroma: [Context; 4],
    /// `last_sig_coeff_x_prefix`.
    pub last_x_prefix: [Context; 18],
    /// `last_sig_coeff_y_prefix`.
    pub last_y_prefix: [Context; 18],
    /// `coded_sub_block_flag`.
    pub coded_sub_block_flag: [Context; 4],
    /// `sig_coeff_flag`.
    pub sig_coeff_flag: [Context; 42],
    /// `coeff_abs_level_greater1_flag`.
    pub greater1_flag: [Context; 24],
    /// `coeff_abs_level_greater2_flag`.
    pub greater2_flag: [Context; 6],
}

impl Contexts {
    /// All contexts initialised for an I slice at `slice_qp`.
    #[must_use]
    pub fn for_intra_slice(slice_qp: i32) -> Self {
        let ctx = |v: u8| Context::new(v, slice_qp);
        Self {
            split_cu_flag: init(&SPLIT_CU_FLAG, slice_qp),
            part_mode: ctx(PART_MODE),
            prev_intra_luma_pred_flag: ctx(PREV_INTRA_LUMA_PRED_FLAG),
            intra_chroma_pred_mode: ctx(INTRA_CHROMA_PRED_MODE),
            cbf_luma: init(&CBF_LUMA, slice_qp),
            cbf_chroma: init(&CBF_CHROMA, slice_qp),
            last_x_prefix: init(&LAST_SIG_COEFF_PREFIX, slice_qp),
            last_y_prefix: init(&LAST_SIG_COEFF_PREFIX, slice_qp),
            coded_sub_block_flag: init(&CODED_SUB_BLOCK_FLAG, slice_qp),
            sig_coeff_flag: init(&SIG_COEFF_FLAG, slice_qp),
            greater1_flag: init(&GREATER1_FLAG, slice_qp),
            greater2_flag: init(&GREATER2_FLAG, slice_qp),
        }
    }
}

/// Initialise a table of contexts.
fn init<const N: usize>(values: &[u8; N], slice_qp: i32) -> [Context; N] {
    values.map(|v| Context::new(v, slice_qp))
}
