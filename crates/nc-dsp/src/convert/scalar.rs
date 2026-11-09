//! Scalar reference implementations of the conversion kernels.

use super::{ALPHA_OPAQUE, ConvertFns, bt601};

/// The scalar kernel table.
pub(crate) fn convert_fns() -> ConvertFns {
    ConvertFns {
        deinterleave_uv,
        i420_to_rgba_row,
    }
}

#[allow(clippy::too_many_arguments, reason = "matches DeinterleaveUvFn")]
fn deinterleave_uv(
    src: &[u8],
    src_stride: usize,
    dst_u: &mut [u8],
    u_stride: usize,
    dst_v: &mut [u8],
    v_stride: usize,
    w: usize,
    h: usize,
) {
    for y in 0..h {
        deinterleave_uv_row(
            &src[y * src_stride..y * src_stride + 2 * w],
            &mut dst_u[y * u_stride..y * u_stride + w],
            &mut dst_v[y * v_stride..y * v_stride + w],
        );
    }
}

/// One row: `src` holds `u.len()` (Cb, Cr) pairs. SIMD versions use it for
/// the tail columns that do not fill a register.
pub(crate) fn deinterleave_uv_row(src: &[u8], cb_row: &mut [u8], cr_row: &mut [u8]) {
    let pairs = src.as_chunks::<2>().0;
    for ((&[cb, cr], cb_out), cr_out) in pairs.iter().zip(cb_row).zip(cr_row) {
        *cb_out = cb;
        *cr_out = cr;
    }
}

/// One display row (`convert` module docs). SIMD versions use it for the
/// tail columns that do not fill a register.
pub(crate) fn i420_to_rgba_row(luma: &[u8], cb: &[u8], cr: &[u8], rgba: &mut [u8]) {
    let pixels = rgba.as_chunks_mut::<4>().0;
    for (x, (out, &l)) in pixels.iter_mut().zip(luma).enumerate() {
        let y = bt601::Y * (i32::from(l) - bt601::LUMA_OFFSET) + bt601::ROUND;
        let u = i32::from(cb[x / 2]) - bt601::CHROMA_OFFSET;
        let v = i32::from(cr[x / 2]) - bt601::CHROMA_OFFSET;
        let channel = |value: i32| (value >> bt601::SHIFT).clamp(0, 255) as u8;
        *out = [
            channel(y + bt601::R_CR * v),
            channel(y - bt601::G_CB * u - bt601::G_CR * v),
            channel(y + bt601::B_CB * u),
            ALPHA_OPAQUE,
        ];
    }
}

#[cfg(test)]
mod tests {
    use super::deinterleave_uv;

    #[test]
    fn splits_pairs_and_respects_strides() {
        // Two rows of two pairs, source stride 5 (one padding byte).
        let src = [1u8, 2, 3, 4, 99, 5, 6, 7, 8];
        let (mut u, mut v) = ([0u8; 6], [0u8; 4]);
        deinterleave_uv(&src, 5, &mut u, 3, &mut v, 2, 2, 2);
        assert_eq!(u, [1, 3, 0, 5, 7, 0]);
        assert_eq!(v, [2, 4, 6, 8]);
    }
}
