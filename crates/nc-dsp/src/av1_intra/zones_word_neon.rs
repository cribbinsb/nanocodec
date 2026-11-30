//! High-depth AV1 upper-edge prediction. Fixed-width, two-row prediction
//! and clamped edge extension follow dav1d 1.5.4
//! `ipred_z1_fill{1,2}_16bpc_neon` in `src/arm/64/ipred16.S`
//! (BSD-2-Clause, see `THIRD_PARTY.md`).

#![allow(clippy::inline_always)]

use core::arch::aarch64::{
    int16x8_t, vadd_s16, vaddq_s16, vdup_n_s16, vld1_s16, vld1q_s16, vqrdmulh_s16, vqrdmulhq_n_s16,
    vst1_s16, vst1q_s16, vsub_s16, vsubq_s16, vuzp1_s16, vuzp1q_s16, vuzp2_s16, vuzp2q_s16,
};
use core::mem::MaybeUninit;

use nc_common::PlaneViewMut;

use crate::intra_prediction::av1_block::{BlockEdges, EdgeFilterCtx, with_one_edge};

const MAX_EDGE: usize = 128;
const MAX_WIDTH: usize = 64;

pub(crate) fn above(
    edges: &BlockEdges<u16>,
    angle: u16,
    filter: Option<EdgeFilterCtx>,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    assert_eq!(
        edges.shape(),
        (dst.width(), dst.height()),
        "intra destination size"
    );
    with_one_edge::<false>(
        edges,
        angle,
        filter,
        dst,
        |edge, last, dx, upsample, dst| {
            let width = dst.width();
            let access = width << usize::from(upsample);
            // SAFETY: the selected NEON table guarantees the caller has NEON.
            // The checked view covers the destination and the preparation
            // supplies the edge through sample last.
            unsafe {
                if dx == 64 && !upsample {
                    return match width {
                        4 => diagonal::<4>(edge, dst),
                        8 => diagonal::<8>(edge, dst),
                        16 => diagonal::<16>(edge, dst),
                        32 => diagonal::<32>(edge, dst),
                        _ => diagonal::<64>(edge, dst),
                    };
                }
                let mut extended = [MaybeUninit::<u16>::uninit(); MAX_EDGE + MAX_WIDTH];
                let furthest = ((dx * dst.height()) << usize::from(upsample)) >> 6;
                let source = if furthest + access <= last {
                    edge.as_ptr()
                } else {
                    let data = extended.as_mut_ptr().cast::<u16>();
                    core::ptr::copy_nonoverlapping(edge.as_ptr(), data, last);
                    extended[last..=last + access].fill(MaybeUninit::new(edge[last]));
                    data
                };
                match (width, upsample) {
                    (4, false) => rows::<4, false>(source, last, dx, dst),
                    (4, true) => rows::<4, true>(source, last, dx, dst),
                    (8, false) => rows::<8, false>(source, last, dx, dst),
                    (8, true) => rows::<8, true>(source, last, dx, dst),
                    (16, false) => rows::<16, false>(source, last, dx, dst),
                    (32, false) => rows::<32, false>(source, last, dx, dst),
                    (64, false) => rows::<64, false>(source, last, dx, dst),
                    _ => unreachable!("valid AV1 transform width and upsampling"),
                }
            }
        },
    );
}

#[target_feature(enable = "neon")]
unsafe fn diagonal<const W: usize>(edge: &[u16], dst: &mut PlaneViewMut<'_, u16>) {
    let stride = dst.stride();
    let height = dst.height();
    let out = dst.data_mut().as_mut_ptr();
    // SAFETY: the last read ends at height + W in the prepared edge.
    unsafe {
        for row in 0..height {
            core::ptr::copy_nonoverlapping(edge.as_ptr().add(row + 1), out.add(row * stride), W);
        }
    }
}

/// AV1 rounds the weighted difference toward the closer integer, with
/// half ties toward positive infinity. A phase of 1/32 is 1024 in Q15.
#[inline(always)]
unsafe fn interpolate8(a: int16x8_t, b: int16x8_t, phase: i16) -> int16x8_t {
    // SAFETY: NEON is enabled. Ten- and twelve-bit differences fit i16.
    unsafe { vaddq_s16(a, vqrdmulhq_n_s16(vsubq_s16(b, a), phase)) }
}

#[inline(always)]
unsafe fn row<const W: usize, const UP: bool>(
    source: *const u16,
    position: usize,
    last: usize,
    dest: *mut u16,
) {
    let phase = ((position & 0x3e) << 9) as i16;
    // SAFETY: loads use the prepared edge and clamped extension, and the
    // destination covers a full W-pixel row.
    unsafe {
        let edge = source.add((position >> 6).min(last)).cast::<i16>();
        if W == 4 {
            let (a, b) = if UP {
                let v = vld1q_s16(edge);
                let lo = core::arch::aarch64::vget_low_s16(v);
                let hi = core::arch::aarch64::vget_high_s16(v);
                (vuzp1_s16(lo, hi), vuzp2_s16(lo, hi))
            } else {
                (vld1_s16(edge), vld1_s16(edge.add(1)))
            };
            let result = vadd_s16(a, vqrdmulh_s16(vsub_s16(b, a), vdup_n_s16(phase)));
            vst1_s16(dest.cast(), result);
        } else if UP {
            let a = vld1q_s16(edge);
            let b = vld1q_s16(edge.add(8));
            let even = vuzp1q_s16(a, b);
            let odd = vuzp2q_s16(a, b);
            vst1q_s16(dest.cast(), interpolate8(even, odd, phase));
        } else {
            for x in (0..W).step_by(8) {
                let a = vld1q_s16(edge.add(x));
                let b = vld1q_s16(edge.add(x + 1));
                vst1q_s16(dest.add(x).cast(), interpolate8(a, b, phase));
            }
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn rows<const W: usize, const UP: bool>(
    source: *const u16,
    last: usize,
    derivative: usize,
    dst: &mut PlaneViewMut<'_, u16>,
) {
    let height = dst.height();
    let stride = dst.stride();
    let dest = dst.data_mut().as_mut_ptr();
    let step = derivative << usize::from(UP);
    let mut position = step;
    // SAFETY: the width dispatch and even AV1 transform height cover both
    // output stores. The edge staging guarantees each source vector load.
    unsafe {
        for y in (0..height).step_by(2) {
            row::<W, UP>(source, position, last, dest.add(y * stride));
            row::<W, UP>(source, position + step, last, dest.add((y + 1) * stride));
            position += 2 * step;
        }
    }
}
