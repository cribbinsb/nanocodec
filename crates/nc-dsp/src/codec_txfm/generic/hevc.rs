//! The HEVC transforms generic over [`I32Lanes`]: the 4-point DST, the
//! bounded and staged forward passes (with their NEON and SIMD128 row forms),
//! the inverse over its nonzero extent, and dequantisation and scaling.

#[cfg(target_arch = "aarch64")]
use super::super::HevcForwardStaging;
use super::super::{DST4, HevcForwardMode, HevcQuantizer};
#[cfg(target_arch = "aarch64")]
use super::proven_zero;
use super::{
    Element, Line, MAX_AREA, MAX_SIDE, Pass, as_uninit, columns_bounded, columns_then_rows,
    rows_then_columns, rows_then_columns_bounded, written,
};
use crate::simd::I32Lanes;
use crate::txfm::generic::{store_pass, store_pass_sat16};
use core::mem::MaybeUninit;

/// The 4-point DST as a forward and an inverse line.
pub(crate) struct HevcFdst4;

impl<V: I32Lanes> Line<V> for HevcFdst4 {
    #[inline(always)]
    fn apply(x: &[V], y: &mut [V]) {
        hevc_fdst4(x, y);
    }
}

pub(crate) struct HevcIdst4;

impl<V: I32Lanes> Line<V> for HevcIdst4 {
    #[inline(always)]
    fn apply(x: &[V], y: &mut [V]) {
        hevc_idst4(x, y);
    }
}

/// An inverse line transform that may skip trailing zero coefficients
/// (the generic bounded inverses below serve AVX2 and NEON; SIMD128 has its
/// own 16-bit-pair kernels, `simd128_inverse`).
pub(crate) trait BoundedLine {
    /// As [`Line::apply`], where `c[k]` is zero for every `k >= active`
    /// (their products are skipped; the result is the same).
    fn apply_bounded<V: I32Lanes>(c: &[V], y: &mut [V], active: usize);
}

impl BoundedLine for HevcIdst4 {
    #[inline(always)]
    fn apply_bounded<V: I32Lanes>(c: &[V], y: &mut [V], _active: usize) {
        hevc_idst4(c, y);
    }
}

/// HEVC 4-point forward DST: `y[k] = Σ DST4[k][j] · x[j]`.
#[inline(always)]
pub(super) fn hevc_fdst4<V: I32Lanes>(x: &[V], y: &mut [V]) {
    for (k, row) in DST4.iter().enumerate() {
        y[k] = x[0]
            .mul_scalar(row[0])
            .add(x[1].mul_scalar(row[1]))
            .add(x[2].mul_scalar(row[2]))
            .add(x[3].mul_scalar(row[3]));
    }
}

/// HEVC 4-point inverse DST: `y[j] = Σ DST4[k][j] · c[k]`.
#[inline(always)]
pub(super) fn hevc_idst4<V: I32Lanes>(c: &[V], y: &mut [V]) {
    for (j, out) in y.iter_mut().enumerate().take(4) {
        *out = c[0]
            .mul_scalar(DST4[0][j])
            .add(c[1].mul_scalar(DST4[1][j]))
            .add(c[2].mul_scalar(DST4[2][j]))
            .add(c[3].mul_scalar(DST4[3][j]));
    }
}

/// Forward DCT with an exact all-zero coefficient bound between passes.
///
/// # Safety
/// As `rows_then_columns`; V's lane count divides N.
#[inline(always)]
pub(crate) unsafe fn hevc_forward_bounded<
    V: I32Lanes,
    T: Line<V>,
    const N: usize,
    const LOG2: u32,
>(
    residual: &[i16],
    stride: usize,
    zero_limit: u32,
    out: &mut [i16],
    mode: HevcForwardMode,
) -> bool {
    let (first, second) = hevc_forward_passes(LOG2);
    // SAFETY: forwarded contract, using the HEVC DCT matrices and shifts.
    unsafe {
        rows_then_columns_bounded::<V, i16, T, T, _, N>(
            residual,
            stride,
            first,
            second,
            out,
            Some(zero_limit),
            mode,
        )
    }
}

