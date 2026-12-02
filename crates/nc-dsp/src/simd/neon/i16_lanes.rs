//! The NEON 16-bit lane types' arithmetic: [`I16Lanes`] for `I16x8` (with its
//! SVE2 variant) and `I16x4`.

use super::super::I16Lanes;
use super::{I16x4, I16x8Kernel, round_shift_narrow, round_shift_narrow_pair, u8x4_bits};
use core::arch::aarch64::{
    int32x4_t, vabs_s16, vabsq_s16, vadd_s16, vaddlvq_s32, vaddq_s16, vaddw_s16, vbsl_s16,
    vbslq_s16, vcltz_s16, vcltzq_s16, vcombine_s16, vcreate_u8, vdup_n_s16, vdup_n_u8, vdupq_n_s16,
    vdupq_n_s32, vextq_s16, vget_lane_u32, vget_low_s16, vld1_s16, vld1_u8, vld1q_s16, vmax_s16,
    vmaxq_s16, vmin_s16, vminq_s16, vmlal_high_lane_s16, vmlal_high_laneq_s16, vmlal_high_n_s16,
    vmlal_high_s16, vmlal_lane_s16, vmlal_laneq_s16, vmlal_n_s16, vmlal_s16, vmlal_u8, vmovl_u8,
    vmul_s16, vmull_high_lane_s16, vmull_high_laneq_s16, vmull_high_s16, vmull_lane_s16,
    vmull_laneq_s16, vmull_s16, vmull_u8, vmulq_s16, vneg_s16, vnegq_s16, vpadalq_s16, vqadd_s16,
    vqaddq_s16, vqmovun_s16, vqrdmulh_s16, vqrdmulhq_s16, vreinterpret_s16_u16,
    vreinterpret_u16_s16, vreinterpret_u32_u8, vreinterpretq_s16_u16, vreinterpretq_u16_s16,
    vshl_s16, vshl_u16, vshlq_s16, vshlq_u16, vst1_s16, vst1_u8, vst1q_s16, vsub_s16, vsubq_s16,
};

impl<const SVE2: bool> I16Lanes for I16x8Kernel<SVE2> {
    const LANES: usize = 8;
    type Acc = [int32x4_t; 2];

    #[inline(always)]
    fn min(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vminq_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn max(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vmaxq_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn abs(self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vabsq_s16(self.0)) }
    }

