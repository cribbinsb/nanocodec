//! NEON pixel kernels (`AArch64`, where Advanced SIMD is always present).
//!
//! SAD uses `vabd` with pairwise widening accumulation (`vpadal`) into one
//! 16-bit accumulator per 16-byte column, widened to 32 bits once per block
//! (overflow bound at [`sad_wide`]); widths 4 and 8 accumulate `vabal` into
//! one 16-bit accumulator and reduce once per block (Jetson: 8x8 9.0 → 7.7
//! ns, 8x32 34.1 → 26.1, four-candidate 8x8 42.0 → 29.9). SATD mirrors the AVX2
//! structure: vertical butterflies across row registers, then horizontal
//! stages on pairs of rows. Here pairwise add/sub is built from `uzp1`/`uzp2`
//! (even/odd lanes), which yields exactly the lane order of x86 `phaddw`.
//!
//! Kernel contract: see the `pixel` module docs. Every function carries
//! `#[target_feature(enable = "neon")]` (NEON is baseline on `AArch64`, but
//! intrinsics are only safe to call from functions that list it); then only
//! loads need `unsafe`.

use core::arch::aarch64::{
    int16x8_t, uint8x8_t, uint8x16_t, uint16x4_t, uint16x8_t, vabal_u8, vabdq_u8, vabsq_s16,
    vaddlvq_u16, vaddq_s16, vaddq_u16, vaddv_u16, vaddvq_u16, vaddvq_u32, vaddw_u8, vand_u16,
    vbslq_u32, vcle_u16, vcltq_u16, vcombine_s16, vcreate_u8, vcreate_u16, vdup_n_u16, vdupq_n_u8,
    vdupq_n_u16, vdupq_n_u32, vextq_u32, vget_low_s16, vget_low_u16, vgetq_lane_u32, vld1_u8,
    vld1q_u8, vld1q_u16, vld1q_u32, vmaxv_u16, vminq_u16, vmovl_high_s16, vmovl_s16, vpadalq_u8,
    vpadalq_u16, vpaddlq_u16, vpaddq_u16, vpmaxq_u16, vreinterpretq_s16_u16, vreinterpretq_u16_s16,
    vreinterpretq_u16_u32, vreinterpretq_u32_s32, vreinterpretq_u32_u16, vst1_u16, vst1q_u16,
    vst1q_u32, vsubl_u8, vsubq_s16, vuzp1q_s16, vuzp2q_s16, vzip1q_u32,
};

use super::{
    BlockPair, GRID_SMALL_BLOCKS, GridBest, GridCosts, MacroblockSad, PairwiseU16, PixelFns,
    ac_energy_8x8, normalise_satd_4x4, normalise_satd_8x8,
};
use core::arch::aarch64::{vabd_u8, vmaxq_u16, vmovl_u8, vpadal_u8, vpadd_u16};
use core::arch::aarch64::{
    vaddq_u8, vbslq_u16, vqtbx1q_u8, vreinterpretq_u8_u16, vst1q_u8, vzip1q_u16, vzip2q_u16,
};

/// The NEON kernel table. NEON is always available on `AArch64`.
pub(crate) fn pixel_fns() -> PixelFns {
    let mut functions = PixelFns {
        sad: [
            sad_w4,
            sad_w8,
            sad_wide::<16>,
            sad_wide::<32>,
            sad_wide::<64>,
        ],
        sad_x4: [
            sad_x4_narrow::<4>,
            sad_x4_narrow::<8>,
            sad_x4_wide::<16>,
            sad_x4_wide::<32>,
            sad_x4_wide::<64>,
        ],
        sad_quads_8x8_row,
        sad_8x8_row,
        sad_quad_max_8x8_row: [sad_quad_max_8x8_row::<false>, sad_quad_max_8x8_row::<true>],
        sad_4x4_macroblock,
        macroblock_sad: Some(macroblock_sad),
        sad_scan_16x16_even_rows,
        sad_scan_bounded: None,
        sad_grid_best_64x64: [sad_grid_best_64x64::<1>, sad_grid_best_64x64::<2>],
        sad_grid_best_x4: None,
        sad_quads_16x16,
        satd_4x4: satd_4x4_tiles,
        satd_8x8: satd_8x8_tiles::<false>,
        satd_8x8_quads: None,
        ac_energy_8x8: ac_energy_8x8_tiles,
        hadamard_8x8: hadamard_8x8_tiles,
        half_hadamard_row_peaks: super::hadamard_peaks::neon::row_peaks,
    };
    if std::arch::is_aarch64_feature_detected!("dotprod") {
        use super::neon_dotprod as dot;
        functions.sad_grid_best_x4 = Some([dot::sad_grid_best_x4::<1>, dot::sad_grid_best_x4::<2>]);
        functions.sad_scan_16x16_even_rows = dot::sad_scan_16x16_even_rows;
        functions.sad_scan_bounded = Some(dot::sad_scan_bounded);
        functions.sad_x4[2] = dot::sad_x4_wide::<16>;
        functions.sad_x4[3] = dot::sad_x4_wide::<32>;
        functions.sad_x4[4] = dot::sad_x4_wide::<64>;
        functions.sad_grid_best_64x64 =
            [dot::sad_grid_best_64x64::<1>, dot::sad_grid_best_64x64::<2>];
    }
    functions
}

/// Install the shared SVE2 SATD tile schedule.
#[cfg(target_os = "linux")]
pub(crate) fn install_sve2(table: &mut PixelFns) {
    table.satd_8x8 = satd_8x8_tiles::<true>;
}

// ---------------------------------------------------------------- loads ----

/// Two 4-byte rows packed into one 8-lane vector.
///
/// # Safety
///
/// Rows 0 and 1 (4 bytes each, `stride` apart) must be readable at `p`.
#[inline]
#[target_feature(enable = "neon")]
unsafe fn load_4x2(p: *const u8, stride: usize) -> uint8x8_t {
    // SAFETY: guaranteed by the caller; unaligned reads.
    let (lo, hi) = unsafe {
        (
            p.cast::<u32>().read_unaligned(),
            p.add(stride).cast::<u32>().read_unaligned(),
        )
    };
    vcreate_u8(u64::from(lo) | (u64::from(hi) << 32))
}

