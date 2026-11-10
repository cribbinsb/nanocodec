//! H.266 §7.3.11.9 implicit transform tree: a coding unit wider or taller
//! than the largest transform block is split into equal transform units,
//! without syntax. Our SPS signals `sps_max_luma_transform_size_64_flag` 0
//! (`MaxTbSizeY` 32), so a 64x64 CU (64x64 CTUs) codes four 32x32 luma /
//! 16x16 chroma transform units in z-order, a 64x32 or 32x64 CU (or a
//! ternary 64x16 / 16x64 one) two halves; every smaller CU is one TU.
//!
//! A CU's levels of one plane (`syntax::Coding::levels`) are empty when no
//! TU codes any, else every TU's back to back in [`units`] order, each in
//! raster order ([`unit_levels`], [`place`]).
use nc_encoder::Block;

/// log2 of `MaxTbSizeY` (§7.4.3.4 with `sps_max_luma_transform_size_64_flag` 0).
pub(crate) const MAX_TB_LOG2: u8 = 5;

/// Samples of the largest transform block.
pub(crate) const MAX_TB_SAMPLES: usize = 1 << (2 * MAX_TB_LOG2);

/// The most transform units of one CU (a 64x64 CU's four).
pub(crate) const MAX_UNITS: usize = 4;

/// The luma transform-unit size of coding unit `cu` (at `cu`'s position).
pub(crate) fn unit_of(cu: &Block) -> Block {
    Block::rect(
        cu.x,
        cu.y,
        cu.log2_width.min(MAX_TB_LOG2),
        cu.log2_height.min(MAX_TB_LOG2),
    )
}

/// The number of transform units of coding unit `cu`.
pub(crate) fn count(cu: &Block) -> usize {
    cu.area() / unit_of(cu).area()
}

/// The luma transform units of coding unit `cu`, in decoding order
/// (§7.3.11.9: halves while wider or taller than `MaxTbSizeY`, the vertical
/// cut first only when wider than tall; for our CUs that is raster order).
pub(crate) fn units(cu: &Block) -> impl Iterator<Item = Block> {
    debug_assert!(count(cu) <= MAX_UNITS);
    units_with_limit(cu, MAX_TB_LOG2)
}

/// The same implicit split with the sequence's decoder transform limit.
/// A region is at most twice the limit in each dimension; larger coding units
/// visit these regions recursively before enumerating their transform units.
pub(crate) fn units_with_limit(cu: &Block, limit: u8) -> impl Iterator<Item = Block> {
    let unit = Block::rect(
        cu.x,
        cu.y,
        cu.log2_width.min(limit),
        cu.log2_height.min(limit),
    );
    let columns = cu.width() / unit.width();
    let count = cu.area() / unit.area();
    debug_assert!(count <= MAX_UNITS);
    (0..count).map(move |i| {
        Block::rect(
            cu.x + i % columns * unit.width(),
            cu.y + i / columns * unit.height(),
            unit.log2_width,
            unit.log2_height,
        )
    })
}

/// Whether a TU of `cu` signals `tu_y_coded_flag` even when the CU is
/// inter and both chroma flags are zero (§7.3.11.10: the luma flag is
/// inferred only for a CU no wider or taller than `MaxTbSizeY`).
pub(crate) fn splits(cu: &Block) -> bool {
    cu.log2_width.max(cu.log2_height) > MAX_TB_LOG2
}

/// Whether luma position `(x, y)` inside `cu` lies in a transform unit
/// decoded before `tu` (§6.4.4: a neighbouring sample is available once
/// decoded; within a CU, the TUs before it in [`units`] order).
pub(crate) fn decoded_before(cu: &Block, tu: &Block, x: usize, y: usize) -> bool {
    let inside = (cu.x..cu.x + cu.width()).contains(&x) && (cu.y..cu.y + cu.height()).contains(&y);
    let order = |x: usize, y: usize| {
        let columns = cu.width() / tu.width();
        (y - cu.y) / tu.height() * columns + (x - cu.x) / tu.width()
    };
    inside && order(x, y) < order(tu.x, tu.y)
}

/// The levels of transform unit `index` in a CU plane's `levels`, each
/// unit `samples` long; empty when the plane codes none.
pub(crate) fn unit_levels(levels: &[i32], index: usize, samples: usize) -> &[i32] {
    levels
        .get(index * samples..(index + 1) * samples)
        .unwrap_or(&[])
}

/// Put transform unit `index`'s `unit` levels (empty when all zero) into
/// the plane's `levels` of a CU of `count` units, `samples` long each.
pub(crate) fn place(levels: &mut Vec<i32>, count: usize, index: usize, unit: Vec<i32>) {
    if unit.is_empty() {
        return;
    }
    if count == 1 {
        *levels = unit;
        return;
    }
    let samples = unit.len();
    levels.resize(count * samples, 0);
    levels[index * samples..(index + 1) * samples].copy_from_slice(&unit);
}

/// The transform units of a CU and which planes of each code coefficients.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CodedUnits {
    units: [(Block, [bool; 3]); MAX_UNITS],
    count: usize,
    /// The luma units are intra sub-partitions (`isp.rs`) of this split:
    /// the CU's chroma is one block, coded with the last.
    isp: Option<crate::isp::Split>,
}

impl CodedUnits {
    /// Per transform unit in decoding order: its luma block and whether
    /// luma, Cb and Cr code coefficients.
    pub(crate) fn as_slice(&self) -> &[(Block, [bool; 3])] {
        &self.units[..self.count]
    }

