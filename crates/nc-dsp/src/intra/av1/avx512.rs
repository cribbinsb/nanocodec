//! AVX-512F/BW/VL AV1 intra prediction kernels:
//! - 32-lane `Paeth` and `Smooth`/`SmoothVertical`/`SmoothHorizontal` on
//!   blocks of side >= 32 (one ZMM register per 32 pixels, single-instruction
//!   `vpmovwb` narrowing store);
//! - 64-byte `step64` directional interpolation run (`_mm512_maddubs_epi16` +
//!   `_mm512_mulhrs_epi16` + `_mm512_packus_epi16`) for 64-wide directional
//!   blocks, delegating narrower runs to AVX2.

#![allow(clippy::inline_always)]

use core::arch::x86_64::{
    __m512i, _mm256_loadu_si256, _mm256_storeu_si256, _mm512_add_epi16, _mm512_and_si512,
    _mm512_avg_epu16, _mm512_cvtepi16_epi8, _mm512_cvtepu8_epi16, _mm512_loadu_si512,
    _mm512_maddubs_epi16, _mm512_mulhrs_epi16, _mm512_mullo_epi16, _mm512_packus_epi16,
    _mm512_set1_epi16, _mm512_srli_epi16, _mm512_storeu_si512, _mm512_sub_epi16,
    _mm512_unpackhi_epi8, _mm512_unpacklo_epi8, _mm512_xor_si512,
};

use nc_common::PlaneViewMut;

use crate::intra::shared::directional::DirectionalKernels;
use crate::intra::shared::{IntraEdges, IntraMode, SMOOTH_SHIFT, smooth_weights};

const WIDE_STEP: usize = 64;
const STEP32: usize = 32;
const WEIGHT_SUM: i16 = 32;
const ROUND2_5: i16 = 1 << 10;
const SMOOTH_ROUND: i16 = 1 << (SMOOTH_SHIFT - 1);

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(crate) unsafe fn smooth_paeth(edges: &IntraEdges, mode: IntraMode, dst: &mut PlaneViewMut<'_>) {
    use crate::simd::avx512_i16::I16x32;

    let n = edges.size();
    // SAFETY: AVX-512F/BW/VL (and AVX2) are enabled.
    unsafe {
        if n < STEP32 {
            super::avx2::smooth_paeth(edges, mode, dst);
            return;
        }
        match mode {
            IntraMode::Paeth => super::generic::paeth::<I16x32>(edges, dst),
            IntraMode::Smooth => smooth_rows(edges, IntraMode::Smooth, dst),
            IntraMode::SmoothVertical => smooth_rows(edges, IntraMode::SmoothVertical, dst),
            _ => smooth_rows(edges, IntraMode::SmoothHorizontal, dst),
        }
    }
}

#[derive(Clone, Copy)]
struct SmoothRow {
    wy: i16,
    vertical: i16,
    slope: i16,
    horizontal: i16,
}

impl SmoothRow {
    #[inline(always)]
    fn new(wy: u8, left: u8, bottom: u8, right: u8) -> Self {
        let scale = 1u16 << SMOOTH_SHIFT;
        Self {
            wy: i16::from(wy),
            vertical: ((scale - u16::from(wy)) * u16::from(bottom)) as i16,
            slope: (u16::from(left).wrapping_sub(u16::from(right))) as i16,
            horizontal: (scale * u16::from(right)) as i16,
        }
    }
}

#[inline(always)]
unsafe fn smooth32(mode: IntraMode, row: SmoothRow, top: __m512i, wx: __m512i) -> __m512i {
    // SAFETY: AVX-512F/BW enabled (caller contract).
    unsafe {
        let vertical = _mm512_add_epi16(
            _mm512_mullo_epi16(top, _mm512_set1_epi16(row.wy)),
            _mm512_set1_epi16(row.vertical),
        );
        let horizontal = _mm512_add_epi16(
            _mm512_mullo_epi16(wx, _mm512_set1_epi16(row.slope)),
            _mm512_set1_epi16(row.horizontal),
        );
        let sum = match mode {
            IntraMode::Smooth => {
                let carry =
                    _mm512_and_si512(_mm512_xor_si512(vertical, horizontal), _mm512_set1_epi16(1));
                _mm512_sub_epi16(_mm512_avg_epu16(vertical, horizontal), carry)
            }
            IntraMode::SmoothVertical => vertical,
            _ => horizontal,
        };
        _mm512_srli_epi16::<8>(_mm512_add_epi16(sum, _mm512_set1_epi16(SMOOTH_ROUND)))
    }
}