    #[inline(always)]
    fn with_sign_of(self, like: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vbslq_s16(vcltzq_s16(like.0), vnegq_s16(self.0), self.0)) }
    }

    #[inline(always)]
    fn splat(value: i16) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vdupq_n_s16(value)) }
    }

    #[inline(always)]
    fn load_u8(src: &[u8]) -> Self {
        let src = &src[..8];
        // SAFETY: NEON kernels only; `src` holds 8 bytes.
        unsafe { Self(vreinterpretq_s16_u16(vmovl_u8(vld1_u8(src.as_ptr())))) }
    }

    #[inline(always)]
    fn pair_sum_u8(src: &[u8]) -> Self {
        use core::arch::aarch64::{vld1q_u8, vpaddlq_u8};
        let src = &src[..16];
        // SAFETY: NEON kernels only; `src` holds 16 bytes.
        unsafe { Self(vreinterpretq_s16_u16(vpaddlq_u8(vld1q_u8(src.as_ptr())))) }
    }

    #[inline(always)]
    fn load_i8(src: &[i8]) -> Self {
        use core::arch::aarch64::{vld1_s8, vmovl_s8};
        let src = &src[..8];
        // SAFETY: NEON kernels only; `src` holds 8 bytes.
        unsafe { Self(vmovl_s8(vld1_s8(src.as_ptr()))) }
    }

    #[inline(always)]
    fn store_i8(self, dst: &mut [i8]) {
        use core::arch::aarch64::{vqmovn_s16, vst1_s8};
        let dst = &mut dst[..8];
        // SAFETY: NEON kernels only; `dst` holds 8 bytes.
        unsafe { vst1_s8(dst.as_mut_ptr(), vqmovn_s16(self.0)) }
    }

    #[inline(always)]
    fn load(src: &[i16]) -> Self {
        let src = &src[..8];
        // SAFETY: NEON kernels only; `src` holds 8 values.
        unsafe { Self(vld1q_s16(src.as_ptr())) }
    }

    #[inline(always)]
    fn pair_avg_u16(pairs: &[u16]) -> Self {
        use core::arch::aarch64::{vld2q_u16, vrhaddq_u16};
        let pairs = &pairs[..16];
        // SAFETY: NEON kernels only; `pairs` holds 16 `u16` elements.
        unsafe {
            let deint = vld2q_u16(pairs.as_ptr());
            Self(vreinterpretq_s16_u16(vrhaddq_u16(deint.0, deint.1)))
        }
    }

    #[inline(always)]
    fn store(self, dst: &mut [i16]) {
        let dst = &mut dst[..8];
        // SAFETY: NEON kernels only; `dst` holds 8 values.
        unsafe { vst1q_s16(dst.as_mut_ptr(), self.0) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vaddq_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn add_sat(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vqaddq_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vsubq_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vmulq_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn mul_q15_round(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vqrdmulhq_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sra(self, bits: u32) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vshlq_s16(self.0, vdupq_n_s16(-(bits as i16)))) }
    }

    #[inline(always)]
    fn srl(self, bits: u32) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe {
            Self(vreinterpretq_s16_u16(vshlq_u16(
                vreinterpretq_u16_s16(self.0),
                vdupq_n_s16(-(bits as i16)),
            )))
        }
    }

    #[inline(always)]
    fn clamp_u8(self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe {
            Self(vmaxq_s16(
                vminq_s16(self.0, vdupq_n_s16(255)),
                vdupq_n_s16(0),
            ))
        }
    }

    #[inline(always)]
    fn mul_add_u8_pair(a: &[u8], b: &[u8], wa: u8, wb: u8) -> Self {
        let (a, b) = (&a[..8], &b[..8]);
        // SAFETY: NEON kernels only; `a` and `b` hold 8 bytes. The sum is at
        // most 128·255, so the unsigned 16-bit lanes reinterpret exactly.
        unsafe {
            let sum = vmlal_u8(
                vmull_u8(vld1_u8(a.as_ptr()), vdup_n_u8(wa)),
                vld1_u8(b.as_ptr()),
                vdup_n_u8(wb),
            );
            Self(vreinterpretq_s16_u16(sum))
        }
    }

    #[inline(always)]
    fn store_u8_sat(self, dst: &mut [u8]) {
        let dst = &mut dst[..8];
        // SAFETY: NEON kernels only; `dst` holds 8 bytes.
        unsafe { vst1_u8(dst.as_mut_ptr(), vqmovun_s16(self.0)) }
    }

    #[inline(always)]
    fn acc_zero() -> Self::Acc {
        // SAFETY: NEON kernels only (module docs).
        unsafe { [vdupq_n_s32(0); 2] }
    }

    #[inline(always)]
    fn acc_mul_add(acc: Self::Acc, a: Self, coeff: i16) -> Self::Acc {
        // SAFETY: NEON kernels only (module docs).
        unsafe {
            [
                vmlal_n_s16(acc[0], vget_low_s16(a.0), coeff),
                vmlal_high_n_s16(acc[1], a.0, coeff),
            ]
        }
    }

    #[inline(always)]
    fn acc_vec_mul_add2(a: Self, wa: Self, b: Self, wb: Self) -> Self::Acc {
        // SAFETY: NEON kernels only (module docs).
        unsafe {
            [
                vmlal_s16(
                    vmull_s16(vget_low_s16(a.0), vget_low_s16(wa.0)),
                    vget_low_s16(b.0),
                    vget_low_s16(wb.0),
                ),
                vmlal_high_s16(vmull_high_s16(a.0, wa.0), b.0, wb.0),
            ]
        }
    }

    #[inline(always)]
    fn acc_vec_fma2(acc: Self::Acc, a: Self, wa: Self, b: Self, wb: Self) -> Self::Acc {
        // SAFETY: NEON kernels only (module docs).
        unsafe {
            [
                vmlal_s16(
                    vmlal_s16(acc[0], vget_low_s16(a.0), vget_low_s16(wa.0)),
                    vget_low_s16(b.0),
                    vget_low_s16(wb.0),
                ),
                vmlal_high_s16(vmlal_high_s16(acc[1], a.0, wa.0), b.0, wb.0),
            ]
        }
    }

    #[inline(always)]
    fn acc_add(acc: Self::Acc, a: Self) -> Self::Acc {
        // SAFETY: NEON kernels only (module docs).
        unsafe { [vpadalq_s16(acc[0], a.0), acc[1]] }
    }

    #[inline(always)]
    fn acc_add_sq(acc: Self::Acc, a: Self) -> Self::Acc {
        #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
        if SVE2 {
            // SAFETY: the SVE2 caller selected this lane type after detection.
            // Its SSE accumulator starts at zero and holds squared byte
            // differences for an 8×64 block at most. Each low word remains
            // below i32::MAX and the other words stay zero.
            return [
                unsafe { crate::simd::sve2::add_squares(acc[0], a.0) },
                acc[1],
            ];
        }
        // SAFETY: NEON kernels only (module docs).
        unsafe {
            [
                vmlal_s16(acc[0], vget_low_s16(a.0), vget_low_s16(a.0)),
                vmlal_high_s16(acc[1], a.0, a.0),
            ]
        }
    }

    #[inline(always)]
    fn acc_round_shift_store_u8(acc: Self::Acc, round: i32, shift: u32, dst: &mut [u8]) {
        let dst = &mut dst[..8];
        let words = round_shift_narrow_pair(acc[0], acc[1], round, shift);
        // SAFETY: NEON kernels only; `dst` holds 8 bytes.
        unsafe {
            vst1_u8(dst.as_mut_ptr(), vqmovun_s16(words));
        }
    }

    #[inline(always)]
    fn acc_round_shift_narrow(acc: Self::Acc, round: i32, shift: u32) -> Self {
        Self(round_shift_narrow_pair(acc[0], acc[1], round, shift))
    }

    #[inline(always)]
    fn acc_sum(acc: Self::Acc) -> i64 {
        // SAFETY: NEON kernels only (module docs).
        unsafe { vaddlvq_s32(acc[0]) + vaddlvq_s32(acc[1]) }
    }

    const FAST_HORIZ_EXT: bool = true;

    #[inline(always)]
    fn horiz_taps_acc<const N: usize>(
        s0: Self,
        s_last: Self,
        six_x: bool,
        cx: &[i16; N],
    ) -> Self::Acc {
        // SAFETY: NEON kernels only (module docs); `cx` has length `N` (4 or 8).
        unsafe {
            if N == 4 {
                let taps = vld1_s16(cx.as_ptr());
                let s1_hi = vextq_s16::<5>(s_last.0, s_last.0);
                let v1 = vextq_s16::<1>(s0.0, s1_hi);
                let v2 = vextq_s16::<2>(s0.0, s1_hi);
                let mut lo = vmull_lane_s16::<0>(vget_low_s16(s0.0), taps);
                let mut hi = vmull_high_lane_s16::<0>(s0.0, taps);
                lo = vmlal_lane_s16::<1>(lo, vget_low_s16(v1), taps);
                hi = vmlal_high_lane_s16::<1>(hi, v1, taps);
                lo = vmlal_lane_s16::<2>(lo, vget_low_s16(v2), taps);
                hi = vmlal_high_lane_s16::<2>(hi, v2, taps);
                lo = vmlal_lane_s16::<3>(lo, vget_low_s16(s_last.0), taps);
                hi = vmlal_high_lane_s16::<3>(hi, s_last.0, taps);
                [lo, hi]
            } else {
                let taps = vld1q_s16(cx.as_ptr());
                let s1_hi = vextq_s16::<1>(s_last.0, s_last.0);
                let v1 = vextq_s16::<1>(s0.0, s1_hi);
                let v2 = vextq_s16::<2>(s0.0, s1_hi);
                let v3 = vextq_s16::<3>(s0.0, s1_hi);
                let v4 = vextq_s16::<4>(s0.0, s1_hi);
                let v5 = vextq_s16::<5>(s0.0, s1_hi);
                let v6 = vextq_s16::<6>(s0.0, s1_hi);
                if six_x {
                    let mut lo = vmull_laneq_s16::<1>(vget_low_s16(v1), taps);
                    let mut hi = vmull_high_laneq_s16::<1>(v1, taps);
                    lo = vmlal_laneq_s16::<2>(lo, vget_low_s16(v2), taps);
                    hi = vmlal_high_laneq_s16::<2>(hi, v2, taps);
                    lo = vmlal_laneq_s16::<3>(lo, vget_low_s16(v3), taps);
                    hi = vmlal_high_laneq_s16::<3>(hi, v3, taps);
                    lo = vmlal_laneq_s16::<4>(lo, vget_low_s16(v4), taps);
                    hi = vmlal_high_laneq_s16::<4>(hi, v4, taps);
                    lo = vmlal_laneq_s16::<5>(lo, vget_low_s16(v5), taps);
                    hi = vmlal_high_laneq_s16::<5>(hi, v5, taps);
                    lo = vmlal_laneq_s16::<6>(lo, vget_low_s16(v6), taps);
                    hi = vmlal_high_laneq_s16::<6>(hi, v6, taps);
                    [lo, hi]
                } else {
                    let mut lo = vmull_laneq_s16::<0>(vget_low_s16(s0.0), taps);
                    let mut hi = vmull_high_laneq_s16::<0>(s0.0, taps);
                    lo = vmlal_laneq_s16::<1>(lo, vget_low_s16(v1), taps);
                    hi = vmlal_high_laneq_s16::<1>(hi, v1, taps);
                    lo = vmlal_laneq_s16::<2>(lo, vget_low_s16(v2), taps);
                    hi = vmlal_high_laneq_s16::<2>(hi, v2, taps);
                    lo = vmlal_laneq_s16::<3>(lo, vget_low_s16(v3), taps);
                    hi = vmlal_high_laneq_s16::<3>(hi, v3, taps);
                    lo = vmlal_laneq_s16::<4>(lo, vget_low_s16(v4), taps);
                    hi = vmlal_high_laneq_s16::<4>(hi, v4, taps);
                    lo = vmlal_laneq_s16::<5>(lo, vget_low_s16(v5), taps);
                    hi = vmlal_high_laneq_s16::<5>(hi, v5, taps);
                    lo = vmlal_laneq_s16::<6>(lo, vget_low_s16(v6), taps);
                    hi = vmlal_high_laneq_s16::<6>(hi, v6, taps);
                    lo = vmlal_laneq_s16::<7>(lo, vget_low_s16(s_last.0), taps);
                    hi = vmlal_high_laneq_s16::<7>(hi, s_last.0, taps);
                    [lo, hi]
                }
            }
        }
    }

    #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
    #[inline(always)]
    unsafe fn horizontal_dot_8tap(
        src: *const i16,
        taps: [i16; 8],
        round: i32,
        shift: u32,
    ) -> Option<Self> {
        if SVE2 {
            // SAFETY: the SVE2 table was selected and the caller checked the row.
            let (lo, hi) = unsafe { crate::simd::sve2::horizontal_8tap(src, &taps) };
            Some(Self::acc_round_shift_narrow([lo, hi], round, shift))
        } else {
            None
        }
    }
}

