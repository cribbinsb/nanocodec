//! H.266 §7.3.11.9 implicit transform tree: a coding unit wider than the
//! largest transform block is split into equal transform units, without
//! syntax. Our SPS signals `sps_max_luma_transform_size_64_flag` 0
//! (`MaxTbSizeY` 32), so a 64x64 CU (64x64 CTUs) codes four 32x32 luma /
//! 16x16 chroma transform units in z-order; every smaller CU is one TU.
//!
//! A CU's levels of one plane (`syntax::Coding::levels`) are empty when no
//! TU codes any, else every TU's back to back in [`units`] order, each in
//! raster order ([`unit_levels`], [`place`]).
use nc_encoder::Block;

/// log2 of `MaxTbSizeY` (§7.4.3.4 with `sps_max_luma_transform_size_64_flag` 0).
pub(crate) const MAX_TB_LOG2: u8 = 5;

/// The most transform units of one CU (a 64x64 CU's four).
pub(crate) const MAX_UNITS: usize = 4;

/// log2 of the luma side of the transform units of a CU of `cu_log2`.
pub(crate) fn unit_log2(cu_log2: u8) -> u8 {
    cu_log2.min(MAX_TB_LOG2)
}

/// The number of transform units of a CU of `cu_log2`.
pub(crate) fn count(cu_log2: u8) -> usize {
    1 << (2 * (cu_log2 - unit_log2(cu_log2)))
}

/// The luma transform units of coding unit `cu`, in decoding order
/// (§7.3.11.9: quadrants while larger than `MaxTbSizeY`; square CUs only).
pub(crate) fn units(cu: &Block) -> impl Iterator<Item = Block> {
    let log2_size = unit_log2(cu.log2_size);
    let per_side = 1usize << (cu.log2_size - log2_size);
    let side = 1usize << log2_size;
    // Two levels at most (64 -> 32), so raster order within the CU is the
    // quadtree's z-order.
    debug_assert!(count(cu.log2_size) <= MAX_UNITS);
    (0..per_side * per_side).map(move |i| Block {
        x: cu.x + i % per_side * side,
        y: cu.y + i / per_side * side,
        log2_size,
    })
}

/// Whether a TU of `cu` signals `tu_y_coded_flag` even when the CU is
/// inter and both chroma flags are zero (§7.3.11.10: the luma flag is
/// inferred only for a CU of one transform unit).
pub(crate) fn splits(cu_log2: u8) -> bool {
    cu_log2 > MAX_TB_LOG2
}

/// Whether luma position `(x, y)` inside `cu` lies in a transform unit
/// decoded before `tu` (§6.4.4: a neighbouring sample is available once
/// decoded; within a CU, the TUs before it in [`units`] order).
pub(crate) fn decoded_before(cu: &Block, tu: &Block, x: usize, y: usize) -> bool {
    let inside = (cu.x..cu.x + cu.size()).contains(&x) && (cu.y..cu.y + cu.size()).contains(&y);
    let order = |x: usize, y: usize| {
        let per_side = cu.size() >> tu.log2_size;
        (y - cu.y) / tu.size() * per_side + (x - cu.x) / tu.size()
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

/// Which planes of each transform unit of a CU code coefficients.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CodedUnits {
    flags: [[bool; 3]; MAX_UNITS],
    count: usize,
}

impl CodedUnits {
    /// Per transform unit in [`units`] order: luma, Cb, Cr.
    pub(crate) fn as_slice(&self) -> &[[bool; 3]] {
        &self.flags[..self.count]
    }

    pub(crate) fn any(&self) -> bool {
        self.as_slice().iter().flatten().any(|&coded| coded)
    }
}

/// The coded planes of each transform unit of CU `cu` from its `levels`.
pub(crate) fn coded_units(cu: &Block, levels: &[Vec<i32>; 3]) -> CodedUnits {
    let count = count(cu.log2_size);
    let luma_samples = 1 << (2 * unit_log2(cu.log2_size));
    let mut flags = [[false; 3]; MAX_UNITS];
    for (index, unit) in flags.iter_mut().enumerate().take(count) {
        for (plane, coded) in unit.iter_mut().enumerate() {
            let samples = luma_samples >> (2 * usize::from(plane != 0));
            *coded = unit_levels(&levels[plane], index, samples)
                .iter()
                .any(|&v| v != 0);
        }
    }
    CodedUnits { flags, count }
}

/// Copy transform unit `tu` of a prediction of `cu` (`side` samples per
/// row, `shift` 1 for chroma) into `out`, `tu`'s side squared samples.
pub(crate) fn extract(prediction: &[u8], cu: &Block, tu: &Block, shift: usize, out: &mut Vec<u8>) {
    let side = cu.size() >> shift;
    let n = tu.size() >> shift;
    let (dx, dy) = ((tu.x - cu.x) >> shift, (tu.y - cu.y) >> shift);
    out.clear();
    for row in prediction[dy * side..].chunks_exact(side).take(n) {
        out.extend_from_slice(&row[dx..dx + n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_64_cu_codes_four_32_tus_in_z_order() {
        let cu = Block {
            x: 64,
            y: 128,
            log2_size: 6,
        };
        let tus: Vec<(usize, usize, u8)> = units(&cu).map(|b| (b.x, b.y, b.log2_size)).collect();
        assert_eq!(
            tus,
            [(64, 128, 5), (96, 128, 5), (64, 160, 5), (96, 160, 5)]
        );
        assert!(splits(cu.log2_size));
        assert_eq!(count(cu.log2_size), 4);
        let small = Block {
            x: 8,
            y: 8,
            log2_size: 5,
        };
        assert_eq!(units(&small).count(), 1);
        assert!(!splits(small.log2_size));
    }

    #[test]
    fn earlier_units_of_the_cu_are_decoded() {
        let cu = Block {
            x: 0,
            y: 0,
            log2_size: 6,
        };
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
        let cu = Block {
            x: 0,
            y: 0,
            log2_size: 6,
        };
        let chroma: Vec<u8> = (0..32 * 32).map(|i| (i % 251) as u8).collect();
        let tu = units(&cu).nth(3).unwrap();
        let mut out = Vec::new();
        extract(&chroma, &cu, &tu, 1, &mut out);
        assert_eq!(out.len(), 256);
        assert_eq!(out[0], chroma[16 * 32 + 16]);
        assert_eq!(out[255], chroma[31 * 32 + 31]);
    }
}
