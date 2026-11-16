//! SIMD128 end of block: 8 levels per step, the table masked by
//! `level != 0`, a running unsigned maximum, then the lanes' maximum.

use core::arch::wasm32::{
    i16x8_ne, i16x8_splat, u16x8_extract_lane, u16x8_max, u16x8_splat, v128_and, v128_load,
};

/// Levels per step.
const LANES: usize = 8;

/// The SIMD128 [`super::EobFn`].
///
/// # Safety
///
/// None beyond the build's SIMD128.
pub(super) unsafe fn end_of_block(levels: &[i16], table: &[u16]) -> usize {
    let n = levels.len().min(table.len());
    let (whole, _) = levels[..n].as_chunks::<LANES>();
    let (ends, _) = table[..n].as_chunks::<LANES>();
    let mut largest = u16x8_splat(0);
    for (chunk, end) in whole.iter().zip(ends) {
        // SAFETY: each load is one whole 8-element chunk.
        let (level, end) = unsafe {
            (
                v128_load(chunk.as_ptr().cast()),
                v128_load(end.as_ptr().cast()),
            )
        };
        let coded = i16x8_ne(level, i16x8_splat(0));
        largest = u16x8_max(largest, v128_and(coded, end));
    }
    let lanes = [
        u16x8_extract_lane::<0>(largest),
        u16x8_extract_lane::<1>(largest),
        u16x8_extract_lane::<2>(largest),
        u16x8_extract_lane::<3>(largest),
        u16x8_extract_lane::<4>(largest),
        u16x8_extract_lane::<5>(largest),
        u16x8_extract_lane::<6>(largest),
        u16x8_extract_lane::<7>(largest),
    ];
    let done = whole.len() * LANES;
    let vector = lanes.into_iter().max().map_or(0, usize::from);
    vector.max(super::scalar(&levels[done..n], &table[done..n]))
}
