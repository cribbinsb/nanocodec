//! One-axis AV1 word smooth after dav1d 1.5.4's paired narrow
//! output and four-row schedules in `src/arm/64/ipred16.S`
//! (BSD-2-Clause, see `THIRD_PARTY.md`).

use core::arch::aarch64::{
    vaddq_s16, vcombine_s16, vdup_lane_s16, vdup_n_s16, vdupq_n_s16, vget_high_s16, vget_low_s16,
    vld1_s16, vld1q_s16, vqrdmulhq_lane_s16, vqrdmulhq_s16, vst1_s16, vst1q_s16, vsub_s16,
    vsubq_s16,
};

use nc_common::PlaneViewMut;

use super::{
    SMOOTH_WEIGHTS,
    av1_block::{BlockEdges, IntraKind},
};

const fn q15_weights() -> [i16; SMOOTH_WEIGHTS.len()] {
    let mut values = [0; SMOOTH_WEIGHTS.len()];
    let mut i = 0;
    while i < values.len() {
        values[i] = SMOOTH_WEIGHTS[i] as i16 * 128;
        i += 1;
    }
    values
}

static WEIGHTS: [i16; SMOOTH_WEIGHTS.len()] = q15_weights();

struct Block {
    top: *const i16,
    left: *const i16,
    dst: *mut i16,
    width: usize,
    height: usize,
    stride: usize,
    opposite: i16,
}

#[target_feature(enable = "neon")]
#[inline(never)]
unsafe fn narrow<const VERTICAL: bool>(block: &Block) {
    // SAFETY: four samples are available in each narrow output row,
    // and every legal height is a multiple of four.
    unsafe {
        let opposite = vdupq_n_s16(block.opposite);
        let columns = if VERTICAL {
            let top = vld1_s16(block.top);
            vsubq_s16(vcombine_s16(top, top), opposite)
        } else {
            let weights = vld1_s16(WEIGHTS.as_ptr());
            vcombine_s16(weights, weights)
        };
        let rows = if VERTICAL {
            WEIGHTS.as_ptr().add(block.height - 4)
        } else {
            block.left
        };
        for y in (0..block.height).step_by(4) {
            let mut step = vld1_s16(rows.add(y));
            if !VERTICAL {
                step = vsub_s16(step, vdup_n_s16(block.opposite));
            }
            let first = vcombine_s16(vdup_lane_s16::<0>(step), vdup_lane_s16::<1>(step));
            let second = vcombine_s16(vdup_lane_s16::<2>(step), vdup_lane_s16::<3>(step));
            let first = vaddq_s16(opposite, vqrdmulhq_s16(columns, first));
            let second = vaddq_s16(opposite, vqrdmulhq_s16(columns, second));
            let dst = block.dst.add(y * block.stride);
            vst1_s16(dst, vget_low_s16(first));
            vst1_s16(dst.add(block.stride), vget_high_s16(first));
            vst1_s16(dst.add(2 * block.stride), vget_low_s16(second));
            vst1_s16(dst.add(3 * block.stride), vget_high_s16(second));
        }
    }
}

#[target_feature(enable = "neon")]
#[inline(never)]
unsafe fn wide<const VERTICAL: bool>(block: &Block) {
    // SAFETY: the checked width is a multiple of eight, the height is a
    // multiple of four, and both prepared edges cover the dimensions.
    unsafe {
        let opposite = vdupq_n_s16(block.opposite);
        let rows = if VERTICAL {
            WEIGHTS.as_ptr().add(block.height - 4)
        } else {
            block.left
        };
        for x in (0..block.width).step_by(8) {
            let columns = if VERTICAL {
                vsubq_s16(vld1q_s16(block.top.add(x)), opposite)
            } else {
                vld1q_s16(WEIGHTS.as_ptr().add(block.width - 4 + x))
            };
            for y in (0..block.height).step_by(4) {
                let mut step = vld1_s16(rows.add(y));
                if !VERTICAL {
                    step = vsub_s16(step, vdup_n_s16(block.opposite));
                }
                let dst = block.dst.add(y * block.stride + x);
                macro_rules! row {
                    ($r:literal) => {
                        vst1q_s16(
                            dst.add($r * block.stride),
                            vaddq_s16(opposite, vqrdmulhq_lane_s16::<$r>(columns, step)),
                        )
                    };
                }
                row!(0);
                row!(1);
                row!(2);
                row!(3);
            }
        }
    }
}

/// Use the word-lane one-axis kernel for a prepared AV1 block.
///
/// # Safety
/// The CPU supports NEON.
#[target_feature(enable = "neon")]
#[inline(never)]
pub(crate) unsafe fn try_block(
    edges: &BlockEdges<u16>,
    kind: IntraKind,
    dst: &mut PlaneViewMut<'_, u16>,
) -> bool {
    let vertical = match kind {
        IntraKind::SmoothVertical => true,
        IntraKind::SmoothHorizontal => false,
        _ => return false,
    };
    if edges.depth().bits() > 12 {
        return false;
    }
    let (width, height) = edges.shape();
    assert!(dst.width() == width && dst.height() == height);
    let (top, left, _) = edges.edges();
    let (right, bottom) = (top[width - 1], left[height - 1]);
    if right > 4095 || bottom > 4095 {
        return false;
    }
    let stride = dst.stride();
    let block = Block {
        top: top.as_ptr().cast(),
        left: left.as_ptr().cast(),
        dst: dst.data_mut().as_mut_ptr().cast(),
        width,
        height,
        stride,
        opposite: if vertical {
            bottom as i16
        } else {
            right as i16
        },
    };
    // SAFETY: the prepared edges and the checked destination cover this block.
    // sqrdmulh with weights multiplied by 128 implements the exact >> 8 round.
    unsafe {
        match (width, vertical) {
            (4, true) => narrow::<true>(&block),
            (4, false) => narrow::<false>(&block),
            (_, true) => wide::<true>(&block),
            (_, false) => wide::<false>(&block),
        }
    }
    true
}
