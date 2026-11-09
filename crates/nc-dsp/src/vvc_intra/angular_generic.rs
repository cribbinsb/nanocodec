//! SIMD angular interpolation and PDPC on the existing generic i32 lanes.
//! Reference preparation is shared with scalar; pixel arithmetic is independent.
#![allow(unsafe_code, clippy::inline_always)]
use super::angular::{Angular, MAX_SIDE};
use crate::simd::I32Lanes;

/// PDPC reaches at most `3 << 2` columns (H.266 §8.4.5.2.15, nScale <= 2);
/// rounded up to whole 8-lane vectors.
const PDPC_SPAN: usize = 16;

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
    // Only the first `pdpc_width` columns carry a non-zero PDPC weight, so
    // only the vectors covering them gather side samples and blend: the
    // rest of each row is interpolation alone. The side sample offsets are
    // the same on every row.
    let pdpc_width = angular
        .pdpc_scale
        .map_or(0, |scale| (3usize << scale).min(n));
    let pdpc_span = pdpc_width.div_ceil(V::LANES) * V::LANES;
    let mut weights = [0i32; PDPC_SPAN];
    let mut offsets = [0usize; PDPC_SPAN];
    if let Some(scale) = angular.pdpc_scale {
        for x in 0..pdpc_width {
            weights[x] = 32 >> ((2 * x) >> scale);
            offsets[x] = angular.side_offset(x);
        }
    }
    let exact = angular.angle.abs() == 32;
    let mut predicted = [0u8; MAX_SIDE];
    for y in 0..n {
        let row = angular.row(y);
        let phase = angular.phase(y);
        let coeff = angular.coefficients(phase);
        let side_row = angular.side_row(y);
        let mut side = [0i32; PDPC_SPAN];
        for x in 0..pdpc_width {
            side[x] = side_row[offsets[x]];
        }
        let line = if angular.vertical {
            &mut out[y * n..(y + 1) * n]
        } else {
            &mut predicted[..n]
        };
        line.fill(0);
        for x in (0..n).step_by(V::LANES) {
            let value = if exact {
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
            let value = if x < pdpc_span {
                value.add(
                    V::load(&weights[x..])
                        .mul(V::load(&side[x..]).sub(value))
                        .add(V::splat(32))
                        .sra(6),
                )
            } else {
                value
            };
            value.add_to_u8(&mut line[x..x + V::LANES]);
        }
        if !angular.vertical {
            for (x, &value) in predicted[..n].iter().enumerate() {
                out[x * n + y] = value;
            }
        }
    }
}
