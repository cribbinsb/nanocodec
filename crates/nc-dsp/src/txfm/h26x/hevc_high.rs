//! The HEVC inverse transform at any bit depth (H.265 §8.6.4.2): the
//! shared butterflies of `txfm::h26x::generic` with the depth's second
//! shift, `bdShift = 20 − BitDepth`.

use nc_common::BitDepth;

use crate::cpu::Isa;
use crate::txfm::h26x::generic::{
    HevcIdct4, HevcIdct8, HevcIdct16, HevcIdct32, HevcIdst4, Line, Pass, columns_then_rows,
    nonzero_extent,
};

use crate::high_depth::{Inverse16Fn, InverseAdd16Fn, add_residual};

/// Coefficients of the largest HEVC transform (32x32).
pub(crate) const MAX_AREA: usize = 32 * 32;
/// `bdShift` of the second pass is `RESIDUAL_BITS − BitDepth`.
const RESIDUAL_BITS: u32 = 20;
/// The first pass's shift (`bdShift = 7`, then the 16-bit clamp).
const FIRST_SHIFT: u32 = 7;

/// The scalar table by [`crate::HevcTransform`] (DST 4, DCT 4..32).
pub(crate) const SCALAR: [Inverse16Fn; 5] = [
    inverse::<HevcIdst4, 4>,
    inverse::<HevcIdct4, 4>,
    inverse::<HevcIdct8, 8>,
    inverse::<HevcIdct16, 16>,
    inverse::<HevcIdct32, 32>,
];

/// The scalar fused inverse-and-add table by [`crate::HevcTransform`].
pub(crate) const SCALAR_ADD: [InverseAdd16Fn; 5] = [
    inverse_add_scalar::<HevcIdst4, 4>,
    inverse_add_scalar::<HevcIdct4, 4>,
    inverse_add_scalar::<HevcIdct8, 8>,
    inverse_add_scalar::<HevcIdct16, 16>,
    inverse_add_scalar::<HevcIdct32, 32>,
];

/// The table for `isa`: the shared butterflies on its vector lanes, the
/// passes bounded by the coefficients' extent (the 8-bit tiers' scheme).
pub(crate) fn kernels(isa: Isa) -> [Inverse16Fn; 5] {
    match isa {
        #[cfg(target_arch = "x86_64")]
        Isa::Avx2 => avx2::KERNELS,
        #[cfg(target_arch = "x86_64")]
        Isa::Avx512 => avx512::KERNELS,
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => neon::KERNELS,
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => simd128::KERNELS,
        _ => SCALAR,
    }
}