/// The column pass of a bounded HEVC forward (as [`hevc_forward_bounded`]
/// after its rows) over `m`, the row-major `N`x`N` output of a row pass
/// an ISA kernel ran itself.
///
/// # Safety
///
/// `V`'s ISA must be available (module docs).
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub(crate) unsafe fn hevc_forward_columns<V, T, const N: usize, const LOG2: u32>(
    m: &[i32],
    zero_limit: u32,
    out: &mut [i16],
    mode: HevcForwardMode,
) -> bool
where
    V: I32Lanes,
    T: Line<V>,
{
    let (_, second) = hevc_forward_passes(LOG2);
    // SAFETY: forwarded contract.
    unsafe { columns_bounded::<V, T, _, N>(m, second, out, Some(zero_limit), mode) }
}

/// Packed staged rows, followed by the 4-lane column pass (exact, or staged
/// for [`HevcForwardStaging::RowsAndColumns`]).
/// # Safety
/// NEON must be available; residual and output slices cover the N-square block.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub(crate) unsafe fn hevc_forward_neon_rows<
    T: Line<crate::simd::neon::I32x4>,
    const N: usize,
    const LOG2: u32,
>(
    residual: &[i16],
    stride: usize,
    zero_limit: u32,
    out: &mut [i16],
    mode: HevcForwardMode,
) -> bool {
    let staged_columns = mode.staging == HevcForwardStaging::RowsAndColumns;
    let mut m = [MaybeUninit::<i32>::uninit(); MAX_AREA];
    // SAFETY: checked caller slices; this function shares the NEON contract.
    unsafe { crate::txfm::neon_forward::hevc_rows::<N>(residual, stride, &mut m[..N * N]) };
    // SAFETY: packed rows initialized the complete N-square intermediate.
    let m = unsafe { written(&m, N * N) };
    let (_, second) = hevc_forward_passes(LOG2);
    if !staged_columns {
        // SAFETY: initialized block, supported ISA and checked output.
        return unsafe {
            columns_bounded::<crate::simd::neon::I32x4, T, _, N>(
                m,
                second,
                out,
                Some(zero_limit),
                mode,
            )
        };
    }
    let kept = if mode.low_frequencies { N / 2 } else { N };
    if proven_zero::<crate::simd::neon::I32x4, N>(m, second, zero_limit, kept, &mut [0; N]) {
        return false;
    }
    // SAFETY: checked output; this function shares the NEON contract.
    unsafe { crate::txfm::neon_forward::hevc_columns::<N>(m, second.shift, out) };
    if mode.low_frequencies {
        keep_low_frequencies::<N>(out);
    }
    true
}

/// SIMD128 packed staged rows (`txfm::simd128_forward::hevc_rows`),
/// followed by the 4-lane column pass (exact, or the generic staged columns
/// for [`HevcForwardStaging::RowsAndColumns`]).
/// # Safety
/// Residual and output slices cover the N-square block.
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline(always)]
pub(crate) unsafe fn hevc_forward_simd128_rows<
    T: Line<crate::simd::simd128::I32x4>,
    const N: usize,
    const LOG2: u32,
>(
    residual: &[i16],
    stride: usize,
    zero_limit: u32,
    out: &mut [i16],
    mode: HevcForwardMode,
) -> bool {
    let mut m = [MaybeUninit::<i32>::uninit(); MAX_AREA];
    // SAFETY: checked caller slices; SIMD128 is a compile-time feature.
    unsafe { crate::txfm::simd128_forward::hevc_rows::<N>(residual, stride, &mut m[..N * N]) };
    // SAFETY: packed rows initialized the complete N-square intermediate.
    let m = unsafe { written(&m, N * N) };
    let (_, second) = hevc_forward_passes(LOG2);
    // SAFETY: initialized block, supported ISA and checked output.
    unsafe {
        columns_bounded::<crate::simd::simd128::I32x4, T, _, N>(
            m,
            second,
            out,
            Some(zero_limit),
            mode,
        )
    }
}

/// Zeroes all but the low `N/2 x N/2` coefficients of a row-major block
/// ([`HevcForwardMode::low_frequencies`]).
#[cfg(target_arch = "aarch64")]
fn keep_low_frequencies<const N: usize>(out: &mut [i16]) {
    for (v, row) in out[..N * N].as_chunks_mut::<N>().0.iter_mut().enumerate() {
        let from = if v < N / 2 { N / 2 } else { 0 };
        row[from..].fill(0);
    }
}

