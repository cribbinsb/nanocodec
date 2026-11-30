//! Group AV1 word smooth samples using dav1d 1.5.4's word-intra
//! schedules (BSD-2-Clause, see `THIRD_PARTY.md`).

use core::arch::x86_64::{
    __m256i, __m512i, _mm256_add_epi16, _mm256_add_epi32, _mm256_madd_epi16, _mm256_mulhrs_epi16,
    _mm256_packus_epi32, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_setzero_si256,
    _mm256_srli_epi32, _mm256_sub_epi16, _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
    _mm512_add_epi16, _mm512_dpwssd_epi32, _mm512_mulhrs_epi16, _mm512_or_si512,
    _mm512_packus_epi32, _mm512_set1_epi16, _mm512_set1_epi32, _mm512_setzero_si512,
    _mm512_srli_epi32, _mm512_sub_epi16, _mm512_unpackhi_epi16, _mm512_unpacklo_epi16,
};

use nc_common::PlaneViewMut;

use super::word_rows_x86::{above_avx2, above_icl, left_avx2, left_icl, store_avx2, store_icl};
use super::{
    SMOOTH_WEIGHTS,
    av1_block::{BlockEdges, IntraKind},
};

const BOTH: u8 = 0;
const VERTICAL: u8 = 1;
const HORIZONTAL: u8 = 2;

const fn weights<const SCALE: u16>() -> [u16; SMOOTH_WEIGHTS.len()] {
    let mut values = [0; SMOOTH_WEIGHTS.len()];
    let mut i = 0;
    while i < values.len() {
        values[i] = SMOOTH_WEIGHTS[i] as u16 * SCALE;
        i += 1;
    }
    values
}

static WORD_WEIGHTS: [u16; SMOOTH_WEIGHTS.len()] = weights::<1>();
static Q15_WEIGHTS: [u16; SMOOTH_WEIGHTS.len()] = weights::<128>();

struct Block {
    top: *const u16,
    left: *const u16,
    dst: *mut u16,
    width: usize,
    height: usize,
    stride: usize,
    right: u16,
    bottom: u16,
}

