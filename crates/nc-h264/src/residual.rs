//! CABAC coding of one residual block: `residual_block_cabac()` (H.264
//! §7.3.5.3.3) with the context index derivations of §9.3.3.1.1.9 and
//! §9.3.3.1.3.

use crate::cabac::CabacEncoder;

/// `ctxBlockCat` (H.264 Table 9-42) of the block kinds used so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockCat {
    /// `Intra16x16DCLevel`: 16 coefficients.
    LumaDc = 0,
    /// `Intra16x16ACLevel`: 15 coefficients (scan positions 1..=15).
    LumaAc = 1,
    /// `LumaLevel4x4` (inter 4x4 blocks): 16 coefficients.
    Luma4x4 = 2,
    /// `ChromaDCLevel` (4:2:0): 4 coefficients.
    ChromaDc = 3,
    /// `ChromaACLevel`: 15 coefficients.
    ChromaAc = 4,
}

impl BlockCat {
    /// `maxNumCoeff` of the block.
    pub const fn max_num_coeff(self) -> usize {
        match self {
            Self::LumaDc | Self::Luma4x4 => 16,
            Self::LumaAc | Self::ChromaAc => 15,
            Self::ChromaDc => 4,
        }
    }

    /// `ctxIdxBlockCatOffset` for `coded_block_flag` (Table 9-40).
    const fn cbf_offset(self) -> usize {
        4 * self as usize
    }

    /// `ctxIdxBlockCatOffset` for `significant/last_significant_coeff_flag`.
    const fn significance_offset(self) -> usize {
        match self {
            Self::LumaDc => 0,
            Self::LumaAc => 15,
            Self::Luma4x4 => 29,
            Self::ChromaDc => 44,
            Self::ChromaAc => 47,
        }
    }

    /// `ctxIdxBlockCatOffset` for `coeff_abs_level_minus1`.
    const fn level_offset(self) -> usize {
        match self {
            Self::LumaDc => 0,
            Self::LumaAc => 10,
            Self::Luma4x4 => 20,
            Self::ChromaDc => 30,
            Self::ChromaAc => 39,
        }
    }
}

/// `ctxIdxOffset` values for frame-coded macroblocks (H.264 Table 9-34).
const CODED_BLOCK_FLAG_OFFSET: usize = 85;
const SIGNIFICANT_COEFF_OFFSET: usize = 105;
const LAST_SIGNIFICANT_COEFF_OFFSET: usize = 166;
const COEFF_ABS_LEVEL_OFFSET: usize = 227;

/// `cMax` of the truncated-unary prefix of `coeff_abs_level_minus1` (UEG0).
const LEVEL_PREFIX_MAX: u32 = 14;

/// Write `coded_block_flag` and, if set, the significance map and levels of
/// one block. `coeffs` are the block's levels in coding (scan) order, with
/// exactly `cat.max_num_coeff()` entries; `cbf_ctx_inc` is the `coded_block_flag`
/// context increment from the neighbouring blocks (§9.3.3.1.1.9). Returns
/// the `coded_block_flag` written.
pub fn write_residual_block(
    cabac: &mut CabacEncoder,
    cat: BlockCat,
    coeffs: &[i32],
    cbf_ctx_inc: usize,
) -> bool {
    let num_coeff = cat.max_num_coeff();
    debug_assert_eq!(coeffs.len(), num_coeff);
    let last = coeffs.iter().rposition(|&c| c != 0);
    cabac.encode_decision(
        CODED_BLOCK_FLAG_OFFSET + cat.cbf_offset() + cbf_ctx_inc,
        last.is_some(),
    );
    let Some(last) = last else {
        return false;
    };

    // Significance map: the flags of the final position are never coded
    // (it is significant if the scan gets that far).
    for (i, &c) in coeffs.iter().enumerate().take(num_coeff - 1) {
        let inc = significance_ctx_inc(cat, i);
        cabac.encode_decision(
            SIGNIFICANT_COEFF_OFFSET + cat.significance_offset() + inc,
            c != 0,
        );
        if c != 0 {
            let is_last = i == last;
            cabac.encode_decision(
                LAST_SIGNIFICANT_COEFF_OFFSET + cat.significance_offset() + inc,
                is_last,
            );
            if is_last {
                break;
            }
        }
    }

    // Levels, in reverse scan order (§9.3.3.1.3).
    let mut num_eq1 = 0usize;
    let mut num_gt1 = 0usize;
    for &c in coeffs[..=last].iter().rev().filter(|&&c| c != 0) {
        let abs_minus1 = c.unsigned_abs() - 1;
        let base = COEFF_ABS_LEVEL_OFFSET + cat.level_offset();
        let first_inc = if num_gt1 != 0 {
            0
        } else {
            (1 + num_eq1).min(4)
        };
        let gt1_cap = if cat == BlockCat::ChromaDc { 3 } else { 4 };
        let rest_inc = 5 + num_gt1.min(gt1_cap);

        let prefix = abs_minus1.min(LEVEL_PREFIX_MAX);
        cabac.encode_decision(base + first_inc, prefix > 0);
        if prefix > 0 {
            for _ in 1..prefix {
                cabac.encode_decision(base + rest_inc, true);
            }
            if prefix < LEVEL_PREFIX_MAX {
                cabac.encode_decision(base + rest_inc, false);
            }
        }
        if abs_minus1 >= LEVEL_PREFIX_MAX {
            write_exp_golomb_bypass(cabac, abs_minus1 - LEVEL_PREFIX_MAX);
        }
        cabac.encode_bypass(c < 0); // coeff_sign_flag

        if abs_minus1 == 0 {
            num_eq1 += 1;
        } else {
            num_gt1 += 1;
        }
    }
    true
}

/// ctxIdxInc of `significant/last_significant_coeff_flag` for scan position
/// `i` of a frame-coded block (§9.3.3.1.3).
fn significance_ctx_inc(cat: BlockCat, i: usize) -> usize {
    if cat == BlockCat::ChromaDc {
        // NumC8x8 = 1 for 4:2:0.
        i.min(2)
    } else {
        i
    }
}

/// The k = 0 exp-Golomb suffix of UEG0, all bypass bins (§9.3.2.3).
fn write_exp_golomb_bypass(cabac: &mut CabacEncoder, value: u32) {
    let mut remaining = value;
    let mut k = 0u32;
    while remaining >= (1 << k) {
        cabac.encode_bypass(true);
        remaining -= 1 << k;
        k += 1;
    }
    cabac.encode_bypass(false);
    for bit in (0..k).rev() {
        cabac.encode_bypass((remaining >> bit) & 1 != 0);
    }
}
