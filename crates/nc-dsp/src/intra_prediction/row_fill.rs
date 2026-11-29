//! Axis-aligned intra prediction that repeats a left sample across each row.
//! The Arm schedule broadcasts lanes from the 16-byte left edge as in
//! libavc's `ih264_intra_pred_luma_16x16_mode_horz_av8`. See `THIRD_PARTY.md`.

use nc_common::{PlaneViewMut, Sample};

/// Fill a 16×16 block by repeating one left sample per row. If `REVERSED`
/// is true, the left samples are in bottom-to-top order.
///
/// # Panics
///
/// If the destination is not a 16×16 block.
#[inline]
#[allow(unsafe_code)]
pub fn fill_left_16x16<T: Sample, const REVERSED: bool>(
    dst: &mut PlaneViewMut<'_, T>,
    left: &[T; 16],
) {
    assert!(dst.width() == 16 && dst.height() == 16);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    if T::BYTES == 1 {
        // SAFETY: the sealed one-byte Sample is u8. The left edge has 16
        // readable bytes and the checked view covers all output rows.
        unsafe {
            let stride = dst.stride();
            horizontal_neon::<REVERSED>(
                dst.data_mut().as_mut_ptr().cast(),
                stride,
                left.as_ptr().cast(),
            );
        }
        return;
    }
    for (lane, &value) in left.iter().enumerate() {
        let row = if REVERSED { 15 - lane } else { lane };
        dst.row_mut(row).fill(value);
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
#[allow(
    unsafe_code,
    clippy::inline_always,
    reason = "combine row stores when the destination stride is constant"
)]
#[inline(always)]
unsafe fn horizontal_neon<const REVERSED: bool>(dst: *mut u8, stride: usize, left: *const u8) {
    use core::arch::aarch64::{vdupq_laneq_u8, vld1q_u8, vst1q_u8};

    // SAFETY: the caller checked the 16-byte left edge and all output rows.
    unsafe {
        let edge = vld1q_u8(left);
        macro_rules! rows {
            ($($lane:literal),+) => {
                $(
                    let row = if REVERSED { 15 - $lane } else { $lane };
                    vst1q_u8(dst.add(row * stride), vdupq_laneq_u8::<$lane>(edge));
                )+
            };
        }
        rows!(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15);
    }
}

/// Prepared values for a DC or axial predictor.
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy)]
pub(crate) enum ByteRows<'a> {
    Constant(u8),
    Above(&'a [u8; super::EDGE_LEN]),
    Left(&'a [u8; super::EDGE_LEN]),
}

/// Reuse a packed row or broadcast four left samples at a time. The
/// four-row schedule follows the H, V and DC stores in dav1d 1.5.4
/// (BSD-2-Clause, see `THIRD_PARTY.md`).
///
/// # Safety
///
/// The CPU supports AVX2 and the height comes from a prepared AV1 block.
#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
pub(super) unsafe fn predict_byte_rows(
    rows: ByteRows<'_>,
    (width, height): (usize, usize),
    dst: &mut PlaneViewMut<'_>,
) {
    assert!(
        dst.width() == width && dst.height() == height,
        "intra destination size"
    );
    let stride = dst.stride();
    let out = dst.data_mut().as_mut_ptr();
    // SAFETY: both the prepared edges and the checked destination cover
    // the block. The only callers select this for AVX2 and Ice Lake.
    unsafe {
        match width {
            4 => write_byte_rows::<4>(out, stride, height, rows),
            8 => write_byte_rows::<8>(out, stride, height, rows),
            16 => write_byte_rows::<16>(out, stride, height, rows),
            32 => write_byte_rows::<32>(out, stride, height, rows),
            64 => write_byte_rows::<64>(out, stride, height, rows),
            _ => unreachable!("AV1 intra prediction width"),
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
#[target_feature(enable = "avx2")]
#[inline(never)]
unsafe fn write_byte_rows<const WIDTH: usize>(
    dst: *mut u8,
    stride: usize,
    height: usize,
    rows: ByteRows<'_>,
) {
    use core::arch::x86_64::{
        _mm_cvtsi32_si128, _mm_cvtsi64_si128, _mm_loadu_si128, _mm256_castsi128_si256,
        _mm256_loadu_si256, _mm256_set1_epi8, _mm256_setzero_si256,
    };

    // SAFETY: the caller supplies all complete destination rows and a
    // prepared edge of at least each legal block side. Legal heights
    // are multiples of four.
    unsafe {
        let zero = _mm256_setzero_si256();
        let (low, high) = match rows {
            ByteRows::Constant(dc) => {
                let value = _mm256_set1_epi8(dc as i8);
                (value, value)
            }
            ByteRows::Above(above) => {
                let above = above.as_ptr();
                let low = match WIDTH {
                    4 => _mm256_castsi128_si256(_mm_cvtsi32_si128(
                        above.cast::<i32>().read_unaligned(),
                    )),
                    8 => _mm256_castsi128_si256(_mm_cvtsi64_si128(
                        above.cast::<i64>().read_unaligned(),
                    )),
                    16 => _mm256_castsi128_si256(_mm_loadu_si128(above.cast())),
                    _ => _mm256_loadu_si256(above.cast()),
                };
                let high = if WIDTH == 64 {
                    _mm256_loadu_si256(above.add(32).cast())
                } else {
                    zero
                };
                (low, high)
            }
            ByteRows::Left(left) => {
                let mut row = 0;
                while row < height {
                    let dst = dst.add(row * stride);
                    let left = left.as_ptr().add(row);
                    for lane in 0..4 {
                        let value = _mm256_set1_epi8(*left.add(lane) as i8);
                        write_byte_row::<WIDTH>(dst.add(lane * stride), value, value);
                    }
                    row += 4;
                }
                return;
            }
        };
        let mut row = 0;
        while row < height {
            let dst = dst.add(row * stride);
            for lane in 0..4 {
                write_byte_row::<WIDTH>(dst.add(lane * stride), low, high);
            }
            row += 4;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn write_byte_row<const WIDTH: usize>(
    dst: *mut u8,
    low: core::arch::x86_64::__m256i,
    high: core::arch::x86_64::__m256i,
) {
    use core::arch::x86_64::{
        _mm_cvtsi128_si32, _mm_cvtsi128_si64, _mm_storeu_si128, _mm256_castsi256_si128,
        _mm256_storeu_si256,
    };
    // SAFETY: dst has WIDTH writable samples.
    unsafe {
        match WIDTH {
            4 => dst
                .cast::<i32>()
                .write_unaligned(_mm_cvtsi128_si32(_mm256_castsi256_si128(low))),
            8 => dst
                .cast::<i64>()
                .write_unaligned(_mm_cvtsi128_si64(_mm256_castsi256_si128(low))),
            16 => _mm_storeu_si128(dst.cast(), _mm256_castsi256_si128(low)),
            _ => {
                _mm256_storeu_si256(dst.cast(), low);
                if WIDTH == 64 {
                    _mm256_storeu_si256(dst.add(32).cast(), high);
                }
            }
        }
    }
}