/// HM's forward shifts for a `2^log2` transform (8-bit video).
const fn hevc_forward_passes(log2: u32) -> (Pass, Pass) {
    (
        Pass {
            shift: log2 - 1,
            clamp: false,
        },
        Pass {
            shift: log2 + 6,
            clamp: true,
        },
    )
}

/// The normative inverse shifts: 7 with clamping, then `20 − BitDepth`.
pub(crate) const HEVC_INVERSE_PASSES: (Pass, Pass) = (
    Pass {
        shift: 7,
        clamp: true,
    },
    Pass {
        shift: 12,
        clamp: false,
    },
);

/// HEVC forward transform `T` of side `N = 2^LOG2`.
///
/// # Safety
///
/// As [`rows_then_columns`].
#[inline(always)]
pub(crate) unsafe fn hevc_forward<V: I32Lanes, T: Line<V>, const N: usize, const LOG2: u32>(
    residual: &[i16],
    stride: usize,
    out: &mut [i16],
) {
    let (first, second) = hevc_forward_passes(LOG2);
    // SAFETY: forwarded contract.
    unsafe { rows_then_columns::<V, i16, T, T, _, N>(residual, stride, first, second, out) }
}

/// HEVC inverse transform `T` of side `N`.
///
/// # Safety
///
/// As [`columns_then_rows`].
#[inline(always)]
pub(crate) unsafe fn hevc_inverse<V: I32Lanes, T: Line<V>, const N: usize>(
    coeffs: &[i16],
    out: &mut [i16],
) {
    let (first, second) = HEVC_INVERSE_PASSES;
    // SAFETY: forwarded contract.
    unsafe { columns_then_rows::<V, T, N>(coeffs, first, second, out) }
}

/// The rows and columns of an `N`x`N` coefficient block up to its last
/// nonzero one: (1 + last nonzero row, 1 + last nonzero column), (0, 0) for
/// an all-zero block.
#[inline(always)]
pub(crate) fn nonzero_extent<const N: usize>(coeffs: &[i16]) -> (usize, usize) {
    let mut column_any = [0i16; MAX_SIDE];
    let mut rows = 0;
    for (k, row) in coeffs[..N * N].as_chunks::<N>().0.iter().enumerate() {
        let mut row_any = 0;
        for (any, &c) in column_any.iter_mut().zip(row) {
            *any |= c;
            row_any |= c;
        }
        if row_any != 0 {
            rows = k + 1;
        }
    }
    let columns = column_any[..N]
        .iter()
        .rposition(|&c| c != 0)
        .map_or(0, |x| x + 1);
    (rows, columns)
}

/// [`hevc_inverse`] skipping what trailing zero coefficients cannot change:
/// the column pass runs only over columns up to the last nonzero one
/// (rounded up to whole vectors; the others are all zero), with products
/// only up to the last nonzero row; the row pass then reads only those
/// columns. Encoder blocks are mostly sparse (low frequencies only). Exact:
/// it drops zero terms only.
///
/// # Safety
///
/// As [`hevc_inverse`].
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[inline(always)]
pub(crate) unsafe fn hevc_inverse_bounded<V, T, const N: usize>(coeffs: &[i16], out: &mut [i16])
where
    V: I32Lanes,
    T: BoundedLine,
{
    let extent = nonzero_extent::<N>(coeffs);
    // SAFETY: same ISA and slice requirements as this function.
    unsafe { hevc_inverse_extent::<V, T, N>(coeffs, out, extent) }
}

/// The bounded inverse with an already measured nonzero extent, allowing
/// reconstruction to select its DC shortcut without scanning twice.
///
/// # Safety
/// As [`hevc_inverse_bounded`]; `extent` must come from `nonzero_extent`.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[inline(always)]
pub(crate) unsafe fn hevc_inverse_extent<V: I32Lanes, T: BoundedLine, const N: usize>(
    coeffs: &[i16],
    out: &mut [i16],
    extent: (usize, usize),
) {
    // SAFETY: forwarded contract.
    unsafe { hevc_inverse_extent_passes::<V, T, N>(coeffs, out, extent, HEVC_INVERSE_PASSES) }
}

