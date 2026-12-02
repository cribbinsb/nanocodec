//! The dependent-quantisation search's path shuffles in WebAssembly SIMD
//! (`i8x16.swizzle`): 16 bytes (four positions of the four paths) per
//! shuffle; an index past 15, as [`super::lanes::ZERO`], writes zero.
use core::arch::wasm32::{
    i64x2_add, i64x2_bitmask, i64x2_extend_high_i32x4, i64x2_extend_low_i32x4, i64x2_ge, i64x2_gt,
    i64x2_shuffle, i64x2_splat, u8x16_add, u8x16_min, u8x16_shr, u8x16_splat, u8x16_sub,
    u8x16_swizzle, u32x4_extract_lane, u32x4_splat, v128_and, v128_bitselect, v128_load,
    v128_store,
};

use super::lanes::{LANES, Permute};
use super::{VVC_DQ_GROUP, VvcDqBlock, VvcDqRates, VvcDqScratch};

/// Bytes of one per-position, per-path array.
const BYTES: usize = VVC_DQ_GROUP * LANES;

/// `i8x16.swizzle`.
struct Simd128;

impl Permute for Simd128 {
    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute_all(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]) {
        // SAFETY: SIMD128 is enabled for this build; every load and store
        // is of 16 bytes inside the 64-byte arrays.
        unsafe {
            let select = v128_load(select.as_ptr().cast());
            for (chunk, from) in dst
                .as_chunks_mut::<16>()
                .0
                .iter_mut()
                .zip(source.as_chunks::<16>().0)
            {
                let bytes = v128_load(from.as_ptr().cast());
                v128_store(chunk.as_mut_ptr().cast(), u8x16_swizzle(bytes, select));
            }
        }
    }

    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute_lo(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]) {
        // SAFETY: SIMD128 is enabled; bytes 0..32 are in bounds.
        unsafe {
            let select = v128_load(select.as_ptr().cast());
            let p = source.as_ptr();
            let d = dst.as_mut_ptr();
            v128_store(
                d.cast(),
                u8x16_swizzle(v128_load(p.cast()), select),
            );
            v128_store(
                d.add(16).cast(),
                u8x16_swizzle(v128_load(p.add(16).cast()), select),
            );
        }
    }

    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute_hi(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]) {
        // SAFETY: SIMD128 is enabled; bytes 32..64 are in bounds.
        unsafe {
            let select = v128_load(select.as_ptr().cast());
            let p = source.as_ptr();
            let d = dst.as_mut_ptr();
            v128_store(
                d.add(32).cast(),
                u8x16_swizzle(v128_load(p.add(32).cast()), select),
            );
            v128_store(
                d.add(48).cast(),
                u8x16_swizzle(v128_load(p.add(48).cast()), select),
            );
        }
    }

    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn near_zero_step(
        costs: &[i64; LANES],
        zero_bits: [i32; LANES],
        one_bits: [i32; LANES],
        odd_dist: [i64; 2],
        start_cost: i64,
    ) -> ([i64; LANES], u8, bool) {
        // SAFETY: SIMD128 is enabled for this build; all arrays have 4 elements.
        unsafe {
            let c01 = v128_load(costs.as_ptr().cast());
            let c23 = v128_load(costs.as_ptr().add(2).cast());
            let zb = v128_load(zero_bits.as_ptr().cast());
            let ob = v128_load(one_bits.as_ptr().cast());
            let z01 = i64x2_add(c01, i64x2_extend_low_i32x4(zb));
            let z23 = i64x2_add(c23, i64x2_extend_high_i32x4(zb));
            let o01 = i64x2_add(
                i64x2_add(c01, i64x2_splat(odd_dist[0])),
                i64x2_extend_low_i32x4(ob),
            );
            let o23 = i64x2_add(
                i64x2_add(c23, i64x2_splat(odd_dist[1])),
                i64x2_extend_high_i32x4(ob),
            );
            let zp01 = i64x2_shuffle::<0, 2>(z01, z23);
            let op01 = i64x2_shuffle::<1, 3>(o01, o23);
            let t01 = i64x2_gt(zp01, op01);
            let b01 = v128_bitselect(op01, zp01, t01);
            let zp23 = i64x2_shuffle::<1, 3>(z01, z23);
            let op23 = i64x2_shuffle::<0, 2>(o01, o23);
            let t23 = i64x2_ge(zp23, op23);
            let b23 = v128_bitselect(op23, zp23, t23);
            let mut best = [0i64; LANES];
            v128_store(best.as_mut_ptr().cast(), b01);
            v128_store(best.as_mut_ptr().add(2).cast(), b23);
            let mask = i64x2_bitmask(t01) | (i64x2_bitmask(t23) << 2);
            let all_zero_valid = mask == 0
                && start_cost >= best[2]
                && best.iter().all(|&c| c < super::Decision::NONE.cost);
            (best, mask, all_zero_valid)
        }
    }

    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn regular_step(
        costs: &[i64; LANES],
        zero_bits: [i32; LANES],
        even_bits: [i32; LANES],
        odd_bits: [i32; LANES],
        even_dist: [i64; 2],
        odd_dist: [i64; 2],
    ) -> ([i64; LANES], u8, u8) {
        // SAFETY: SIMD128 is enabled for this build; all arrays have 4 elements.
        unsafe {
            let c01 = v128_load(costs.as_ptr().cast());
            let c23 = v128_load(costs.as_ptr().add(2).cast());
            let zb = v128_load(zero_bits.as_ptr().cast());
            let eb = v128_load(even_bits.as_ptr().cast());
            let ob = v128_load(odd_bits.as_ptr().cast());
            let z01 = i64x2_add(c01, i64x2_extend_low_i32x4(zb));
            let z23 = i64x2_add(c23, i64x2_extend_high_i32x4(zb));
            let e01 = i64x2_add(
                i64x2_add(c01, i64x2_splat(even_dist[0])),
                i64x2_extend_low_i32x4(eb),
            );
            let e23 = i64x2_add(
                i64x2_add(c23, i64x2_splat(even_dist[1])),
                i64x2_extend_high_i32x4(eb),
            );
            let te01 = i64x2_gt(z01, e01);
            let te23 = i64x2_gt(z23, e23);
            let ze01 = v128_bitselect(e01, z01, te01);
            let ze23 = v128_bitselect(e23, z23, te23);
            let o01 = i64x2_add(
                i64x2_add(c01, i64x2_splat(odd_dist[0])),
                i64x2_extend_low_i32x4(ob),
            );
            let o23 = i64x2_add(
                i64x2_add(c23, i64x2_splat(odd_dist[1])),
                i64x2_extend_high_i32x4(ob),
            );
            let zep01 = i64x2_shuffle::<0, 2>(ze01, ze23);
            let op01 = i64x2_shuffle::<1, 3>(o01, o23);
            let to01 = i64x2_gt(zep01, op01);
            let b01 = v128_bitselect(op01, zep01, to01);
            let zep23 = i64x2_shuffle::<1, 3>(ze01, ze23);
            let op23 = i64x2_shuffle::<0, 2>(o01, o23);
            let to23 = i64x2_ge(zep23, op23);
            let b23 = v128_bitselect(op23, zep23, to23);
            let mut best = [0i64; LANES];
            v128_store(best.as_mut_ptr().cast(), b01);
            v128_store(best.as_mut_ptr().add(2).cast(), b23);
            let even_mask = i64x2_bitmask(te01) | (i64x2_bitmask(te23) << 2);
            let odd_mask = i64x2_bitmask(to01) | (i64x2_bitmask(to23) << 2);
            (best, even_mask, odd_mask)
        }
    }

    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn f64_to_i64_in_range(x: f64) -> i64 {
        // SAFETY: caller verified `x` is finite and strictly within `i64` range.
        unsafe { x.to_int_unchecked() }
    }

    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn next_ctx_4(templates: [u8; LANES], sig_off: u8, lvl_off: u8) -> ([u8; LANES], [u8; LANES]) {
        let t = u32x4_splat(u32::from_ne_bytes(templates));
        let fp = v128_and(t, u8x16_splat(31));
        let cnt = u8x16_shr(t, 5);
        let sig_inc = u8x16_min(u8x16_shr(u8x16_add(fp, u8x16_splat(1)), 1), u8x16_splat(3));
        let lvl_inc = u8x16_min(u8x16_sub(fp, cnt), u8x16_splat(4));
        let sig = u8x16_add(sig_inc, u8x16_splat(sig_off));
        let lvl = u8x16_add(lvl_inc, u8x16_splat(lvl_off));
        (
            u32x4_extract_lane::<0>(sig).to_ne_bytes(),
            u32x4_extract_lane::<0>(lvl).to_ne_bytes(),
        )
    }
}

/// The SIMD128 search.
pub(super) fn search(
    block: &VvcDqBlock<'_>,
    rates: &VvcDqRates,
    scratch: &mut VvcDqScratch,
    levels: &mut [u16],
) -> Option<i64> {
    super::lanes::search::<Simd128>(block, rates, scratch, levels)
}
