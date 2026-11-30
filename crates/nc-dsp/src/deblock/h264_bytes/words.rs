//! Eight-line H.264 luma filtering in signed words through 12 bits.
//!
//! The largest rounded strong sum is 8 * 4095 + 4. The normal delta
//! uses a signed numerator of at most 5 * 4095 + 4 in magnitude.

#![allow(clippy::inline_always)]

use nc_common::BitDepth;

use super::{Edge, H264Math, LumaParams, STRONG_BS, luma_filter};
use crate::deblock::{samples, scalar};
use crate::simd::{I16FilterLanes, I16x8Shuffles, I16x8Tiles};

const MAX_BITS: u32 = 12;
const TILE_LINES: usize = 8;

#[derive(Clone, Copy)]
struct Words<V>(V);

impl<V: I16FilterLanes> H264Math for Words<V> {
    #[inline(always)]
    fn splat(v: u8) -> Self {
        Self(V::splat(i16::from(v)))
    }
    #[inline(always)]
    fn abs_diff(self, b: Self) -> Self {
        Self(self.0.sample_abs_diff(b.0))
    }
    #[inline(always)]
    fn less(self, b: Self) -> Self {
        Self(b.0.gt_mask(self.0))
    }
    #[inline(always)]
    fn and(self, b: Self) -> Self {
        Self(self.0.and(b.0))
    }
    #[inline(always)]
    fn and_not(self, b: Self) -> Self {
        Self(self.0.and(b.0.eq_mask(V::splat(0))))
    }
    #[inline(always)]
    fn select(self, a: Self, b: Self) -> Self {
        Self(self.0.blend(a.0, b.0))
    }
    #[inline(always)]
    fn sub(self, b: Self) -> Self {
        Self(self.0.sub(b.0))
    }
    #[inline(always)]
    fn add_sat(self, b: Self) -> Self {
        // The upper bound is compared with an already in-range average.
        Self(self.0.add(b.0))
    }
    #[inline(always)]
    fn sub_sat(self, b: Self) -> Self {
        Self(self.0.sub_sat_u16(b.0))
    }
    #[inline(always)]
    fn min(self, b: Self) -> Self {
        Self(self.0.min(b.0))
    }
    #[inline(always)]
    fn max(self, b: Self) -> Self {
        Self(self.0.max(b.0))
    }
    #[inline(always)]
    fn avg_round(self, b: Self) -> Self {
        Self(self.0.add(b.0).add(V::splat(1)).sra(1))
    }
    #[inline(always)]
    fn avg_floor(self, b: Self) -> Self {
        Self(self.0.add(b.0).sra(1))
    }
    #[inline(always)]
    fn any(self) -> bool {
        self.0.any_nonzero()
    }
    #[inline(always)]
    fn normal_delta(p1: Self, p0: Self, q0: Self, q1: Self) -> Self {
        let four = V::splat(4);
        Self(
            q0.0.sub(p0.0)
                .mul(four)
                .add(p1.0.sub(q1.0))
                .add(four)
                .sra(3),
        )
    }
    #[inline(always)]
    fn clip_signed(self, t: Self) -> Self {
        Self(self.0.max(V::splat(0).sub(t.0)).min(t.0))
    }
    #[inline(always)]
    fn add_signed(self, delta: Self) -> Self {
        // Clip to the bit depth when storing the filtered samples.
        Self(self.0.add(delta.0))
    }
    #[inline(always)]
    fn sub_signed(self, delta: Self) -> Self {
        Self(self.0.sub(delta.0))
    }
    #[inline(always)]
    fn strong_side(x3: Self, x2: Self, x1: Self, x0: Self, y0: Self, y1: Self) -> [Self; 3] {
        let three = x1.0.add(x0.0).add(y0.0);
        let four = three.add(x2.0);
        let twice_far = x3.0.add(x2.0).mul(V::splat(2));
        [
            Self(twice_far.add(four).add(V::splat(4)).sra(3)),
            Self(four.add(V::splat(2)).sra(2)),
            Self(three.add(four).add(y1.0).add(V::splat(4)).sra(3)),
        ]
    }
}

