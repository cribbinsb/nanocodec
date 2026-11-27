//! Shared AV2 butterflies on the decoder's column-major 2:1 rectangles.

use nc_common::PlaneViewMut;

use super::{RectTxSize, TxClass, first_pass_rows};
use crate::av2_txfm::generic;
use crate::simd::I32Lanes;
#[cfg(target_arch = "x86_64")]
use crate::simd::avx2::{I32x4, I32x8 as Wide};
#[cfg(target_arch = "aarch64")]
use crate::simd::neon::I32x4;
#[cfg(target_arch = "wasm32")]
use crate::simd::simd128::I32x4;
use crate::{BlockSize, Dsp, Isa};

#[cfg(not(target_arch = "x86_64"))]
type Wide = I32x4;

pub(super) fn try_add(
    dsp: &Dsp,
    dst: &mut [u8],
    (offset, stride): (usize, usize),
    coefficients: &mut [i16],
    size: RectTxSize,
    eob: u16,
) -> bool {
    if dsp.isa() == Isa::Scalar {
        return false;
    }
    let (width, height) = (size.width(), size.height());
    // The 181/256 scaling flag also covers 8:1 blocks. Only the six
    // 2:1 shapes with both sides at most 32 use this kernel.
    if width.max(height) > 32 || width.max(height) != 2 * width.min(height) {
        return false;
    }
    let view = &mut PlaneViewMut::new(&mut dst[offset..], stride, width, height)
        .expect("AV2 transform block outside its plane");
    let rows = first_pass_rows(size, TxClass::TwoD, eob);
    let [first, second] = size.info().shifts.map(u32::from);
    let shifts = (first, second);
    // SAFETY: the destination view and scan bounds are validated, and the
    // dispatch selected an ISA covering this architecture's lanes.
    unsafe {
        match size {
            RectTxSize::Tx4x8 => add::<I32x4, 4, 8, 32>(dsp, view, coefficients, rows, shifts),
            RectTxSize::Tx8x4 => add::<I32x4, 8, 4, 32>(dsp, view, coefficients, rows, shifts),
            RectTxSize::Tx8x16 => add::<Wide, 8, 16, 128>(dsp, view, coefficients, rows, shifts),
            RectTxSize::Tx16x8 => add::<Wide, 16, 8, 128>(dsp, view, coefficients, rows, shifts),
            RectTxSize::Tx16x32 => add::<Wide, 16, 32, 512>(dsp, view, coefficients, rows, shifts),
            RectTxSize::Tx32x16 => add::<Wide, 32, 16, 512>(dsp, view, coefficients, rows, shifts),
            _ => unreachable!("checked 2:1 rectangle"),
        }
    }
    true
}

#[cfg_attr(target_arch = "x86_64", target_feature(enable = "avx2"))]
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
#[cfg_attr(target_arch = "wasm32", target_feature(enable = "simd128"))]
unsafe fn add<V: I32Lanes, const W: usize, const H: usize, const AREA: usize>(
    dsp: &Dsp,
    dst: &mut PlaneViewMut<'_>,
    coefficients: &mut [i16],
    rows: usize,
    shifts: (u32, u32),
) {
    let coefficients = coefficients
        .first_chunk_mut::<AREA>()
        .expect("coded coefficient block");
    let mut residual = [0; AREA];
    // SAFETY: V's enabled lane count divides both dimensions.
    unsafe {
        generic::inverse_rect_from_columns::<V, W, H, AREA>(
            coefficients,
            rows,
            shifts,
            &mut residual,
        );
    };
    coefficients.fill(0);
    dsp.add_residual(
        BlockSize::new(W, H).expect("AV2 rectangle"),
        dst,
        &residual,
        W,
    );
}