/// Fused inverse-transform-and-add table for `isa`.
pub(crate) fn add_kernels(isa: Isa) -> [InverseAdd16Fn; 5] {
    match isa {
        #[cfg(target_arch = "x86_64")]
        Isa::Avx2 => avx2::ADD_KERNELS,
        #[cfg(target_arch = "x86_64")]
        Isa::Avx512 => avx512::ADD_KERNELS,
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => {
            let mut table = neon::ADD_KERNELS;
            table[crate::HevcTransform::Dst4 as usize] =
                crate::txfm::h26x::neon_inverse4::add_u16::<true>;
            table[crate::HevcTransform::Dct4 as usize] =
                crate::txfm::h26x::neon_inverse4::add_u16::<false>;
            table[crate::HevcTransform::Dct8 as usize] = crate::txfm::h26x::neon_inverse8::add_u16;
            table[crate::HevcTransform::Dct16 as usize] =
                crate::txfm::h26x::neon_inverse16::add_u16;
            table[crate::HevcTransform::Dct32 as usize] =
                crate::txfm::h26x::neon_inverse32::add_u16;
            table
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => simd128::ADD_KERNELS,
        _ => SCALAR_ADD,
    }
}

/// The two passes at `depth`.
pub(super) fn passes(depth: BitDepth) -> (Pass, Pass) {
    (
        Pass {
            shift: FIRST_SHIFT,
            clamp: true,
        },
        Pass {
            shift: RESIDUAL_BITS - depth.bits(),
            clamp: true,
        },
    )
}

/// The whole-block inverse `transform` of `coeffs` into `residual` at
/// `depth` with this table's kernel ([`crate::Dsp::hevc_inverse`] at a
/// depth): VVC's square DCT-II blocks, whose bases and stage clips are
/// HEVC's (H.266 §8.7.4.1, second stage `20 − BitDepth`), pruned to the
/// nonzero coefficient extent just like the 8-bit path.
///
/// # Panics
/// If `coeffs` or `residual` is shorter than the block.
pub(crate) fn whole_block(
    dsp: &crate::Dsp,
    transform: crate::HevcTransform,
    coeffs: &[i16],
    residual: &mut [i16],
    depth: BitDepth,
) {
    let n = transform.side();
    assert!(coeffs.len() >= n * n && residual.len() >= n * n);
    let extent = match n {
        4 => nonzero_extent::<4>(coeffs),
        8 => nonzero_extent::<8>(coeffs),
        16 => nonzero_extent::<16>(coeffs),
        _ => nonzero_extent::<32>(coeffs),
    };
    // SAFETY: both slices cover the block (checked above); `extent` covers
    // every nonzero coefficient; the table matches a supported ISA.
    unsafe { (dsp.high.hevc_inverse[transform as usize])(coeffs, residual, extent, depth) }
}

/// The `N`x`N` inverse transform `T` of `coeffs` into `residual` at
/// `depth`, on one scalar lane (the whole block: the reference).
fn inverse<T: Line<i32>, const N: usize>(
    coeffs: &[i16],
    residual: &mut [i16],
    _extent: (usize, usize),
    depth: BitDepth,
) {
    let (first, second) = passes(depth);
    // SAFETY: one `i32` lane needs no ISA; the callers pass `N * N`
    // coefficients and residuals (`DepthKernels::hevc_inverse_add`).
    unsafe { columns_then_rows::<i32, T, N>(coeffs, first, second, residual) }
}

fn inverse_add_scalar<T: Line<i32>, const N: usize>(
    coeffs: &[i16],
    extent: (usize, usize),
    dst: &mut [u16],
    stride: usize,
    depth: BitDepth,
) {
    if extent.0 == 0 || extent.1 == 0 {
        return;
    }
    let mut residual = [0i16; MAX_AREA];
    inverse::<T, N>(coeffs, &mut residual[..N * N], extent, depth);
    add_residual(&residual[..N * N], N, dst, stride, depth);
}

/// One ISA's bounded kernels: `$v4` lanes for the 4-point transforms, `$v8`
/// for the 8-point one and `$v16` for the 16- and 32-point ones.
#[cfg(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
macro_rules! bounded_kernels {
    ($feature:literal, $v4:ty, $v8:ty, $v16:ty) => {
        use nc_common::BitDepth;

        use crate::high_depth::{Inverse16Fn, InverseAdd16Fn};
        use crate::txfm::h26x::generic::{
            BoundedLine, HevcIdct4, HevcIdct8, HevcIdct16, HevcIdct32, HevcIdst4,
            hevc_inverse_extent_passes,
        };
        use crate::txfm::h26x::inverse_add::inverse_add_u16;

        pub(crate) const KERNELS: [Inverse16Fn; 5] = [
            bounded::<$v4, HevcIdst4, 4>,
            bounded::<$v4, HevcIdct4, 4>,
            bounded::<$v8, HevcIdct8, 8>,
            bounded::<$v16, HevcIdct16, 16>,
            bounded::<$v16, HevcIdct32, 32>,
        ];

        pub(crate) const ADD_KERNELS: [InverseAdd16Fn; 5] = [
            bounded_add::<$v4, HevcIdst4, 4, false>,
            bounded_add::<$v4, HevcIdct4, 4, true>,
            bounded_add::<$v8, HevcIdct8, 8, true>,
            bounded_add::<$v16, HevcIdct16, 16, true>,
            bounded_add::<$v16, HevcIdct32, 32, true>,
        ];

        /// # Safety
        /// The ISA must be available; the slices cover `N * N`; `extent`
        /// covers every nonzero coefficient.
        #[target_feature(enable = $feature)]
        unsafe fn bounded<V: crate::simd::I32Lanes, T: BoundedLine, const N: usize>(
            coeffs: &[i16],
            residual: &mut [i16],
            extent: (usize, usize),
            depth: BitDepth,
        ) {
            let passes = super::passes(depth);
            // SAFETY: forwarded contract.
            unsafe { hevc_inverse_extent_passes::<V, T, N>(coeffs, residual, extent, passes) }
        }

        /// # Safety
        /// The ISA must be available; `coeffs` covers `N * N`, `dst` covers
        /// `N` rows of `N` at `stride`, and `extent` covers nonzero coefficients.
        #[target_feature(enable = $feature)]
        unsafe fn bounded_add<
            V: crate::simd::I32Lanes,
            T: BoundedLine,
            const N: usize,
            const DCT: bool,
        >(
            coeffs: &[i16],
            extent: (usize, usize),
            dst: &mut [u16],
            stride: usize,
            depth: BitDepth,
        ) {
            // SAFETY: forwarded contract.
            unsafe { inverse_add_u16::<V, T, N>(coeffs, extent, dst, stride, DCT, depth) }
        }
    };
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use crate::simd::avx2::{I32x4, I32x8};
    bounded_kernels!("avx2", I32x4, I32x8, I32x8);
}

#[cfg(target_arch = "x86_64")]
mod avx512 {
    use crate::simd::avx2::{I32x4, I32x8};
    use crate::simd::avx512::I32x16;
    bounded_kernels!("avx512f,avx512bw,avx512vl", I32x4, I32x8, I32x16);
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use crate::simd::neon::I32x4;
    bounded_kernels!("neon", I32x4, I32x4, I32x4);
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod simd128 {
    use crate::simd::simd128::I32x4;
    bounded_kernels!("simd128", I32x4, I32x4, I32x4);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Dsp, HevcTransform, Isa};

    #[test]
    fn eight_bit_depth_matches_the_eight_bit_inverse() {
        let dsp = Dsp::with_isa(Isa::Scalar).unwrap();
        for transform in HevcTransform::ALL {
            let n = transform.side();
            let coeffs: Vec<i16> = (0..n * n)
                .map(|i| ((i * 7919 + 13) % 4001) as i16 - 2000)
                .collect();
            let mut want = vec![0i16; n * n];
            dsp.hevc_inverse(transform, &coeffs, &mut want);
            let mut got = vec![0i16; n * n];
            // SAFETY: scalar kernels; slices cover the block.
            unsafe { SCALAR[transform as usize](&coeffs, &mut got, (n, n), BitDepth::EIGHT) };
            assert_eq!(got, want, "{transform:?}");
        }
    }

    #[test]
    fn bounded_kernels_match_the_reference() {
        for isa in [Isa::Avx2, Isa::Avx512, Isa::Neon, Isa::Simd128]
            .into_iter()
            .filter(|i| i.is_supported())
        {
            let table = kernels(isa);
            for transform in HevcTransform::ALL {
                let n = transform.side();
                for (rows, columns) in [(1, 1), (2, 3), (n / 2, n), (n, n)] {
                    let coeffs: Vec<i16> = (0..n * n)
                        .map(|i| {
                            let (r, c) = (i / n, i % n);
                            if r < rows && c < columns {
                                ((i * 7919 + 13) % 30001) as i16 - 15000
                            } else {
                                0
                            }
                        })
                        .collect();
                    let mut want = vec![0i16; n * n];
                    let mut got = vec![0i16; n * n];
                    // SAFETY: the ISA is supported; slices cover the block.
                    unsafe {
                        SCALAR[transform as usize](&coeffs, &mut want, (n, n), BitDepth::TEN);
                        table[transform as usize](
                            &coeffs,
                            &mut got,
                            (rows, columns),
                            BitDepth::TEN,
                        );
                    }
                    assert_eq!(got, want, "{isa:?} {transform:?} {rows}x{columns}");
                }
            }
        }
    }
}