/// A `W`-wide row group for the narrow widths: two rows of 4, or one row of 8.
///
/// # Safety
///
/// The rows read must be in bounds (see `load_4x2` and `vld1_u8`).
#[inline]
#[target_feature(enable = "neon")]
unsafe fn load_narrow<const W: usize>(p: *const u8, stride: usize) -> uint8x8_t {
    // SAFETY: forwarded caller guarantee.
    unsafe {
        if W == 4 {
            load_4x2(p, stride)
        } else {
            vld1_u8(p)
        }
    }
}

const fn narrow_rows_per_load(width: usize) -> usize {
    if width == 4 { 2 } else { 1 }
}

// ------------------------------------------------------------------ SAD ----

#[target_feature(enable = "neon")]
unsafe fn sad_w4(src: &[u8], src_stride: usize, rf: &[u8], ref_stride: usize, h: usize) -> u32 {
    // SAFETY: forwarded kernel contract.
    unsafe { sad_narrow::<4>(src, src_stride, rf, ref_stride, h) }
}

#[target_feature(enable = "neon")]
unsafe fn sad_w8(src: &[u8], src_stride: usize, rf: &[u8], ref_stride: usize, h: usize) -> u32 {
    // SAFETY: forwarded kernel contract.
    unsafe { sad_narrow::<8>(src, src_stride, rf, ref_stride, h) }
}

/// SAD for widths 4 and 8 (one 8-lane vector per load).
///
/// `vabal_u8` (`uabal`) adds each load's eight absolute differences into
/// u16 lanes, one instruction per load, and the block reduces once with
/// `vaddlvq_u16`. Bound: a lane gains at most 255 per load and a block is
/// at most 64 loads (`MAX_BLOCK_HEIGHT`), 64 * 255 = 16320 < 65535.
#[target_feature(enable = "neon")]
unsafe fn sad_narrow<const W: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    h: usize,
) -> u32 {
    debug_assert!(h <= MAX_BLOCK_HEIGHT);
    let mut acc = vdupq_n_u16(0);
    for y in (0..h).step_by(narrow_rows_per_load(W)) {
        // SAFETY: the rows loaded are inside the block (kernel contract).
        let (a, b) = unsafe {
            (
                load_narrow::<W>(src.as_ptr().add(y * src_stride), src_stride),
                load_narrow::<W>(rf.as_ptr().add(y * ref_stride), ref_stride),
            )
        };
        acc = vabal_u8(acc, a, b);
    }
    vaddlvq_u16(acc)
}

/// Largest block height (kernel contract), used for the overflow bound below.
const MAX_BLOCK_HEIGHT: usize = 64;

/// Columns of 16 bytes in the widest (64-sample) block.
pub(super) const MAX_COLUMNS: usize = 4;

/// SAD for widths 16, 32 and 64.
///
/// Each 16-byte column keeps its own 16-bit accumulator, widened to 32 bits
/// once at the end of the block. Bound: `vpadalq_u8` adds at most
/// 2 * 255 = 510 to a lane per row, so after `MAX_BLOCK_HEIGHT` (64) rows a
/// lane holds at most 64 * 510 = 32640 < 65535.
///
/// Measured on the Orin (Cortex-A78AE): this is no faster than widening every
/// row (64x64: 191 ns either way). Both are load-throughput bound and scale
/// linearly with block area (32x32: 47 ns). The modest speed-up over scalar
/// at 64x64 (1.8x) is because the compiler auto-vectorises the scalar
/// reference well there, not because this kernel is slow. Kept because one
/// widening per block is the simpler invariant.
#[target_feature(enable = "neon")]
unsafe fn sad_wide<const W: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    h: usize,
) -> u32 {
    debug_assert!(h <= MAX_BLOCK_HEIGHT);
    let mut cols = [vdupq_n_u16(0); MAX_COLUMNS];
    for y in 0..h {
        for (c, col) in cols.iter_mut().enumerate().take(W / 16) {
            // SAFETY: bytes 16c..16c + 16 of row y are inside the block
            // (kernel contract).
            let (a, b) = unsafe {
                (
                    vld1q_u8(src.as_ptr().add(y * src_stride + 16 * c)),
                    vld1q_u8(rf.as_ptr().add(y * ref_stride + 16 * c)),
                )
            };
            *col = vpadalq_u8(*col, vabdq_u8(a, b));
        }
    }
    widen_and_sum(&cols[..W / 16])
}

/// Sum every lane of the 16-bit column accumulators.
#[inline]
#[target_feature(enable = "neon")]
fn widen_and_sum(cols: &[uint16x8_t]) -> u32 {
    let mut acc = vdupq_n_u32(0);
    for &col in cols {
        acc = vpadalq_u16(acc, col);
    }
    vaddvq_u32(acc)
}

/// Four-candidate SAD for widths 4 and 8; same accumulator scheme and
/// overflow bound as [`sad_narrow`].
#[target_feature(enable = "neon")]
unsafe fn sad_x4_narrow<const W: usize>(
    src: &[u8],
    src_stride: usize,
    refs: [&[u8]; 4],
    ref_stride: usize,
    h: usize,
) -> [u32; 4] {
    debug_assert!(h <= MAX_BLOCK_HEIGHT);
    let mut acc = [vdupq_n_u16(0); 4];
    for y in (0..h).step_by(narrow_rows_per_load(W)) {
        // SAFETY: the rows loaded are inside the block (kernel contract).
        let a = unsafe { load_narrow::<W>(src.as_ptr().add(y * src_stride), src_stride) };
        for (sum, rf) in acc.iter_mut().zip(refs) {
            // SAFETY: as above, for each candidate.
            let b = unsafe { load_narrow::<W>(rf.as_ptr().add(y * ref_stride), ref_stride) };
            *sum = vabal_u8(*sum, a, b);
        }
    }
    // Closures do not inherit target features, so no `map` here.
    [
        vaddlvq_u16(acc[0]),
        vaddlvq_u16(acc[1]),
        vaddlvq_u16(acc[2]),
        vaddlvq_u16(acc[3]),
    ]
}