struct Params<'a> {
    edge: &'a Edge,
    segment: usize,
}

impl<V: I16x8Tiles> LumaParams<Words<V>> for Params<'_> {
    #[inline(always)]
    fn bs(&self) -> Words<V> {
        let a = i16::from(self.edge.bs[self.segment]);
        let b = i16::from(self.edge.bs[self.segment + 1]);
        Words(V::splat_segments(&[a, b, 0, 0, 0, 0, 0, 0]))
    }
    #[inline(always)]
    fn tc0(&self) -> Words<V> {
        let a = self.edge.tc0[self.segment];
        let b = self.edge.tc0[self.segment + 1];
        Words(V::splat_segments(&[a, b, 0, 0, 0, 0, 0, 0]))
    }
    #[inline(always)]
    fn alpha(&self) -> Words<V> {
        Words(V::splat(self.edge.alpha))
    }
    #[inline(always)]
    fn beta(&self) -> Words<V> {
        Words(V::splat(self.edge.beta))
    }
    #[inline(always)]
    fn alpha_quarter(&self) -> Words<V> {
        Words(V::splat((self.edge.alpha >> 2) + 2))
    }
}

#[inline(always)]
fn luma<V: I16x8Tiles + I16x8Shuffles>(plane: &mut [u16], edge: &Edge, depth: BitDepth) {
    if depth.bits() > MAX_BITS {
        scalar::luma_edge_at(plane, edge, depth);
        return;
    }
    let max_sample = depth.max() as i16;
    let limit = V::splat(max_sample);
    for first in [0, TILE_LINES] {
        let segment = first / super::LUMA_LINES_PER_ENTRY;
        let bs0 = edge.bs[segment];
        let bs1 = edge.bs[segment + 1];
        if bs0 | bs1 == 0 {
            continue;
        }
        let geometry = samples::Edge {
            base: edge.base + first * edge.along,
            across: edge.across,
            along: edge.along,
            lines: TILE_LINES,
        };
        let values = samples::load_u16::<V>(plane, &geometry);
        // Preserve the scalar behavior if a caller supplies samples
        // above the stated depth, including unsigned values above i16::MAX.
        let mut in_range = V::splat(-1);
        for sample in values {
            in_range = in_range.and(sample.eq_mask(sample.min_u16(limit)));
        }
        if in_range.eq_mask(V::splat(0)).any_nonzero() {
            scalar::luma_lines_at(plane, edge, depth, first..first + TILE_LINES);
            continue;
        }
        let input = values.map(Words);
        let params = Params { edge, segment };
        let filtered = if bs0 == STRONG_BS && bs1 == STRONG_BS {
            luma_filter::<Words<V>, true, false>(&params, input)
        } else if bs0 == STRONG_BS || bs1 == STRONG_BS {
            luma_filter::<Words<V>, true, true>(&params, input)
        } else {
            luma_filter::<Words<V>, false, true>(&params, input)
        };
        if let Some([p2, p1, p0, q0, q1, q2]) = filtered {
            let out = [values[0], p2.0, p1.0, p0.0, q0.0, q1.0, q2.0, values[7]];
            samples::store_u16(plane, &geometry, out, (1, 7), max_sample);
        }
    }
}

/// # Safety
/// AVX2 is enabled and the luma footprint has been checked.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn luma_avx2(plane: &mut [u16], edge: &Edge, depth: BitDepth) {
    luma::<crate::simd::avx2::I16x8>(plane, edge, depth);
}

/// # Safety
/// NEON is enabled and the luma footprint has been checked.
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
pub(crate) unsafe fn luma_neon(plane: &mut [u16], edge: &Edge, depth: BitDepth) {
    luma::<crate::simd::neon::I16x8>(plane, edge, depth);
}

/// # Safety
/// SIMD128 is enabled and the luma footprint has been checked.
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[target_feature(enable = "simd128")]
pub(crate) unsafe fn luma_simd128(plane: &mut [u16], edge: &Edge, depth: BitDepth) {
    luma::<crate::simd::simd128::I16x8>(plane, edge, depth);
}