#[target_feature(enable = "avx2")]
#[inline]
fn blend_avx2<const MODE: u8>(
    (left, right, wx): (__m256i, __m256i, __m256i),
    (top, bottom, wy): (__m256i, __m256i, __m256i),
    round: __m256i,
) -> __m256i {
    match MODE {
        // pmulhrsw(d, w << 7) is exactly (d * w + 128) >> 8.
        VERTICAL => _mm256_add_epi16(bottom, _mm256_mulhrs_epi16(top, wy)),
        HORIZONTAL => _mm256_add_epi16(right, _mm256_mulhrs_epi16(left, wx)),
        _ => {
            let lo = _mm256_madd_epi16(
                _mm256_unpacklo_epi16(left, top),
                _mm256_unpacklo_epi16(wx, wy),
            );
            let hi = _mm256_madd_epi16(
                _mm256_unpackhi_epi16(left, top),
                _mm256_unpackhi_epi16(wx, wy),
            );
            _mm256_packus_epi32(
                _mm256_srli_epi32::<9>(_mm256_add_epi32(lo, round)),
                _mm256_srli_epi32::<9>(_mm256_add_epi32(hi, round)),
            )
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
#[inline]
fn blend_icl<const MODE: u8>(
    (left, right, wx): (__m512i, __m512i, __m512i),
    (top, bottom, wy): (__m512i, __m512i, __m512i),
    round: __m512i,
) -> __m512i {
    match MODE {
        VERTICAL => _mm512_add_epi16(bottom, _mm512_mulhrs_epi16(top, wy)),
        HORIZONTAL => _mm512_add_epi16(right, _mm512_mulhrs_epi16(left, wx)),
        _ => {
            let lo = _mm512_dpwssd_epi32(
                round,
                _mm512_unpacklo_epi16(left, top),
                _mm512_unpacklo_epi16(wx, wy),
            );
            let hi = _mm512_dpwssd_epi32(
                round,
                _mm512_unpackhi_epi16(left, top),
                _mm512_unpackhi_epi16(wx, wy),
            );
            _mm512_packus_epi32(_mm512_srli_epi32::<9>(lo), _mm512_srli_epi32::<9>(hi))
        }
    }
}

macro_rules! smooth_groups {
    ($name:ident, $feature:literal, $lanes:literal,
     $above:ident, $left:ident, $store:ident, $blend:ident,
     $zero:ident, $word:ident, $dword:ident, $sub:ident) => {
        #[target_feature(enable = $feature)]
        #[inline(never)]
        unsafe fn $name<const WIDTH: usize, const MODE: u8, const SINGLE: bool>(block: &Block) {
            // SAFETY: the selected geometry divides the block. The prepared
            // edges, weight table, and checked destination cover every group.
            unsafe {
                let weights = if MODE == BOTH {
                    &WORD_WEIGHTS
                } else {
                    &Q15_WEIGHTS
                };
                let width = if SINGLE { WIDTH } else { block.width };
                let wx = weights.as_ptr().add(width - 4);
                let wy = weights.as_ptr().add(block.height - 4);
                let right = $word(block.right as i16);
                let bottom = $word(block.bottom as i16);
                // The paired dot omits the two shared far-edge terms.
                let round = $dword((i32::from(block.right) + i32::from(block.bottom) + 1) << 8);
                let rows = $lanes / WIDTH;
                let zero = $zero();
                for x in (0..width).step_by(WIDTH) {
                    let (top, wx) = match MODE {
                        VERTICAL => ($sub($above::<WIDTH>(block.top.add(x)), bottom), zero),
                        HORIZONTAL => (zero, $above::<WIDTH>(wx.add(x))),
                        _ => (
                            $sub($above::<WIDTH>(block.top.add(x)), bottom),
                            $above::<WIDTH>(wx.add(x)),
                        ),
                    };
                    for y in (0..block.height).step_by(rows) {
                        let (left, wy) = match MODE {
                            VERTICAL => (zero, $left::<WIDTH>(wy.add(y))),
                            HORIZONTAL => ($sub($left::<WIDTH>(block.left.add(y)), right), zero),
                            _ => (
                                $sub($left::<WIDTH>(block.left.add(y)), right),
                                $left::<WIDTH>(wy.add(y)),
                            ),
                        };
                        let value = $blend::<MODE>((left, right, wx), (top, bottom, wy), round);
                        $store::<WIDTH>(block.dst.add(y * block.stride + x), block.stride, value);
                    }
                }
            }
        }
    };
}

smooth_groups!(
    groups_avx2,
    "avx2",
    16,
    above_avx2,
    left_avx2,
    store_avx2,
    blend_avx2,
    _mm256_setzero_si256,
    _mm256_set1_epi16,
    _mm256_set1_epi32,
    _mm256_sub_epi16
);
smooth_groups!(
    groups_icl,
    "avx512f,avx512bw,avx512vnni",
    32,
    above_icl,
    left_icl,
    store_icl,
    blend_icl,
    _mm512_setzero_si512,
    _mm512_set1_epi16,
    _mm512_set1_epi32,
    _mm512_sub_epi16
);

// Keep both halves of a wide row adjacent, with the prepared above edge
// and column weights reused across the entire block.
macro_rules! combined_wide {
    ($name:ident, $feature:literal, $lanes:literal,
     $above:ident, $store:ident, $blend:ident, $word:ident, $dword:ident, $sub:ident,
     $(($part:ident, $index:literal)),+) => {
        #[target_feature(enable = $feature)]
        #[inline(never)]
        unsafe fn $name(block: &Block) {
            // SAFETY: the caller selects width 64 and prepared edge and
            // destination extents. Each chunk is one full register wide.
            unsafe {
                const WIDTH: usize = 64;
                let wx = WORD_WEIGHTS.as_ptr().add(WIDTH - 4);
                let wy = WORD_WEIGHTS.as_ptr().add(block.height - 4);
                let right = $word(block.right as i16);
                let bottom = $word(block.bottom as i16);
                let round = $dword((i32::from(block.right) + i32::from(block.bottom) + 1) << 8);
                $(
                    let $part = (
                        $sub($above::<$lanes>(block.top.add($index * $lanes)), bottom),
                        $above::<$lanes>(wx.add($index * $lanes)),
                    );
                )+
                for y in 0..block.height {
                    let left = $sub($word(*block.left.add(y) as i16), right);
                    let wy = $word(*wy.add(y) as i16);
                    let dst = block.dst.add(y * block.stride);
                    $(
                        let (top, wx) = $part;
                        let value = $blend::<BOTH>((left, right, wx), (top, bottom, wy), round);
                        $store::<$lanes>(dst.add($index * $lanes), block.stride, value);
                    )+
                }
            }
        }
    };
}

combined_wide!(
    combined_wide_avx2,
    "avx2",
    16,
    above_avx2,
    store_avx2,
    blend_avx2,
    _mm256_set1_epi16,
    _mm256_set1_epi32,
    _mm256_sub_epi16,
    (first, 0),
    (second, 1),
    (third, 2),
    (fourth, 3)
);
struct WideColumnsIcl {
    top: [__m512i; 2],
    weights: [__m512i; 2],
}

#[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
#[inline]
unsafe fn wide_columns_icl(top: *const u16, wx: *const u16, bottom: __m512i) -> WideColumnsIcl {
    // SAFETY: the caller has one complete vector in each edge and weight table.
    let (top, wx) = unsafe { (above_icl::<32>(top), above_icl::<32>(wx)) };
    let top = _mm512_sub_epi16(top, bottom);
    let zero = _mm512_setzero_si512();
    // In the dot pairs the prepared top differences occupy the high
    // word while their horizontal weights occupy the low word.
    WideColumnsIcl {
        top: [
            _mm512_unpacklo_epi16(zero, top),
            _mm512_unpackhi_epi16(zero, top),
        ],
        weights: [
            _mm512_unpacklo_epi16(wx, zero),
            _mm512_unpackhi_epi16(wx, zero),
        ],
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
#[inline]
fn wide_dot_icl(cols: &WideColumnsIcl, left: __m512i, wy: __m512i, round: __m512i) -> __m512i {
    let lo = _mm512_dpwssd_epi32(
        round,
        _mm512_or_si512(cols.top[0], left),
        _mm512_or_si512(cols.weights[0], wy),
    );
    let hi = _mm512_dpwssd_epi32(
        round,
        _mm512_or_si512(cols.top[1], left),
        _mm512_or_si512(cols.weights[1], wy),
    );
    _mm512_packus_epi32(_mm512_srli_epi32::<9>(lo), _mm512_srli_epi32::<9>(hi))
}

#[target_feature(enable = "avx512f,avx512bw,avx512vnni")]
#[inline(never)]
unsafe fn combined_wide_icl(block: &Block) {
    // SAFETY: the caller checked all 64 samples in each output row and
    // above edge, and all left samples for this legal block height.
    unsafe {
        let wx = WORD_WEIGHTS.as_ptr().add(64 - 4);
        let wy = WORD_WEIGHTS.as_ptr().add(block.height - 4);
        let bottom = _mm512_set1_epi16(block.bottom as i16);
        let round = _mm512_set1_epi32((i32::from(block.right) + i32::from(block.bottom) + 1) << 8);
        let first = wide_columns_icl(block.top, wx, bottom);
        let second = wide_columns_icl(block.top.add(32), wx.add(32), bottom);
        for y in 0..block.height {
            let left = _mm512_set1_epi32(i32::from((*block.left.add(y)).wrapping_sub(block.right)));
            let weight = _mm512_set1_epi32(i32::from(*wy.add(y)) << 16);
            let dst = block.dst.add(y * block.stride);
            store_icl::<32>(dst, block.stride, wide_dot_icl(&first, left, weight, round));
            store_icl::<32>(
                dst.add(32),
                block.stride,
                wide_dot_icl(&second, left, weight, round),
            );
        }
    }
}

// The fixed short block stays in the checked entry so it does not pay
// a second call to set up a row loop.
#[allow(clippy::inline_always)]
#[inline(always)]
unsafe fn horizontal_16x4(block: &Block) {
    // SAFETY: this function is selected inside AVX2 for complete 16 by 4
    // blocks. The fixed weight row has sixteen readable words.
    unsafe {
        let weight = above_avx2::<16>(Q15_WEIGHTS.as_ptr().add(16 - 4));
        let right = _mm256_set1_epi16(block.right as i16);
        for y in 0..4 {
            let near = _mm256_set1_epi16(*block.left.add(y) as i16);
            let value = _mm256_add_epi16(
                right,
                _mm256_mulhrs_epi16(_mm256_sub_epi16(near, right), weight),
            );
            store_avx2::<16>(block.dst.add(y * block.stride), block.stride, value);
        }
    }
}

#[inline]
unsafe fn write<const MODE: u8, const ICL: bool>(block: &Block) {
    // SAFETY: the caller supplies the selected instruction set and a
    // complete prepared block. Every selected group divides its shape.
    unsafe {
        match (block.width, ICL) {
            (4, true) if block.height >= 8 => groups_icl::<4, MODE, true>(block),
            (8, true) => groups_icl::<8, MODE, true>(block),
            (16, true) => groups_icl::<16, MODE, true>(block),
            (32, true) => groups_icl::<32, MODE, true>(block),
            (64, true) if MODE == BOTH => combined_wide_icl(block),
            (64, true) => groups_icl::<32, MODE, false>(block),
            (4, _) => groups_avx2::<4, MODE, true>(block),
            (8, _) => groups_avx2::<8, MODE, true>(block),
            (16, _) => groups_avx2::<16, MODE, true>(block),
            (64, _) if MODE == BOTH => combined_wide_avx2(block),
            (32 | 64, _) => groups_avx2::<16, MODE, false>(block),
            _ => unreachable!("AV1 word smooth width"),
        }
    }
}

/// Return whether the packed path covers the prepared block.
///
/// # Safety
/// The CPU supports AVX2, and supports Ice Lake features if `ICL` is true.
#[inline]
pub(crate) unsafe fn try_block<const ICL: bool>(
    edges: &BlockEdges<u16>,
    kind: IntraKind,
    dst: &mut PlaneViewMut<'_, u16>,
) -> bool {
    if edges.depth().bits() > 12 {
        return false;
    }
    let (width, height) = edges.shape();
    assert!(dst.width() == width && dst.height() == height);
    let (top, left, _) = edges.edges();
    let right = top[width - 1];
    let bottom = left[height - 1];
    if right > 4095 || bottom > 4095 {
        return false;
    }
    let block = Block {
        top: top.as_ptr(),
        left: left.as_ptr(),
        width,
        height,
        right,
        bottom,
        stride: dst.stride(),
        dst: dst.data_mut().as_mut_ptr(),
    };
    // SAFETY: the prepared edges and destination cover each legal group.
    unsafe {
        if !ICL && (width, height, kind) == (16, 4, IntraKind::SmoothHorizontal) {
            horizontal_16x4(&block);
            return true;
        }
        match kind {
            IntraKind::Smooth => write::<BOTH, ICL>(&block),
            IntraKind::SmoothVertical => write::<VERTICAL, ICL>(&block),
            IntraKind::SmoothHorizontal => write::<HORIZONTAL, ICL>(&block),
            _ => return false,
        }
    }
    true
}
