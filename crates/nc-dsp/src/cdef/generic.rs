//! The CDEF block filter written once over [`I16Lanes`]: one vector per
//! block row (8 lanes for 8x8 blocks, 4 for 4x4). All arithmetic fits 16
//! bits: differences are at most `CDEF_UNAVAILABLE`, and the weighted sum of
//! constrained differences is at most `4 * 15 * 2 + 2 * 15 * 2 + 3 * 4 * 4`.

use super::{CDEF_UNAVAILABLE, CdefArgs, SEC_TAPS};
use crate::simd::I16Lanes;

/// libaom `constrain` on a vector of differences, for a non-zero strength
/// `threshold` and its precomputed shift.
#[allow(clippy::inline_always)] // must inline into `#[target_feature]` kernels
#[inline(always)]
fn constrain<V: I16Lanes>(diff: V, threshold: V, shift: u32, zero: V) -> V {
    let magnitude = diff.abs();
    magnitude
        .min(threshold.sub(magnitude.sra(shift)).max(zero))
        .with_sign_of(diff)
}

/// The source index `base + offset`.
#[allow(clippy::inline_always)]
#[inline(always)]
fn at(base: usize, offset: isize) -> usize {
    base.checked_add_signed(offset)
        .expect("CDEF tap lies inside the padded source")
}

/// Running state of one row: the weighted sum and the clipping range.
#[derive(Clone, Copy)]
struct Row<V> {
    x: V,
    sum: V,
    lo: V,
    hi: V,
}

/// Add the pair of taps at `±offset` (an `#[inline(always)]` function, not a
/// closure: closures do not inherit the kernel's target features).
#[allow(clippy::inline_always)]
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn tap_pair<V: I16Lanes>(
    src: &[i16],
    base: usize,
    offset: isize,
    strength: V,
    shift: u32,
    weight: V,
    zero: V,
    row: &mut Row<V>,
) {
    for o in [offset, -offset] {
        let p = V::load(&src[at(base, o)..]);
        row.sum = row
            .sum
            .add(constrain(p.sub(row.x), strength, shift, zero).mul(weight));
        row.lo = row.lo.min(p);
        row.hi = row.hi.max(p.zero_where_eq(CDEF_UNAVAILABLE));
    }
}

/// Filter one `V::LANES` x `V::LANES` block (module contract: `cdef` docs).
#[allow(clippy::inline_always)]
#[inline(always)]
pub(crate) unsafe fn filter<V: I16Lanes>(
    src: &[i16],
    stride: usize,
    origin: usize,
    args: &CdefArgs,
    dst: &mut [u8],
    dst_stride: usize,
) {
    let (use_pri, use_sec) = (args.pri != 0, args.sec != 0);
    let zero = V::splat(0);
    let (pri, sec) = (V::splat(args.pri), V::splat(args.sec));
    let pri_taps = [V::splat(args.pri_taps[0]), V::splat(args.pri_taps[1])];
    let sec_taps = [V::splat(SEC_TAPS[0]), V::splat(SEC_TAPS[1])];
    for r in 0..V::LANES {
        let base = origin + r * stride;
        let x = V::load(&src[base..]);
        let mut row = Row {
            x,
            sum: zero,
            lo: x,
            hi: x,
        };
        for k in 0..2 {
            if use_pri {
                tap_pair(
                    src,
                    base,
                    args.pri_off[k],
                    pri,
                    args.pri_shift,
                    pri_taps[k],
                    zero,
                    &mut row,
                );
            }
            if use_sec {
                for &offset in &args.sec_off[k] {
                    tap_pair(
                        src,
                        base,
                        offset,
                        sec,
                        args.sec_shift,
                        sec_taps[k],
                        zero,
                        &mut row,
                    );
                }
            }
        }
        // libaom: x + ((8 + sum - (sum < 0)) >> 4); `sum >> 15` is -1 when
        // negative.
        let sum = row.sum;
        let mut y = x.add(sum.add(V::splat(8)).add(sum.sra(15)).sra(4));
        if use_pri && use_sec {
            y = y.max(row.lo).min(row.hi);
        }
        y.store_u8_sat(&mut dst[r * dst_stride..]);
    }
}
