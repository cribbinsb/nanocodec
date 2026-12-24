//! Scalar reference implementations of the pixel kernels.
//!
//! These define the exact results every SIMD version must reproduce, so they
//! favour obviousness over speed. They are safe functions; they coerce to the
//! `unsafe fn` kernel pointer types.

use super::{
    GRID_SMALL_BLOCKS, GridBest, GridCosts, PairwiseU16, PixelFns, ac_energy_8x8, narrow_sad_4x4,
    narrow_sad_8x8, normalise_satd_4x4, normalise_satd_8x8,
};

/// The scalar kernel table.
pub(crate) fn pixel_fns() -> PixelFns {
    PixelFns {
        sad: [sad::<4>, sad::<8>, sad::<16>, sad::<32>, sad::<64>],
        sad_x4: [
            sad_x4::<4>,
            sad_x4::<8>,
            sad_x4::<16>,
            sad_x4::<32>,
            sad_x4::<64>,
        ],
        sad_quads_8x8_row,
        sad_8x8_row,
        sad_quad_max_8x8_row: [sad_quad_max_8x8_row::<false>, sad_quad_max_8x8_row::<true>],
        sad_4x4_macroblock,
        macroblock_sad: None,
        macroblock_within: None,
        sad_scan_16x16_even_rows,
        sad_scan_bounded: None,
        sad_grid_best_64x64: [sad_grid_best_64x64::<1>, sad_grid_best_64x64::<2>],
        sad_grid_best_x4: None,
        sad_quads_16x16: sad_quads::<8>,
        satd_4x4: satd_tiled::<4>,
        satd_8x8: satd_tiled::<8>,
        satd_8x8_quads: None,
        ac_energy_8x8: ac_energy_8x8_tiles,
        hadamard_8x8: super::hadamard_tile::hadamard_8x8_tiles,
        half_hadamard_row_peaks: super::hadamard_peaks::row_peaks,
    }
}

pub(crate) fn sad<const W: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    h: usize,
) -> u32 {
    (0..h)
        .map(|y| {
            let s = &src[y * src_stride..y * src_stride + W];
            let r = &rf[y * ref_stride..y * ref_stride + W];
            s.iter()
                .zip(r)
                .map(|(&a, &b)| u32::from(a.abs_diff(b)))
                .sum::<u32>()
        })
        .sum()
}

fn sad_x4<const W: usize>(
    src: &[u8],
    src_stride: usize,
    refs: [&[u8]; 4],
    ref_stride: usize,
    h: usize,
) -> [u32; 4] {
    refs.map(|rf| sad::<W>(src, src_stride, rf, ref_stride, h))
}

fn sad_quads_8x8_row(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    out: &mut [[u16; 4]],
) {
    for (i, quads) in out.iter_mut().enumerate() {
        *quads =
            sad_quads::<4>(&src[8 * i..], src_stride, &rf[8 * i..], ref_stride).map(narrow_sad_4x4);
    }
}

fn sad_8x8_row(src: &[u8], src_stride: usize, rf: &[u8], ref_stride: usize, out: &mut [u16]) {
    for (i, block) in out.iter_mut().enumerate() {
        *block = narrow_sad_8x8(sad::<8>(
            &src[8 * i..],
            src_stride,
            &rf[8 * i..],
            ref_stride,
            8,
        ));
    }
}

fn sad_quad_max_8x8_row<const SUMS: bool>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    sads: &mut [u16],
    quad_max: &mut [u16],
    ref_sums: &mut [u16],
) {
    for (i, (sad, max)) in sads.iter_mut().zip(quad_max).enumerate() {
        let quads = sad_quads::<4>(&src[8 * i..], src_stride, &rf[8 * i..], ref_stride);
        *sad = narrow_sad_8x8(quads.iter().sum());
        *max = narrow_sad_4x4(quads.into_iter().max().unwrap_or(0));
    }
    if SUMS {
        for (i, sum) in ref_sums.iter_mut().enumerate() {
            let block = (0..8).flat_map(|y| &rf[8 * i + y * ref_stride..][..8]);
            *sum = narrow_sad_8x8(block.map(|&v| u32::from(v)).sum());
        }
    }
}

fn sad_scan_16x16_even_rows(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    out: &mut [u32],
) {
    for (dx, result) in out.iter_mut().enumerate() {
        *result = sad::<16>(src, 2 * src_stride, &rf[dx..], 2 * ref_stride, 8);
    }
}

fn sad_grid_best_64x64<const STEP: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    visible: &[u16; 64],
    best: &mut GridBest,
    tag: u32,
) {
    let grid = sad_grid_8x8_in_64x64::<STEP>(src, src_stride, rf, ref_stride);
    let cost = super::grid_costs::<Pairs>(&grid, visible, STEP as u16);
    keep_min(&mut best.small, &mut best.tag, &cost.small, tag);
    keep_min_large(best, &cost, tag);
}

