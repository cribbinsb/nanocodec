//! AV2 (AVM v1.0.0) 2-D transforms of any transform type, 4x4 to 32x32:
//! each direction one of the DCT, identity, ADST (AVM's tuned DST-VII) or
//! flipped ADST 1-D kernels. Scalar matrix products: the reference, and for
//! now the only implementation (non-DCT types are a small share of
//! transforms; `DCT_DCT` itself takes the butterfly kernels of the parent
//! module).
//!
//! Reimplemented from AVM's `inv_txfm_c` / `inv_transform_1d_c` and the
//! `inv_txfm_{dct2,idtx,adst,fdst}_size*_c` kernels (`av2/common/idct.c`),
//! `fwd_txfm_c` / `fwd_transform_1d_c` and their `fwd_txfm_*` kernels
//! (`av2/encoder/hybrid_fwd_txfm.c`), and `g_hor_tx_type` / `g_ver_tx_type`
//! (`av2/common/common_data.h`); Alliance for Open Media,
//! BSD-3-Clause-Clear with separate AOM patent terms (see `THIRD_PARTY.md`).
//! The ADST tables are generated (`adst_tables`); every (size, type) pair is
//! checked end to end against the original C by
//! `tools/codegen/check_av2_tx_types.py` (fixture `TX_TYPE_HASHES` in
//! `nc-av2`'s `transform.rs`). The inter DDT kernels are not implemented:
//! our sequence header disables them.
//!
//! The passes, shifts and clamps are those of the parent module's DCTs: the
//! forward transforms columns (vertical kernel) then rows (horizontal
//! kernel), the inverse rows then columns, clamping coefficients and the
//! row output to 16 bits and the residual to `-256..=255`.

use super::adst_tables::{ADST4, ADST8, ADST16, FDST4, FDST8, FDST16, IDENTITY_SCALES};
use super::{Av2TxSize, DCT_BASIS, MAX_POINTS};

/// Largest side of a typed transform (64x64 is `DCT_DCT` only).
const MAX_SIDE: usize = 32;
/// Largest side of the ADST kernels.
const MAX_ADST_SIDE: usize = 16;
/// 16-bit clamp of the inverse input and row pass (AVM `clamp_buf`, `bd + 8`).
const COEFF_MIN: i32 = -32768;
const COEFF_MAX: i32 = 32767;
/// Range of the inverse column pass output (AVM `inv_txfm_c`, 8-bit video).
const RESIDUAL_MIN: i32 = -256;
const RESIDUAL_MAX: i32 = 255;

/// One 1-D AV2 transform kernel (AVM `TX1D_TYPE`, without the DDTs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Av2Kernel {
    /// `DCT2`.
    Dct,
    /// `IDT`: a per-size gain, no mixing.
    Identity,
    /// `DST7`: the tuned DST-VII AVM calls ADST (4..16 points).
    Adst,
    /// `DCT8`: the flipped ADST (4..16 points).
    FlipAdst,
}

impl Av2Kernel {
    /// Whether this kernel exists at `size`.
    #[must_use]
    pub const fn supports(self, size: Av2TxSize) -> bool {
        match self {
            Self::Dct => true,
            Self::Identity => size.side() <= MAX_SIDE,
            Self::Adst | Self::FlipAdst => size.side() <= MAX_ADST_SIDE,
        }
    }
}

/// A 2-D AV2 transform type: the kernel of each direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Av2TxType {
    /// Kernel of the vertical (column) transform.
    pub vertical: Av2Kernel,
    /// Kernel of the horizontal (row) transform.
    pub horizontal: Av2Kernel,
}

impl Av2TxType {
    /// `DCT_DCT`.
    pub const DCT: Self = Self {
        vertical: Av2Kernel::Dct,
        horizontal: Av2Kernel::Dct,
    };

    /// Whether both kernels exist at `size`.
    #[must_use]
    pub const fn supports(self, size: Av2TxSize) -> bool {
        self.vertical.supports(size) && self.horizontal.supports(size)
    }
}

/// The `N`-point DCT as a dense matrix, row `k` basis vector `k`
/// (`N <= 32`, so the stored half of [`DCT_BASIS`] covers every sample).
const fn dct_matrix<const N: usize>() -> [[i32; N]; N] {
    let mut matrix = [[0; N]; N];
    let mut k = 0;
    while k < N {
        let mut j = 0;
        while j < N {
            matrix[k][j] = DCT_BASIS[k * (MAX_POINTS / N)][j] as i32;
            j += 1;
        }
        k += 1;
    }
    matrix
}

const DCT4: [[i32; 4]; 4] = dct_matrix::<4>();
const DCT8: [[i32; 8]; 8] = dct_matrix::<8>();
const DCT16: [[i32; 16]; 16] = dct_matrix::<16>();
const DCT32: [[i32; 32]; 32] = dct_matrix::<32>();

