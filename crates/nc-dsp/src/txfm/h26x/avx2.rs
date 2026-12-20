//! AVX2 kernels: the generic code on 4 lanes for 4-point transforms and 8
//! lanes otherwise; the HEVC 16- and 32-point forwards run their staged
//! rows on 16-bit lanes (`txfm::avx2_forward`) and their exact lines on
//! 16-bit pairs (`avx2_paired`); HEVC inverses skip trailing zero
//! coefficients.

mod wide {
    use super::super::avx2_paired::{PairedFdct16, PairedFdct32};
    use crate::simd::avx2::{I32x4, I32x8};
    super::super::generic::codec_txfm_kernels!(#[target_feature(enable = "avx2")]; I32x4, I32x8, I32x8;
        PairedFdct16, PairedFdct32);
    super::super::generic::hevc_bounded_inverse_kernels!(#[target_feature(enable = "avx2")]; I32x8);
}

use core::mem::MaybeUninit;

use super::avx2_paired::{PairedFdct16, PairedFdct32};
use super::generic::{self as g, Line, MAX_AREA};
use super::{HevcForwardMode, HevcForwardStaging, HevcTransform};
use crate::simd::I32Lanes;
use crate::simd::avx2::I32x8;
use crate::txfm::generic::store_pass_sat16;

use core::arch::x86_64::{
    _mm_cmpeq_epi8, _mm_loadl_epi64, _mm_loadu_si128, _mm_movemask_epi8, _mm_packs_epi16,
    _mm_setzero_si128, _mm256_cmpeq_epi8, _mm256_cmpeq_epi16, _mm256_loadu_si256,
    _mm256_movemask_epi8, _mm256_or_si256, _mm256_packs_epi16, _mm256_permute4x64_epi64,
    _mm256_setzero_si256, _mm256_testz_si256,
};

/// The AVX2 table.
pub(crate) fn codec_txfm_fns() -> super::CodecTxfmFns {
    let mut table = wide::codec_txfm_fns();
    table.vvc_forward_dct = super::vvc_forward_simd::avx2;
    wide::install_bounded_inverse(&mut table);
    table.hevc_inverse[HevcTransform::Dct16 as usize] = hevc_idct16_bounded;
    table.hevc_forward_bounded[2] = staged16_bounded;
    table.hevc_forward_bounded[3] = staged32_bounded;
    table.nonzero_mask = nonzero_mask;
    table.h264_scan_mask_4x4 = super::h264_levels::avx2_scan_mask;
    if std::arch::is_x86_feature_detected!("popcnt") {
        table.h264_eliminate_luma_4x4 = super::h264_levels::avx2;
        table.h264_eliminate_luma_8x8 = super::h264_levels8::avx2;
    }
    super::avx2_h264_inverse::install(&mut table);
    super::avx2_h264::install(&mut table);
    table.h264_add_inverse_8x8 = Some(h264_add_inverse_8x8);
    table.h264_add_scaled_8x8 = h264_add_scaled_8x8;
    table
}

/// Scan all sixteen rows as words, returning the bounds for both inverse
/// passes. The highest nonzero byte-mask pair gives the last column.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn dct16_extent(coeffs: &[i16]) -> (usize, usize) {
    let rows = coeffs[..256].as_chunks::<16>().0;
    let zero = _mm256_setzero_si256();
    let mut occupied_columns = zero;
    let mut active_rows = 0;
    for (index, row) in rows.iter().enumerate() {
        // SAFETY: each array holds sixteen words and the load allows unaligned input.
        let row = unsafe { _mm256_loadu_si256(row.as_ptr().cast()) };
        occupied_columns = _mm256_or_si256(occupied_columns, row);
        if _mm256_testz_si256(row, row) == 0 {
            active_rows = index + 1;
        }
    }
    let occupied = !(_mm256_movemask_epi8(_mm256_cmpeq_epi16(occupied_columns, zero)) as u32);
    let active_columns = (u32::BITS - occupied.leading_zeros()) as usize / 2;
    (active_rows, active_columns)
}

