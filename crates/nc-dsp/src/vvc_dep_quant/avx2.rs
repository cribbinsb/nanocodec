//! AVX2 shuffles eight positions of four paths at a time. Both halves of
//! each YMM register use the same four-position selection mask.
use core::arch::x86_64::{
    _mm_add_epi8, _mm_and_si128, _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_cvtsi128_si64,
    _mm_loadu_si128, _mm_min_epu8, _mm_set1_epi8, _mm_srli_epi16, _mm_sub_epi8, _mm256_add_epi64,
    _mm256_blendv_epi8, _mm256_broadcastsi128_si256, _mm256_castsi256_pd, _mm256_cmpgt_epi64,
    _mm256_cvtepi32_epi64, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_movemask_pd,
    _mm256_permute4x64_epi64, _mm256_set1_epi64x, _mm256_setr_epi64x, _mm256_shuffle_epi8,
    _mm256_storeu_si256,
};

use super::lanes::{LANES, Permute};
use super::{VVC_DQ_GROUP, VvcDqBlock, VvcDqRates, VvcDqScratch};

/// Bytes of one per-position, per-path array.
const BYTES: usize = VVC_DQ_GROUP * LANES;

/// `pshufb`.
struct Avx2;

impl Permute for Avx2 {
    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute_all(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]) {
        // SAFETY: the kernel below runs with AVX2 enabled (its caller
        // checked the CPU); the mask has 16 bytes and the data chunks have 32.
        unsafe {
            let mask = _mm256_broadcastsi128_si256(_mm_loadu_si128(select.as_ptr().cast()));
            let p = source.as_ptr();
            let d = dst.as_mut_ptr();
            let b0 = _mm256_loadu_si256(p.cast());
            let b1 = _mm256_loadu_si256(p.add(32).cast());
            _mm256_storeu_si256(d.cast(), _mm256_shuffle_epi8(b0, mask));
            _mm256_storeu_si256(d.add(32).cast(), _mm256_shuffle_epi8(b1, mask));
        }
    }

    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute_lo(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]) {
        // SAFETY: AVX2 enabled; both slices are 64 bytes so the low 32 bytes are in bounds.
        unsafe {
            let mask = _mm256_broadcastsi128_si256(_mm_loadu_si128(select.as_ptr().cast()));
            let b0 = _mm256_loadu_si256(source.as_ptr().cast());
            _mm256_storeu_si256(dst.as_mut_ptr().cast(), _mm256_shuffle_epi8(b0, mask));
        }
    }

    #[allow(
        clippy::inline_always,
        reason = "inlined into its ISA's search, where its intrinsics are enabled"
    )]
    #[inline(always)]
    fn permute_hi(dst: &mut [u8; BYTES], source: &[u8; BYTES], select: &[u8; 16]) {
        // SAFETY: AVX2 enabled; both slices are 64 bytes so bytes 32..64 are in bounds.
        unsafe {
            let mask = _mm256_broadcastsi128_si256(_mm_loadu_si128(select.as_ptr().cast()));
            let b1 = _mm256_loadu_si256(source.as_ptr().add(32).cast());
            _mm256_storeu_si256(
                dst.as_mut_ptr().add(32).cast(),
                _mm256_shuffle_epi8(b1, mask),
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
        // SAFETY: AVX2 enabled; all slices have 4 elements (16 or 32 bytes).
        unsafe {
            let c = _mm256_loadu_si256(costs.as_ptr().cast());
            let zb = _mm256_cvtepi32_epi64(_mm_loadu_si128(zero_bits.as_ptr().cast()));
            let ob = _mm256_cvtepi32_epi64(_mm_loadu_si128(one_bits.as_ptr().cast()));
            let od = _mm256_setr_epi64x(odd_dist[0], odd_dist[0], odd_dist[1], odd_dist[1]);
            let zero_v = _mm256_add_epi64(c, zb);
            let one_v = _mm256_add_epi64(_mm256_add_epi64(c, od), ob);
            let zero_p = _mm256_permute4x64_epi64(zero_v, 0xD8);
            let one_p = _mm256_permute4x64_epi64(one_v, 0x8D);
            let zero_adj = _mm256_add_epi64(zero_p, _mm256_setr_epi64x(0, 0, 1, 1));
            let take_one = _mm256_cmpgt_epi64(zero_adj, one_p);
            let best_v = _mm256_blendv_epi8(zero_p, one_p, take_one);
            let mut best = [0i64; LANES];
            _mm256_storeu_si256(best.as_mut_ptr().cast(), best_v);
            let mask = _mm256_movemask_pd(_mm256_castsi256_pd(take_one)) as u8;
            let best2 = _mm_cvtsi128_si64(_mm256_extracti128_si256(best_v, 1));
            let none_v = _mm256_set1_epi64x(super::Decision::NONE.cost);
            let valid = _mm256_movemask_pd(_mm256_castsi256_pd(_mm256_cmpgt_epi64(none_v, best_v)));
            let all_zero_valid = mask == 0 && start_cost >= best2 && valid == 0x0f;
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
        // SAFETY: AVX2 enabled; all arrays have 4 elements (16 or 32 bytes).
        unsafe {
            let c = _mm256_loadu_si256(costs.as_ptr().cast());
            let zb = _mm256_cvtepi32_epi64(_mm_loadu_si128(zero_bits.as_ptr().cast()));
            let eb = _mm256_cvtepi32_epi64(_mm_loadu_si128(even_bits.as_ptr().cast()));
            let ob = _mm256_cvtepi32_epi64(_mm_loadu_si128(odd_bits.as_ptr().cast()));
            let ed = _mm256_setr_epi64x(even_dist[0], even_dist[0], even_dist[1], even_dist[1]);
            let od = _mm256_setr_epi64x(odd_dist[0], odd_dist[0], odd_dist[1], odd_dist[1]);
            let zero_v = _mm256_add_epi64(c, zb);
            let even_v = _mm256_add_epi64(_mm256_add_epi64(c, ed), eb);
            let odd_v = _mm256_add_epi64(_mm256_add_epi64(c, od), ob);
            let take_even = _mm256_cmpgt_epi64(zero_v, even_v);
            let ze_v = _mm256_blendv_epi8(zero_v, even_v, take_even);
            let ze_p = _mm256_permute4x64_epi64(ze_v, 0xD8);
            let odd_p = _mm256_permute4x64_epi64(odd_v, 0x8D);
            let ze_adj = _mm256_add_epi64(ze_p, _mm256_setr_epi64x(0, 0, 1, 1));
            let take_odd = _mm256_cmpgt_epi64(ze_adj, odd_p);
            let best_v = _mm256_blendv_epi8(ze_p, odd_p, take_odd);
            let mut best = [0i64; LANES];
            _mm256_storeu_si256(best.as_mut_ptr().cast(), best_v);
            let even_mask = _mm256_movemask_pd(_mm256_castsi256_pd(take_even)) as u8;
            let odd_mask = _mm256_movemask_pd(_mm256_castsi256_pd(take_odd)) as u8;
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
        // SAFETY: AVX2 enabled (implies SSE2); operates on 4 bytes in an XMM register.
        unsafe {
            let t = _mm_cvtsi32_si128(i32::from_ne_bytes(templates));
            let fp = _mm_and_si128(t, _mm_set1_epi8(31));
            let cnt = _mm_and_si128(_mm_srli_epi16(t, 5), _mm_set1_epi8(7));
            let fp_plus1_half = _mm_and_si128(
                _mm_srli_epi16(_mm_add_epi8(fp, _mm_set1_epi8(1)), 1),
                _mm_set1_epi8(15),
            );
            let sig_inc = _mm_min_epu8(fp_plus1_half, _mm_set1_epi8(3));
            let lvl_inc = _mm_min_epu8(_mm_sub_epi8(fp, cnt), _mm_set1_epi8(4));
            let sig = _mm_add_epi8(sig_inc, _mm_set1_epi8(sig_off as i8));
            let lvl = _mm_add_epi8(lvl_inc, _mm_set1_epi8(lvl_off as i8));
            (
                _mm_cvtsi128_si32(sig).to_ne_bytes(),
                _mm_cvtsi128_si32(lvl).to_ne_bytes(),
            )
        }
    }
}

/// The AVX2 search.
///
/// # Safety
///
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn search(
    block: &VvcDqBlock<'_>,
    rates: &VvcDqRates,
    scratch: &mut VvcDqScratch,
    levels: &mut [u16],
) -> Option<i64> {
    super::lanes::search::<Avx2>(block, rates, scratch, levels)
}
