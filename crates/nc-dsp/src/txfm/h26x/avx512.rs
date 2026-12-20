//! HEVC/VVC transforms on the shared drivers. Compact forward lines pair
//! signed-word values with independent multiply/adds; inverses retain sparse
//! butterflies. Staged 32-point rows use thirty-two word lanes; 16-point rows
//! retain their natural sixteen-word layout, followed by wide exact columns.

use super::generic::{self as g, Line};
use super::{CodecTxfmFns, HevcForwardMode, HevcForwardStaging};
use crate::simd::{
    I32Lanes,
    avx512::{I32x16, WordPairs16},
};
use core::arch::x86_64::{
    _mm_loadl_epi64, _mm_test_epi16_mask, _mm256_loadu_si256, _mm256_test_epi16_mask,
    _mm512_loadu_si512, _mm512_maskz_loadu_epi16, _mm512_test_epi16_mask,
};
use core::mem::MaybeUninit;

pub(crate) fn install(table: &mut CodecTxfmFns) {
    super::avx512_h264::install(table);
    table.nonzero_mask = nonzero_mask;
    table.hevc_forward[3..].copy_from_slice(&[forward16, forward32]);
    table.hevc_inverse[3..].copy_from_slice(&[inverse16, inverse32]);
    table.hevc_forward_bounded[2..].copy_from_slice(&[bounded16, bounded32]);
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
unsafe fn nonzero_mask(levels: &[i16]) -> u64 {
    let ptr = levels.as_ptr();
    match levels.len() {
        16 => {
            // SAFETY: slice covers 16 words; AVX-512BW/VL enabled.
            let v = unsafe { _mm256_loadu_si256(ptr.cast()) };
            u64::from(_mm256_test_epi16_mask(v, v))
        }
        64 => {
            // SAFETY: slice covers 64 words; AVX-512BW enabled.
            let (a, b) = unsafe {
                (
                    _mm512_loadu_si512(ptr.cast()),
                    _mm512_loadu_si512(ptr.add(32).cast()),
                )
            };
            u64::from(_mm512_test_epi16_mask(a, a))
                | (u64::from(_mm512_test_epi16_mask(b, b)) << 32)
        }
        32 => {
            // SAFETY: slice covers 32 words; AVX-512BW enabled.
            let v = unsafe { _mm512_loadu_si512(ptr.cast()) };
            u64::from(_mm512_test_epi16_mask(v, v))
        }
        4 => {
            // SAFETY: slice covers 4 words (8 bytes); AVX-512BW/VL enabled.
            let v = unsafe { _mm_loadl_epi64(ptr.cast()) };
            u64::from(_mm_test_epi16_mask(v, v) & 0xf)
        }
        _ => {
            let mut mask = 0u64;
            let (chunks, rem) = levels.as_chunks::<32>();
            for (i, chunk) in chunks.iter().enumerate() {
                // SAFETY: chunk covers 32 words; AVX-512BW enabled.
                let v = unsafe { _mm512_loadu_si512(chunk.as_ptr().cast()) };
                mask |= u64::from(_mm512_test_epi16_mask(v, v)) << (32 * i);
            }
            if !rem.is_empty() {
                let tail_mask = (1u32 << rem.len()) - 1;
                // SAFETY: masked load only reads rem.len() words.
                let v = unsafe { _mm512_maskz_loadu_epi16(tail_mask, rem.as_ptr().cast()) };
                mask |= u64::from(_mm512_test_epi16_mask(v, v)) << (32 * chunks.len());
            }
            mask
        }
    }
}

/// One compact matrix loop per size, rather than an unrolled copy per pass.
#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
#[inline(never)]
unsafe fn forward<const N: usize>(x: &[I32x16], y: &mut [I32x16], outputs: usize) {
    let zero = I32x16::splat(0).word_pairs(I32x16::splat(0));
    let mut pairs: [WordPairs16; 16] = [zero; 16];
    for (i, pair) in pairs[..N / 2].iter_mut().enumerate() {
        *pair = x[2 * i].word_pairs(x[2 * i + 1]);
    }
    for (k, out) in y[..outputs].iter_mut().enumerate() {
        let weights = &super::avx2_paired::FORWARD[k * 32 / N];
        let mut sum = I32x16::splat(0);
        for (pair, &weight) in pairs[..N / 2].iter().zip(weights) {
            // Zen 5: the dependent VNNI accumulator lost 8-10% here.
            sum = sum.add(pair.dot(weight));
        }
        *out = sum;
    }
}

macro_rules! sizes {
    ($($line:ident,$f:ident,$i:ident,$b:ident,$inv:ty,$n:literal,$log:literal,$fallback:ident);*)=>{$(
        struct $line;
        impl Line<I32x16> for $line {
            #[inline]
            fn apply(x:&[I32x16],y:&mut [I32x16]) {
                // SAFETY: private lane values only exist in this ISA's kernels.
                unsafe { forward::<$n>(x,y,$n); }
            }
            #[inline]
            fn apply_low(x:&[I32x16],y:&mut [I32x16]) {
                // SAFETY: as above, retaining only the requested outputs.
                unsafe { forward::<$n>(x,y,$n/2); }
            }
        }
        #[target_feature(enable="avx512f,avx512bw,avx512vl")]
        unsafe fn $f(src:&[i16],stride:usize,out:&mut [i16]) {
            // SAFETY: validated block and supported ISA from Dsp.
            unsafe { g::hevc_forward::<I32x16,$line,$n,$log>(src,stride,out); }
        }
        #[target_feature(enable="avx512f,avx512bw,avx512vl")]
        unsafe fn $i(coeffs:&[i16],out:&mut [i16]) {
            // SAFETY: validated block and supported ISA from Dsp.
            unsafe { g::hevc_inverse_bounded::<I32x16,$inv,$n>(coeffs,out); }
        }
        #[target_feature(enable="avx512f,avx512bw,avx512vl")]
        unsafe fn $b(src:&[i16],stride:usize,limit:u32,out:&mut [i16],mode:HevcForwardMode)->bool {
            // SAFETY: the retained 8-column prefix needs eight-lane stores.
            if $n==16 && mode.low_frequencies {
                // SAFETY: same validated block and AVX2 is available.
                return unsafe { super::avx2::$fallback(src,stride,limit,out,mode) };
            }
            // SAFETY: shared exact driver, same validated block contract.
            if mode.staging==HevcForwardStaging::Exact {
                // SAFETY: same validated block and lane count divides N.
                return unsafe { g::hevc_forward_bounded::<I32x16,$line,$n,$log>(src,stride,limit,out,mode) };
            }
            let mut scratch=[MaybeUninit::<i32>::uninit();$n*$n];
            // SAFETY: AVX2 is included in this ISA; rows initialize scratch.
            unsafe {
                if $n == 32 { crate::txfm::avx512_forward::hevc_rows32(src,stride,&mut scratch); }
                else { crate::txfm::avx2_forward::hevc_rows::<$n>(src,stride,&mut scratch); }
            }
            // SAFETY: the complete intermediate was written above.
            let rows=unsafe { g::written(&scratch,$n*$n) };
            // SAFETY: shared column driver, same validated block contract.
            unsafe { g::hevc_forward_columns::<I32x16,$line,$n,$log>(rows,limit,out,mode) }
        }
    )*};
}
sizes!(Fdct16,forward16,inverse16,bounded16,g::HevcIdct16,16,4,staged16_bounded;
       Fdct32,forward32,inverse32,bounded32,g::HevcIdct32,32,5,staged32_bounded);