/// [`PairwiseU16`] in plain arithmetic.
pub(crate) struct Pairs;

impl PairwiseU16 for Pairs {
    fn pairwise(a: [u16; 8], b: [u16; 8]) -> [u16; 8] {
        core::array::from_fn(|i| {
            let row = if i < 4 { &a } else { &b };
            row[2 * (i % 4)] + row[2 * (i % 4) + 1]
        })
    }
}

/// Keep the minimum per block: where `cost[i] < best_sad[i]`, take the
/// cost and `tag`.
pub(crate) fn keep_min<T: Copy + Ord>(
    best_sad: &mut [T],
    best_tag: &mut [u32],
    cost: &[T],
    tag: u32,
) {
    for ((b, t), &c) in best_sad.iter_mut().zip(best_tag.iter_mut()).zip(cost) {
        if c < *b {
            *b = c;
            *t = tag;
        }
    }
}

/// [`keep_min`] of the 32x32 and 64x64 blocks: every SIMD version keeps
/// the small blocks in vectors and these five here.
pub(crate) fn keep_min_large(best: &mut GridBest, cost: &GridCosts, tag: u32) {
    keep_min(
        &mut best.large,
        &mut best.tag[GRID_SMALL_BLOCKS..],
        &cost.large,
        tag,
    );
}

/// The 8x8 SADs of a 64x64 block over every `STEP`-th row of each block.
fn sad_grid_8x8_in_64x64<const STEP: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
) -> [u16; 64] {
    let mut grid = [0u16; 64];
    for (i, result) in grid.iter_mut().enumerate() {
        let (x, y) = (8 * (i % 8), 8 * (i / 8));
        *result = narrow_sad_8x8(sad::<8>(
            &src[y * src_stride + x..],
            STEP * src_stride,
            &rf[y * ref_stride + x..],
            STEP * ref_stride,
            8 / STEP,
        ));
    }
    grid
}

/// Quadrant SADs of a `2 * HALF` square block.
fn sad_quads<const HALF: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
) -> [u32; 4] {
    [(0, 0), (HALF, 0), (0, HALF), (HALF, HALF)].map(|(x, y)| {
        sad::<HALF>(
            &src[y * src_stride + x..],
            src_stride,
            &rf[y * ref_stride + x..],
            ref_stride,
            HALF,
        )
    })
}

/// SATD of a `w` x `h` block as a sum of `T` x `T` tiles (`T` is 4 or 8).
pub(crate) fn satd_tiled<const T: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    w: usize,
    h: usize,
) -> u32 {
    let mut total = 0;
    for ty in (0..h).step_by(T) {
        for tx in (0..w).step_by(T) {
            let s = &src[ty * src_stride + tx..];
            let r = &rf[ty * ref_stride + tx..];
            total += if T == 4 {
                normalise_satd_4x4(hadamard_abs_sum::<4, 16>(s, src_stride, r, ref_stride))
            } else {
                normalise_satd_8x8(hadamard_abs_sum::<8, 64>(s, src_stride, r, ref_stride))
            };
        }
    }
    total
}

/// The AC energy of each 8x8 tile of a `w` x `h` block, in raster order:
/// the Hadamard absolute sum of its samples (against a zero block) and its
/// sum, the DC coefficient ([`ac_energy_8x8`]).
fn ac_energy_8x8_tiles(src: &[u8], stride: usize, w: usize, _h: usize, out: &mut [u32]) {
    const ZEROS: [u8; 64] = [0; 64];
    let columns = w / 8;
    for (i, energy) in out.iter_mut().enumerate() {
        let tile = &src[(i / columns) * 8 * stride + (i % columns) * 8..];
        let dc: u32 = (0..8)
            .flat_map(|y| &tile[y * stride..y * stride + 8])
            .map(|&v| u32::from(v))
            .sum();
        *energy = ac_energy_8x8(hadamard_abs_sum::<8, 64>(tile, stride, &ZEROS, 8), dc);
    }
}

/// Sum of absolute values of the 2-D Walsh-Hadamard transform of the
/// `N` x `N` difference block (`NN` = `N * N`).
pub(crate) fn hadamard_abs_sum<const N: usize, const NN: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
) -> u32 {
    let d = hadamard_of_difference::<N, NN>(src, src_stride, rf, ref_stride);
    d.iter().map(|v| v.unsigned_abs()).sum()
}

/// The 2-D Walsh-Hadamard transform of the `N` x `N` difference block
/// (`NN` = `N * N`), in raster order with the DC first, as plain sums.
pub(crate) fn hadamard_of_difference<const N: usize, const NN: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
) -> [i32; NN] {
    let mut d = [0i32; NN];
    for y in 0..N {
        for x in 0..N {
            d[y * N + x] = i32::from(src[y * src_stride + x]) - i32::from(rf[y * ref_stride + x]);
        }
    }
    for row in d.as_chunks_mut::<N>().0 {
        walsh_hadamard_in_place(row, N, 1);
    }
    for col in 0..N {
        walsh_hadamard_in_place(&mut d[col..], N, N);
    }
    d
}