impl I16Lanes for I16x4 {
    const LANES: usize = 4;
    type Acc = int32x4_t;

    #[inline(always)]
    fn min(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vmin_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn max(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vmax_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn abs(self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vabs_s16(self.0)) }
    }

    #[inline(always)]
    fn with_sign_of(self, like: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vbsl_s16(vcltz_s16(like.0), vneg_s16(self.0), self.0)) }
    }

    #[inline(always)]
    fn splat(value: i16) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vdup_n_s16(value)) }
    }

    #[inline(always)]
    fn load_u8(src: &[u8]) -> Self {
        let bits = u8x4_bits(src);
        // SAFETY: NEON kernels only (module docs).
        unsafe {
            Self(vget_low_s16(vreinterpretq_s16_u16(vmovl_u8(vcreate_u8(
                bits,
            )))))
        }
    }

    #[inline(always)]
    fn load(src: &[i16]) -> Self {
        let src = &src[..4];
        // SAFETY: NEON kernels only; `src` holds 4 values.
        unsafe { Self(vld1_s16(src.as_ptr())) }
    }

    #[inline(always)]
    fn store(self, dst: &mut [i16]) {
        let dst = &mut dst[..4];
        // SAFETY: NEON kernels only; `dst` holds 4 values.
        unsafe { vst1_s16(dst.as_mut_ptr(), self.0) }
    }

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vadd_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn add_sat(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vqadd_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vsub_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn mul(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vmul_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn mul_q15_round(self, other: Self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vqrdmulh_s16(self.0, other.0)) }
    }

    #[inline(always)]
    fn sra(self, bits: u32) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vshl_s16(self.0, vdup_n_s16(-(bits as i16)))) }
    }

    #[inline(always)]
    fn srl(self, bits: u32) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe {
            Self(vreinterpret_s16_u16(vshl_u16(
                vreinterpret_u16_s16(self.0),
                vdup_n_s16(-(bits as i16)),
            )))
        }
    }

    #[inline(always)]
    fn clamp_u8(self) -> Self {
        // SAFETY: NEON kernels only (module docs).
        unsafe { Self(vmax_s16(vmin_s16(self.0, vdup_n_s16(255)), vdup_n_s16(0))) }
    }

    #[inline(always)]
    fn store_u8_sat(self, dst: &mut [u8]) {
        // SAFETY: NEON kernels only (module docs).
        let bytes = unsafe {
            vget_lane_u32::<0>(vreinterpret_u32_u8(vqmovun_s16(vcombine_s16(
                self.0, self.0,
            ))))
        };
        dst[..4].copy_from_slice(&bytes.to_le_bytes());
    }

    #[inline(always)]
    fn acc_zero() -> Self::Acc {
        // SAFETY: NEON kernels only (module docs).
        unsafe { vdupq_n_s32(0) }
    }

    #[inline(always)]
    fn acc_mul_add(acc: Self::Acc, a: Self, coeff: i16) -> Self::Acc {
        // SAFETY: NEON kernels only (module docs).
        unsafe { vmlal_n_s16(acc, a.0, coeff) }
    }

    #[inline(always)]
    fn acc_vec_mul_add2(a: Self, wa: Self, b: Self, wb: Self) -> Self::Acc {
        // SAFETY: NEON kernels only (module docs).
        unsafe { vmlal_s16(vmull_s16(a.0, wa.0), b.0, wb.0) }
    }

    #[inline(always)]
    fn acc_vec_fma2(acc: Self::Acc, a: Self, wa: Self, b: Self, wb: Self) -> Self::Acc {
        // SAFETY: NEON kernels only (module docs).
        unsafe { vmlal_s16(vmlal_s16(acc, a.0, wa.0), b.0, wb.0) }
    }

    #[inline(always)]
    fn acc_add(acc: Self::Acc, a: Self) -> Self::Acc {
        // SAFETY: NEON kernels only (module docs).
        unsafe { vaddw_s16(acc, a.0) }
    }

    #[inline(always)]
    fn acc_add_sq(acc: Self::Acc, a: Self) -> Self::Acc {
        // SAFETY: NEON kernels only (module docs).
        unsafe { vmlal_s16(acc, a.0, a.0) }
    }

    #[inline(always)]
    fn acc_round_shift_store_u8(acc: Self::Acc, round: i32, shift: u32, dst: &mut [u8]) {
        let v = round_shift_narrow(acc, round, shift);
        // SAFETY: NEON kernels only (module docs).
        let bytes =
            unsafe { vget_lane_u32::<0>(vreinterpret_u32_u8(vqmovun_s16(vcombine_s16(v, v)))) };
        dst[..4].copy_from_slice(&bytes.to_le_bytes());
    }

    #[inline(always)]
    fn acc_round_shift_narrow(acc: Self::Acc, round: i32, shift: u32) -> Self {
        Self(round_shift_narrow(acc, round, shift))
    }

    #[inline(always)]
    fn acc_sum(acc: Self::Acc) -> i64 {
        // SAFETY: NEON kernels only (module docs).
        unsafe { vaddlvq_s32(acc) }
    }
}