/// [`hevc_inverse_extent`] with its two passes given: the high-bit-depth
/// inverse's second shift is `20 − BitDepth` (`crate::high_depth`). The
/// output store saturates to 16 bits either way.
///
/// # Safety
/// As [`hevc_inverse_extent`]; `extent` covers every nonzero coefficient.
#[cfg(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
#[inline(always)]
pub(crate) unsafe fn hevc_inverse_extent_passes<V: I32Lanes, T: BoundedLine, const N: usize>(
    coeffs: &[i16],
    out: &mut [i16],
    extent: (usize, usize),
    (first, second): (Pass, Pass),
) {
    let (rows, columns) = extent;
    if rows == 0 {
        out[..N * N].fill(0);
        return;
    }
    let lanes = V::LANES;
    let columns = columns.div_ceil(lanes) * lanes;
    let mut x = [V::splat(0); N];
    let mut y = [V::splat(0); N];
    // `g[x * N + y]`: the column pass's output, column-major; columns from
    // `columns` on are zero and never read.
    let mut g = [MaybeUninit::<i32>::uninit(); MAX_AREA];
    for x0 in (0..columns).step_by(lanes) {
        for (k, lane) in x[..rows].iter_mut().enumerate() {
            *lane = V::load_i16(&coeffs[k * N + x0..]);
        }
        T::apply_bounded(&x, &mut y, rows);
        first.apply(&mut y);
        store_pass::<V>(&y, x0, N, &mut g);
    }
    // SAFETY: columns 0..columns of `g` were written above.
    let g = unsafe { written(&g, columns * N) };
    let out = as_uninit(&mut out[..N * N]);
    x.fill(V::splat(0));
    for y0 in (0..N).step_by(lanes) {
        for (column, lane) in x[..columns].iter_mut().enumerate() {
            *lane = V::load(&g[column * N + y0..]);
        }
        T::apply_bounded(&x, &mut y, columns);
        second.apply(&mut y);
        store_pass_sat16::<V>(&y, y0, N, out);
    }
}

/// Levels are clamped to `±2^16` before scaling: larger ones saturate the
/// result anyway (module docs).
pub(crate) const HEVC_DEQUANT_LEVEL_LIMIT: i32 = 1 << 16;

/// Scaled products are clamped to this magnitude before the shift, where
/// larger ones would saturate anyway: `2^(16 + bdShift) >> per`.
pub(crate) fn hevc_dequant_product_limit(q: &HevcQuantizer) -> i32 {
    (1 << (16 + q.bd_shift)) >> q.per
}

/// HEVC scaling (eq. 8-309, flat scaling factor):
/// `clamp16((((l · m) << per) + 2^(bd − 1)) >> bd)`, exact for every level:
/// `l` is first clamped to `±2^16` and `l · m` to `±2^(16 + bd) >> per`,
/// beyond which the result saturates either way.
///
/// Levels are stored as `L` (the HEVC encoder's `i16`, VVC's `i32`); two
/// vectors per step, from level 0 (one 128-bit load of eight `i16` levels
/// and one narrowing 128-bit store on NEON and SIMD128).
///
/// # Safety
///
/// `V`'s ISA must be available (module docs).
#[inline(always)]
pub(crate) unsafe fn hevc_dequantize<V: I32Lanes, L: Element>(
    levels: &[L],
    q: &HevcQuantizer,
    out: &mut [i16],
) {
    let step = 2 * V::LANES;
    let done = levels.len() / step * step;
    for i in (0..done).step_by(step) {
        let (low, high) = L::load_pair::<V>(&levels[i..]);
        // The saturating store is the clamp to 16 bits.
        V::store_sat16_pair(hevc_scale(low, q), hevc_scale(high, q), &mut out[i..]);
    }
    for i in done..levels.len() {
        out[i] = i16::saturate(hevc_scale(levels[i].widen(), q));
    }
}

/// One vector of [`hevc_dequantize`], before the clamp to 16 bits.
#[inline(always)]
fn hevc_scale<V: I32Lanes>(levels: V, q: &HevcQuantizer) -> V {
    let level_limit = HEVC_DEQUANT_LEVEL_LIMIT;
    let product_limit = hevc_dequant_product_limit(q);
    levels
        .max(V::splat(-level_limit))
        .min(V::splat(level_limit))
        .mul_scalar(q.level_scale)
        .max(V::splat(-product_limit))
        .min(V::splat(product_limit))
        .shl(q.per)
        .round_shift(q.bd_shift)
}