/// Four-candidate SAD for widths 16, 32 and 64; same accumulator scheme and
/// overflow bound as [`sad_wide`].
#[target_feature(enable = "neon")]
unsafe fn sad_x4_wide<const W: usize>(
    src: &[u8],
    src_stride: usize,
    refs: [&[u8]; 4],
    ref_stride: usize,
    h: usize,
) -> [u32; 4] {
    debug_assert!(h <= MAX_BLOCK_HEIGHT);
    let mut cols = [[vdupq_n_u16(0); MAX_COLUMNS]; 4];
    for y in 0..h {
        for c in 0..W / 16 {
            // SAFETY: bytes 16c..16c + 16 of row y are inside the block.
            let a = unsafe { vld1q_u8(src.as_ptr().add(y * src_stride + 16 * c)) };
            for (cand, rf) in cols.iter_mut().zip(refs) {
                // SAFETY: as above, for each candidate.
                let b = unsafe { vld1q_u8(rf.as_ptr().add(y * ref_stride + 16 * c)) };
                cand[c] = vpadalq_u8(cand[c], vabdq_u8(a, b));
            }
        }
    }
    // Closures do not inherit target features, so no `map` here.
    [
        widen_and_sum(&cols[0][..W / 16]),
        widen_and_sum(&cols[1][..W / 16]),
        widen_and_sum(&cols[2][..W / 16]),
        widen_and_sum(&cols[3][..W / 16]),
    ]
}

/// [`sad_quads_8x8`] for each block along a row, two blocks per 16-byte
/// load.
#[target_feature(enable = "neon")]
unsafe fn sad_quads_8x8_row(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    out: &mut [[u16; 4]],
) {
    let pairs = out.len() / 2;
    for (p, pair) in out[..2 * pairs]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .enumerate()
    {
        // SAFETY: blocks 2p and 2p + 1 lie inside the row in both slices.
        let [a, b] =
            unsafe { sad_quads_8x8_pair(&src[16 * p..], src_stride, &rf[16 * p..], ref_stride) };
        *pair = [a, b];
    }
    if out.len() % 2 == 1 {
        let last = out.len() - 1;
        // SAFETY: the last block lies inside the row in both slices.
        out[last] =
            unsafe { sad_quads_8x8(&src[8 * last..], src_stride, &rf[8 * last..], ref_stride) };
    }
}

/// SADs of the 8x8 blocks along a row, four blocks per pair of 16-byte
/// loads: pair sums of each row's absolute differences put a block's row
/// in four u16 lanes (eight rows: at most 4080 a lane); two pairwise adds
/// leave one lane a block (at most 16320).
#[target_feature(enable = "neon")]
unsafe fn sad_8x8_row(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    out: &mut [u16],
) {
    let (groups, tail) = out.as_chunks_mut::<4>();
    for (g, sads) in groups.iter_mut().enumerate() {
        let column = 32 * g;
        let mut halves = [vdupq_n_u16(0); 2];
        for y in 0..8 {
            for (h, half) in halves.iter_mut().enumerate() {
                let at = column + 16 * h;
                // SAFETY: four adjacent 8x8 blocks cover 32 bytes of every
                // row in both slices (kernel contract).
                let (a, b) = unsafe {
                    (
                        vld1q_u8(src.as_ptr().add(at + y * src_stride)),
                        vld1q_u8(rf.as_ptr().add(at + y * ref_stride)),
                    )
                };
                *half = vpadalq_u8(*half, vabdq_u8(a, b));
            }
        }
        let pairs = vpaddq_u16(halves[0], halves[1]);
        let blocks = vpaddq_u16(pairs, pairs);
        // SAFETY: the four u16 SADs are 8 writable bytes.
        unsafe { vst1_u16(sads.as_mut_ptr(), vget_low_u16(blocks)) };
    }
    for (i, sad) in tail.iter_mut().enumerate() {
        let column = 32 * groups.len() + 8 * i;
        let mut lanes = vdupq_n_u16(0);
        for y in 0..8 {
            // SAFETY: block i of the tail covers 8 bytes of every row in
            // both slices (kernel contract).
            let (a, b) = unsafe {
                (
                    vld1_u8(src.as_ptr().add(column + y * src_stride)),
                    vld1_u8(rf.as_ptr().add(column + y * ref_stride)),
                )
            };
            lanes = vabal_u8(lanes, a, b);
        }
        *sad = vaddvq_u16(lanes);
    }
}

