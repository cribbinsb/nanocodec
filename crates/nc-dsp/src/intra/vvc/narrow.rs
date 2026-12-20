//! Narrowing the `i32` reference samples into the predictors' `u8` / `u16`
//! buffers. Every value is a sample of the stream's depth (checked before
//! dispatch: `check_square`, `references_fit`), so the plain `as` cast and a
//! saturating narrow agree.
//!
//! SIMD128 narrows with explicit saturating narrows instead of the cast
//! loops, which LLVM vectorises into a byte shuffle whose second operand is
//! itself a one-source shuffle (`i8x16.shuffle` of `i8x16.shuffle(x, zero)`):
//! `JavaScriptCore`'s optimizing WebAssembly tier (OMG, `WebKit` 26.4) composes
//! that pair wrongly and zeroes the lanes taken from the inner shuffle
//! (reduced to a four-instruction module in docs/handoff/browser-demo.md).
//! `WebKit` decoded 195 of the 222 VVC conformance streams wrong through it.
//! The other ISAs keep the cast loops.

#![allow(unsafe_code, clippy::inline_always)]

/// `dst[i] = src[i] as u8` for each `i` of the shorter slice; every `src`
/// value fits in a byte.
#[inline(always)]
pub(super) fn to_u8(src: &[i32], dst: &mut [u8]) {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    let (src, dst) = simd128::to_u8_blocks(src, dst);
    for (narrow, &wide) in dst.iter_mut().zip(src) {
        *narrow = wide as u8;
    }
}

/// `dst[i] = src[i] as u16` for each `i` of the shorter slice; every `src`
/// value fits in 16 bits unsigned.
#[inline(always)]
pub(super) fn to_u16(src: &[i32], dst: &mut [u16]) {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    let (src, dst) = simd128::to_u16_blocks(src, dst);
    for (narrow, &wide) in dst.iter_mut().zip(src) {
        *narrow = wide as u16;
    }
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod simd128 {
    use core::arch::wasm32::{u8x16_narrow_i16x8, u16x8_narrow_i32x4, v128, v128_load, v128_store};

    /// `i32` lanes per vector.
    const WORDS: usize = 4;
    /// Bytes narrowed per step: four vectors of `i32`.
    const BYTE_BLOCK: usize = 4 * WORDS;
    /// Halfwords narrowed per step: two vectors of `i32`.
    const HALF_BLOCK: usize = 2 * WORDS;

    #[inline(always)]
    fn load(src: &[i32]) -> v128 {
        assert!(src.len() >= WORDS);
        // SAFETY: four `i32`s are readable at `src` (checked); `v128_load`
        // accepts any alignment.
        unsafe { v128_load(src.as_ptr().cast()) }
    }

    /// Narrows whole 16-sample blocks and returns the unconverted tails.
    #[inline(always)]
    pub(super) fn to_u8_blocks<'a, 'b>(
        src: &'a [i32],
        dst: &'b mut [u8],
    ) -> (&'a [i32], &'b mut [u8]) {
        let done = src.len().min(dst.len()) / BYTE_BLOCK * BYTE_BLOCK;
        let (src_blocks, src_tail) = src.split_at(done);
        let (dst_blocks, dst_tail) = dst.split_at_mut(done);
        let (wide_blocks, _) = src_blocks.as_chunks::<BYTE_BLOCK>();
        let (narrow_blocks, _) = dst_blocks.as_chunks_mut::<BYTE_BLOCK>();
        for (wide, narrow) in wide_blocks.iter().zip(narrow_blocks) {
            let low = u16x8_narrow_i32x4(load(wide), load(&wide[WORDS..]));
            let high = u16x8_narrow_i32x4(load(&wide[2 * WORDS..]), load(&wide[3 * WORDS..]));
            // SAFETY: `narrow` is 16 bytes; `v128_store` accepts any alignment.
            unsafe { v128_store(narrow.as_mut_ptr().cast(), u8x16_narrow_i16x8(low, high)) };
        }
        (src_tail, dst_tail)
    }

    /// Narrows whole 8-sample blocks and returns the unconverted tails.
    #[inline(always)]
    pub(super) fn to_u16_blocks<'a, 'b>(
        src: &'a [i32],
        dst: &'b mut [u16],
    ) -> (&'a [i32], &'b mut [u16]) {
        let done = src.len().min(dst.len()) / HALF_BLOCK * HALF_BLOCK;
        let (src_blocks, src_tail) = src.split_at(done);
        let (dst_blocks, dst_tail) = dst.split_at_mut(done);
        let (wide_blocks, _) = src_blocks.as_chunks::<HALF_BLOCK>();
        let (narrow_blocks, _) = dst_blocks.as_chunks_mut::<HALF_BLOCK>();
        for (wide, narrow) in wide_blocks.iter().zip(narrow_blocks) {
            let halves = u16x8_narrow_i32x4(load(wide), load(&wide[WORDS..]));
            // SAFETY: `narrow` is 8 halfwords; `v128_store` accepts any alignment.
            unsafe { v128_store(narrow.as_mut_ptr().cast(), halves) };
        }
        (src_tail, dst_tail)
    }
}
