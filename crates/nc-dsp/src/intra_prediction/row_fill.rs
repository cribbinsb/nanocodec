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
