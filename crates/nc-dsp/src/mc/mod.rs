//! Motion-compensated prediction kernels for the three codecs, all 8-bit,
//! single-reference ("uni-prediction", default weights).
//!
//! **AV1** (AV1 §7.11.3.4; libaom (AV1 §7.11.3.4; libaom
//! `av1_convolve_2d_sr_c` for 8-bit, non-compound): the regular `EIGHTTAP`
//! filter, or its 4-tap variant in a direction whose block edge is at most 4
//! samples (the spec's `filterIdx` 4 rule, applied to width and height
//! separately). The horizontal pass rounds by `InterRound0 = 3`, the
//! vertical pass by `InterRound1 = 11`, and the result is clipped to 8 bits.
//! When a sub-sample offset is zero its filter is the identity and the two
//! rounding stages fold into the other pass (libaom's `x_sr` / `y_sr`
//! paths), with identical results; both offsets zero is a copy.
//!
//! Every regular-filter tap is even, so SIMD versions run with halved taps
//! in 16 bits (as libaom's SIMD does) and adjust the rounding shifts by one;
//! the results are identical.
//!
//! **HEVC** (HEVC §8.5.3.3.3): 8-tap luma at quarter-sample and 4-tap chroma
//! at eighth-sample positions (`fL`, `fC`). At 8-bit depth the horizontal
//! pass keeps full precision (`shift1 = 0`), the vertical pass of a 2-D
//! filter shifts by `shift2 = 6`, and uni-prediction rounds the 14-bit
//! result by `(x + 32) >> 6` (HEVC §8.5.3.3.4.2). A whole-sample position is
//! a copy.
//!
//! **H.264** (H.264 §8.4.2.2): luma half-sample samples `b`, `h` from the
//! 6-tap filter `(1, -5, 20, 20, -5, 1)` with `(x + 16) >> 5`, the centre
//! `j` from the same filter over unrounded horizontal sums with
//! `(x + 512) >> 10`, and quarter-sample positions as rounded averages of
//! two neighbouring integer/half samples (Table 8-12). Chroma is bilinear at
//! eighth-sample positions, `(sum + 32) >> 6` (§8.4.2.2.2).
//!
//! # Kernel contract
//!
//! Every kernel is an `unsafe fn`, called only from [`crate::Dsp`], which
//! guarantees that the CPU supports the kernel's ISA and that `src` (the
//! *window*: the block's top-left reference sample offset up and left by the
//! filter's taps before the centre, [`Filter::before`]) covers `h + taps - 1`
//! rows of `w + taps - 1` samples at `src_stride`, and `dst` covers `h` rows
//! of `w` samples at `dst_stride`. `w` is fixed by the kernel and `h` is a
//! supported block edge; sub-sample offsets are below the filter's
//! positions. Loads and stores index their slices, so a broken contract
//! panics rather than reads out of bounds. The H.264 kernels instead check
//! their whole window and destination once on entry and then run their row
//! loops on raw pointers (`generic::check_h264_window`); they are called
//! through [`crate::H264Predictor`] as well as [`crate::Dsp::predict`].
//!
//! Filter taps: libaom `av1/common/filter.h` (BSD-2-Clause, Alliance for Open
//! Media; see `THIRD_PARTY.md`).

#[allow(unsafe_code)]
pub(crate) mod generic;
pub(crate) mod scalar;

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
pub(crate) mod avx2;

#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
pub(crate) mod neon;

#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
mod neon_dotprod;

#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
mod neon_h264;

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[allow(unsafe_code)]
pub(crate) mod simd128;

/// Taps of the AV1 filter.
pub(crate) const TAPS: usize = 8;
/// Taps before the centre sample of the AV1 filter.
pub(crate) const TAP_CENTRE: usize = 3;
/// Sub-sample positions of the AV1 filter (1/16).
const AV1_POSITIONS: usize = 16;

/// `EIGHTTAP` (regular) filter by 1/16-sample position (libaom
/// `sub_pel_filters_8`).
pub(crate) const REGULAR_8: [[i16; TAPS]; AV1_POSITIONS] = [
    [0, 0, 0, 128, 0, 0, 0, 0],
    [0, 2, -6, 126, 8, -2, 0, 0],
    [0, 2, -10, 122, 18, -4, 0, 0],
    [0, 2, -12, 116, 28, -8, 2, 0],
    [0, 2, -14, 110, 38, -10, 2, 0],
    [0, 2, -14, 102, 48, -12, 2, 0],
    [0, 2, -16, 94, 58, -12, 2, 0],
    [0, 2, -14, 84, 66, -12, 2, 0],
    [0, 2, -14, 76, 76, -14, 2, 0],
    [0, 2, -12, 66, 84, -14, 2, 0],
    [0, 2, -12, 58, 94, -16, 2, 0],
    [0, 2, -12, 48, 102, -14, 2, 0],
    [0, 2, -10, 38, 110, -14, 2, 0],
    [0, 2, -8, 28, 116, -12, 2, 0],
    [0, 0, -4, 18, 122, -10, 2, 0],
    [0, 0, -2, 8, 126, -6, 2, 0],
];