/// [`sad_8x8_row`] split at each block's 4x4 quadrants: the SADs, the
/// largest quadrant SAD of each block, and with `SUMS` each reference
/// block's sample sum. The row kernel's pair sums accumulate rows 0-3 and
/// 4-7 apart (four rows: at most 2040 a lane), so one pairwise add per
/// half gives every quadrant (at most 4080): no instruction a row more
/// than [`sad_8x8_row`], a few at the end.
#[target_feature(enable = "neon")]
unsafe fn sad_quad_max_8x8_row<const SUMS: bool>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    sads: &mut [u16],
    quad_max: &mut [u16],
    ref_sums: &mut [u16],
) {
    let (groups, tail) = sads.as_chunks_mut::<4>();
    let (max_groups, max_tail) = quad_max.as_chunks_mut::<4>();
    for (g, (sads, maxes)) in groups.iter_mut().zip(max_groups).enumerate() {
        let column = 32 * g;
        // [rows 0-3, rows 4-7] x [blocks 0-1, blocks 2-3].
        let mut halves = [[vdupq_n_u16(0); 2]; 2];
        let mut sum_halves = [vdupq_n_u16(0); 2];
        for y in 0..8 {
            for (h, sum_half) in sum_halves.iter_mut().enumerate() {
                let at = column + 16 * h;
                // SAFETY: four adjacent 8x8 blocks cover 32 bytes of every
                // row in both slices (kernel contract).
                let (a, b) = unsafe {
                    (
                        vld1q_u8(src.as_ptr().add(at + y * src_stride)),
                        vld1q_u8(rf.as_ptr().add(at + y * ref_stride)),
                    )
                };
                let half = &mut halves[y / 4][h];
                *half = vpadalq_u8(*half, vabdq_u8(a, b));
                if SUMS {
                    *sum_half = vpadalq_u8(*sum_half, b);
                }
            }
        }
        // Per half: [block 0 left, 0 right, 1 left, 1 right, 2 left, ...].
        let [top, bottom] = halves.map(|[low, high]| vpaddq_u16(low, high));
        let total = vaddq_u16(top, bottom);
        let max = vmaxq_u16(top, bottom);
        // SAFETY: the four u16 SADs and the four u16 maxima are 8 writable
        // bytes each.
        unsafe {
            vst1_u16(sads.as_mut_ptr(), vget_low_u16(vpaddq_u16(total, total)));
            vst1_u16(maxes.as_mut_ptr(), vget_low_u16(vpmaxq_u16(max, max)));
        }
        if SUMS {
            let pairs = vpaddq_u16(sum_halves[0], sum_halves[1]);
            let out = &mut ref_sums[4 * g..4 * g + 4];
            // SAFETY: `out` is four writable u16s.
            unsafe { vst1_u16(out.as_mut_ptr(), vget_low_u16(vpaddq_u16(pairs, pairs))) };
        }
    }
    for (i, (sad, max)) in tail.iter_mut().zip(max_tail).enumerate() {
        let block = groups.len() * 4 + i;
        let column = 8 * block;
        // [rows 0-3, rows 4-7]: pair sums of the block's eight columns.
        let mut halves = [vdup_n_u16(0); 2];
        let mut sum_lanes = vdupq_n_u16(0);
        for y in 0..8 {
            // SAFETY: block i of the tail covers 8 bytes of every row in
            // both slices (kernel contract).
            let (a, b) = unsafe {
                (
                    vld1_u8(src.as_ptr().add(column + y * src_stride)),
                    vld1_u8(rf.as_ptr().add(column + y * ref_stride)),
                )
            };
            halves[y / 4] = vpadal_u8(halves[y / 4], vabd_u8(a, b));
            if SUMS {
                sum_lanes = vaddw_u8(sum_lanes, b);
            }
        }
        // [top left, top right, bottom left, bottom right].
        let quads = vpadd_u16(halves[0], halves[1]);
        *sad = vaddv_u16(quads);
        *max = vmaxv_u16(quads);
        if SUMS {
            ref_sums[block] = vaddvq_u16(sum_lanes);
        }
    }
}

/// Quadrant SADs of two horizontally adjacent 8x8 blocks. Pair sums of a
/// 16-byte row's absolute differences put each 4-column quadrant in its own
/// two u16 lanes; rows 0..4 and 4..8 accumulate apart (at most 4 * 510).
///
/// # Safety
///
/// Kernel contract for a 16-sample-wide block.
#[target_feature(enable = "neon")]
unsafe fn sad_quads_8x8_pair(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
) -> [[u16; 4]; 2] {
    let mut halves = [vdupq_n_u16(0); 2];
    for y in 0..8 {
        // SAFETY: row y (16 bytes) is inside both blocks in both slices.
        let (a, b) = unsafe {
            (
                vld1q_u8(src.as_ptr().add(y * src_stride)),
                vld1q_u8(rf.as_ptr().add(y * ref_stride)),
            )
        };
        halves[y / 4] = vpadalq_u8(halves[y / 4], vabdq_u8(a, b));
    }
    // [block 0 top left/right, block 1 top left/right, then the bottoms],
    // u16 (a 4x4 SAD is at most 4080); as u32 pairs, zip the top and
    // bottom halves into block order.
    let sums = vreinterpretq_u32_u16(vpaddq_u16(halves[0], halves[1]));
    let ordered = vzip1q_u32(sums, vextq_u32::<2>(sums, sums));
    let mut quads = [[0u16; 4]; 2];
    // SAFETY: `quads` holds eight u16.
    unsafe { vst1q_u16(quads.as_mut_ptr().cast(), vreinterpretq_u16_u32(ordered)) };
    quads
}

/// Quadrant SADs of an 8x8 block. `vabal_u8` accumulates each column's
/// absolute differences into its own u16 lane (lanes 0..4: left quadrant,
/// 4..8: right), one accumulator per half of the block: at most 4 * 255 per
/// lane, no overflow.
#[target_feature(enable = "neon")]
pub(super) unsafe fn sad_quads_8x8(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
) -> [u16; 4] {
    // SAFETY: the wrapper forwards the validated 8x8 slices.
    let lanes = unsafe { chroma_sad_lanes(src, src_stride, rf, ref_stride) };
    let mut quads = [0u16; 4];
    // SAFETY: quads contains four writable u16s.
    unsafe { vst1_u16(quads.as_mut_ptr(), lanes) };
    quads
}

#[inline]
#[target_feature(enable = "neon")]
unsafe fn chroma_sad_lanes(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
) -> uint16x4_t {
    let mut halves = [vdupq_n_u16(0); 2];
    for y in 0..8 {
        // SAFETY: row y (8 bytes) is inside the 8x8 blocks.
        let (a, b) = unsafe {
            (
                vld1_u8(src.as_ptr().add(y * src_stride)),
                vld1_u8(rf.as_ptr().add(y * ref_stride)),
            )
        };
        halves[y / 4] = vabal_u8(halves[y / 4], a, b);
    }
    // Two pairwise adds: [top left, top right, bottom left, bottom right].
    let pairs = vpaddq_u16(halves[0], halves[1]);
    vget_low_u16(vpaddq_u16(pairs, pairs))
}

/// Quadrant SADs of a 16x16 block. `vpadalq_u8` of a 16-byte row's
/// absolute differences leaves the left 8 bytes' pair sums in u16 lanes 0..4
/// and the right 8 bytes' in lanes 4..8. Each half of the block (8 rows) gets
/// its own accumulator: at most 8 * 510 = 4080 per lane, no overflow.
#[target_feature(enable = "neon")]
unsafe fn sad_quads_16x16(src: &[u8], src_stride: usize, rf: &[u8], ref_stride: usize) -> [u32; 4] {
    let mut halves = [vdupq_n_u16(0); 2];
    for y in 0..16 {
        // SAFETY: row y (16 bytes) is inside the 16x16 blocks.
        let (a, b) = unsafe {
            (
                vld1q_u8(src.as_ptr().add(y * src_stride)),
                vld1q_u8(rf.as_ptr().add(y * ref_stride)),
            )
        };
        halves[y / 8] = vpadalq_u8(halves[y / 8], vabdq_u8(a, b));
    }
    quad_sums(halves)
}

