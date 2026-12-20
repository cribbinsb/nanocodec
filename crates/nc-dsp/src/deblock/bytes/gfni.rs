//! The GFNI tier's byte lanes: the AVX2 eight- and sixteen-line layouts
//! (`avx2`, `avx2_wide`) at `tier::GFNI`, whose byte shifts are one affine
//! transform each. dav1d 1.5.4 `loopfilter_avx512.asm` inspired the affine
//! byte shifts (BSD-2, VideoLAN/dav1d authors and Two Orioles;
//! `THIRD_PARTY.md`).
use crate::simd::avx2::{U8x16, U8x32, tier};
use crate::simd::layout;

/// Eight lines, as `avx2::B`.
pub(crate) type Narrow = U8x16<{ layout::HALVES }, { tier::GFNI }>;
/// Sixteen lines in two groups, as `avx2_wide::B`.
pub(crate) type Pair = U8x32<{ layout::HALVES }, { tier::GFNI }>;
