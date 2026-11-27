//! H.264 4×4 level costs and macroblock luma elimination.
//! The encoder supplies both thresholds. The scalar, AVX2 and Ice Lake
//! callers use the same scan order and update the same coded pattern.

/// H.264 frame zig-zag scan for a 4×4 coefficient block (§8.5.6, Table 8-13).
pub const H264_ZIGZAG_4X4: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];

/// Raster indices of the four 4×4 blocks in one 8×8 macroblock quadrant.
#[must_use]
pub const fn h264_blocks_of_8x8(quadrant: usize) -> [usize; 4] {
    let first = 8 * (quadrant / 2) + 2 * (quadrant % 2);
    [first, first + 1, first + 4, first + 5]
}

/// Cost of a lone ±1 level by the preceding zero run in scan order
/// (JM `COEFF_COST4x4`).
const RUN_COST: [u32; 16] = [3, 2, 2, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const LARGE_LEVEL_COST: u32 = 9;

/// A 4×4 block's elimination cost, ignoring the first `first` scan entries.
///
/// # Panics
///
/// The number of ignored entries must be at most 16.
#[must_use]
#[inline]
pub fn h264_coefficient_cost(levels: &[i16; 16], first: usize) -> u32 {
    assert!(first <= H264_ZIGZAG_4X4.len());
    scalar_cost(levels, first).unwrap_or(0)
}

/// The cost is absent only for an all-zero block. A nonzero level late in
/// the scan can have zero cost and still set the coded block pattern.
#[inline]
fn scalar_cost(levels: &[i16; 16], first: usize) -> Option<u32> {
    if levels.iter().fold(0, |bits, &level| bits | level) == 0 {
        return None;
    }
    let mut cost = 0;
    let mut run = 0;
    for &position in &H264_ZIGZAG_4X4[first..] {
        match levels[position].unsigned_abs() {
            0 => run += 1,
            1 => {
                cost += RUN_COST[run];
                run = 0;
            }
            _ => return Some(LARGE_LEVEL_COST),
        }
    }
    Some(cost)
}

#[inline]
fn eliminate(
    levels: &mut [[i16; 16]; 16],
    (quadrant_limit, macroblock_limit): (u32, u32),
    mut block_cost: impl FnMut(&[i16; 16]) -> Option<u32>,
) -> u8 {
    let mut pattern = 0;
    let mut total = 0;
    for quadrant in 0..4 {
        let blocks = h264_blocks_of_8x8(quadrant);
        let mut cost = 0;
        let mut nonzero = false;
        for block in blocks {
            if let Some(value) = block_cost(&levels[block]) {
                cost += value;
                nonzero = true;
            }
        }
        if cost < quadrant_limit {
            for block in blocks {
                levels[block] = [0; 16];
            }
        } else {
            total += cost;
            pattern |= u8::from(nonzero) << quadrant;
        }
    }
    if total < macroblock_limit {
        *levels = [[0; 16]; 16];
        0
    } else {
        pattern
    }
}

pub(super) fn scalar(levels: &mut [[i16; 16]; 16], limits: (u32, u32)) -> u8 {
    eliminate(levels, limits, |block| scalar_cost(block, 0))
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use core::arch::x86_64::{
        _mm_abs_epi8, _mm_loadu_si128, _mm_movemask_epi8, _mm_packs_epi16, _mm_set1_epi8,
        _mm_shuffle_epi8, _mm_slli_epi16, _mm_testz_si128,
    };

    use super::{H264_ZIGZAG_4X4, LARGE_LEVEL_COST, eliminate};

    const SCAN: [u8; 16] = {
        let mut order = [0; 16];
        let mut i = 0;
        while i < order.len() {
            order[i] = H264_ZIGZAG_4X4[i] as u8;
            i += 1;
        }
        order
    };

    #[target_feature(enable = "avx2,popcnt")]
    #[inline]
    fn run_cost(mask: u32) -> u32 {
        // Bit zero is the implicit predecessor of the first coefficient.
        // A nonzero costs one point for each predecessor within 1, 3
        // and 6 positions. These correspond to zero runs of 0, 0–2 and
        // 0–5, respectively.
        let bits = (mask << 1) | 1;
        let adjacent = bits << 1;
        let short = adjacent | (adjacent << 1) | (adjacent << 2);
        let medium = short | (short << 3);
        (bits & adjacent).count_ones() + (bits & short).count_ones() + (bits & medium).count_ones()
    }

    #[target_feature(enable = "avx2,popcnt")]
    #[inline]
    fn block_cost(levels: &[i16; 16]) -> Option<u32> {
        // SAFETY: the two loads consume exactly sixteen levels.
        let values = unsafe {
            _mm_packs_epi16(
                _mm_loadu_si128(levels.as_ptr().cast()),
                _mm_loadu_si128(levels.as_ptr().add(8).cast()),
            )
        };
        if _mm_testz_si128(values, values) != 0 {
            return None;
        }
        // Signed saturation preserves whether |level| is 0, 1 or larger.
        // Absolute values are treated as unsigned so that −128 is large.
        let magnitudes = _mm_abs_epi8(values);
        if _mm_testz_si128(magnitudes, _mm_set1_epi8(-2)) == 0 {
            return Some(LARGE_LEVEL_COST);
        }
        // SAFETY: the scan vector has sixteen indices in 0..16.
        let scan = unsafe { _mm_loadu_si128(SCAN.as_ptr().cast()) };
        let ordered = _mm_shuffle_epi8(magnitudes, scan);
        let mask = _mm_movemask_epi8(_mm_slli_epi16::<7>(ordered)) as u32;
        Some(run_cost(mask))
    }

    #[target_feature(enable = "avx2,popcnt")]
    pub(in crate::codec_txfm) unsafe fn avx2(
        levels: &mut [[i16; 16]; 16],
        limits: (u32, u32),
    ) -> u8 {
        eliminate(levels, limits, |block| block_cost(block))
    }
}

#[cfg(target_arch = "x86_64")]
pub(super) use x86::avx2;
