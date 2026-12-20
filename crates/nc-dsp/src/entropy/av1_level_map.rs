//! AV1 coefficient-base contexts for dense square transforms. Cap signed
//! levels to byte magnitudes, clear the uncoded tail and sum five neighbours.

use crate::Dsp;

#[cfg(target_arch = "x86_64")]
mod avx2;
#[cfg(target_arch = "x86_64")]
mod avx512;

#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy, Debug, Default)]
enum Kernel {
    #[default]
    Scalar,
    Avx2,
    IceLake,
}

/// Per-encoder kernel selection for dense AV1 coefficient contexts.
#[derive(Clone, Copy, Debug, Default)]
pub struct Av1DenseLevels {
    #[cfg(target_arch = "x86_64")]
    kernel: Kernel,
}

impl Av1DenseLevels {
    /// The context map includes two extra rows and two extra columns.
    pub const REACH: usize = 2;
    /// Coefficient magnitudes greater than three have the same base context.
    pub const CAP: u8 = 3;

    /// Select the same ISA as the encoder's DSP instance.
    #[must_use]
    pub fn for_dsp(dsp: &Dsp) -> Self {
        let _ = dsp;
        Self {
            #[cfg(target_arch = "x86_64")]
            kernel: match dsp.isa() {
                crate::Isa::Avx2 => Kernel::Avx2,
                crate::Isa::Avx512 => Kernel::IceLake,
                _ => Kernel::Scalar,
            },
        }
    }

    /// Prepare the padded magnitudes and return raster base contexts.
    /// The input level and scan arrays must cover the square. Start with an
    /// all-zero magnitude map so the neighbours beyond the edges are zero.
    /// Scan entries are one-based and only entries at or before `eob` are coded.
    #[must_use]
    #[inline]
    pub fn prepare<const STRIDE: usize, const SIZE: usize>(
        self,
        levels: &[i16],
        scan: &[u16],
        eob: u16,
        magnitudes: &mut [u8; SIZE],
    ) -> [u8; SIZE] {
        const { assert!(matches!(STRIDE, 6 | 10 | 18 | 34) && SIZE == STRIDE * STRIDE) };
        let side = STRIDE - Self::REACH;
        let area = side * side;
        let levels = &levels[..area];
        let scan = &scan[..area];
        #[cfg(target_arch = "x86_64")]
        if matches!(side, 8 | 16) {
            let mut contexts = [0; SIZE];
            let input = (levels.as_ptr(), scan.as_ptr(), eob);
            let output = (magnitudes.as_mut_ptr(), contexts.as_mut_ptr());
            // SAFETY: the handle was selected from a supported DSP tier.
            // The input slices and both outputs cover all accessed lanes.
            unsafe {
                match (self.kernel, side) {
                    (Kernel::Avx2, 8) => avx2::prepare::<8>(input, output),
                    (Kernel::Avx2, _) => avx2::prepare::<16>(input, output),
                    (Kernel::IceLake, 8) => avx512::prepare::<8>(input, output),
                    (Kernel::IceLake, _) => avx512::prepare::<16>(input, output),
                    (Kernel::Scalar, _) => {
                        return scalar::<STRIDE, SIZE>(levels, scan, eob, magnitudes);
                    }
                }
            }
            return contexts;
        }

        scalar::<STRIDE, SIZE>(levels, scan, eob, magnitudes)
    }
}

#[inline]
fn scalar<const STRIDE: usize, const SIZE: usize>(
    levels: &[i16],
    scan: &[u16],
    eob: u16,
    magnitudes: &mut [u8; SIZE],
) -> [u8; SIZE] {
    let side = STRIDE - Av1DenseLevels::REACH;
    let area = side * side;
    let mut contexts = [0; SIZE];
    for ((column, scan), padded) in levels
        .chunks_exact(side)
        .zip(scan.chunks_exact(side))
        .zip(magnitudes.as_chunks_mut::<STRIDE>().0)
    {
        for ((out, &level), &index) in padded[..side].iter_mut().zip(column).zip(scan) {
            let magnitude = level.unsigned_abs().min(u16::from(Av1DenseLevels::CAP)) as u8;
            *out = if index <= eob { magnitude } else { 0 };
        }
    }

    let columns = magnitudes.as_chunks::<STRIDE>().0;
    for (x, base) in contexts[..area].chunks_exact_mut(side).enumerate() {
        let [column, next, far] = [&columns[x], &columns[x + 1], &columns[x + 2]];
        for (y, ctx) in base.iter_mut().enumerate() {
            let count = column[y + 1] + column[y + 2] + next[y] + next[y + 1] + far[y];
            *ctx = ((count + 1) >> 1).min(4);
        }
    }
    contexts
}
