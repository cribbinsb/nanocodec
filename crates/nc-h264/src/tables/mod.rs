//! Constant tables of the H.264 decoding process used by the encoder.
//!
//! Small normative tables are written out here with their spec references;
//! the large CABAC tables are generated from openh264 (`generated`).

mod generated;

pub use generated::{
    CABAC_INIT_MN, CONTEXT_COUNT, DEBLOCK_ALPHA, DEBLOCK_BETA, DEBLOCK_TC0, RANGE_TAB_LPS,
    TRANS_IDX,
};

/// Frame zig-zag scan of a 4x4 block (H.264 §8.5.6, Table 8-13): scan
/// position → raster index (`row * 4 + column`).
pub const ZIGZAG_4X4: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];

/// `normAdjust4x4(m, i, j)` (H.264 §8.5.9, eq. 8-315) for `m = qP % 6`, as
/// the three values `v[m][0..3]`: positions with both indices even use
/// `v0`, both odd `v1`, otherwise `v2`.
const NORM_ADJUST_4X4: [[i32; 3]; 6] = [
    [10, 16, 13],
    [11, 18, 14],
    [13, 20, 16],
    [14, 23, 18],
    [16, 25, 20],
    [18, 29, 23],
];

/// Flat (default) weight of `Flat_4x4_16` (H.264 §7.4.2.1.1, Table 7-3):
/// no scaling matrices are sent, so every weight is 16.
const FLAT_WEIGHT: i32 = 16;

/// Which of the three `normAdjust4x4` classes raster position `pos` is in.
const fn norm_class(pos: usize) -> usize {
    let (i, j) = (pos / 4, pos % 4);
    match (i % 2, j % 2) {
        (0, 0) => 0,
        (1, 1) => 1,
        _ => 2,
    }
}

/// `LevelScale4x4(m, i, j)` with flat weights (H.264 §8.5.9, eq. 8-317).
pub const fn level_scale_4x4(m: usize, pos: usize) -> i32 {
    FLAT_WEIGHT * NORM_ADJUST_4X4[m][norm_class(pos)]
}

/// Encoder-side forward quantisation multipliers, `2^15 / (scale)` rounded,
/// matching `NORM_ADJUST_4X4` (the reference encoder's `quant_coef`). Any
/// choice is conformant; this one makes quantisation the inverse of
/// [`level_scale_4x4`] up to rounding.
const QUANT_MF_4X4: [[i32; 3]; 6] = [
    [13107, 5243, 8066],
    [11916, 4660, 7490],
    [10082, 4194, 6554],
    [9362, 3647, 5825],
    [8192, 3355, 5243],
    [7282, 2893, 4559],
];

/// Forward quantisation multiplier for raster position `pos` at `m = qP % 6`.
pub const fn quant_mf_4x4(m: usize, pos: usize) -> i32 {
    QUANT_MF_4X4[m][norm_class(pos)]
}

/// `QPc` as a function of `qPI` for `qPI >= 30` (H.264 §8.5.8, Table 8-15);
/// below 30, `QPc = qPI`.
const CHROMA_QP_FROM_30: [u8; 22] = [
    29, 30, 31, 32, 32, 33, 34, 34, 35, 35, 36, 36, 37, 37, 37, 38, 38, 38, 39, 39, 39, 39,
];

/// Chroma QP for luma `qp` with `chroma_qp_index_offset = 0` (8-bit video,
/// so `QpBdOffsetC = 0` and `qPI = Clip3(0, 51, QPY)`).
pub fn chroma_qp(qp: u8) -> u8 {
    let qpi = qp.min(51);
    if qpi < 30 {
        qpi
    } else {
        CHROMA_QP_FROM_30[usize::from(qpi - 30)]
    }
}

/// One row of H.264 Table A-1 (level limits) that the encoder checks.
#[derive(Debug, Clone, Copy)]
pub struct LevelLimits {
    /// `level_idc`.
    pub level_idc: u8,
    /// `MaxFS`: maximum frame size in macroblocks.
    pub max_frame_mbs: u32,
    /// `MaxMBPS`: maximum macroblock processing rate.
    pub max_mbs_per_second: u32,
}

/// H.264 Table A-1, in increasing order (level 1b omitted).
pub const LEVELS: [LevelLimits; 15] = [
    LevelLimits {
        level_idc: 10,
        max_frame_mbs: 99,
        max_mbs_per_second: 1485,
    },
    LevelLimits {
        level_idc: 11,
        max_frame_mbs: 396,
        max_mbs_per_second: 3000,
    },
    LevelLimits {
        level_idc: 12,
        max_frame_mbs: 396,
        max_mbs_per_second: 6000,
    },
    LevelLimits {
        level_idc: 13,
        max_frame_mbs: 396,
        max_mbs_per_second: 11880,
    },
    LevelLimits {
        level_idc: 21,
        max_frame_mbs: 792,
        max_mbs_per_second: 19800,
    },
    LevelLimits {
        level_idc: 22,
        max_frame_mbs: 1620,
        max_mbs_per_second: 20250,
    },
    LevelLimits {
        level_idc: 30,
        max_frame_mbs: 1620,
        max_mbs_per_second: 40500,
    },
    LevelLimits {
        level_idc: 31,
        max_frame_mbs: 3600,
        max_mbs_per_second: 108_000,
    },
    LevelLimits {
        level_idc: 32,
        max_frame_mbs: 5120,
        max_mbs_per_second: 216_000,
    },
    LevelLimits {
        level_idc: 40,
        max_frame_mbs: 8192,
        max_mbs_per_second: 245_760,
    },
    LevelLimits {
        level_idc: 42,
        max_frame_mbs: 8704,
        max_mbs_per_second: 522_240,
    },
    LevelLimits {
        level_idc: 50,
        max_frame_mbs: 22080,
        max_mbs_per_second: 589_824,
    },
    LevelLimits {
        level_idc: 51,
        max_frame_mbs: 36864,
        max_mbs_per_second: 983_040,
    },
    LevelLimits {
        level_idc: 52,
        max_frame_mbs: 36864,
        max_mbs_per_second: 2_073_600,
    },
    LevelLimits {
        level_idc: 60,
        max_frame_mbs: 139_264,
        max_mbs_per_second: 4_177_920,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zigzag_is_a_permutation() {
        let mut seen = [false; 16];
        for &p in &ZIGZAG_4X4 {
            seen[p] = true;
        }
        assert!(seen.iter().all(|&s| s));
    }

    #[test]
    fn quantisation_inverts_scaling() {
        // MF * LevelScale ≈ 2^21 * 16 / (squared norm class): 16, 25, 20 for
        // the three classes, i.e. quantise-then-dequantise is the identity up
        // to rounding.
        for m in 0..6 {
            for pos in 0..16 {
                let product = f64::from(quant_mf_4x4(m, pos) * level_scale_4x4(m, pos));
                let expected = f64::from(1 << 21) * [1.0, 0.64, 0.8][norm_class(pos)];
                let ratio = product / expected;
                assert!(
                    (0.95..1.05).contains(&ratio),
                    "m {m} pos {pos} ratio {ratio}"
                );
            }
        }
    }

    #[test]
    fn chroma_qp_table_endpoints() {
        assert_eq!(chroma_qp(29), 29);
        assert_eq!(chroma_qp(30), 29);
        assert_eq!(chroma_qp(51), 39);
    }
}