#[target_feature(enable = "avx2")]
unsafe fn hevc_idct16_bounded(coeffs: &[i16], out: &mut [i16]) {
    const SIDE: usize = 16;
    const AREA: usize = SIDE * SIDE;
    let coeffs = &coeffs[..AREA];
    let out = &mut out[..AREA];
    // SAFETY: the checked array and AVX2 support meet the scan contract.
    let (rows, columns) = unsafe { dct16_extent(coeffs) };
    if rows == 0 {
        out.fill(0);
        return;
    }
    let (first, second) = g::HEVC_INVERSE_PASSES;
    let zero = I32x8::splat(0);
    let mut input = [zero; SIDE];
    let mut output = [zero; SIDE];
    let mut scratch = [MaybeUninit::<i16>::uninit(); AREA];
    for x in (0..columns).step_by(I32x8::LANES) {
        for (lane, row) in input[..rows].iter_mut().zip(coeffs.as_chunks::<SIDE>().0) {
            *lane = I32x8::load_i16(&row[x..]);
        }
        // SAFETY: AVX2 is enabled and the input following rows is zero.
        unsafe { super::avx2_paired::inverse16(&input, &mut output, rows) };
        for value in &mut output {
            *value = value.round_shift(first.shift);
        }
        // Saturating into the transposed word scratch implements the
        // first pass's signed 16-bit clamp.
        store_pass_sat16(&output, x, SIDE, &mut scratch);
    }
    // SAFETY: the first pass wrote every column through the measured bound.
    let scratch = unsafe { g::written(&scratch, columns * SIDE) };
    let out = g::as_uninit(out);
    input.fill(zero);
    for y in (0..SIDE).step_by(I32x8::LANES) {
        for (lane, column) in input[..columns]
            .iter_mut()
            .zip(scratch.as_chunks::<SIDE>().0)
        {
            *lane = I32x8::load_i16(&column[y..]);
        }
        // SAFETY: AVX2 is enabled and the input following columns is zero.
        unsafe { super::avx2_paired::inverse16(&input, &mut output, columns) };
        second.apply(&mut output);
        store_pass_sat16(&output, y, SIDE, out);
    }
}

#[target_feature(enable = "avx2")]
unsafe fn h264_add_inverse_8x8(
    levels: &[i16; 64],
    q: &super::H264Quantizer,
    dst: &mut [u8],
    stride: usize,
) {
    use core::arch::x86_64::{_mm256_and_si256, _mm256_or_si256, _mm256_testz_si256};

    const AC_MASK: [i16; 16] = [
        0, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    ];
    let scale = (q.level_scale_8x8(), q.per as i32 - 6);
    // SAFETY: AVX2 is enabled. All four 16-coefficient chunks are present
    // and the dispatcher checked the strided destination.
    unsafe {
        let has_ac = (levels[1] | levels[8] | levels[9]) != 0 || {
            let p = levels.as_ptr();
            let first = _mm256_and_si256(
                _mm256_loadu_si256(p.cast()),
                _mm256_loadu_si256(AC_MASK.as_ptr().cast()),
            );
            let a = _mm256_or_si256(first, _mm256_loadu_si256(p.add(16).cast()));
            let b = _mm256_or_si256(
                _mm256_loadu_si256(p.add(32).cast()),
                _mm256_loadu_si256(p.add(48).cast()),
            );
            let all = _mm256_or_si256(a, b);
            _mm256_testz_si256(all, all) == 0
        };
        super::h264_inverse8::add_inverse_8x8_lanes::<crate::simd::avx2::I16x8>(
            levels, scale, has_ac, dst, stride,
        );
    }
}

/// The H.264 8x8 decoder inverse in eight 16-bit lanes (`h264_inverse8`).
///
/// # Safety
///
/// Kernel contract (`codec_txfm` module docs).
#[target_feature(enable = "avx2")]
unsafe fn h264_add_scaled_8x8(coeffs: &[i16; 64], dst: &mut [u8], stride: usize) {
    // SAFETY: AVX2 is available here; the caller's contract is forwarded.
    unsafe {
        super::h264_inverse8::add_scaled_8x8_lanes::<crate::simd::avx2::I16x8>(coeffs, dst, stride);
    }
}

/// The 16-point bounded forward: staged modes take the sixteen-lane 16-bit
/// rows (`txfm::avx2_forward`), the exact one the generic driver; both run
/// the paired column pass.
///
/// # Safety
///
/// Kernel contract (`codec_txfm` module docs).
#[target_feature(enable = "avx2")]
pub(super) unsafe fn staged16_bounded(
    residual: &[i16],
    stride: usize,
    limit: u32,
    out: &mut [i16],
    mode: HevcForwardMode,
) -> bool {
    // SAFETY: the caller's contract is forwarded.
    unsafe { forward_bounded::<PairedFdct16, 16, 4>(residual, stride, limit, out, mode) }
}

/// The 32-point bounded forward, as [`staged16_bounded`].
///
/// # Safety
///
/// Kernel contract (`codec_txfm` module docs).
#[target_feature(enable = "avx2")]
pub(super) unsafe fn staged32_bounded(
    residual: &[i16],
    stride: usize,
    limit: u32,
    out: &mut [i16],
    mode: HevcForwardMode,
) -> bool {
    // SAFETY: the caller's contract is forwarded.
    unsafe { forward_bounded::<PairedFdct32, 32, 5>(residual, stride, limit, out, mode) }
}

