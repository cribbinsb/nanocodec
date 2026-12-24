//! What B slices code in place of the P macroblock types with CABAC (H.264
//! §7.3.5, Tables 7-14 and 7-18; binarizations Tables 9-37 and 9-38, contexts
//! Table 9-39): `mb_type`, the `sub_mb_type`s of `B_8x8`, and the vector
//! differences of list 0, then of list 1. Every partition of a macroblock
//! predicts from the same list or lists, and each list has one picture, so no
//! reference index is coded.

use nc_encoder::Mv;

use super::write_motion as write_list_motion;
use crate::cabac::{BinSink, BitCounter};
use crate::mbinfo::{
    BVectors, LISTS, ListMotion, MbInfo, MbKind, MbPartition, Neighbours, b_motion,
};

/// ctxIdxOffset values (Table 9-34).
pub(super) const MB_SKIP_CTX: usize = 24; // mb_skip_flag, B slice
const MB_TYPE_PREFIX_CTX: usize = 27; // mb_type prefix, B slice
const MB_TYPE_SUFFIX_CTX: usize = 32; // mb_type suffix (intra in B)
const SUB_MB_TYPE_CTX: usize = 36; // sub_mb_type, B slice

/// `ctxIdxInc` of `mb_type` bin 1, of bin 2 after a 1, and of the others
/// (Table 9-39, §9.3.3.1.2).
const MB_TYPE_BIN1_INC: usize = 3;
const MB_TYPE_BIN2_AFTER_ONE_INC: usize = 4;
const MB_TYPE_LATER_INC: usize = 5;

/// `mb_type` of `B_8x8` (Table 7-14).
const MB_TYPE_8X8: u32 = 22;
/// The four bins after "11" of the intra prefix and of `B_8x8` (Table 9-37).
const INTRA_PREFIX_BINS: u32 = 0b1101;
const TYPE_8X8_BINS: u32 = 0b1111;
/// First and last `mb_type` whose bins after "11" are four: the value less
/// the first one.
const FOUR_BIN_TYPES: core::ops::RangeInclusive<u32> = 3..=10;
/// The types from 12 on take five bins: the value plus this. (11, one
/// partition from each list, is not coded here.)
const FIVE_BIN_OFFSET: u32 = 4;

/// Which lists the partitions of a macroblock predict from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    /// `Pred_L0`.
    List0,
    /// `Pred_L1`.
    List1,
    /// `BiPred`: the average of both.
    Both,
}

impl Direction {
    /// Every direction, in [`Self`]'s order.
    pub(crate) const ALL: [Self; 3] = [Self::List0, Self::List1, Self::Both];

    /// The lists `vectors` uses.
    pub(crate) fn of(vectors: &BVectors) -> Self {
        match vectors {
            [Some(_), Some(_)] => Self::Both,
            [_, None] => Self::List0,
            [None, Some(_)] => Self::List1,
        }
    }
}

/// `mb_type` of `partition` with every partition in `direction` (Table 7-14).
pub(crate) fn mb_type(partition: MbPartition, direction: Direction) -> u32 {
    let first = match (partition, direction) {
        (MbPartition::P16x16, _) => return 1 + direction as u32,
        (MbPartition::P8x8, _) => return MB_TYPE_8X8,
        (_, Direction::List0) => 4,
        (_, Direction::List1) => 6,
        (_, Direction::Both) => 20,
    };
    first + u32::from(partition == MbPartition::P8x16)
}

/// `sub_mb_type` of an 8x8 sub-macroblock in `direction` (Table 7-18).
pub(crate) fn sub_mb_type(direction: Direction) -> u32 {
    1 + direction as u32
}

/// ctxIdxInc of `mb_type` bin 0: available neighbours that are neither
/// `B_Skip` nor `B_Direct_16x16` (§9.3.3.1.1.3).
fn mb_type_inc(nb: &Neighbours<'_>) -> usize {
    let cond = |n: Option<&MbInfo>| {
        usize::from(n.is_some_and(|m| !matches!(m.kind, MbKind::Skip | MbKind::Direct)))
    };
    cond(nb.left) + cond(nb.above)
}

/// The bins of `mb_type` `value` (1 to 22) to `bin`, as `(ctxIdx, bin)`.
fn mb_type_bins(value: u32, nb: &Neighbours<'_>, mut bin: impl FnMut(usize, bool)) {
    bin(MB_TYPE_PREFIX_CTX + mb_type_inc(nb), true);
    if value <= 2 {
        // "10" and which list.
        bin(MB_TYPE_PREFIX_CTX + MB_TYPE_BIN1_INC, false);
        bin(MB_TYPE_PREFIX_CTX + MB_TYPE_LATER_INC, value == 2);
        return;
    }
    let (bits, count) = if value == MB_TYPE_8X8 {
        (TYPE_8X8_BINS, 4)
    } else if FOUR_BIN_TYPES.contains(&value) {
        (value - FOUR_BIN_TYPES.start(), 4)
    } else {
        (value + FIVE_BIN_OFFSET, 5)
    };
    long_type_bins(bits, count, bin);
}

