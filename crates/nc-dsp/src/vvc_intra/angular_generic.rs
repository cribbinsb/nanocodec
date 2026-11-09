//! SIMD angular interpolation and PDPC on the existing generic i32 lanes.
//! Reference preparation is shared with scalar; pixel arithmetic is independent.
#![allow(unsafe_code, clippy::inline_always)]
use super::angular::{Angular, MAX_SIDE};
use crate::simd::I32Lanes;

/// # Safety
/// V's ISA is enabled; side is divisible by its lane count and buffers validated.
#[inline(always)]
pub(super) unsafe fn predict<V: I32Lanes>(
    n: usize,
    direction: u8,
    luma: bool,
    top: &[i32],
    left: &[i32],
    corner: i32,
    out: &mut [u8],
) {
    let angular = Angular::new(n, direction, luma, top, left, corner);
    let weights: [i32; MAX_SIDE] = std::array::from_fn(|x| {
        angular.pdpc_scale.map_or(0, |scale| {
            if x < (3usize << scale).min(n) {
                32 >> ((2 * x) >> scale)
            } else {
                0
            }
        })
    });
    let mut predicted = [0u8; MAX_SIDE];
    for y in 0..n {
        let row = angular.row(y);
        let phase = angular.phase(y);
        let coeff = angular.coefficients(phase);
        let side: [i32; MAX_SIDE] = std::array::from_fn(|x| {
            if weights[x] != 0 {
                angular.side_value(y, x)
            } else {
                0
            }
        });
        for x in (0..n).step_by(V::LANES) {
            let value = if angular.angle.abs() == 32 {
                V::load(&row[x + 1..])
            } else if luma {
                let sum = (0..4).fold(V::splat(0), |sum, tap| {
                    sum.add(V::load(&row[x + tap..]).mul_scalar(coeff[tap]))
                });
                sum.add(V::splat(32)).sra(6)
            } else {
                V::load(&row[x + 1..])
                    .mul_scalar(32 - phase)
                    .add(V::load(&row[x + 2..]).mul_scalar(phase))
                    .add(V::splat(16))
                    .sra(5)
            }
            .max(V::splat(0))
            .min(V::splat(255));
            let value = if angular.pdpc_scale.is_some() {
                value.add(
                    V::load(&weights[x..])
                        .mul(V::load(&side[x..]).sub(value))
                        .add(V::splat(32))
                        .sra(6),
                )
            } else {
                value
            };
            let dst = &mut predicted[x..x + V::LANES];
            dst.fill(0);
            value.add_to_u8(dst);
        }
        if angular.vertical {
            out[y * n..(y + 1) * n].copy_from_slice(&predicted[..n]);
        } else {
            for x in 0..n {
                out[x * n + y] = predicted[x];
            }
        }
    }
}