    pub(crate) fn any(&self) -> bool {
        self.as_slice()
            .iter()
            .flat_map(|(_, f)| f)
            .any(|&coded| coded)
    }

    pub(crate) fn isp(&self) -> Option<crate::isp::Split> {
        self.isp
    }
}

/// The transform units of CU `cu` (its sub-partitions `isp`, if split) and
/// their coded planes from its `levels`.
pub(crate) fn coded_units(
    cu: &Block,
    isp: Option<crate::isp::Split>,
    levels: &[Vec<i32>; 3],
) -> CodedUnits {
    let mut units = [(*cu, [false; 3]); MAX_UNITS];
    let coded = |levels: &[i32]| levels.iter().any(|&v| v != 0);
    let count = if let Some(split) = isp {
        let parts = crate::isp::parts(cu, split);
        for (index, (unit, part)) in units.iter_mut().zip(parts).enumerate() {
            unit.0 = part;
            unit.1[0] = coded(unit_levels(&levels[0], index, part.area()));
        }
        let last = &mut units[crate::isp::PARTS - 1].1;
        last[1] = coded(&levels[1]);
        last[2] = coded(&levels[2]);
        crate::isp::PARTS
    } else {
        let luma_samples = unit_of(cu).area();
        for (index, (unit, tu)) in units.iter_mut().zip(self::units(cu)).enumerate() {
            unit.0 = tu;
            for (plane, flag) in unit.1.iter_mut().enumerate() {
                let samples = luma_samples >> (2 * usize::from(plane != 0));
                *flag = coded(unit_levels(&levels[plane], index, samples));
            }
        }
        count(cu)
    };
    CodedUnits { units, count, isp }
}

/// Copy transform unit `tu` of a prediction of `cu` (`cu`'s width per row,
/// `shift` 1 for chroma) into `out`, `tu`'s area of samples.
pub(crate) fn extract(prediction: &[u8], cu: &Block, tu: &Block, shift: usize, out: &mut Vec<u8>) {
    let stride = cu.width() >> shift;
    let (w, h) = (tu.width() >> shift, tu.height() >> shift);
    let (dx, dy) = ((tu.x - cu.x) >> shift, (tu.y - cu.y) >> shift);
    out.clear();
    for row in prediction[dy * stride..].chunks_exact(stride).take(h) {
        out.extend_from_slice(&row[dx..dx + w]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_64_cu_codes_four_32_tus_in_z_order() {
        let cu = Block::square(64, 128, 6);
        let tus: Vec<(usize, usize, u8)> = units(&cu).map(|b| (b.x, b.y, b.log2_size())).collect();
        assert_eq!(
            tus,
            [(64, 128, 5), (96, 128, 5), (64, 160, 5), (96, 160, 5)]
        );
        assert!(splits(&cu));
        assert_eq!(count(&cu), 4);
        let small = Block::square(8, 8, 5);
        assert_eq!(units(&small).count(), 1);
        assert!(!splits(&small));
    }

    #[test]
    fn long_rectangles_split_into_halves() {
        let wide = Block::rect(0, 32, 6, 5);
        let tus: Vec<Block> = units(&wide).collect();
        assert_eq!(tus, [Block::square(0, 32, 5), Block::square(32, 32, 5)]);
        let tall = Block::rect(16, 0, 4, 6);
        let tus: Vec<Block> = units(&tall).collect();
        assert_eq!(tus, [Block::rect(16, 0, 4, 5), Block::rect(16, 32, 4, 5)]);
        assert!(splits(&tall));
        let short = Block::rect(0, 0, 5, 3);
        assert_eq!(units(&short).collect::<Vec<_>>(), [short]);
        assert!(!splits(&short));
    }

    #[test]
    fn earlier_units_of_the_cu_are_decoded() {
        let cu = Block::square(0, 0, 6);
        let [first, second, third, _] =
            <[Block; 4]>::try_from(units(&cu).collect::<Vec<_>>()).expect("four units");
        // Above-right of the third unit is the second: decoded.
        assert!(decoded_before(&cu, &third, 32, 31));
        // Below-left of the second unit is the third: not yet.
        assert!(!decoded_before(&cu, &second, 31, 32));
        assert!(!decoded_before(&cu, &first, 0, 0));
        // Outside the CU this rule says nothing.
        assert!(!decoded_before(&cu, &third, 64, 31));
    }

    #[test]
    fn unit_levels_round_trip() {
        let mut levels = Vec::new();
        place(&mut levels, 4, 2, vec![3; 16]);
        place(&mut levels, 4, 0, Vec::new());
        assert_eq!(levels.len(), 64);
        assert_eq!(unit_levels(&levels, 2, 16), &[3; 16]);
        assert!(unit_levels(&levels, 1, 16).iter().all(|&v| v == 0));
        assert_eq!(unit_levels(&[], 3, 16), [0; 0]);
    }

    #[test]
    fn extracts_a_quadrant() {
        let cu = Block::square(0, 0, 6);
        let chroma: Vec<u8> = (0..32 * 32).map(|i| (i % 251) as u8).collect();
        let tu = units(&cu).nth(3).unwrap();
        let mut out = Vec::new();
        extract(&chroma, &cu, &tu, 1, &mut out);
        assert_eq!(out.len(), 256);
        assert_eq!(out[0], chroma[16 * 32 + 16]);
        assert_eq!(out[255], chroma[31 * 32 + 31]);
    }
}