/// [`staged16_bounded`] of `N` points with the column line `T`.
///
/// # Safety
///
/// As [`staged16_bounded`].
#[allow(clippy::inline_always)] // a kernel body, inlined into its AVX2 wrappers
#[inline(always)]
unsafe fn forward_bounded<T: Line<I32x8>, const N: usize, const LOG2: u32>(
    residual: &[i16],
    stride: usize,
    limit: u32,
    out: &mut [i16],
    mode: HevcForwardMode,
) -> bool {
    if mode.staging == HevcForwardStaging::Exact {
        // SAFETY: the caller's contract is forwarded.
        return unsafe {
            g::hevc_forward_bounded::<I32x8, T, N, LOG2>(residual, stride, limit, out, mode)
        };
    }
    let mut m = [MaybeUninit::<i32>::uninit(); MAX_AREA];
    // SAFETY: AVX2 is available (kernel contract); the caller's slices cover
    // the block.
    unsafe { crate::txfm::avx2_forward::hevc_rows::<N>(residual, stride, &mut m[..N * N]) };
    // SAFETY: the rows initialised the complete N-square intermediate.
    let m = unsafe { g::written(&m, N * N) };
    // SAFETY: the caller's contract is forwarded.
    unsafe { g::hevc_forward_columns::<I32x8, T, N, LOG2>(m, limit, out, mode) }
}

/// `generic::nonzero_mask`. Saturating to bytes preserves which levels are
/// zero and lets the movemask return one bit per coefficient directly.
#[target_feature(enable = "avx2")]
unsafe fn nonzero_mask(levels: &[i16]) -> u64 {
    if levels.len() == 16 {
        let ptr = levels.as_ptr();
        // SAFETY: the slice covers both eight-coefficient loads.
        let (a, b) = unsafe {
            (
                _mm_loadu_si128(ptr.cast()),
                _mm_loadu_si128(ptr.add(8).cast()),
            )
        };
        let zeros = _mm_cmpeq_epi8(_mm_packs_epi16(a, b), _mm_setzero_si128());
        return u64::from(!(_mm_movemask_epi8(zeros) as u16));
    }
    // SAFETY: AVX2 is available. The helper checks its own load lengths.
    unsafe { nonzero_mask_other_lengths(levels) }
}

/// Pack both halves of a 32-coefficient group.
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn nonzero_mask32(levels: *const i16) -> u32 {
    // SAFETY: the caller supplies 32 contiguous coefficients.
    let (a, b) = unsafe {
        (
            _mm256_loadu_si256(levels.cast()),
            _mm256_loadu_si256(levels.add(16).cast()),
        )
    };
    let bytes = _mm256_packs_epi16(a, b);
    // The pack interleaves eight coefficients from each input in each lane.
    let ordered = _mm256_permute4x64_epi64::<0xd8>(bytes);
    let zeros = _mm256_cmpeq_epi8(ordered, _mm256_setzero_si256());
    !(_mm256_movemask_epi8(zeros) as u32)
}

#[target_feature(enable = "avx2")]
#[inline(never)]
unsafe fn nonzero_mask_other_lengths(levels: &[i16]) -> u64 {
    let ptr = levels.as_ptr();
    match levels.len() {
        4 => {
            // SAFETY: the slice covers the eight-byte load.
            let values = unsafe { _mm_loadl_epi64(ptr.cast()) };
            let zeros = _mm_cmpeq_epi8(_mm_packs_epi16(values, values), _mm_setzero_si128());
            u64::from(!(_mm_movemask_epi8(zeros) as u8) & 0xf)
        }
        32 => {
            // SAFETY: the slice covers the 32-coefficient group.
            u64::from(unsafe { nonzero_mask32(ptr) })
        }
        64 => {
            // SAFETY: the slice covers both 32-coefficient groups.
            let (a, b) = unsafe { (nonzero_mask32(ptr), nonzero_mask32(ptr.add(32))) };
            u64::from(a) | (u64::from(b) << 32)
        }
        // SAFETY: AVX2 is available and the slice covers all full groups.
        _ => unsafe { nonzero_mask_groups(levels) },
    }
}

#[target_feature(enable = "avx2")]
#[inline(never)]
unsafe fn nonzero_mask_groups(levels: &[i16]) -> u64 {
    const LANES: usize = 16;
    let (groups, rest) = levels.as_chunks::<LANES>();
    let zero = _mm256_setzero_si256();
    let mut mask = 0;
    for (g, group) in groups.iter().enumerate() {
        // SAFETY: AVX2 is enabled here; `group` holds 16 levels.
        let v = unsafe { _mm256_loadu_si256(group.as_ptr().cast()) };
        let zeros = _mm256_cmpeq_epi16(v, zero);
        // Bytes 0..8 of each 128-bit half are that half's eight flags.
        let packed = _mm256_permute4x64_epi64::<0b1000>(_mm256_packs_epi16(zeros, zeros));
        let flags = _mm256_movemask_epi8(packed) as u32 & 0xffff;
        mask |= u64::from(!flags & 0xffff) << (LANES * g);
    }
    if !rest.is_empty() {
        mask |= super::generic::nonzero_mask(rest) << (LANES * groups.len());
    }
    mask
}