/// [top-left, top-right, bottom-left, bottom-right] from two half-block
/// accumulators whose u16 lanes 0..4 hold the left quadrant's partial sums
/// and lanes 4..8 the right's.
#[inline]
#[target_feature(enable = "neon")]
fn quad_sums(halves: [uint16x8_t; 2]) -> [u32; 4] {
    // Lanes of the u32 view: [left, left, right, right] pair sums.
    let top = vpaddlq_u16(halves[0]);
    let bottom = vpaddlq_u16(halves[1]);
    [
        vgetq_lane_u32::<0>(top) + vgetq_lane_u32::<1>(top),
        vgetq_lane_u32::<2>(top) + vgetq_lane_u32::<3>(top),
        vgetq_lane_u32::<0>(bottom) + vgetq_lane_u32::<1>(bottom),
        vgetq_lane_u32::<2>(bottom) + vgetq_lane_u32::<3>(bottom),
    ]
}

/// SAD scan of a 16x16 block over rows 0, 2, ..., 14. The eight source rows
/// are loaded once; per position, `vpadalq_u8` accumulates pair sums (at
/// most 8 * 510 per lane, no overflow) and one widening add reduces them.
#[target_feature(enable = "neon")]
unsafe fn sad_scan_16x16_even_rows(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    out: &mut [u32],
) {
    let mut a = [vdupq_n_u8(0); 8];
    for (k, reg) in a.iter_mut().enumerate() {
        // SAFETY: row 2k (16 bytes) is inside the block.
        *reg = unsafe { vld1q_u8(src.as_ptr().add(2 * k * src_stride)) };
    }
    for (dx, sad) in out.iter_mut().enumerate() {
        let mut acc = vdupq_n_u16(0);
        for (k, &reg) in a.iter().enumerate() {
            // SAFETY: row 2k of the candidate at offset dx is inside the
            // reference (kernel contract: 16 + n - 1 columns).
            let b = unsafe { vld1q_u8(rf.as_ptr().add(2 * k * ref_stride + dx)) };
            acc = vpadalq_u8(acc, vabdq_u8(reg, b));
        }
        *sad = vaddlvq_u16(acc);
    }
}

/// The 8x8 SADs of a 64x64 block. Each 16-byte column of a row accumulates
/// pair sums with `vpadalq_u8`: u16 lanes 0..4 belong to the left 8x8 block,
/// 4..8 to the right one (at most 8 * 510 per lane over a block row). Three
/// pairwise adds then give the row's eight block SADs in order, still u16.
#[target_feature(enable = "neon")]
unsafe fn sad_grid_8x8_in_64x64<const STEP: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
) -> [u16; 64] {
    let mut grid = [0u16; 64];
    for (block_row, out) in grid.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let mut acc = [vdupq_n_u16(0); 4];
        for y in (8 * block_row..8 * block_row + 8).step_by(STEP) {
            for (c, sums) in acc.iter_mut().enumerate() {
                // SAFETY: bytes 16c..16c + 16 of row y are inside both 64x64
                // blocks (kernel contract).
                let (a, b) = unsafe {
                    (
                        vld1q_u8(src.as_ptr().add(y * src_stride + 16 * c)),
                        vld1q_u8(rf.as_ptr().add(y * ref_stride + 16 * c)),
                    )
                };
                *sums = vpadalq_u8(*sums, vabdq_u8(a, b));
            }
        }
        // Lanes: [L0 L0 R0 R0 L1 L1 R1 R1], [.. blocks 4..8 ..], then the
        // eight blocks.
        let blocks = vpaddq_u16(vpaddq_u16(acc[0], acc[1]), vpaddq_u16(acc[2], acc[3]));
        // SAFETY: `out` holds eight u16.
        unsafe { vst1q_u16(out.as_mut_ptr(), blocks) };
    }
    grid
}

/// [`sad_grid_8x8_in_64x64`] summed into every block size and folded into
/// `best`.
#[target_feature(enable = "neon")]
unsafe fn sad_grid_best_64x64<const STEP: usize>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    visible: &[u16; 64],
    best: &mut GridBest,
    tag: u32,
) {
    // SAFETY: the kernel contract covers both 64x64 blocks.
    let grid = unsafe { sad_grid_8x8_in_64x64::<STEP>(src, src_stride, rf, ref_stride) };
    keep_min(
        best,
        &super::grid_costs::<Pairs>(&grid, visible, STEP as u16),
        tag,
    );
}

/// [`PairwiseU16`] as one `addp`.
pub(super) struct Pairs;

impl PairwiseU16 for Pairs {
    #[allow(clippy::inline_always)] // must inline into the grid kernels
    #[inline(always)]
    fn pairwise(a: [u16; 8], b: [u16; 8]) -> [u16; 8] {
        let mut out = [0; 8];
        // SAFETY: NEON is always available on AArch64; each array holds
        // eight u16.
        unsafe {
            vst1q_u16(
                out.as_mut_ptr(),
                vpaddq_u16(vld1q_u16(a.as_ptr()), vld1q_u16(b.as_ptr())),
            );
        }
        out
    }
}

