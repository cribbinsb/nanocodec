//! H.264 `Intra_8x8` mode ranking (§8.3.2.2): the 8x8 SATD of all nine
//! modes' predictions against one source block in one call.
//!
//! The encoder ranks the modes of every `Intra_8x8` block by SATD plus a
//! signalling price. Nine separate predict and SATD calls each widened the
//! source again, paid a call and a horizontal reduction per mode, and copied
//! each prediction through the caller. Here the source is widened once per
//! block, the nine predictions are made from the one filtered border, and
//! the SIMD tiers transform two (AVX2) or four (AVX-512) modes per register
//! with the shared 8x8 Hadamard graphs of the `pixel` module, so each value
//! is exactly what `Dsp::satd` returns for that mode's prediction.
//!
//! **Why every mode is transformed, rather than vertical, horizontal and DC
//! by Hadamard linearity** (the source transformed once, each of those
//! predictions' transforms being non-zero in one row, one column or the DC
//! only): the six directional modes need full transforms anyway, so
//! linearity removes three of nine tiles, one pair of AVX2 lanes or one
//! AVX-512 quad, while its patch needs the source's column and row sums and
//! four 8-point transforms across lanes, about the same work again. It pays
//! where one source transform serves several sparse modes and no dense
//! ones (`Intra_16x16` and chroma: four tiles, three sparse modes).
//!
//! Tiers: the scalar reference (each mode predicted by the scalar oracle
//! and measured by the scalar SATD); AVX2 (pairs of modes per 256-bit
//! register); AVX-512 (quads per 512-bit register, the ninth mode on AVX2);
//! NEON and SIMD128 (one mode per 128-bit graph, the source widened once).

use crate::Isa;

use super::H264Intra8x8Refs;
use super::h264_intra_8x8_mode::COUNT;

/// Number of modes ranked.
pub(crate) const MODES: usize = COUNT as usize;

/// The SATD of each mode's prediction from `refs` against the 8x8 source at
/// `src` (row stride `stride`), indexed by `Intra8x8PredMode`. Modes `refs`
/// does not allow get unspecified values.
///
/// # Safety
///
/// Eight rows of eight bytes must be readable at `src` with `stride`, and
/// the kernel must match a supported ISA.
pub(crate) type SatdFn = unsafe fn(&H264Intra8x8Refs, *const u8, usize) -> [u32; MODES];

/// The kernel of `isa`.
pub(crate) fn kernel(isa: Isa) -> SatdFn {
    match isa {
        #[cfg(target_arch = "x86_64")]
        Isa::Avx2 => super::satd_x86::satd_all,
        #[cfg(target_arch = "x86_64")]
        Isa::Avx512 => super::satd_x86::satd_all_avx512,
        #[cfg(target_arch = "aarch64")]
        isa if isa.has_neon() => super::satd_neon::satd_all,
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Simd128 => super::satd_simd128::satd_all,
        _ => satd_all,
    }
}

/// The scalar reference: each mode predicted by the oracle of §8.3.2.2 and
/// measured as `Dsp::satd` measures it.
unsafe fn satd_all(refs: &H264Intra8x8Refs, src: *const u8, stride: usize) -> [u32; MODES] {
    // SAFETY: the caller guarantees eight readable rows of eight bytes.
    let src = unsafe { core::slice::from_raw_parts(src, 7 * stride + 8) };
    core::array::from_fn(|m| {
        let mut pred = [0u8; 64];
        super::reference::predict(refs, m as u8, &mut pred);
        crate::pixel::normalise_satd_8x8(crate::pixel::scalar::hadamard_abs_sum::<8, 64>(
            src, stride, &pred, 8,
        ))
    })
}
