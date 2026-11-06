//! Motion-vector difference coding (AV1 §5.11.32 `read_mv`, §5.11.33
//! `read_mv_component`), and its bit cost for mode decision.
//!
//! Ported from libaom `av1_encode_mv` / `encode_mv_component`
//! (`av1/encoder/encodemv.c`, BSD-2-Clause, Alliance for Open Media). Frames
//! set `allow_high_precision_mv = 0` and `force_integer_mv = 0`, so the
//! fractional part (`mv_fr`) is coded and the high-precision bit is not
//! (a decoder infers it as 1).
//!
//! The default CDFs are libaom's `default_nmv_context`, written out here in
//! the inverse convention used by [`crate::range_coder`] (32768 − cdf). Both
//! components share the same defaults.

use crate::modeinfo::Av1Mv;
use crate::range_coder::SymbolWriter;

/// `mv_joint` inverse CDF: which components are non-zero.
const JOINT_CDF: [u16; 4] = [28672, 21504, 13440, 0];
/// `mv_class` inverse CDF (11 classes).
const CLASS_CDF: [u16; 11] = [4096, 1792, 910, 448, 217, 112, 28, 11, 6, 1, 0];
/// `mv_class0_bit` inverse CDF.
const CLASS0_CDF: [u16; 2] = [5120, 0];
/// `mv_bit[i]` inverse CDFs (classes above 0).
const BITS_CDF: [[u16; 2]; 10] = [
    [15360, 0],
    [14848, 0],
    [13824, 0],
    [12288, 0],
    [10240, 0],
    [8192, 0],
    [4096, 0],
    [2816, 0],
    [2816, 0],
    [2048, 0],
];
/// `mv_class0_fr[class0_bit]` inverse CDFs.
const CLASS0_FR_CDF: [[u16; 4]; 2] = [[16384, 8192, 6144, 0], [20480, 11520, 8640, 0]];
/// `mv_fr` inverse CDF (classes above 0).
const FR_CDF: [u16; 4] = [24576, 15360, 11520, 0];
/// `mv_sign` inverse CDF.
const SIGN_CDF: [u16; 2] = [16384, 0];

/// Size of class 0 in integer samples (libaom `CLASS0_SIZE`).
const CLASS0_SIZE: i32 = 2;
/// Magnitudes from `CLASS0_SIZE << 12` (1/8 units) up are all class 10.
const MV_CLASS_10: u32 = 10;
/// Probability scale of the CDFs.
const PROB_TOP: f32 = 32768.0;

/// Which components of a difference are non-zero (AV1 `MvJoint`).
fn joint(diff: Av1Mv) -> usize {
    match (diff.row != 0, diff.col != 0) {
        (false, false) => 0, // MV_JOINT_ZERO
        (false, true) => 1,  // MV_JOINT_HNZVZ
        (true, false) => 2,  // MV_JOINT_HZVNZ
        (true, true) => 3,   // MV_JOINT_HNZVNZ
    }
}

/// The symbols that code one non-zero component (`comp` in 1/8 samples).
struct ComponentSymbols {
    sign: bool,
    class: u32,
    /// Integer offset within the class.
    int_part: u32,
    /// Fractional part, in quarter samples (0..4).
    fr: usize,
}

impl ComponentSymbols {
    fn of(comp: i32) -> Self {
        debug_assert_ne!(comp, 0);
        let z = comp.unsigned_abs() - 1;
        // libaom `av1_get_mv_class`: class = floor(log2(z >> 3)), class 0
        // for z < 16, capped at 10.
        let class = if z >= (CLASS0_SIZE as u32) << 12 {
            MV_CLASS_10
        } else {
            (z >> 3).max(1).ilog2()
        };
        let base = if class == 0 {
            0
        } else {
            (CLASS0_SIZE as u32) << (class + 2)
        };
        let offset = z - base;
        Self {
            sign: comp < 0,
            class,
            int_part: offset >> 3,
            fr: ((offset >> 1) & 3) as usize,
        }
    }
}

