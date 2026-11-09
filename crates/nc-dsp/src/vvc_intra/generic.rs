//! Lane-wise H.266 planar/DC/axis prediction. All sums fit signed 32 bits.
#![allow(unsafe_code, clippy::inline_always)]
use super::VvcIntraMode;
use crate::simd::I32Lanes;

/// # Safety
/// Called only with V's ISA enabled and a supported side divisible by its lanes.
#[inline(always)]
pub(super) unsafe fn predict<V: I32Lanes>(
    n: usize,
    mode: VvcIntraMode,
    top: &[i32],
    left: &[i32],
    corner: i32,
    out: &mut [u8],
) {
    let mode = match mode {
        VvcIntraMode::Angular { direction: 18, .. } => VvcIntraMode::Horizontal,
        VvcIntraMode::Angular { direction: 50, .. } => VvcIntraMode::Vertical,
        VvcIntraMode::Angular { direction, luma } => {
            // SAFETY: forwarded ISA and validated buffer contract.
            unsafe {
                super::angular_generic::predict::<V>(n, direction, luma, top, left, corner, out);
            }
            return;
        }
        mode => mode,
    };
    let dc = (top[..n].iter().chain(&left[..n]).sum::<i32>() + n as i32) / (2 * n as i32);
    let scale = (2 * n.ilog2() - 2) >> 2;
    let distances: [i32; 32] = std::array::from_fn(|i| i as i32 + 1);
    let weights: [i32; 32] = std::array::from_fn(|i| 32 >> ((2 * i) >> scale).min(31));
    for y in 0..n {
        let wt = V::splat(weights[y]);
        let side = V::splat(left[y]);
        for x in (0..n).step_by(V::LANES) {
            let above = V::load(&top[x..]);
            let wl = V::load(&weights[x..]);
            let value = match mode {
                VvcIntraMode::Angular { .. } => unreachable!("handled above"),
                VvcIntraMode::Planar => {
                    let distance = V::load(&distances[x..]);
                    let horizontal = V::splat(n as i32)
                        .sub(distance)
                        .mul(side)
                        .add(distance.mul_scalar(top[n]));
                    let vertical = above
                        .mul_scalar((n - 1 - y) as i32)
                        .add(V::splat(((y + 1) as i32) * left[n]));
                    horizontal
                        .add(vertical)
                        .add(V::splat(n as i32))
                        .sra(n.ilog2() + 1)
                }
                VvcIntraMode::Dc => V::splat(dc),
                VvcIntraMode::Horizontal => side,
                VvcIntraMode::Vertical => above,
            };
            let correction = match mode {
                VvcIntraMode::Angular { .. } => unreachable!("handled above"),
                VvcIntraMode::Planar | VvcIntraMode::Dc => {
                    wl.mul(side.sub(value)).add(wt.mul(above.sub(value)))
                }
                VvcIntraMode::Horizontal => wt.mul(above.sub(V::splat(corner))),
                VvcIntraMode::Vertical => wl.mul(side.sub(V::splat(corner))),
            };
            let value = value.add(correction.add(V::splat(32)).sra(6));
            let dst = &mut out[y * n + x..y * n + x + V::LANES];
            dst.fill(0);
            value.add_to_u8(dst);
        }
    }
}

macro_rules! kernels {
    ($(#[$attr:meta])*; $small:ty, $wide:ty) => {
        $(#[$attr])*
        pub(super) unsafe fn predict(n: usize, mode: super::VvcIntraMode, top: &[i32], left: &[i32], corner: i32, out: &mut [u8]) {
            // SAFETY: target feature enabled; every supported side is a multiple of four.
            unsafe {
                if n == 4 { super::generic::predict::<$small>(n, mode, top, left, corner, out); }
                else { super::generic::predict::<$wide>(n, mode, top, left, corner, out); }
            }
        }
    };
}
pub(crate) use kernels;
