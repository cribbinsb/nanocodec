//! The coefficient syntax's tables: transform type sets (intra, inter, chroma,
//! secondary), end-of-block and range limits, dequantization constants and
//! the scans.

use super::super::transform::TxSize;
use super::tx_type::{
    ADST_ADST, ADST_DCT, ADST_FLIPADST, DCT_ADST, DCT_DCT, DCT_FLIPADST, FLIPADST_ADST,
    FLIPADST_DCT, FLIPADST_FLIPADST, H_ADST, H_DCT, H_FLIPADST, IDTX, V_ADST, V_DCT, V_FLIPADST,
};

/// The transform types of the intra luma set, by size context, mode and
/// coded index (dav2d `md_idx2type`).
pub(super) const INTRA_TYPES: [[[u16; 7]; 13]; 3] = intra_types();

#[allow(clippy::too_many_lines, reason = "a table")]
const fn intra_types() -> [[[u16; 7]; 13]; 3] {
    const A: u16 = DCT_DCT;
    const B: u16 = ADST_ADST;
    const C: u16 = ADST_DCT;
    const D: u16 = DCT_ADST;
    [
        [
            [A, B, C, D, ADST_FLIPADST, FLIPADST_ADST, H_ADST],
            [A, B, C, D, ADST_FLIPADST, V_DCT, V_ADST],
            [A, B, C, D, FLIPADST_ADST, H_DCT, H_ADST],
            [A, B, C, D, FLIPADST_FLIPADST, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, ADST_FLIPADST, FLIPADST_ADST, H_ADST],
            [A, B, C, D, ADST_FLIPADST, V_ADST, V_FLIPADST],
            [A, B, C, D, ADST_FLIPADST, FLIPADST_ADST, H_ADST],
            [A, B, C, D, FLIPADST_ADST, H_DCT, H_ADST],
            [A, B, C, D, ADST_FLIPADST, V_DCT, V_ADST],
            [A, B, C, D, FLIPADST_FLIPADST, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, ADST_FLIPADST, FLIPADST_ADST, V_ADST],
            [A, B, C, D, ADST_FLIPADST, FLIPADST_ADST, H_ADST],
            [A, B, D, V_DCT, H_DCT, V_ADST, H_ADST],
        ],
        [
            [A, B, C, D, FLIPADST_DCT, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, ADST_FLIPADST, FLIPADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, FLIPADST_ADST, FLIPADST_DCT, ADST_FLIPADST],
            [A, B, C, D, FLIPADST_FLIPADST, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, DCT_FLIPADST, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, DCT_FLIPADST, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, FLIPADST_DCT, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, FLIPADST_DCT, FLIPADST_ADST, ADST_FLIPADST],
            [A, B, C, D, DCT_FLIPADST, FLIPADST_FLIPADST, ADST_FLIPADST],
            [A, B, C, D, FLIPADST_FLIPADST, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, FLIPADST_DCT, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, DCT_FLIPADST, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, V_DCT, H_DCT, H_ADST],
        ],
        [
            [A, B, C, D, FLIPADST_DCT, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, DCT_FLIPADST, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, FLIPADST_DCT, FLIPADST_ADST, ADST_FLIPADST],
            [A, B, C, D, FLIPADST_DCT, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, FLIPADST_DCT, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, DCT_FLIPADST, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, FLIPADST_DCT, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, FLIPADST_DCT, FLIPADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, DCT_FLIPADST, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, FLIPADST_DCT, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, FLIPADST_DCT, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, DCT_FLIPADST, ADST_FLIPADST, FLIPADST_ADST],
            [A, B, C, D, V_DCT, H_DCT, V_ADST],
        ],
    ]
}

/// The type of a long (32 or 64) transform by long-side DCT, which side is
/// long (0 wide, 1 tall) and the short-side index (dav2d
/// `txtp_long_tbl`).
pub(super) const LONG_TYPES: [[[u16; 4]; 2]; 2] = [
    [
        [V_DCT, V_ADST, V_FLIPADST, IDTX],
        [H_DCT, H_ADST, H_FLIPADST, IDTX],
    ],
    [
        [DCT_DCT, ADST_DCT, FLIPADST_DCT, H_DCT],
        [DCT_DCT, DCT_ADST, DCT_FLIPADST, V_DCT],
    ],
];

/// The inter transform types by coded index: the first set's eight, then
/// the second set's from [`INTER_SECOND_SET`] (dav2d `txtp_inv_tbl[0]`);
/// 16x16 transforms have their own twelve (`txtp_inv_tbl[1]`).
pub(super) const INTER_TYPES: [u16; 16] = [
    IDTX,
    V_DCT,
    H_DCT,
    V_ADST,
    H_ADST,
    V_FLIPADST,
    H_FLIPADST,
    DCT_DCT,
    ADST_DCT,
    DCT_ADST,
    FLIPADST_DCT,
    DCT_FLIPADST,
    ADST_ADST,
    FLIPADST_FLIPADST,
    ADST_FLIPADST,
    FLIPADST_ADST,
];