/// Keep-minimum over a grid update: the u16 SADs eight blocks per step
/// (`vminq_u16`), the tag taken from `tag` wherever the cost was lower
/// (the compare mask sign-extended to the u32 tags), then the five large
/// blocks.
#[target_feature(enable = "neon")]
pub(super) fn keep_min(best: &mut GridBest, cost: &GridCosts, tag: u32) {
    let fresh = vdupq_n_u32(tag);
    for i in (0..GRID_SMALL_BLOCKS).step_by(8) {
        // SAFETY: elements i..i + 8 are inside the 80-element SAD arrays
        // and the 85-element tag array.
        unsafe {
            let b = vld1q_u16(best.small.as_ptr().add(i));
            let c = vld1q_u16(cost.small.as_ptr().add(i));
            let lower = vreinterpretq_s16_u16(vcltq_u16(c, b));
            vst1q_u16(best.small.as_mut_ptr().add(i), vminq_u16(b, c));
            let masks = [
                vreinterpretq_u32_s32(vmovl_s16(vget_low_s16(lower))),
                vreinterpretq_u32_s32(vmovl_high_s16(lower)),
            ];
            for (half, mask) in masks.into_iter().enumerate() {
                let at = best.tag.as_mut_ptr().add(i + 4 * half);
                vst1q_u32(at, vbslq_u32(mask, fresh, vld1q_u32(at)));
            }
        }
    }
    super::scalar::keep_min_large(best, cost, tag);
}

/// Resolve four ordered candidates with u16 lane indices and a byte table
/// so the u32 tags only need to be loaded and stored once.
pub(super) struct GridTags {
    table: uint8x16_t,
    offsets: uint8x16_t,
}

impl GridTags {
    #[inline]
    #[target_feature(enable = "neon")]
    pub(super) fn new(tags: [u32; 4]) -> Self {
        const TAG_BYTES: [u8; 16] = [0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3];
        // SAFETY: both arrays occupy exactly 16 initialized bytes.
        unsafe {
            Self {
                table: vld1q_u8(tags.as_ptr().cast()),
                offsets: vld1q_u8(TAG_BYTES.as_ptr()),
            }
        }
    }

    /// # Safety
    /// The eight small costs and tags starting at `i` must be in bounds.
    #[inline]
    #[target_feature(enable = "neon")]
    pub(super) unsafe fn keep_row(&self, best: &mut GridBest, i: usize, costs: [uint16x8_t; 4]) {
        let tag_indices = [
            vdupq_n_u16(0x0000),
            vdupq_n_u16(0x0404),
            vdupq_n_u16(0x0808),
            vdupq_n_u16(0x0c0c),
        ];
        // SAFETY: the caller provides eight valid small costs and tags.
        unsafe {
            let small = best.small.as_mut_ptr().add(i);
            let mut values = vld1q_u16(small);
            // An out-of-range byte index keeps the existing tag in TBX.
            let mut winners = vdupq_n_u16(0x8080);
            for (candidate, index) in costs.into_iter().zip(tag_indices) {
                let lower = vcltq_u16(candidate, values);
                winners = vbslq_u16(lower, index, winners);
                values = vminq_u16(values, candidate);
            }
            vst1q_u16(small, values);
            let indices = [vzip1q_u16(winners, winners), vzip2q_u16(winners, winners)];
            for (half, index) in indices.into_iter().enumerate() {
                let tags = best.tag.as_mut_ptr().add(i + 4 * half).cast();
                let old = vld1q_u8(tags);
                let lookup = vaddq_u8(vreinterpretq_u8_u16(index), self.offsets);
                vst1q_u8(tags, vqtbx1q_u8(old, self.table, lookup));
            }
        }
    }
}

// ----------------------------------------------------------------- SATD ----

#[target_feature(enable = "neon")]
unsafe fn satd_4x4_tiles(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    w: usize,
    h: usize,
) -> u32 {
    let mut total = 0;
    for ty in (0..h).step_by(4) {
        for tx in (0..w).step_by(4) {
            // SAFETY: the 4x4 tile at (tx, ty) is inside the block.
            let sum = unsafe {
                hadamard_4x4_abs_sum(
                    src.as_ptr().add(ty * src_stride + tx),
                    src_stride,
                    rf.as_ptr().add(ty * ref_stride + tx),
                    ref_stride,
                )
            };
            total += normalise_satd_4x4(sum);
        }
    }
    total
}

#[target_feature(enable = "neon")]
unsafe fn satd_8x8_tiles<const SVE2: bool>(
    src: &[u8],
    src_stride: usize,
    rf: &[u8],
    ref_stride: usize,
    w: usize,
    h: usize,
) -> u32 {
    let mut total = 0;
    for ty in (0..h).step_by(8) {
        for tx in (0..w).step_by(8) {
            // SAFETY: the 8x8 tile at (tx, ty) is inside the block.
            let sum = unsafe {
                hadamard_8x8_abs_sum::<SVE2>(
                    src.as_ptr().add(ty * src_stride + tx),
                    src_stride,
                    rf.as_ptr().add(ty * ref_stride + tx),
                    ref_stride,
                )
            };
            total += normalise_satd_8x8(sum);
        }
    }
    total
}

/// Unnormalised Hadamard absolute sum of one 4x4 difference tile.
///
/// # Safety
///
/// Four rows of four bytes must be readable at `src` and `rf`.
#[inline]
#[target_feature(enable = "neon")]
unsafe fn hadamard_4x4_abs_sum(
    src: *const u8,
    src_stride: usize,
    rf: *const u8,
    ref_stride: usize,
) -> u32 {
    let mut d = [vreinterpretq_s16_u16(vdupq_n_u16(0)); 4];
    for (y, row) in d.iter_mut().enumerate() {
        // SAFETY: row y of the tile is readable (caller contract). Reading
        // 4 bytes and zero-extending keeps the upper lanes zero.
        let (a, b) = unsafe {
            (
                src.add(y * src_stride).cast::<u32>().read_unaligned(),
                rf.add(y * ref_stride).cast::<u32>().read_unaligned(),
            )
        };
        *row = vreinterpretq_s16_u16(vsubl_u8(vcreate_u8(u64::from(a)), vcreate_u8(u64::from(b))));
    }
    butterflies(&mut d, 1);
    butterflies(&mut d, 2);
    let a = vcombine_s16(vget_low_s16(d[0]), vget_low_s16(d[1]));
    let b = vcombine_s16(vget_low_s16(d[2]), vget_low_s16(d[3]));
    let (s1, d1) = pairwise_add_sub(a, b);
    // The last stage pairs adjacent lanes of `s1 | d1`.
    2 * vaddlvq_u16(last_stage_abs_max(s1, d1))
}