/// Code `mv - pred` (AV1 `read_mv` with `MvCtx` 0).
pub fn write_mv_diff(w: &mut SymbolWriter, mv: Av1Mv, pred: Av1Mv) {
    let diff = Av1Mv {
        row: mv.row - pred.row,
        col: mv.col - pred.col,
    };
    w.write_symbol(joint(diff), &JOINT_CDF, 4);
    for comp in [diff.row, diff.col] {
        if comp != 0 {
            write_component(w, comp);
        }
    }
}

fn write_component(w: &mut SymbolWriter, comp: i32) {
    let s = ComponentSymbols::of(comp);
    w.write_bool(s.sign, &SIGN_CDF);
    w.write_symbol(s.class as usize, &CLASS_CDF, CLASS_CDF.len());
    if s.class == 0 {
        w.write_bool(s.int_part != 0, &CLASS0_CDF);
        w.write_symbol(s.fr, &CLASS0_FR_CDF[s.int_part as usize], 4);
    } else {
        for i in 0..s.class {
            w.write_bool((s.int_part >> i) & 1 != 0, &BITS_CDF[i as usize]);
        }
        w.write_symbol(s.fr, &FR_CDF, 4);
    }
}

/// Cost in bits of coding `mv - pred` with the default CDFs.
#[must_use]
pub fn mv_diff_bits(mv: Av1Mv, pred: Av1Mv) -> f32 {
    let diff = Av1Mv {
        row: mv.row - pred.row,
        col: mv.col - pred.col,
    };
    let mut bits = symbol_bits(&JOINT_CDF, joint(diff));
    for comp in [diff.row, diff.col] {
        if comp != 0 {
            let s = ComponentSymbols::of(comp);
            bits += symbol_bits(&SIGN_CDF, usize::from(s.sign));
            bits += symbol_bits(&CLASS_CDF, s.class as usize);
            if s.class == 0 {
                bits += symbol_bits(&CLASS0_CDF, s.int_part as usize);
                bits += symbol_bits(&CLASS0_FR_CDF[s.int_part as usize], s.fr);
            } else {
                for i in 0..s.class {
                    bits += symbol_bits(&BITS_CDF[i as usize], ((s.int_part >> i) & 1) as usize);
                }
                bits += symbol_bits(&FR_CDF, s.fr);
            }
        }
    }
    bits
}

/// Cost in bits of symbol `s` under inverse CDF `icdf`.
#[must_use]
pub fn symbol_bits(icdf: &[u16], s: usize) -> f32 {
    let high = if s == 0 {
        PROB_TOP
    } else {
        f32::from(icdf[s - 1])
    };
    let p = (high - f32::from(icdf[s])) / PROB_TOP;
    -p.max(1.0 / PROB_TOP).log2()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_match_libaom() {
        // One whole sample: z = 7 -> class 0, integer part 0, fr 3.
        let s = ComponentSymbols::of(8);
        assert_eq!((s.class, s.int_part, s.fr), (0, 0, 3));
        // Two samples: z = 15 -> class 0, integer part 1.
        let s = ComponentSymbols::of(-16);
        assert!(s.sign);
        assert_eq!((s.class, s.int_part, s.fr), (0, 1, 3));
        // Three samples: z = 23 -> class 1 (base 16), offset 7.
        let s = ComponentSymbols::of(24);
        assert_eq!((s.class, s.int_part, s.fr), (1, 0, 3));
        // 64 samples: z = 511 -> class 5 (base 256), offset 255.
        let s = ComponentSymbols::of(512);
        assert_eq!((s.class, s.int_part, s.fr), (5, 31, 3));
    }

    #[test]
    fn longer_differences_cost_more() {
        let small = mv_diff_bits(Av1Mv { row: 0, col: 8 }, Av1Mv::ZERO);
        let large = mv_diff_bits(
            Av1Mv {
                row: 256,
                col: -512,
            },
            Av1Mv::ZERO,
        );
        assert!(small > 1.0 && large > small);
    }
}