pub(super) const INTER_TYPES_16X16: [u16; 12] = [
    IDTX,
    V_DCT,
    H_DCT,
    DCT_DCT,
    ADST_DCT,
    DCT_ADST,
    FLIPADST_DCT,
    DCT_FLIPADST,
    ADST_ADST,
    FLIPADST_FLIPADST,
    ADST_FLIPADST,
    FLIPADST_ADST,
];

/// The inter second set's indices start here.
pub(super) const INTER_SECOND_SET: usize = 8;

/// The types of the reduced inter set 3 (dav2d `txtp_dct_idtx_iddct_tbl`).
pub(super) const INTER_DCT_IDTX_IDDCT: [u16; 4] = [DCT_DCT, V_DCT, H_DCT, IDTX];

/// `reduced_tx_set` values of the inter DCT-or-identity sets, and of the
/// DCT, identity and one-direction DCT set.
pub(super) const REDUCED_DCT_IDTX: [u8; 2] = [1, 2];

pub(super) const REDUCED_DCT_IDTX_IDDCT: u8 = 3;

/// Inter end-of-block positions this close to the origin (row + column)
/// have context 1; past the block's extent minus this, context 2.
pub(super) const INTER_EOB_NEAR: u32 = 2;

pub(super) const INTER_EOB_FAR_MARGIN: u32 = 4;

/// Inter type contexts count at most 8 units a side.
pub(super) const INTER_EOB_MAX_UNITS: u32 = 8;

/// The 32x32 transform and the long (32- or 64-long) side, in side logs.
pub(super) const TX32_LOG2: u8 = 3;

pub(super) const TX64_LOG2: u8 = 4;

/// The chroma transform type an intra chroma mode implies (dav2d
/// `dav2d_txtp_from_uvmode`).
pub(super) const CHROMA_TYPES: [u16; 14] = [
    DCT_DCT, ADST_DCT, DCT_ADST, DCT_DCT, ADST_ADST, ADST_DCT, DCT_ADST, DCT_ADST, ADST_DCT,
    ADST_ADST, ADST_DCT, DCT_ADST, ADST_ADST, DCT_DCT,
];

/// The three largest end-of-block classes escape at 7 with one or two
/// bypass bits.
pub(super) const EOB_ESCAPE: usize = 7;

/// The secondary transform set by mode and coded index (dav2d
/// `inv_most_probable_stx_mapping` and its `ADST_ADST` variant).
pub(super) const STX_SETS: [[u8; 7]; 12] = [
    [6, 1, 0, 5, 4, 3, 2],
    [1, 6, 0, 4, 2, 5, 3],
    [1, 6, 0, 4, 2, 5, 3],
    [2, 6, 0, 5, 1, 4, 3],
    [3, 4, 6, 1, 0, 2, 5],
    [4, 1, 3, 6, 0, 5, 2],
    [4, 1, 3, 6, 0, 5, 2],
    [5, 0, 6, 2, 1, 4, 3],
    [5, 0, 6, 2, 1, 4, 3],
    [6, 1, 0, 5, 4, 3, 2],
    [1, 6, 0, 4, 2, 5, 3],
    [1, 6, 0, 4, 2, 5, 3],
];

pub(super) const STX_SETS_ADST: [[u8; 4]; 12] = [
    [3, 1, 0, 2],
    [1, 3, 0, 2],
    [1, 3, 0, 2],
    [1, 3, 0, 2],
    [0, 2, 3, 1],
    [2, 1, 0, 3],
    [2, 1, 0, 3],
    [1, 0, 3, 2],
    [1, 0, 3, 2],
    [3, 1, 0, 2],
    [1, 3, 0, 2],
    [1, 3, 0, 2],
];

/// `ADST_ADST` sets follow the `DCT_DCT` ones.
pub(super) const STX_ADST_SET_OFFSET: u8 = 7;

/// Secondary transforms apply to intra blocks below these end-of-block
/// limits (8x8 DCT, min side 8 DCT, otherwise) when the end of block is
/// at least 1.
pub(super) const STX_EOB_LIMITS: [u16; 3] = [20, 32, 8];

pub(super) const STX_EOB_LIMIT_ADST: u16 = 20;

/// The skip context of forward skip coding blocks.
pub(super) const FSC_SKIP_CONTEXT: usize = 9;

/// Coefficient tokens: high-frequency levels saturate at 3, low-frequency
/// at 5, then a range symbol adds up to 3.
pub(super) const HF_LIMIT: i32 = 3;

pub(super) const LF_LIMIT: i32 = 5;

