//! SAO edge-offset kernels written once over [`I16Lanes`]: `V::LANES`
//! samples per step, the rest of each row by the scalar code.
//!
//! The category of a lane is found without branches: `edge = clamp(c − a,
//! −1, 1) + clamp(c − b, −1, 1)` (−2..2), and category `k`'s indicator is
//! `1 − min(|edge − value_k|, 1)`. Each step's masked differences (|d| ≤
//! 255) are widened straight into 32-bit accumulators.

use super::scalar::{apply_row, stats_row};
use super::{Rect, SaoStats};
use crate::simd::I16Lanes;

/// `edgeIdx − 2` of each category index 0..3.
const EDGE_VALUES: [i16; 4] = [-2, -1, 1, 2];

/// Lane-wise `edgeIdx − 2` of `c` against `a`, `b`.
#[allow(clippy::inline_always)] // must inline into `#[target_feature]` kernels
#[inline(always)]
fn edge<V: I16Lanes>(c: V, a: V, b: V) -> V {
    let (lo, hi) = (V::splat(-1), V::splat(1));
    c.sub(a).max(lo).min(hi).add(c.sub(b).max(lo).min(hi))
}

/// 1 in the lanes whose edge is `value`, else 0.
#[allow(clippy::inline_always)]
#[inline(always)]
fn indicator<V: I16Lanes>(edge: V, value: i16) -> V {
    let one = V::splat(1);
    one.sub(edge.sub(V::splat(value)).abs().min(one))
}

/// The index `i + offset`.
#[allow(clippy::inline_always)]
#[inline(always)]
fn at(i: usize, offset: isize) -> usize {
    i.checked_add_signed(offset)
        .expect("SAO neighbour inside the plane")
}

#[allow(clippy::inline_always)]
#[inline(always)]
pub(crate) unsafe fn stats<V: I16Lanes>(
    src: &[u8],
    src_stride: usize,
    rec: &[u8],
    rec_stride: usize,
    (off_a, off_b): (isize, isize),
    rect: Rect,
) -> SaoStats {
    let mut sums = [V::acc_zero(); 4];
    let mut counts = [V::acc_zero(); 4];
    let mut out = SaoStats::default();
    for y in rect.y0..rect.y1 {
        let mut x = rect.x0;
        while x + V::LANES <= rect.x1 {
            let idx = y * rec_stride + x;
            let cur = V::load_u8(&rec[idx..]);
            let nb_a = V::load_u8(&rec[at(idx, off_a)..]);
            let nb_b = V::load_u8(&rec[at(idx, off_b)..]);
            let diff = V::load_u8(&src[y * src_stride + x..]).sub(cur);
            let class_edge = edge(cur, nb_a, nb_b);
            for k in 0..4 {
                let ind = indicator(class_edge, EDGE_VALUES[k]);
                sums[k] = V::acc_add(sums[k], diff.mul(ind));
                counts[k] = V::acc_add(counts[k], ind);
            }
            x += V::LANES;
        }
        stats_row(
            src,
            src_stride,
            rec,
            rec_stride,
            (off_a, off_b),
            y,
            (x, rect.x1),
            &mut out,
        );
    }
    for k in 0..4 {
        out.sum[k] += V::acc_sum(sums[k]);
        out.count[k] += V::acc_sum(counts[k]);
    }
    out
}

#[allow(clippy::inline_always)]
#[inline(always)]
pub(crate) unsafe fn apply<V: I16Lanes>(
    input: &[u8],
    in_stride: usize,
    out: &mut [u8],
    out_stride: usize,
    (off_a, off_b): (isize, isize),
    offsets: [i8; 4],
    rect: Rect,
) {
    // No closure (`array::map`): closures do not inherit target features.
    let offset_vectors = [
        V::splat(i16::from(offsets[0])),
        V::splat(i16::from(offsets[1])),
        V::splat(i16::from(offsets[2])),
        V::splat(i16::from(offsets[3])),
    ];
    for y in rect.y0..rect.y1 {
        let mut x = rect.x0;
        while x + V::LANES <= rect.x1 {
            let idx = y * in_stride + x;
            let cur = V::load_u8(&input[idx..]);
            let nb_a = V::load_u8(&input[at(idx, off_a)..]);
            let nb_b = V::load_u8(&input[at(idx, off_b)..]);
            let class_edge = edge(cur, nb_a, nb_b);
            let mut value = cur;
            for k in 0..4 {
                value = value.add(indicator(class_edge, EDGE_VALUES[k]).mul(offset_vectors[k]));
            }
            value.store_u8_sat(&mut out[y * out_stride + x..]);
            x += V::LANES;
        }
        apply_row(
            input,
            in_stride,
            out,
            out_stride,
            (off_a, off_b),
            offsets,
            y,
            (x, rect.x1),
        );
    }
}