#[inline(always)]
unsafe fn smooth_rows(edges: &IntraEdges, mode: IntraMode, dst: &mut PlaneViewMut<'_>) {
    let n = edges.size();
    assert!(n >= STEP32 && dst.width() == n && dst.height() == n);
    let (above, left) = (edges.above_row(), edges.left_column());
    let weights = smooth_weights(n);
    let (bottom, right) = (left[n - 1], above[n - 1]);
    // SAFETY: AVX-512F/BW/VL enabled; every 32-byte load/store is checked.
    unsafe {
        for (y, (&wy, &l)) in weights.iter().zip(left).enumerate() {
            let row = SmoothRow::new(wy, l, bottom, right);
            let out = &mut dst.row_mut(y)[..n];
            for x0 in (0..n).step_by(STEP32) {
                let top =
                    _mm512_cvtepu8_epi16(_mm256_loadu_si256(above[x0..][..STEP32].as_ptr().cast()));
                let wx = _mm512_cvtepu8_epi16(_mm256_loadu_si256(
                    weights[x0..][..STEP32].as_ptr().cast(),
                ));
                let value = smooth32(mode, row, top, wx);
                _mm256_storeu_si256(
                    out[x0..][..STEP32].as_mut_ptr().cast(),
                    _mm512_cvtepi16_epi8(value),
                );
            }
        }
    }
}

#[inline(always)]
unsafe fn step64(window: &[u8], pair: i16, out: &mut [u8]) {
    let (window, out) = (&window[..=WIDE_STEP], &mut out[..WIDE_STEP]);
    // SAFETY: AVX-512F/BW enabled; slices hold 65 and 64 bytes.
    unsafe {
        let (weights, round) = (_mm512_set1_epi16(pair), _mm512_set1_epi16(ROUND2_5));
        let a = _mm512_loadu_si512(window.as_ptr().cast());
        let b = _mm512_loadu_si512(window[1..].as_ptr().cast());
        let low = _mm512_maddubs_epi16(_mm512_unpacklo_epi8(a, b), weights);
        let high = _mm512_maddubs_epi16(_mm512_unpackhi_epi8(a, b), weights);
        let packed = _mm512_packus_epi16(
            _mm512_mulhrs_epi16(low, round),
            _mm512_mulhrs_epi16(high, round),
        );
        _mm512_storeu_si512(out.as_mut_ptr().cast(), packed);
    }
}

struct Avx512Directional;

impl DirectionalKernels for Avx512Directional {
    #[inline(always)]
    fn run(window: &[u8], weight: usize, out: &mut [u8]) {
        let len = out.len();
        if len >= WIDE_STEP {
            assert_eq!(window.len(), len + 1);
            let far = weight as i16;
            let pair = (far << 8) | (WEIGHT_SUM - far);
            let mut done = 0;
            // SAFETY: AVX-512F/BW/VL enabled (caller's target feature).
            unsafe {
                while done + WIDE_STEP <= len {
                    step64(&window[done..], pair, &mut out[done..]);
                    done += WIDE_STEP;
                }
                if done < len {
                    crate::intra::runs::avx2::run2(&window[done..], weight, &mut out[done..]);
                }
            }
            return;
        }
        // SAFETY: AVX2 is part of AVX-512.
        unsafe { crate::intra::runs::avx2::run2(window, weight, out) }
    }

    #[inline(always)]
    fn store_transposed(columns: &[u8], side: usize, dst: &mut PlaneViewMut<'_>) {
        // SAFETY: AVX2 is part of AVX-512.
        unsafe {
            super::generic::store_transposed::<crate::deblock::bytes::avx2::B>(columns, side, dst);
        }
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vl")]
pub(crate) unsafe fn predict_angle(edges: &IntraEdges, angle: u16, dst: &mut PlaneViewMut<'_>) {
    edges.predict_angle_with::<Avx512Directional>(angle, dst);
}