/// A kernel at one size: a dense matrix (row `k` is basis vector `k`, row
/// major) or the identity's gain.
#[derive(Clone, Copy)]
pub(super) enum Matrix {
    Dense(&'static [i32]),
    Gain(i32),
}

impl Matrix {
    /// # Panics
    /// If `kernel` does not exist at `size` (or `size` is 64x64).
    pub(super) fn of(kernel: Av2Kernel, size: Av2TxSize) -> Self {
        let n = size.side();
        assert!(
            n <= MAX_SIDE && kernel.supports(size),
            "AV2 {kernel:?} kernel has no {n}-point form"
        );
        match (kernel, n) {
            (Av2Kernel::Identity, _) => Self::Gain(IDENTITY_SCALES[size as usize]),
            (Av2Kernel::Dct, 4) => Self::Dense(DCT4.as_flattened()),
            (Av2Kernel::Dct, 8) => Self::Dense(DCT8.as_flattened()),
            (Av2Kernel::Dct, 16) => Self::Dense(DCT16.as_flattened()),
            (Av2Kernel::Dct, _) => Self::Dense(DCT32.as_flattened()),
            (Av2Kernel::Adst, 4) => Self::Dense(ADST4.as_flattened()),
            (Av2Kernel::Adst, 8) => Self::Dense(ADST8.as_flattened()),
            (Av2Kernel::Adst, _) => Self::Dense(ADST16.as_flattened()),
            (Av2Kernel::FlipAdst, 4) => Self::Dense(FDST4.as_flattened()),
            (Av2Kernel::FlipAdst, 8) => Self::Dense(FDST8.as_flattened()),
            (Av2Kernel::FlipAdst, _) => Self::Dense(FDST16.as_flattened()),
        }
    }

    /// `y[k] = Σ_j M[k][j] · x[j]` (forward) for `x` read at `x(j)`.
    #[inline]
    fn forward(self, n: usize, k: usize, x: impl Fn(usize) -> i32) -> i32 {
        match self {
            Self::Dense(m) => (0..n).map(|j| m[k * n + j] * x(j)).sum(),
            Self::Gain(gain) => gain * x(k),
        }
    }

    /// `y[j] = Σ_k M[k][j] · c[k]` (inverse) for `c` read at `c(k)`.
    #[inline]
    fn inverse(self, n: usize, j: usize, c: impl Fn(usize) -> i32) -> i32 {
        match self {
            Self::Dense(m) => (0..n).map(|k| m[k * n + j] * c(k)).sum(),
            Self::Gain(gain) => gain * c(j),
        }
    }
}

/// AVM's pass rounding: add half, shift right (arithmetic).
#[inline]
fn round_shift(value: i32, shift: u32) -> i32 {
    (value + (1 << (shift - 1))) >> shift
}

/// Forward 2-D transform of type `tx_type` (AVM `fwd_txfm_c`) of the
/// residual at `stride` into the row-major coefficients `out` (`n * n`).
///
/// # Panics
/// If `tx_type` does not exist at `size` or the slices are short.
pub(crate) fn forward(
    size: Av2TxSize,
    tx_type: Av2TxType,
    residual: &[i16],
    stride: usize,
    out: &mut [i32],
) {
    let n = size.side();
    let (vertical, horizontal) = (
        Matrix::of(tx_type.vertical, size),
        Matrix::of(tx_type.horizontal, size),
    );
    let (first, second) = size.forward_shifts();
    // The column pass's output, row-major by vertical frequency.
    let mut columns = [0; MAX_SIDE * MAX_SIDE];
    for x in 0..n {
        for k in 0..n {
            let sum = vertical.forward(n, k, |y| i32::from(residual[y * stride + x]));
            columns[k * n + x] = round_shift(sum, first);
        }
    }
    for v in 0..n {
        let row = &columns[v * n..(v + 1) * n];
        for u in 0..n {
            out[v * n + u] = round_shift(horizontal.forward(n, u, |x| row[x]), second);
        }
    }
}

/// Inverse 2-D transform of type `tx_type` (AVM `inv_txfm_c` without the
/// pixel add) of the row-major `coeffs` into the row-major residual `out`
/// (`n * n`, each sample within `-256..=255`).
///
/// # Panics
/// If `tx_type` does not exist at `size` or the slices are short.
pub(crate) fn inverse(size: Av2TxSize, tx_type: Av2TxType, coeffs: &[i32], out: &mut [i32]) {
    let n = size.side();
    let (vertical, horizontal) = (
        Matrix::of(tx_type.vertical, size),
        Matrix::of(tx_type.horizontal, size),
    );
    let (first, second) = size.inverse_shifts();
    let mut input = [0; MAX_SIDE * MAX_SIDE];
    for (value, &c) in input[..n * n].iter_mut().zip(&coeffs[..n * n]) {
        *value = c.clamp(COEFF_MIN, COEFF_MAX);
    }
    // The row pass's output, row-major.
    let mut rows = [0; MAX_SIDE * MAX_SIDE];
    for r in 0..n {
        let line = &input[r * n..(r + 1) * n];
        for j in 0..n {
            let sum = horizontal.inverse(n, j, |k| line[k]);
            rows[r * n + j] = round_shift(sum, first).clamp(COEFF_MIN, COEFF_MAX);
        }
    }
    for x in 0..n {
        for y in 0..n {
            let sum = vertical.inverse(n, y, |k| rows[k * n + x]);
            out[y * n + x] = round_shift(sum, second).clamp(RESIDUAL_MIN, RESIDUAL_MAX);
        }
    }
}