/// In-place fast Walsh-Hadamard transform of the `n` elements
/// `v[0], v[step], ..., v[(n - 1) * step]` (`n` a power of two).
fn walsh_hadamard_in_place(v: &mut [i32], n: usize, step: usize) {
    let mut half = 1;
    while half < n {
        for start in (0..n).step_by(2 * half) {
            for i in start..start + half {
                let (a, b) = (v[i * step], v[(i + half) * step]);
                v[i * step] = a + b;
                v[(i + half) * step] = a - b;
            }
        }
        half *= 2;
    }
}

/// The 4x4 SADs of a macroblock: two rows of two luma 8x8 blocks, then each
/// chroma block.
fn sad_4x4_macroblock(
    (src, src_stride, rf, ref_stride): super::BlockPair<'_>,
    chroma: [super::BlockPair<'_>; 2],
) -> ([[u16; 4]; 4], [[u16; 4]; 2]) {
    let mut luma = [[0u16; 4]; 4];
    let (top, bottom) = luma.split_at_mut(2);
    sad_quads_8x8_row(src, src_stride, rf, ref_stride, top);
    sad_quads_8x8_row(
        &src[8 * src_stride..],
        src_stride,
        &rf[8 * ref_stride..],
        ref_stride,
        bottom,
    );
    let planes = chroma.map(|(s, ss, r, rs)| {
        let mut out = [[0u16; 4]; 1];
        sad_quads_8x8_row(s, ss, r, rs, &mut out);
        out[0]
    });
    (luma, planes)
}

#[cfg(test)]
mod tests {
    use super::{ac_energy_8x8_tiles, hadamard_abs_sum, normalise_satd_8x8, sad, satd_tiled};

    #[test]
    fn sad_of_known_blocks() {
        let src = [10u8; 16];
        let rf = [7u8; 16];
        assert_eq!(sad::<4>(&src, 4, &rf, 4, 4), 3 * 16);
    }

    #[test]
    fn hadamard_of_a_constant_difference_is_its_dc() {
        // A constant difference d has a single non-zero coefficient N*N*d.
        let src = [9u8; 64];
        let rf = [4u8; 64];
        assert_eq!(hadamard_abs_sum::<8, 64>(&src, 8, &rf, 8), 64 * 5);
        assert_eq!(hadamard_abs_sum::<4, 16>(&src, 8, &rf, 8), 16 * 5);
    }

    #[test]
    fn hadamard_preserves_energy() {
        // Parseval for the unnormalised WHT: sum(c^2) = N*N * sum(d^2).
        let src: Vec<u8> = (0..16u8).map(|i| i.wrapping_mul(37)).collect();
        let rf = [100u8; 16];
        let d: Vec<i64> = src.iter().map(|&s| i64::from(s) - 100).collect();
        let energy: i64 = d.iter().map(|v| v * v).sum();
        // Recompute the coefficients directly via the 4x4 definition.
        let h = [[1, 1, 1, 1], [1, -1, 1, -1], [1, 1, -1, -1], [1, -1, -1, 1]];
        let mut coeff_energy = 0i64;
        let mut abs_sum = 0i64;
        for u in 0..4 {
            for v in 0..4 {
                let c: i64 = (0..4)
                    .flat_map(|y| (0..4).map(move |x| (y, x)))
                    .map(|(y, x)| h[u][y] * h[v][x] * d[y * 4 + x])
                    .sum();
                coeff_energy += c * c;
                abs_sum += c.abs();
            }
        }
        assert_eq!(coeff_energy, 16 * energy);
        assert_eq!(
            i64::from(hadamard_abs_sum::<4, 16>(&src, 4, &rf, 4)),
            abs_sum
        );
    }

    #[test]
    fn ac_energy_is_satd_minus_sad_against_zero() {
        // Two tiles side by side: a flat one (no AC energy) and a texture.
        let samples: Vec<u8> = (0..128usize)
            .map(|i| if i % 16 < 8 { 77 } else { (i * 53 % 251) as u8 })
            .collect();
        let zeros = [0u8; 128];
        let mut energies = [0u32; 2];
        ac_energy_8x8_tiles(&samples, 16, 16, 8, &mut energies);
        assert_eq!(energies[0], 0);
        let texture = &samples[8..];
        let satd = satd_tiled::<8>(texture, 16, &zeros, 16, 8, 8);
        let sum: u32 = (0..8)
            .flat_map(|y| &texture[y * 16..y * 16 + 8])
            .map(|&v| u32::from(v))
            .sum();
        assert_eq!(energies[1], satd - normalise_satd_8x8(sum));
    }
}