/// Unnormalised Hadamard absolute sum of one 8x8 difference tile.
///
/// # Safety
///
/// Eight rows of eight bytes must be readable at `src` and `rf`.
#[inline]
#[target_feature(enable = "neon")]
unsafe fn hadamard_8x8_abs_sum<const SVE2: bool>(
    src: *const u8,
    src_stride: usize,
    rf: *const u8,
    ref_stride: usize,
) -> u32 {
    let mut d = [vreinterpretq_s16_u16(vdupq_n_u16(0)); 8];
    for (y, row) in d.iter_mut().enumerate() {
        // SAFETY: row y of the tile is readable (caller contract).
        let (a, b) = unsafe {
            (
                vld1_u8(src.add(y * src_stride)),
                vld1_u8(rf.add(y * ref_stride)),
            )
        };
        *row = vreinterpretq_s16_u16(vsubl_u8(a, b));
    }
    #[cfg(target_os = "linux")]
    if SVE2 {
        // SAFETY: the table only enables this graph after SVE2 detection.
        return unsafe { hadamard_8x8_rows_abs_sum_sve2(d) };
    }
    hadamard_8x8_rows_abs_sum(d)
}

/// SVE2 row butterflies from SVT-AV1 v4.3.0 (BSD-2-Clause,
/// `Source/Lib/ASM_SVE2/hadamard_path_sve2.h`). The last vertical stage
/// uses the same absolute pair-maximum identity as the NEON graph.
///
/// # Safety
/// SVE2 must be available. The differences are of byte samples.
#[cfg(target_os = "linux")]
#[inline]
#[target_feature(enable = "neon")]
unsafe fn hadamard_8x8_rows_abs_sum_sve2(mut rows: [int16x8_t; 8]) -> u32 {
    use crate::simd::sve2::{hadamard_pairs, hadamard_pairs_ordered};
    use core::arch::aarch64::{vabdq_s16, vmaxq_s16};

    const INDEX: [u16; 8] = [0, 2, 4, 6, 1, 3, 5, 7];
    // SAFETY: INDEX is a full vector and the selector has checked SVE2.
    unsafe {
        let index = vld1q_u16(INDEX.as_ptr());
        for row in &mut rows {
            *row = hadamard_pairs(hadamard_pairs_ordered(
                hadamard_pairs_ordered(*row, index),
                index,
            ));
        }
    }
    butterflies(&mut rows, 1);
    let sum = |i| vabsq_s16(vaddq_s16(rows[i], rows[i + 2]));
    let diff = |i| vabdq_s16(rows[i], rows[i + 2]);
    let plus = vaddq_s16(vmaxq_s16(sum(0), sum(4)), vmaxq_s16(sum(1), sum(5)));
    let minus = vaddq_s16(vmaxq_s16(diff(0), diff(4)), vmaxq_s16(diff(1), diff(5)));
    // Four absolute pair maxima of at most 8160 each still fit one word.
    2 * vaddlvq_u16(vreinterpretq_u16_s16(vaddq_s16(plus, minus)))
}

/// AC energy of each 8x8 tile (`ac_energy_8x8`): the Hadamard graph of
/// [`hadamard_8x8_abs_sum`] on the widened samples, the DC from the sum of
/// the rows.
#[target_feature(enable = "neon")]
unsafe fn ac_energy_8x8_tiles(src: &[u8], stride: usize, w: usize, _h: usize, out: &mut [u32]) {
    let columns = w / 8;
    for (i, energy) in out.iter_mut().enumerate() {
        let tile = (i / columns) * 8 * stride + (i % columns) * 8;
        let mut d = [vreinterpretq_s16_u16(vdupq_n_u16(0)); 8];
        let mut dc = vdupq_n_u16(0);
        for (y, row) in d.iter_mut().enumerate() {
            // SAFETY: row y of the tile is inside the block.
            let samples = unsafe { vld1_u8(src.as_ptr().add(tile + y * stride)) };
            // Eight rows of at most 255 per lane: at most 2040.
            dc = vaddw_u8(dc, samples);
            *row = vreinterpretq_s16_u16(vmovl_u8(samples));
        }
        *energy = ac_energy_8x8(hadamard_8x8_rows_abs_sum(d), vaddlvq_u16(dc));
    }
}

/// Unnormalised Hadamard absolute sum of an 8x8 tile given as eight rows
/// of words (differences or samples, each within ±255).
#[inline]
#[target_feature(enable = "neon")]
pub(crate) fn hadamard_8x8_rows_abs_sum(mut d: [int16x8_t; 8]) -> u32 {
    butterflies(&mut d, 1);
    butterflies(&mut d, 2);
    butterflies(&mut d, 4);
    // Values stay below 8 * 8 * 255 = 16320, well inside i16. The four
    // last-stage vectors hold pair maxima of at most 8160 each, so their
    // sum (<= 32640) stays in u16 lanes and widens once per tile.
    let mut acc = vdupq_n_u16(0);
    for pair in d.as_chunks::<2>().0 {
        let (s1, d1) = pairwise_add_sub(pair[0], pair[1]);
        let (s2, d2) = pairwise_add_sub(s1, d1);
        acc = vaddq_u16(acc, last_stage_abs_max(s2, d2));
    }
    2 * vaddlvq_u16(acc)
}

/// Half the absolute sum of the last Hadamard stage over `a | b`, whose
/// butterflies pair adjacent lanes, as eight u16 lanes: `|x + y| + |x − y|
/// = 2 · max(|x|, |y|)`, so the stage, both absolute values and their sum
/// become one pairwise maximum of the inputs' absolute values (at most
/// 8160 before the last stage of an 8x8 tile). With the dot-product
/// variance energy, H.264 Fast −0.2% (crowd) / −0.7% (bodycam) Jetson
/// cycles. x86's last stage is `phaddw`, where this saves little.
#[inline]
#[target_feature(enable = "neon")]
fn last_stage_abs_max(a: int16x8_t, b: int16x8_t) -> uint16x8_t {
    vpmaxq_u16(
        vreinterpretq_u16_s16(vabsq_s16(a)),
        vreinterpretq_u16_s16(vabsq_s16(b)),
    )
}

