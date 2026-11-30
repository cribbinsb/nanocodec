//! Ice Lake AV1 byte inverses. The shared guarded word graphs use
//! rounded VNNI dots for the typed 8×8 route and paired ADST 16×16 modes.
//! The byte decoder shares the encoder's packed square inverse DCTs.
use super::{Av1InverseFns, Kernel1d};
use crate::simd::avx512::I32x16;
use crate::txfm::avx2_inverse;
use crate::txfm::narrow_inverse::NarrowCoefficient;

/// The 16x16 entry of `Av1TxSize::ALL`.
const TX_16X16: usize = 2;
const TX_8X8: usize = 1;
const TX_32X32: usize = 3;
const TX_64X64: usize = 4;

pub(crate) fn install(table: &mut Av1InverseFns) {
    table.add_i16[TX_8X8] = avx2_inverse::av1_inverse_8_icl;
    table.dct8_low4 = Some(avx2_inverse::av1_inverse_8_low4_icl);
    table.add[TX_16X16] = add_16x16::<i32>;
    table.add_i16[TX_16X16] = add_16x16::<i16>;
    table.add_i16[TX_32X32] = add_32x32;
    table.add_i16[TX_64X64] = add_64x64;
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn add_64x64(
    vertical: Kernel1d,
    horizontal: Kernel1d,
    coeffs: &[i16],
    nonzero_rows: usize,
    dst: &mut [u8],
    stride: usize,
) {
    let kernels = (vertical, horizontal);
    // SAFETY: the dispatcher checked both spans, sparsity and full ISA.
    unsafe {
        if kernels == (Kernel1d::Dct, Kernel1d::Dct) && nonzero_rows == 8 {
            crate::txfm::avx512_inverse64::sparse64(coeffs, dst, stride, nonzero_rows);
        } else {
            avx2_inverse::av1_inverse_add::<i16, 64, 64>(
                kernels,
                coeffs,
                nonzero_rows,
                dst,
                stride,
            );
        }
    }
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn add_32x32(
    vertical: Kernel1d,
    horizontal: Kernel1d,
    coeffs: &[i16],
    nonzero_rows: usize,
    dst: &mut [u8],
    stride: usize,
) {
    // SAFETY: the checked dispatcher supplies both 32×32 buffers and the
    // exact low-square extent for DCT_DCT.
    unsafe {
        if (vertical, horizontal) == (Kernel1d::Dct, Kernel1d::Dct)
            && matches!(nonzero_rows, 8 | 16 | 32)
        {
            crate::txfm::avx512_inverse32::sparse32(coeffs, dst, stride, nonzero_rows);
        } else {
            avx2_inverse::av1_inverse_add::<i16, 32, 32>(
                (vertical, horizontal),
                coeffs,
                nonzero_rows,
                dst,
                stride,
            );
        }
    }
}

/// The ADST modes that use both packed rotation stages.
const fn is_adst(kernel: Kernel1d) -> bool {
    matches!(kernel, Kernel1d::Adst | Kernel1d::FlipAdst)
}

#[target_feature(enable = "avx2,avx512f,avx512bw,avx512vl,avx512vnni")]
unsafe fn add_16x16<C: NarrowCoefficient>(
    vertical: Kernel1d,
    horizontal: Kernel1d,
    coeffs: &[C],
    nonzero_rows: usize,
    dst: &mut [u8],
    stride: usize,
) {
    // SAFETY: Dsp validates the buffers and ISA (which includes AVX2);
    // sixteen lanes divide both sides.
    unsafe {
        if (vertical, horizontal) == (Kernel1d::Dct, Kernel1d::Dct)
            && avx2_inverse::try_dct16_icl(coeffs, dst, stride, nonzero_rows)
        {
            return;
        }
        if is_adst(vertical) && is_adst(horizontal) {
            let flips = (
                vertical == Kernel1d::FlipAdst,
                horizontal == Kernel1d::FlipAdst,
            );
            if !avx2_inverse::try_av1_inverse16_icl::<C, false>(flips, coeffs, dst, stride) {
                super::generic::inverse_add::<I32x16, C, 16, 16>(
                    vertical,
                    horizontal,
                    coeffs,
                    nonzero_rows,
                    dst,
                    stride,
                );
            }
        } else {
            avx2_inverse::av1_inverse_add::<C, 16, 16>(
                (vertical, horizontal),
                coeffs,
                nonzero_rows,
                dst,
                stride,
            );
        }
    }
}
