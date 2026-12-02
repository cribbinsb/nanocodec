//! The dependent-quantisation search's path shuffles on `AArch64` (`tbl`):
//! 16 bytes (four positions of the four paths) per shuffle; an index past
//! the table, as [`super::lanes::ZERO`], writes zero.
use core::arch::aarch64::{
    vadd_u8, vaddq_s64, vand_u8, vbslq_s64, vcgeq_s64, vcgtq_s64, vdup_n_u8, vdup_n_u32,
    vget_lane_u32, vget_low_s32, vgetq_lane_u64, vld1q_s32, vld1q_s64, vld1q_u8, vmin_u8,
    vmovl_high_s32, vmovl_s32, vqtbl1q_u8, vreinterpret_u8_u32, vreinterpret_u32_u8, vshr_n_u8,
    vst1q_s64, vst1q_u8, vsub_u8, vtrn1q_s64, vtrn2q_s64,
};

use super::lanes::{LANES, Permute};
use super::{VVC_DQ_GROUP, VvcDqBlock, VvcDqRates, VvcDqScratch};

/// Bytes of one per-position, per-path array.
const BYTES: usize = VVC_DQ_GROUP * LANES;

/// `tbl`.
struct Neon;

impl Permute for Neon {
    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute_all(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]) {
        // SAFETY: NEON is part of AArch64; every load and store is of 16
        // bytes inside the 64-byte arrays.
        unsafe {
            let select = vld1q_u8(select.as_ptr());
            for (chunk, from) in dst
                .as_chunks_mut::<16>()
                .0
                .iter_mut()
                .zip(source.as_chunks::<16>().0)
            {
                vst1q_u8(
                    chunk.as_mut_ptr(),
                    vqtbl1q_u8(vld1q_u8(from.as_ptr()), select),
                );
            }
        }
    }

    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute_lo(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]) {
        // SAFETY: NEON is part of AArch64; bytes 0..32 are in bounds.
        unsafe {
            let select = vld1q_u8(select.as_ptr());
            let p = source.as_ptr();
            let d = dst.as_mut_ptr();
            vst1q_u8(d, vqtbl1q_u8(vld1q_u8(p), select));
            vst1q_u8(d.add(16), vqtbl1q_u8(vld1q_u8(p.add(16)), select));
        }
    }

    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute_hi(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]) {
        // SAFETY: NEON is part of AArch64; bytes 32..64 are in bounds.
        unsafe {
            let select = vld1q_u8(select.as_ptr());
            let p = source.as_ptr();
            let d = dst.as_mut_ptr();
            vst1q_u8(d.add(32), vqtbl1q_u8(vld1q_u8(p.add(32)), select));
            vst1q_u8(d.add(48), vqtbl1q_u8(vld1q_u8(p.add(48)), select));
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
        // SAFETY: NEON is part of AArch64; all arrays have 4 elements.
        unsafe {
            let c01 = vld1q_s64(costs.as_ptr());
            let c23 = vld1q_s64(costs.as_ptr().add(2));
            let zb = vld1q_s32(zero_bits.as_ptr());
            let ob = vld1q_s32(one_bits.as_ptr());
            let z01 = vaddq_s64(c01, vmovl_s32(vget_low_s32(zb)));
            let z23 = vaddq_s64(c23, vmovl_high_s32(zb));
            let od0 = vld1q_s64([odd_dist[0], odd_dist[0]].as_ptr());
            let od1 = vld1q_s64([odd_dist[1], odd_dist[1]].as_ptr());
            let o01 = vaddq_s64(vaddq_s64(c01, od0), vmovl_s32(vget_low_s32(ob)));
            let o23 = vaddq_s64(vaddq_s64(c23, od1), vmovl_high_s32(ob));
            // Dest [0, 1]: zero = [z0, z2], one = [o1, o3], take_one = zero > one.
            let zp01 = vtrn1q_s64(z01, z23);
            let op01 = vtrn2q_s64(o01, o23);
            let t01 = vcgtq_s64(zp01, op01);
            let b01 = vbslq_s64(t01, op01, zp01);
            // Dest [2, 3]: zero = [z1, z3], one = [o0, o2], take_one = zero >= one.
            let zp23 = vtrn2q_s64(z01, z23);
            let op23 = vtrn1q_s64(o01, o23);
            let t23 = vcgeq_s64(zp23, op23);
            let b23 = vbslq_s64(t23, op23, zp23);
            let mut best = [0i64; LANES];
            vst1q_s64(best.as_mut_ptr(), b01);
            vst1q_s64(best.as_mut_ptr().add(2), b23);
            let mask = ((vgetq_lane_u64(t01, 0) & 1) as u8)
                | (((vgetq_lane_u64(t01, 1) & 1) as u8) << 1)
                | (((vgetq_lane_u64(t23, 0) & 1) as u8) << 2)
                | (((vgetq_lane_u64(t23, 1) & 1) as u8) << 3);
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
        // SAFETY: NEON is part of AArch64; all arrays have 4 elements.
        unsafe {
            let c01 = vld1q_s64(costs.as_ptr());
            let c23 = vld1q_s64(costs.as_ptr().add(2));
            let zb = vld1q_s32(zero_bits.as_ptr());
            let eb = vld1q_s32(even_bits.as_ptr());
            let ob = vld1q_s32(odd_bits.as_ptr());
            let z01 = vaddq_s64(c01, vmovl_s32(vget_low_s32(zb)));
            let z23 = vaddq_s64(c23, vmovl_high_s32(zb));
            let ed0 = vld1q_s64([even_dist[0], even_dist[0]].as_ptr());
            let ed1 = vld1q_s64([even_dist[1], even_dist[1]].as_ptr());
            let e01 = vaddq_s64(vaddq_s64(c01, ed0), vmovl_s32(vget_low_s32(eb)));
            let e23 = vaddq_s64(vaddq_s64(c23, ed1), vmovl_high_s32(eb));
            let te01 = vcgtq_s64(z01, e01);
            let te23 = vcgtq_s64(z23, e23);
            let ze01 = vbslq_s64(te01, e01, z01);
            let ze23 = vbslq_s64(te23, e23, z23);
            let od0 = vld1q_s64([odd_dist[0], odd_dist[0]].as_ptr());
            let od1 = vld1q_s64([odd_dist[1], odd_dist[1]].as_ptr());
            let o01 = vaddq_s64(vaddq_s64(c01, od0), vmovl_s32(vget_low_s32(ob)));
            let o23 = vaddq_s64(vaddq_s64(c23, od1), vmovl_high_s32(ob));
            let zep01 = vtrn1q_s64(ze01, ze23);
            let op01 = vtrn2q_s64(o01, o23);
            let to01 = vcgtq_s64(zep01, op01);
            let b01 = vbslq_s64(to01, op01, zep01);
            let zep23 = vtrn2q_s64(ze01, ze23);
            let op23 = vtrn1q_s64(o01, o23);
            let to23 = vcgeq_s64(zep23, op23);
            let b23 = vbslq_s64(to23, op23, zep23);
            let mut best = [0i64; LANES];
            vst1q_s64(best.as_mut_ptr(), b01);
            vst1q_s64(best.as_mut_ptr().add(2), b23);
            let even_mask = ((vgetq_lane_u64(te01, 0) & 1) as u8)
                | (((vgetq_lane_u64(te01, 1) & 1) as u8) << 1)
                | (((vgetq_lane_u64(te23, 0) & 1) as u8) << 2)
                | (((vgetq_lane_u64(te23, 1) & 1) as u8) << 3);
            let odd_mask = ((vgetq_lane_u64(to01, 0) & 1) as u8)
                | (((vgetq_lane_u64(to01, 1) & 1) as u8) << 1)
                | (((vgetq_lane_u64(to23, 0) & 1) as u8) << 2)
                | (((vgetq_lane_u64(to23, 1) & 1) as u8) << 3);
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
        // SAFETY: NEON is part of AArch64; operates on 4 bytes in a 64-bit D register.
        unsafe {
            let t = vreinterpret_u8_u32(vdup_n_u32(u32::from_ne_bytes(templates)));
            let fp = vand_u8(t, vdup_n_u8(31));
            let cnt = vshr_n_u8::<5>(t);
            let sig_inc = vmin_u8(vshr_n_u8::<1>(vadd_u8(fp, vdup_n_u8(1))), vdup_n_u8(3));
            let lvl_inc = vmin_u8(vsub_u8(fp, cnt), vdup_n_u8(4));
            let sig = vadd_u8(sig_inc, vdup_n_u8(sig_off));
            let lvl = vadd_u8(lvl_inc, vdup_n_u8(lvl_off));
            (
                vget_lane_u32::<0>(vreinterpret_u32_u8(sig)).to_ne_bytes(),
                vget_lane_u32::<0>(vreinterpret_u32_u8(lvl)).to_ne_bytes(),
            )
        }
    }
}

/// The NEON search.
///
/// # Safety
///
/// NEON must be available (it is on every `AArch64` target we build).
#[target_feature(enable = "neon")]
pub(super) unsafe fn search(
    block: &VvcDqBlock<'_>,
    rates: &VvcDqRates,
    scratch: &mut VvcDqScratch,
    levels: &mut [u16],
) -> Option<i64> {
    super::lanes::search::<Neon>(block, rates, scratch, levels)
}