/// One butterfly stage across row registers: rows `i` and `i + half`.
#[inline]
#[target_feature(enable = "neon")]
fn butterflies<const N: usize>(rows: &mut [int16x8_t; N], half: usize) {
    for start in (0..N).step_by(2 * half) {
        for i in start..start + half {
            let (a, b) = (rows[i], rows[i + half]);
            rows[i] = vaddq_s16(a, b);
            rows[i + half] = vsubq_s16(a, b);
        }
    }
}

/// Sums and differences of adjacent lanes of `a` then `b`; the same lane
/// order as x86 `phaddw` / `phsubw`.
#[inline]
#[target_feature(enable = "neon")]
fn pairwise_add_sub(a: int16x8_t, b: int16x8_t) -> (int16x8_t, int16x8_t) {
    let (even, odd) = (vuzp1q_s16(a, b), vuzp2q_s16(a, b));
    (vaddq_s16(even, odd), vsubq_s16(even, odd))
}

/// The 4x4 SADs of a 4:2:0 macroblock in one pass over the luma rows (the
/// H.264 zero-residual tests). Each band of four rows accumulates the pair
/// sums of its 16-byte rows' absolute differences in one u16 register
/// (lanes 2k, 2k + 1: 4x4 block k of the band); two bands' pairwise sum is
/// their eight 4x4 SADs, which the zip of [`sad_quads_8x8_pair`] puts in
/// quadrant order. Chroma blocks are [`sad_quads_8x8`]. Built from two
/// row-kernel calls instead, the compiler hoisted all 32 luma loads and
/// shuffled registers around the chroma work (Jetson H.264 +0.6% of the
/// encode in this kernel).
#[target_feature(enable = "neon")]
unsafe fn sad_4x4_macroblock(
    (src, src_stride, rf, ref_stride): super::BlockPair<'_>,
    [u, v]: [super::BlockPair<'_>; 2],
) -> ([[u16; 4]; 4], [[u16; 4]; 2]) {
    // SAFETY: the wrapper forwards the validated 16x16 slice pair.
    let lanes = unsafe { luma_sad_lanes((src, src_stride, rf, ref_stride)) };
    let mut luma = [[0u16; 4]; 4];
    for (lanes, pair) in lanes.into_iter().zip(luma.as_chunks_mut::<2>().0) {
        // SAFETY: pair is eight writable u16s.
        unsafe { vst1q_u16(pair.as_mut_ptr().cast(), lanes) };
    }
    // SAFETY: each chroma pair covers its 8x8 block (kernel contract).
    let chroma = unsafe {
        [
            sad_quads_8x8(u.0, u.1, u.2, u.3),
            sad_quads_8x8(v.0, v.1, v.2, v.3),
        ]
    };
    (luma, chroma)
}

#[inline]
#[target_feature(enable = "neon")]
unsafe fn luma_sad_lanes((src, src_stride, rf, ref_stride): BlockPair<'_>) -> [uint16x8_t; 2] {
    let mut bands = [vdupq_n_u16(0); 4];
    for (band, sums) in bands.iter_mut().enumerate() {
        for y in 4 * band..4 * band + 4 {
            // SAFETY: row y (16 bytes) lies inside both 16x16 blocks
            // (kernel contract).
            let (a, b) = unsafe {
                (
                    vld1q_u8(src.as_ptr().add(y * src_stride)),
                    vld1q_u8(rf.as_ptr().add(y * ref_stride)),
                )
            };
            *sums = vpadalq_u8(*sums, vabdq_u8(a, b));
        }
    }
    [0, 2].map(|band| {
        let sums = vreinterpretq_u32_u16(vpaddq_u16(bands[band], bands[band + 1]));
        vreinterpretq_u16_u32(vzip1q_u32(sums, vextq_u32::<2>(sums, sums)))
    })
}

#[target_feature(enable = "neon")]
unsafe fn macroblock_sad(
    luma: BlockPair<'_>,
    chroma: [BlockPair<'_>; 2],
    [luma_limit, ac_limit, dc_limit]: [u32; 3],
) -> MacroblockSad {
    // SAFETY: Dsp validated all three input pairs.
    let [top, bottom] = unsafe { luma_sad_lanes(luma) };
    let pair_max = vpmaxq_u16(top, bottom);
    let maxima = vget_low_u16(vpmaxq_u16(pair_max, pair_max));
    let passed = vcle_u16(maxima, vdup_n_u16(luma_limit.min(4080) as u16));
    let luma_quadrants = vaddv_u16(vand_u16(passed, vcreate_u16(0x0008_0004_0002_0001))) as u8;
    let luma_sad = vaddvq_u16(vaddq_u16(top, bottom));
    // SAFETY: both pairs cover the validated chroma planes.
    let chroma = chroma.map(|pair| unsafe { chroma_skip(pair, ac_limit, dc_limit) });
    MacroblockSad {
        luma_sad,
        luma_quadrants,
        chroma,
    }
}

/// Complete one plane before allocating registers for the other plane.
#[inline(never)]
#[target_feature(enable = "neon")]
unsafe fn chroma_skip((src, ss, pred, ps): BlockPair<'_>, ac_limit: u32, dc_limit: u32) -> bool {
    // SAFETY: the wrapper forwards one validated 8x8 plane.
    let sad = unsafe { chroma_sad_lanes(src, ss, pred, ps) };
    u32::from(vmaxv_u16(sad)) <= ac_limit && u32::from(vaddv_u16(sad)) <= dc_limit
}

/// The transform of each 8x8 tile (`hadamard_tile`), one tile per set of
/// eight vectors.
#[target_feature(enable = "neon")]
unsafe fn hadamard_8x8_tiles(
    src: &[u8],
    stride: usize,
    w: usize,
    _h: usize,
    out: &mut [super::HadamardTile8x8],
) {
    // SAFETY: the kernel contract holds and this function enables the ISA.
    unsafe {
        super::hadamard_tile::lanes::tiles_one_at_a_time::<crate::simd::neon::I16x8>(
            src, stride, w, out,
        );
    }
}