/// The 4-tap regular filter for block edges of at most 4 samples (libaom
/// `sub_pel_filters_4`).
pub(crate) const REGULAR_4: [[i16; TAPS]; AV1_POSITIONS] = [
    [0, 0, 0, 128, 0, 0, 0, 0],
    [0, 0, -4, 126, 8, -2, 0, 0],
    [0, 0, -8, 122, 18, -4, 0, 0],
    [0, 0, -10, 116, 28, -6, 0, 0],
    [0, 0, -12, 110, 38, -8, 0, 0],
    [0, 0, -12, 102, 48, -10, 0, 0],
    [0, 0, -14, 94, 58, -10, 0, 0],
    [0, 0, -12, 84, 66, -10, 0, 0],
    [0, 0, -12, 76, 76, -12, 0, 0],
    [0, 0, -10, 66, 84, -12, 0, 0],
    [0, 0, -10, 58, 94, -14, 0, 0],
    [0, 0, -10, 48, 102, -12, 0, 0],
    [0, 0, -8, 38, 110, -12, 0, 0],
    [0, 0, -6, 28, 116, -10, 0, 0],
    [0, 0, -4, 18, 122, -8, 0, 0],
    [0, 0, -2, 8, 126, -4, 0, 0],
];

/// The filter for a block edge of `length` samples at sub-sample position
/// `frac` (AV1 `filterIdx` 4 for edges of at most 4).
pub(crate) fn av1_filter(length: usize, frac: usize) -> &'static [i16; TAPS] {
    if length <= 4 {
        &REGULAR_4[frac]
    } else {
        &REGULAR_8[frac]
    }
}

/// `filter` with every tap halved (all regular taps are even).
#[cfg(target_arch = "aarch64")]
pub(crate) fn halved(filter: &[i16; TAPS]) -> [i16; TAPS] {
    filter.map(|t| t / 2)
}

/// AV1 prediction of a `w`x`h` block (width fixed by the kernel).
pub(crate) type ConvolveFn = unsafe fn(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
);

/// HEVC luma filter `fL` by quarter-sample position (HEVC Table 8-11).
pub(crate) const HEVC_LUMA: [[i16; 8]; 4] = [
    [0, 0, 0, 64, 0, 0, 0, 0],
    [-1, 4, -10, 58, 17, -5, 1, 0],
    [-1, 4, -11, 40, 40, -11, 4, -1],
    [0, 1, -5, 17, 58, -10, 4, -1],
];

/// HEVC chroma filter `fC` by eighth-sample position (HEVC Table 8-12).
pub(crate) const HEVC_CHROMA: [[i16; 4]; 8] = [
    [0, 64, 0, 0],
    [-2, 58, 10, -2],
    [-4, 54, 16, -2],
    [-6, 46, 28, -4],
    [-4, 36, 36, -4],
    [-4, 28, 46, -6],
    [-2, 16, 54, -4],
    [-2, 10, 58, -2],
];

/// H.264 luma half-sample filter (H.264 §8.4.2.2.1).
pub(crate) const H264_TAPS: [i16; 6] = [1, -5, 20, 20, -5, 1];

/// Window geometry of one codec's prediction filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// AV1 regular `EIGHTTAP`, 1/16-sample positions.
    Av1,
    /// HEVC 8-tap luma, quarter-sample positions.
    HevcLuma,
    /// HEVC 4-tap chroma, eighth-sample positions.
    HevcChroma,
    /// H.264 6-tap luma, quarter-sample positions.
    H264Luma,
    /// H.264 bilinear chroma, eighth-sample positions.
    H264Chroma,
}

impl Filter {
    /// Taps of the filter: the window is `w + taps - 1` by `h + taps - 1`.
    #[must_use]
    pub const fn taps(self) -> usize {
        match self {
            Filter::Av1 | Filter::HevcLuma => 8,
            Filter::HevcChroma => 4,
            Filter::H264Luma => 6,
            Filter::H264Chroma => 2,
        }
    }

    /// Taps before the centre sample: how far up and left the window starts.
    #[must_use]
    pub const fn before(self) -> usize {
        match self {
            Filter::Av1 | Filter::HevcLuma => 3,
            Filter::HevcChroma => 1,
            Filter::H264Luma => 2,
            Filter::H264Chroma => 0,
        }
    }

    /// Sub-sample positions per sample.
    #[must_use]
    pub const fn positions(self) -> usize {
        match self {
            Filter::Av1 => 16,
            Filter::HevcLuma | Filter::H264Luma => 4,
            Filter::HevcChroma | Filter::H264Chroma => 8,
        }
    }
}

/// One ISA's prediction kernels, indexed by width class (4..64), per
/// [`Filter`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct McFns {
    pub av1: [ConvolveFn; 5],
    pub hevc_luma: [ConvolveFn; 5],
    pub hevc_chroma: [ConvolveFn; 5],
    pub h264_luma: [ConvolveFn; 5],
    pub h264_chroma: [ConvolveFn; 5],
}

impl McFns {
    pub(crate) fn table(&self, filter: Filter) -> &[ConvolveFn; 5] {
        match filter {
            Filter::Av1 => &self.av1,
            Filter::HevcLuma => &self.hevc_luma,
            Filter::HevcChroma => &self.hevc_chroma,
            Filter::H264Luma => &self.h264_luma,
            Filter::H264Chroma => &self.h264_chroma,
        }
    }
}

#[cfg(test)]
mod support_tests {
    use super::*;
    #[test]
    fn av1_regular_outer_taps_are_zero_for_every_phase() {
        for table in [&REGULAR_8, &REGULAR_4] {
            for taps in table {
                assert_eq!((taps[0], taps[TAPS - 1]), (0, 0));
            }
        }
    }
}
