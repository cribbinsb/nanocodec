//! Scalar CDEF: the plain per-sample reference (and the kernels of builds
//! without SIMD), written directly from libaom `cdef_filter_block_internal`.

use super::{CDEF_UNAVAILABLE, CdefArgs, CdefFns, SEC_TAPS};

/// The scalar table.
pub(crate) fn cdef_fns() -> CdefFns {
    CdefFns { block8, block4 }
}

/// libaom `constrain` with a precomputed shift.
fn constrain(diff: i32, threshold: i32, shift: u32) -> i32 {
    if threshold == 0 {
        return 0;
    }
    let magnitude = diff.abs().min((threshold - (diff.abs() >> shift)).max(0));
    if diff < 0 { -magnitude } else { magnitude }
}

#[allow(clippy::needless_range_loop)] // mirrors libaom's indexing
fn filter(
    n: usize,
    src: &[i16],
    stride: usize,
    origin: usize,
    args: &CdefArgs,
    dst: &mut [u8],
    dst_stride: usize,
) {
    let (use_pri, use_sec) = (args.pri != 0, args.sec != 0);
    for r in 0..n {
        for c in 0..n {
            let base = origin + r * stride + c;
            let x = i32::from(src[base]);
            let (mut sum, mut lo, mut hi) = (0i32, x, x);
            let mut take = |offset: isize, strength: i16, shift: u32, weight: i16| {
                for o in [offset, -offset] {
                    let p =
                        i32::from(src[base.checked_add_signed(o).expect("tap inside the source")]);
                    sum += i32::from(weight) * constrain(p - x, i32::from(strength), shift);
                    lo = lo.min(p);
                    if p != i32::from(CDEF_UNAVAILABLE) {
                        hi = hi.max(p);
                    }
                }
            };
            for k in 0..2 {
                if use_pri {
                    take(args.pri_off[k], args.pri, args.pri_shift, args.pri_taps[k]);
                }
                if use_sec {
                    for &offset in &args.sec_off[k] {
                        take(offset, args.sec, args.sec_shift, SEC_TAPS[k]);
                    }
                }
            }
            let mut y = x + ((8 + sum - i32::from(sum < 0)) >> 4);
            if use_pri && use_sec {
                y = y.clamp(lo, hi);
            }
            dst[r * dst_stride + c] = y as u8;
        }
    }
}

/// 8x8 blocks.
fn block8(
    src: &[i16],
    stride: usize,
    origin: usize,
    args: &CdefArgs,
    dst: &mut [u8],
    dst_stride: usize,
) {
    filter(8, src, stride, origin, args, dst, dst_stride);
}

/// 4x4 blocks.
fn block4(
    src: &[i16],
    stride: usize,
    origin: usize,
    args: &CdefArgs,
    dst: &mut [u8],
    dst_stride: usize,
) {
    filter(4, src, stride, origin, args, dst, dst_stride);
}