/// Bin 1 and the `count` bins after it of the types starting "11".
fn long_type_bins(bits: u32, count: u32, mut bin: impl FnMut(usize, bool)) {
    bin(MB_TYPE_PREFIX_CTX + MB_TYPE_BIN1_INC, true);
    for n in (0..count).rev() {
        let inc = if n + 1 == count {
            MB_TYPE_BIN2_AFTER_ONE_INC
        } else {
            MB_TYPE_LATER_INC
        };
        bin(MB_TYPE_PREFIX_CTX + inc, (bits >> n) & 1 != 0);
    }
}

/// `mb_type` 0, `B_Direct_16x16`.
pub(super) fn write_direct_mb_type(cabac: &mut impl BinSink, nb: &Neighbours<'_>) {
    cabac.encode_decision(MB_TYPE_PREFIX_CTX + mb_type_inc(nb), false);
}

/// The `mb_type` prefix of an intra macroblock, returning the suffix's
/// ctxIdxOffset.
pub(super) fn write_intra_prefix(cabac: &mut impl BinSink, nb: &Neighbours<'_>) -> usize {
    cabac.encode_decision(MB_TYPE_PREFIX_CTX + mb_type_inc(nb), true);
    long_type_bins(INTRA_PREFIX_BINS, 4, |ctx, bin| {
        cabac.encode_decision(ctx, bin);
    });
    MB_TYPE_SUFFIX_CTX
}

/// `sub_mb_type` of one sub-macroblock in `direction` ("100", "101" and
/// "11000", Table 9-38; ctxIdxInc of bin 2 is 2 after a 1, else 3).
fn write_sub_mb_type(cabac: &mut impl BinSink, direction: Direction) {
    let both = direction == Direction::Both;
    cabac.encode_decision(SUB_MB_TYPE_CTX, true);
    cabac.encode_decision(SUB_MB_TYPE_CTX + 1, both);
    if both {
        cabac.encode_decision(SUB_MB_TYPE_CTX + 2, false);
        cabac.encode_decision(SUB_MB_TYPE_CTX + 3, false);
        cabac.encode_decision(SUB_MB_TYPE_CTX + 3, false);
    } else {
        cabac.encode_decision(SUB_MB_TYPE_CTX + 3, direction == Direction::List1);
    }
}

/// The macroblock type and vectors of an inter macroblock with coded vectors
/// (`mvp`: the 16x16 predicted ones), returning its motion record.
pub(super) fn write_motion(
    cabac: &mut impl BinSink,
    partition: MbPartition,
    vectors: &BVectors,
    mvp: [Mv; LISTS],
    nb: &Neighbours<'_>,
) -> [ListMotion; LISTS] {
    let direction = Direction::of(vectors);
    mb_type_bins(mb_type(partition, direction), nb, |ctx, bin| {
        cabac.encode_decision(ctx, bin);
    });
    if partition == MbPartition::P8x8 {
        for _ in 0..partition.count() {
            write_sub_mb_type(cabac, direction);
        }
    }
    let mut abs_mvd = super::NO_MVD;
    if let Some(mvs) = &vectors[0] {
        abs_mvd[0] = write_list_motion::<0>(cabac, partition, mvs, (0, Some(mvp[0])), nb);
    }
    if let Some(mvs) = &vectors[1] {
        abs_mvd[1] = write_list_motion::<1>(cabac, partition, mvs, (0, Some(mvp[1])), nb);
    }
    b_motion(vectors, abs_mvd)
}

/// Bits of `mb_type` of a 16x16 partition in each direction
/// ([`Direction::ALL`]), from the contexts as they stand.
pub(crate) fn mb_type_bits_16x16(counter: &BitCounter<'_>, nb: &Neighbours<'_>) -> [f32; 3] {
    Direction::ALL.map(|direction| {
        let mut bits = 0.0;
        mb_type_bins(mb_type(MbPartition::P16x16, direction), nb, |ctx, bin| {
            bits += counter.bin_bits(ctx, bin);
        });
        bits
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Table 9-37, the inter types of B slices.
    #[test]
    fn mb_type_bins_are_the_tables() {
        for (value, bins) in [
            (1, "100"),
            (2, "101"),
            (3, "110000"),
            (4, "110001"),
            (5, "110010"),
            (6, "110011"),
            (7, "110100"),
            (20, "1111000"),
            (21, "1111001"),
            (22, "111111"),
        ] {
            let mut coded = String::new();
            mb_type_bins(value, &Neighbours::default(), |_, bin| {
                coded.push(if bin { '1' } else { '0' });
            });
            assert_eq!(coded, bins, "mb_type {value}");
        }
        assert_eq!(mb_type(MbPartition::P16x8, Direction::List1), 6);
        assert_eq!(mb_type(MbPartition::P8x16, Direction::Both), 21);
    }
}