/// The range model of the last level beyond the low-frequency limit.
pub(super) const LF_EOB_RANGE_CONTEXT: usize = 7;

/// Remainder thresholds: low frequencies luma 8 / chroma 5, high 6.
pub(super) const LUMA_LF_MAX_BASE_RANGE: i32 = 8;

pub(super) const CHROMA_LF_MAX_BASE_RANGE: i32 = 5;

pub(super) const HF_MAX_BASE_RANGE: i32 = 6;

/// Forward skip coding's tokens beyond 6 have remainders.
pub(super) const IDTX_MAX_BASE_RANGE: i32 = 6;

/// Remainder magnitudes are kept in 20 bits, dequantized products in 24.
pub(super) const TOKEN_MASK: u32 = 0xf_ffff;

pub(super) const PRODUCT_MASK: u32 = 0xff_ffff;

/// The largest dequantized magnitude is `bd + 7` bits (dav2d `cf_max =
/// ~(~127U << bpc)`: `0x7fff` at 8 bits); this is the 7.
pub(super) const COEFFICIENT_EXTRA_BITS: u32 = 7;

/// Dequantization rounds by 4 before its shift of 3 (+1 with TCQ, + the
/// size context beyond 2).
pub(super) const DEQUANT_ROUNDING: u32 = 4;

pub(super) const DEQUANT_SHIFT: u32 = 3;

pub(super) const DEQUANT_SIZE_CONTEXT_FREE: usize = 2;

/// Level contexts: the coded sum is capped at 63; the DC sign code sits
/// in bits 6-7 (0 negative, 1 none, 2 positive).
pub(super) const LEVEL_SUM_MAX: u32 = 63;

pub(super) const DC_SIGN_SHIFT: u32 = 6;

pub(super) const DC_SIGN_NONE: u8 = 1 << DC_SIGN_SHIFT;

pub(super) const DC_SIGN_POSITIVE: u8 = 2 << DC_SIGN_SHIFT;

/// Parity hiding is on for transforms with an end of block above 3; its
/// state counts nonzero levels from bit 16 and keeps the parity in bit 0.
pub(super) const PH_MIN_EOB: i32 = 3;

pub(super) const PH_COUNT_ONE: u32 = 0x1_0000;

pub(super) const PH_ACTIVE_SHIFT: u32 = 18;

/// TCQ is off when the state's sign bit is clear.
pub(super) const TCQ_OFF: i32 = 0;

/// The level buffer's largest extent: 32 + 2 rows of up to 33 entries.
pub const LEVELS: usize = 34 * 34;

/// The 2D classes' high-to-low frequency boundary in scan positions
/// (luma; chroma 1); the 1-D classes' is twice the coded length (chroma:
/// once).
pub(super) const LUMA_LOW_FREQUENCIES: i32 = 10;

/// The 1-D classes' level stride.
pub(super) const ONE_D_STRIDE: usize = 32;

/// An up-right diagonal scan of `w` x `h` (coded, at most 32x32)
/// coefficients, stored column-major (`x * h + y`): every dav2d `scan_*`
/// table.
pub(super) const fn diagonal_scan<const N: usize>(w: usize, h: usize) -> [u16; N] {
    assert!(N == w * h);
    let mut scan = [0; N];
    let mut index = 0;
    let mut diagonal = 0;
    while diagonal < w + h - 1 {
        let mut x = diagonal.saturating_sub(h - 1);
        while x < w && x <= diagonal {
            let y = diagonal - x;
            scan[index] = (x * h + y) as u16;
            index += 1;
            x += 1;
        }
        diagonal += 1;
    }
    scan
}

/// Every coded scan, by log2 width and height (0..=3 each).
static SCANS: [[&[u16]; 4]; 4] = [
    [
        &diagonal_scan::<16>(4, 4),
        &diagonal_scan::<32>(4, 8),
        &diagonal_scan::<64>(4, 16),
        &diagonal_scan::<128>(4, 32),
    ],
    [
        &diagonal_scan::<32>(8, 4),
        &diagonal_scan::<64>(8, 8),
        &diagonal_scan::<128>(8, 16),
        &diagonal_scan::<256>(8, 32),
    ],
    [
        &diagonal_scan::<64>(16, 4),
        &diagonal_scan::<128>(16, 8),
        &diagonal_scan::<256>(16, 16),
        &diagonal_scan::<512>(16, 32),
    ],
    [
        &diagonal_scan::<128>(32, 4),
        &diagonal_scan::<256>(32, 8),
        &diagonal_scan::<512>(32, 16),
        &diagonal_scan::<1024>(32, 32),
    ],
];

pub(super) fn scan_for(tx: TxSize) -> &'static [u16] {
    let (w, h) = tx.coded();
    SCANS[usize::from(w)][usize::from(h)]
}
