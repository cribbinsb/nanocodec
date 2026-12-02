//! The HEVC and H.264 transforms and quantisers, generic over
//! [`I32Lanes`]: each 1-D pass transforms `V::LANES` lines at once, with
//! register tile transposes (`store_transposed`) between passes, as in the
//! AV1 drivers (`txfm::generic`).
//!
//! Two 2-D drivers cover every transform:
//! - [`rows_then_columns`] (HEVC forward, every H.264 transform): the input
//!   is transposed first so the row pass is lane-parallel, the row pass
//!   stores its output transposed back to row-major, and the column pass
//!   writes coefficient rows directly.
//! - [`columns_then_rows`] (HEVC inverse): the column pass is lane-parallel
//!   as loaded; its output is transposed for the row pass, whose output is
//!   transposed again into the row-major residual.
//!
//! The inverse reads 16-bit coefficients (the scaling process's clamp,
//! HEVC §8.6.3 / VVC §8.7.3) and writes a 16-bit residual: the first pass
//! clamps to 16 bits (§8.6.4.2), so a residual is at most `(2^15 · L +
//! 2^11) >> 12` in magnitude, where `L` is the largest absolute column sum
//! of a basis matrix, at most `64 · N` = 2048 for 32 points (Cauchy-Schwarz:
//! each basis row has norm `64·√N`). That is below 2^14 + 1, well inside
//! `i16` (`residual_bound_fits_i16` checks the actual sums).
//!
//! Scratch buffers are uninitialised and fully written by the pass before
//! the one that reads them.
//!
//! The functions are `unsafe` only because `V`'s instructions need its ISA
//! (see the `simd` module docs): call them from a `#[target_feature]`
//! function of that ISA, or with the scalar `i32` lane type.

#![allow(clippy::inline_always)]
#![allow(unsafe_code)]

use super::butterfly::{self, DctBasis, odd_matrix};
use super::{DCT32, HevcForwardMode, HevcForwardStaging};
use crate::simd::I32Lanes;
use crate::txfm::generic::{store_pass, store_pass_sat16};
use core::mem::MaybeUninit;

mod h264;
mod hevc;
mod quantize;
#[cfg(target_arch = "x86_64")]
pub(crate) use h264::H264Fdct8Paired;
pub(super) use h264::add_constant;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(super) use h264::h264_forward_luma_pixels;
#[cfg(any(target_arch = "x86_64", target_arch = "wasm32"))]
pub(crate) use h264::h264_quantize_chroma_dc;
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
pub(super) use h264::scale_h264_lanes;
pub(crate) use h264::{
    H264AddAc4, LanesForward8x8, add_inverse_4x4, h264_add_inverse_4x4, h264_add_scaled_4x4,
    h264_add_scaled_mb, h264_dequantize, h264_forward_4x4, h264_forward_8x8,
    h264_forward_quantize_chroma, h264_forward_quantize_mb, h264_hadamard_4x4, h264_inverse_4x4,
    h264_inverse_8x8, scale_level,
};
#[cfg(target_arch = "x86_64")]
pub(crate) use h264::{H264Fdct4, H264Idct4};
#[cfg(target_arch = "aarch64")]
pub(crate) use hevc::HEVC_DEQUANT_LEVEL_LIMIT;
#[cfg(all(test, target_arch = "aarch64"))]
pub(crate) use hevc::hevc_dequant_product_limit;
#[cfg(target_arch = "x86_64")]
pub(crate) use hevc::hevc_forward_columns;
#[cfg(target_arch = "aarch64")]
pub(crate) use hevc::hevc_forward_neon_rows;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
pub(crate) use hevc::hevc_forward_simd128_rows;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(crate) use hevc::hevc_inverse_bounded;
#[cfg(target_arch = "aarch64")]
pub(crate) use hevc::hevc_inverse_extent;
#[cfg(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
pub(crate) use hevc::hevc_inverse_extent_passes;
pub(crate) use hevc::{
    BoundedLine, HEVC_INVERSE_PASSES, HevcFdst4, HevcIdst4, hevc_dequantize, hevc_forward,
    hevc_forward_bounded, hevc_inverse, nonzero_extent,
};
pub(crate) use quantize::{
    H264_MAX_LEVEL, h264_quantize_luma_from, hevc_quantize_from, hevc_quantize_scaled_from,
    nonzero_mask, quantize,
};

/// The largest block: 32x32.
pub(crate) const MAX_AREA: usize = MAX_SIDE * MAX_SIDE;
/// Largest transform side.
const MAX_SIDE: usize = 32;

/// A 1-D transform of `V::LANES` lines: `x[i]` holds element `i` of every
/// line, `y[k]` receives output `k`. Generic transforms implement it for
/// every lane type; an ISA module may implement its own for its lane type
/// (`avx2_paired`).
pub(crate) trait Line<V: I32Lanes> {
    fn apply(x: &[V], y: &mut [V]);

    /// As [`Line::apply`], but only outputs `0..N/2` are required (the
    /// others may hold anything): the column pass of a forward that keeps
    /// only its low frequencies ([`HevcForwardMode::low_frequencies`]).
    #[inline(always)]
    fn apply_low(x: &[V], y: &mut [V]) {
        Self::apply(x, y);
    }
}

/// Rounding (and clamping) after one pass.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pass {
    /// `round_shift` amount (0: none).
    pub shift: u32,
    /// Clamp the result to 16 bits.
    pub clamp: bool,
}

impl Pass {
    #[inline(always)]
    pub(super) fn apply<V: I32Lanes>(self, y: &mut [V]) {
        for lane in y {
            let shifted = lane.round_shift(self.shift);
            *lane = if self.clamp {
                shifted.clamp16()
            } else {
                shifted
            };
        }
    }
}

/// Values the drivers load (residuals, coefficients) and store
/// (coefficients): `i16` or `i32`. The arithmetic is 32-bit either way; a
/// 16-bit store saturates, which is exact wherever the stored range is
/// proven to fit (8-bit H.264 forward outputs, levels and scaled values).
pub(crate) trait Element: Copy + Default {
    fn load<V: I32Lanes>(src: &[Self]) -> V;
    /// Store `V::LANES` values (saturated into 16 bits for `i16`).
    fn store<V: I32Lanes>(lanes: V, dst: &mut [Self]);
    /// [`Element::load`] of `2 * V::LANES` values: one 128-bit load of
    /// eight `i16` on NEON and SIMD128 (`I32Lanes::load_i16_pair`).
    fn load_pair<V: I32Lanes>(src: &[Self]) -> (V, V);
    /// [`Element::store`] of two vectors: one narrowing 128-bit store of
    /// eight `i16` on NEON and SIMD128 (`I32Lanes::store_sat16_pair`).
    fn store_pair<V: I32Lanes>(low: V, high: V, dst: &mut [Self]);
    fn widen(self) -> i32;
    /// `value` saturated into `Self`.
    fn saturate(value: i32) -> Self;
}

impl Element for i16 {
    #[inline(always)]
    fn load<V: I32Lanes>(src: &[Self]) -> V {
        V::load_i16(src)
    }
    #[inline(always)]
    fn store<V: I32Lanes>(lanes: V, dst: &mut [Self]) {
        lanes.store_sat16(dst);
    }
    #[inline(always)]
    fn load_pair<V: I32Lanes>(src: &[Self]) -> (V, V) {
        V::load_i16_pair(src)
    }
    #[inline(always)]
    fn store_pair<V: I32Lanes>(low: V, high: V, dst: &mut [Self]) {
        V::store_sat16_pair(low, high, dst);
    }
    #[inline(always)]
    fn widen(self) -> i32 {
        i32::from(self)
    }
    #[inline(always)]
    fn saturate(value: i32) -> Self {
        value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
    }
}

impl Element for i32 {
    #[inline(always)]
    fn load<V: I32Lanes>(src: &[Self]) -> V {
        V::load(src)
    }
    #[inline(always)]
    fn store<V: I32Lanes>(lanes: V, dst: &mut [Self]) {
        lanes.store(dst);
    }
    #[inline(always)]
    fn load_pair<V: I32Lanes>(src: &[Self]) -> (V, V) {
        (V::load(src), V::load(&src[V::LANES..]))
    }
    #[inline(always)]
    fn store_pair<V: I32Lanes>(low: V, high: V, dst: &mut [Self]) {
        low.store(dst);
        high.store(&mut dst[V::LANES..]);
    }
    #[inline(always)]
    fn widen(self) -> i32 {
        self
    }
    #[inline(always)]
    fn saturate(value: i32) -> Self {
        value
    }
}

/// A fully written scratch buffer, viewed as initialised.
///
/// # Safety
///
/// Every element of `buf[..len]` must have been written.
#[inline(always)]
pub(crate) unsafe fn written<T>(buf: &[MaybeUninit<T>], len: usize) -> &[T] {
    debug_assert!(len <= buf.len());
    // SAFETY: the caller wrote `buf[..len]`; `MaybeUninit<T>` has the
    // layout of `T`.
    unsafe { core::slice::from_raw_parts(buf.as_ptr().cast::<T>(), len) }
}

/// Run `f` on zeroed stack memory of at least `area` values. The caller
/// supplies its maximum transform area so small transforms can skip the
/// largest clear and codecs with fewer coded coefficients use a smaller frame.
pub(crate) fn with_scratch<T: Copy + Default, R, const MAX_AREA: usize>(
    area: usize,
    f: impl FnOnce(&mut [T]) -> R,
) -> R {
    const SMALL: usize = 64;
    const MEDIUM: usize = 256;
    const LARGE: usize = 1024;
    debug_assert!(area <= MAX_AREA);
    if area <= SMALL {
        f(&mut [T::default(); SMALL])
    } else if area <= MEDIUM {
        f(&mut [T::default(); MEDIUM])
    } else if MAX_AREA <= LARGE || area > LARGE {
        f(&mut [T::default(); MAX_AREA])
    } else {
        f(&mut [T::default(); LARGE])
    }
}

/// An initialised output slice viewed as possibly-uninitialised storage, so
/// `store_transposed` (or its 16-bit form) can write into it. Sound: writes
/// through the view only ever store initialised values.
#[inline(always)]
pub(crate) fn as_uninit<T: Copy>(out: &mut [T]) -> &mut [MaybeUninit<T>] {
    // SAFETY: `MaybeUninit<T>` has the layout of `T`, the view borrows
    // `out` mutably for its lifetime, and nothing de-initialises elements.
    unsafe { core::slice::from_raw_parts_mut(out.as_mut_ptr().cast(), out.len()) }
}

/// 2-D transform, rows first: `input` is `N` rows at `stride`; `out`
/// (`N * N`) receives row-major output (`out[v * N + u]`, `v` from the
/// column pass).
///
/// # Safety
///
/// `V`'s ISA must be available (module docs); `V::LANES <= N`.
#[inline(always)]
pub(crate) unsafe fn rows_then_columns<V, E, R, C, O, const N: usize>(
    input: &[E],
    stride: usize,
    first: Pass,
    second: Pass,
    out: &mut [O],
) where
    V: I32Lanes,
    E: Element,
    R: Line<V>,
    C: Line<V>,
    O: Element,
{
    // SAFETY: forwarded driver contract; no coefficient bound requested.
    unsafe {
        rows_then_columns_bounded::<V, E, R, C, O, N>(
            input,
            stride,
            first,
            second,
            out,
            None,
            HevcForwardMode::EXACT,
        )
    };
}

/// Every HEVC DCT matrix entry has magnitude <= 90 (verified against the
/// matrix in tests).
const MAX_DCT_BASIS: u64 = 90;

/// The largest absolute column sum of the row-pass output whose column
/// coefficients all provably have magnitude <= `limit`: a column dot
/// product has magnitude <= 90 * sum(abs(column)), the positive rounding
/// endpoint bounds both signs, and clamping can only reduce magnitude; the
/// exact rounded inequality rearranged once.
fn column_limit(second: Pass, limit: u32) -> u64 {
    let rounding = 1u64 << (second.shift - 1);
    ((u64::from(limit) << second.shift) + (1u64 << second.shift) - 1 - rounding) / MAX_DCT_BASIS
}

/// Whether every coefficient of the exact column pass over the row-pass
/// output `m` provably has magnitude <= `limit` (the column dot products'
/// bound, directly or around each column's mean). Staged columns take the
/// same decision: they approximate those coefficients. Only the first
/// `columns` columns are bounded (the others are not coded,
/// [`HevcForwardMode::low_frequencies`]). `sums` receives each bounded
/// column's absolute sum (the direct bound's input).
#[inline(always)]
pub(crate) fn proven_zero<V: I32Lanes, const N: usize>(
    m: &[i32],
    second: Pass,
    limit: u32,
    columns: usize,
    sums: &mut [i32; N],
) -> bool {
    let lanes = V::LANES;
    let column_limit = column_limit(second, limit);
    let mut centers = [0i32; N];
    for c0 in (0..columns).step_by(lanes) {
        let mut sum = V::splat(0);
        let mut signed = V::splat(0);
        for r in 0..N {
            let value = V::load(&m[r * N + c0..]);
            sum = sum.add(value.abs());
            signed = signed.add(value);
        }
        sum.store(&mut sums[c0..]);
        signed.round_shift(N.ilog2()).store(&mut centers[c0..]);
    }
    if sums[..columns]
        .iter()
        .all(|&sum| sum as u64 <= column_limit)
    {
        return true;
    }
    // Centering raises bodycam/crowd zero hits from34.0%/46.7% to
    //47.5%/53.1%; total P instructions fall another1.05%/0.17%.
    // The DC row is64 throughout: its rounded column result is the
    // rounded mean above. Other rows sum to zero, so subtracting any
    // integer center leaves their exact dot products unchanged.
    if centers[..columns]
        .iter()
        .all(|&dc| dc.unsigned_abs() <= limit)
    {
        let mut centered = [0i32; N];
        for c0 in (0..columns).step_by(lanes) {
            let center = V::load(&centers[c0..]);
            let mut sum = V::splat(0);
            for r in 0..N {
                sum = sum.add(V::load(&m[r * N + c0..]).sub(center).abs());
            }
            sum.store(&mut centered[c0..]);
        }
        if centered[..columns]
            .iter()
            .all(|&sum| sum as u64 <= column_limit)
        {
            return true;
        }
    }
    false
}

/// As `rows_then_columns`, optionally proving all coefficients quantize to
/// zero after the first pass. False leaves out untouched.
#[inline(always)]
unsafe fn rows_then_columns_bounded<V, E, R, C, O, const N: usize>(
    input: &[E],
    stride: usize,
    first: Pass,
    second: Pass,
    out: &mut [O],
    zero_limit: Option<u32>,
    mode: HevcForwardMode,
) -> bool
where
    V: I32Lanes,
    E: Element,
    R: Line<V>,
    C: Line<V>,
    O: Element,
{
    let lanes = V::LANES;
    let mut x = [V::splat(0); N];
    let mut y = [V::splat(0); N];
    // Pass 0: the input transposed, `t[c * N + r] = input[r][c]`.
    let mut t = [MaybeUninit::<i32>::uninit(); MAX_AREA];
    for r0 in (0..N).step_by(lanes) {
        for c0 in (0..N).step_by(lanes) {
            for (i, lane) in x[..lanes].iter_mut().enumerate() {
                *lane = E::load(&input[(r0 + i) * stride + c0..]);
            }
            V::store_transposed(&x[..lanes], &mut t[c0 * N + r0..], N);
        }
    }
    // SAFETY: every (r0, c0) tile of the N x N buffer was written above.
    let t = unsafe { written(&t, N * N) };
    let mut m = [MaybeUninit::<i32>::uninit(); MAX_AREA];
    for r0 in (0..N).step_by(lanes) {
        for (j, lane) in x.iter_mut().enumerate() {
            *lane = V::load(&t[j * N + r0..]);
        }
        if mode.staging == HevcForwardStaging::Exact {
            R::apply(&x, &mut y);
            first.apply(&mut y);
        } else {
            staged_hevc_pass(&x, &mut y, first, ROW_INPUT_SHIFT);
        }
        // Row r0 + i's outputs become row r0 + i of `m`.
        store_pass::<V>(&y, r0, N, &mut m);
    }
    // SAFETY: rows r0..r0 + LANES of `m` were written for every r0.
    let m = unsafe { written(&m, N * N) };
    // SAFETY: every row of m was initialized above; ISA contract forwarded.
    unsafe { columns_bounded::<V, C, O, N>(m, second, out, zero_limit, mode) }
}

/// Columns per proven-zero group of `HevcForwardMode::zero_columns`: a
/// fixed decision granularity, independent of the SIMD lane count.
const ZERO_COLUMN_GROUP: usize = 8;

#[inline(always)]
unsafe fn columns_bounded<V: I32Lanes, C: Line<V>, O: Element, const N: usize>(
    m: &[i32],
    second: Pass,
    out: &mut [O],
    zero_limit: Option<u32>,
    mode: HevcForwardMode,
) -> bool {
    let staged = mode.staging == HevcForwardStaging::RowsAndColumns;
    // The columns (horizontal frequencies) and rows (vertical) computed.
    let kept = if mode.low_frequencies { N / 2 } else { N };
    let input_scale = if staged {
        column_input_scale(&m[..N * N])
    } else {
        0
    };
    let lanes = V::LANES;
    let mut x = [V::splat(0); N];
    let mut y = [V::splat(0); N];
    let mut sums = [0; N];
    // `if let`, not `Option::is_some_and`: that closure stayed out of line,
    // outside the ISA entry's `#[target_feature]` context.
    if let Some(limit) = zero_limit
        && proven_zero::<V, N>(m, second, limit, kept, &mut sums)
    {
        return false;
    }
    // Groups proven zero by the direct bound (`HevcForwardMode::
    // zero_columns`): on lowlight 360p HEVC Fast 16x16 blocks past the
    // block bound, the upper eight columns in 57-85% (QP 36-42).
    let skip_limit = match zero_limit {
        Some(limit) if mode.zero_columns && !staged => column_limit(second, limit),
        _ => 0,
    };
    let mut zero_group = [false; N];
    for (group, sums) in zero_group
        .iter_mut()
        .zip(sums.as_chunks::<ZERO_COLUMN_GROUP>().0)
    {
        *group = skip_limit > 0 && sums.iter().all(|&sum| sum as u64 <= skip_limit);
    }
    // Narrow vectors (two or more per zero group) store two neighbouring
    // column groups of a row at once, one narrowing 128-bit store of eight
    // `i16` on NEON and SIMD128: the quantiser reads a row's coefficients
    // eight at a time, and a load spanning two 64-bit stores cannot be
    // forwarded from them (Jetson HEVC Default +0.5..+0.9 % cycles with one
    // store per group).
    if 2 * lanes <= ZERO_COLUMN_GROUP && 2 * lanes <= N {
        let zero = |c0: usize| c0 >= kept || zero_group[c0 / ZERO_COLUMN_GROUP];
        paired_columns::<V, C, O, N>(m, second, mode, kept, input_scale, zero, out);
        return true;
    }
    for c0 in (0..N).step_by(lanes) {
        let all_zero = if lanes <= ZERO_COLUMN_GROUP {
            zero_group[c0 / ZERO_COLUMN_GROUP]
        } else {
            zero_group[c0 / ZERO_COLUMN_GROUP..(c0 + lanes).div_ceil(ZERO_COLUMN_GROUP)]
                .iter()
                .all(|&zero| zero)
        };
        if c0 >= kept || all_zero {
            if lanes == N {
                // The whole block, in one fill (no row-sized stores).
                out[..N * N].fill(O::default());
                continue;
            }
            for v in 0..N {
                out[v * N + c0..v * N + c0 + lanes].fill(O::default());
            }
            continue;
        }
        column_group::<V, C, N>(m, c0, second, mode, kept, input_scale, &mut x, &mut y);
        // Wide vectors may cover both a skipped and a live group. Compute
        // the live half with the same graph, then mask only the original
        // eight-column groups. Narrow ISAs compile away this extra work.
        let mut active = V::splat(-1);
        if lanes > ZERO_COLUMN_GROUP {
            let mut mask = [0; N];
            for (i, value) in mask[..lanes].iter_mut().enumerate() {
                *value = if zero_group[(c0 + i) / ZERO_COLUMN_GROUP] {
                    0
                } else {
                    -1
                };
            }
            active = V::load(&mask);
        }
        if lanes == N && lanes <= ZERO_COLUMN_GROUP {
            // One vector per row: consecutive rows are contiguous, so they
            // are stored in pairs (one narrowing 128-bit store of two
            // 4-point rows of `i16`), the rows from `kept` on as zeros: the
            // quantiser loads two rows at a time, which 64-bit row stores
            // could not forward.
            let row = |v: usize| if v < kept { y[v] } else { V::splat(0) };
            for v in (0..N).step_by(2) {
                O::store_pair(row(v), row(v + 1), &mut out[v * N..]);
            }
            continue;
        }
        for (v, lane) in y.iter().enumerate() {
            if v < kept {
                if lanes > ZERO_COLUMN_GROUP {
                    O::store(active.select(*lane, V::splat(0)), &mut out[v * N + c0..]);
                } else {
                    O::store(*lane, &mut out[v * N + c0..]);
                }
            } else {
                out[v * N + c0..v * N + c0 + lanes].fill(O::default());
            }
        }
    }
    true
}

/// The column groups of [`columns_bounded`] two at a time, each row's pair
/// in one store ([`Element::store_pair`]); `zero(c0)` says the group from
/// column `c0` is zero.
#[inline(always)]
fn paired_columns<V: I32Lanes, C: Line<V>, O: Element, const N: usize>(
    m: &[i32],
    second: Pass,
    mode: HevcForwardMode,
    kept: usize,
    input_scale: i32,
    zero: impl Fn(usize) -> bool,
    out: &mut [O],
) {
    let lanes = V::LANES;
    let mut x = [V::splat(0); N];
    let mut low = [V::splat(0); N];
    let mut high = [V::splat(0); N];
    for c0 in (0..N).step_by(2 * lanes) {
        if zero(c0) {
            for v in 0..N {
                out[v * N + c0..v * N + c0 + 2 * lanes].fill(O::default());
            }
            continue;
        }
        column_group::<V, C, N>(m, c0, second, mode, kept, input_scale, &mut x, &mut low);
        if zero(c0 + lanes) {
            high = [V::splat(0); N];
        } else {
            column_group::<V, C, N>(
                m,
                c0 + lanes,
                second,
                mode,
                kept,
                input_scale,
                &mut x,
                &mut high,
            );
        }
        for v in 0..kept {
            O::store_pair(low[v], high[v], &mut out[v * N + c0..]);
        }
        for v in kept..N {
            out[v * N + c0..v * N + c0 + 2 * lanes].fill(O::default());
        }
    }
}

/// The column pass of [`columns_bounded`] over the `V::LANES` columns from
/// `c0` of `m`: the outputs of every row into `y` (those from `kept` on
/// undefined in low-frequency mode).
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn column_group<V: I32Lanes, C: Line<V>, const N: usize>(
    m: &[i32],
    c0: usize,
    second: Pass,
    mode: HevcForwardMode,
    kept: usize,
    input_scale: i32,
    x: &mut [V; N],
    y: &mut [V; N],
) {
    for (r, lane) in x.iter_mut().enumerate() {
        *lane = V::load(&m[r * N + c0..]);
    }
    if mode.staging == HevcForwardStaging::RowsAndColumns {
        staged_hevc_pass(x, y, second, input_scale);
    } else if mode.low_frequencies {
        // Only the kept (low) vertical frequencies are stored: computing
        // just those halves the odd outputs' products.
        C::apply_low(x, y);
        second.apply(&mut y[..kept]);
    } else {
        C::apply(x, y);
        second.apply(y);
    }
}

/// Input scale of a staged row pass: residuals (`|r| <= 255`) times 4,
/// which reduces the staged graph's intermediate rounding noise.
pub(crate) const ROW_INPUT_SHIFT: i32 = 2;

/// Largest magnitude a staged pass's scaled input may have: the staged
/// rows' own input range (`4 · 255`), which keeps every butterfly stage of
/// a 32-point graph within 16 bits (`32 · 1020` plus rounding), so NEON can
/// run the graph on eight 16-bit lanes with the same results.
const STAGED_INPUT_LIMIT: i32 = 1020;
/// Largest input up-scale of a staged column pass (the rows' `2^2`).
const COLUMN_MAX_UPSCALE: i32 = 2;

/// The input scale `2^t` of a staged column pass over the row-pass output
/// `m` (clamped to [`STAGED_COLUMN_LIMIT`]): the largest `t <= 2` with
/// `max |m| · 2^t <= 1020`, one per block, so small residuals keep their
/// precision and large ones fit the graph.
pub(crate) fn column_input_scale(m: &[i32]) -> i32 {
    let peak = m
        .iter()
        .map(|v| v.unsigned_abs().min(STAGED_COLUMN_LIMIT as u32))
        .max()
        .unwrap_or(0) as i32;
    let scaled = |t: i32| {
        if t >= 0 {
            peak << t
        } else {
            (peak + (1 << (-t - 1))) >> -t
        }
    };
    let mut t = COLUMN_MAX_UPSCALE;
    while scaled(t) > STAGED_INPUT_LIMIT {
        t -= 1;
    }
    t
}

/// Largest row-pass output a staged column pass takes: the exact rows'
/// bound (L1 norm of an HEVC basis row times 255, shifted: 32640); staged
/// rows approximate it within 0.011% and are clamped to it.
pub(crate) const STAGED_COLUMN_LIMIT: i32 = 32640;

/// Approximate one HEVC forward pass with AV1's staged butterflies: AV1's
/// staged basis has a common HEVC factor 64·√2, approximated by 181/2
/// within 0.011%. Inputs are scaled by `2^input_shift` first (a negative
/// shift clamps to [`STAGED_COLUMN_LIMIT`] and rounds); the DC output stays
/// exact, which keeps the complete DC
/// row or column of the 2-D result exact.
#[inline(always)]
fn staged_hevc_pass<V: I32Lanes, const N: usize>(
    x: &[V; N],
    y: &mut [V; N],
    pass: Pass,
    input_shift: i32,
) {
    use crate::txfm::{cospi, dct};
    let mut dc = V::splat(0);
    let mut scaled = [V::splat(0); N];
    for (source, target) in x.iter().zip(&mut scaled) {
        dc = dc.add(*source);
        *target = if input_shift >= 0 {
            source.shl(input_shift as u32)
        } else {
            source
                .max(V::splat(-STAGED_COLUMN_LIMIT))
                .min(V::splat(STAGED_COLUMN_LIMIT))
                .round_shift(input_shift.unsigned_abs())
        };
    }
    match N {
        16 => dct::fdct16::<V>(
            scaled.as_slice().try_into().unwrap(),
            y.as_mut_slice().try_into().unwrap(),
            cospi(12),
            12,
        ),
        32 => dct::fdct32::<V>(
            scaled.as_slice().try_into().unwrap(),
            y.as_mut_slice().try_into().unwrap(),
            cospi(12),
            12,
        ),
        _ => unreachable!("staged HEVC passes require 16 or 32 points"),
    }
    let output_shift = (pass.shift as i32 + 1 + input_shift) as u32;
    for value in y.iter_mut() {
        *value = value.mul_scalar(181).round_shift(output_shift);
    }
    y[0] = dc.mul_scalar(64).round_shift(pass.shift);
    if pass.clamp {
        for value in y {
            *value = value.clamp16();
        }
    }
}

/// 2-D transform, columns first (HEVC inverse): `input` is row-major
/// `N * N` (`input[k * N + x]`); `out` (`N * N`) receives the row-major
/// result (within 16 bits, module docs).
///
/// # Safety
///
/// `V`'s ISA must be available (module docs); `V::LANES <= N`.
#[inline(always)]
pub(crate) unsafe fn columns_then_rows<V, T, const N: usize>(
    input: &[i16],
    first: Pass,
    second: Pass,
    out: &mut [i16],
) where
    V: I32Lanes,
    T: Line<V>,
{
    let lanes = V::LANES;
    let mut x = [V::splat(0); N];
    let mut y = [V::splat(0); N];
    // `g[x * N + y]`: the column pass's output, column-major.
    let mut g = [MaybeUninit::<i32>::uninit(); MAX_AREA];
    for x0 in (0..N).step_by(lanes) {
        for (k, lane) in x.iter_mut().enumerate() {
            *lane = V::load_i16(&input[k * N + x0..]);
        }
        T::apply(&x, &mut y);
        first.apply(&mut y);
        store_pass::<V>(&y, x0, N, &mut g);
    }
    // SAFETY: rows x0..x0 + LANES of `g` were written for every x0.
    let g = unsafe { written(&g, N * N) };
    let out = as_uninit(&mut out[..N * N]);
    for y0 in (0..N).step_by(lanes) {
        for (column, lane) in x.iter_mut().enumerate() {
            *lane = V::load(&g[column * N + y0..]);
        }
        T::apply(&x, &mut y);
        second.apply(&mut y);
        store_pass_sat16::<V>(&y, y0, N, out);
    }
}

// ------------------------------------------------------------------ HEVC

/// HEVC's basis ([`DCT32`], up to 32 points) for the partial butterflies
/// shared with AV2 ([`butterfly`]).
pub(super) struct HevcBasis;

impl DctBasis for HevcBasis {
    const DC: i32 = DCT32[0][0] as i32;
    const ODD2: [[i32; 1]; 1] = odd_matrix::<1, { DCT32.len() }>(&DCT32);
    const ODD4: [[i32; 2]; 2] = odd_matrix::<2, { DCT32.len() }>(&DCT32);
    const ODD8: [[i32; 4]; 4] = odd_matrix::<4, { DCT32.len() }>(&DCT32);
    const ODD16: [[i32; 8]; 8] = odd_matrix::<8, { DCT32.len() }>(&DCT32);
    const ODD32: [[i32; 16]; 16] = odd_matrix::<16, { DCT32.len() }>(&DCT32);
    const ODD64: Option<[[i32; 32]; 32]> = None;
}

/// The `N`-point HEVC forward DCT of `x` into `y`, of which only
/// `y[..outputs]` are required.
#[inline(always)]
fn hevc_fdct<V: I32Lanes, const N: usize>(x: &[V], y: &mut [V], outputs: usize) {
    let y: &mut [V; N] = (&mut y[..N]).try_into().unwrap();
    butterfly::forward_dct::<HevcBasis, V, N>(x[..N].try_into().unwrap(), y, outputs);
}

/// The `N`-point HEVC inverse DCT of `c` into `y`, where `c[k]` is zero for
/// every `k >= active`.
///
/// `active` is rounded up to a constant bound (1, 2, 4, 8, 16 or `N`; the
/// extra inputs are zero, so the result is unchanged): with a constant the
/// levels' loops unroll and the zero inputs' products fold away at compile
/// time. A runtime bound cost the sparse NEON inverses 8-19 % (Jetson,
/// `nc-checkasm --bench`, 8x8 to 32x32 `low4`, `split_dc`).
#[inline(always)]
fn hevc_idct<V: I32Lanes, const N: usize>(c: &[V], y: &mut [V], active: usize) {
    let c: &[V; N] = c[..N].try_into().unwrap();
    let y: &mut [V; N] = (&mut y[..N]).try_into().unwrap();
    let inverse = butterfly::inverse_dct::<HevcBasis, V, N>;
    match active {
        ..=1 => inverse(c, 1, y),
        2 => inverse(c, 2, y),
        3..=4 => inverse(c, 4, y),
        5..=8 if N > 8 => inverse(c, 8, y),
        9..=16 if N > 16 => inverse(c, 16, y),
        _ => inverse(c, N, y),
    }
}

/// A forward and an inverse HEVC 1-D DCT of `$n` points. The 4- and 8-point
/// forwards compute every output for the low half too: no low-frequency
/// mode uses them.
macro_rules! hevc_dct_lines {
    ($($forward:ident, $inverse:ident, $n:literal, $low:expr);*) => {$(
        pub(crate) struct $forward;
        impl<V: I32Lanes> Line<V> for $forward {
            #[inline(always)]
            fn apply(x: &[V], y: &mut [V]) {
                hevc_fdct::<V, $n>(x, y, $n);
            }

            #[inline(always)]
            fn apply_low(x: &[V], y: &mut [V]) {
                hevc_fdct::<V, $n>(x, y, $low);
            }
        }
        pub(crate) struct $inverse;
        impl<V: I32Lanes> Line<V> for $inverse {
            #[inline(always)]
            fn apply(x: &[V], y: &mut [V]) {
                hevc_idct::<V, $n>(x, y, $n);
            }
        }
        impl BoundedLine for $inverse {
            #[inline(always)]
            fn apply_bounded<V: I32Lanes>(c: &[V], y: &mut [V], active: usize) {
                hevc_idct::<V, $n>(c, y, active);
            }
        }
    )*};
}

hevc_dct_lines!(HevcFdct4, HevcIdct4, 4, 4;
                HevcFdct8, HevcIdct8, 8, 8;
                HevcFdct16, HevcIdct16, 16, 8;
                HevcFdct32, HevcIdct32, 32, 16);

// ----------------------------------------------------------------- H.264

// ------------------------------------------------------------ quantiser

/// Defines one ISA's `CodecTxfmFns` constructor, `codec_txfm_fns`, and its
/// kernels: `$v4` lanes for 4-point transforms, `$v8` for the others,
/// `$v` for the quantisers, each kernel under the attributes given; the
/// 16- and 32-point HEVC forward lines are the generic butterflies unless
/// given (lines on `$v8`). The kernels' safety contract is the
/// `codec_txfm` module's.
macro_rules! codec_txfm_kernels {
    ($(#[$attr:meta])*; $v4:ty, $v8:ty, $v:ty; $fdct16:ty, $fdct32:ty) => {
        use $crate::codec_txfm::generic::{self as g, HevcFdct4, HevcFdct8, HevcFdst4,
            HevcIdct4, HevcIdct8, HevcIdct16, HevcIdct32, HevcIdst4};
        use $crate::codec_txfm::{CodecTxfmFns, HevcQuantizer};

        /// The transform table of this ISA.
        pub(crate) fn codec_txfm_fns() -> CodecTxfmFns {
            CodecTxfmFns {
                hevc_forward: [hevc_fdst4, hevc_fdct4, hevc_fdct8, hevc_fdct16, hevc_fdct32],
                vvc_forward_dct: $crate::codec_txfm::vvc_forward::forward,
                hevc_inverse: [hevc_idst4, hevc_idct4, hevc_idct8, hevc_idct16, hevc_idct32],
                hevc_inverse_add: [hevc_add_dst4, hevc_add_dct4, hevc_add_dct8, hevc_add_dct16, hevc_add_dct32],
                hevc_dequantize,
                vvc_dequantize,
                hevc_quantize_from,
                hevc_quantize_scaled_from,
                vvc_quantize_from,
                hevc_forward_bounded: [hevc_forward4_bounded, hevc_forward8_bounded, hevc_forward16_bounded, hevc_forward32_bounded],
                h264_forward_4x4,
                h264_inverse_4x4,
                h264_hadamard_4x4,
                h264_forward_8x8,
                h264_forward_quantize_mb,
                h264_quantize_8x8,
                h264_quantize_luma_from,
                #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
                h264_quantize_luma,
                h264_eliminate_luma_8x8: $crate::codec_txfm::h264_levels8::scalar,
                h264_eliminate_luma_4x4: $crate::codec_txfm::h264_levels::scalar,
                h264_inverse_8x8,
                h264_dequantize,
                h264_add_inverse_4x4,
                h264_add_scaled_4x4,
                h264_add_inverse_8x8: None,
                h264_add_scaled_8x8: $crate::codec_txfm::h264_inverse8::add_scaled_8x8,
                h264_add_scaled_mb,
                h264_forward_quantize_chroma,
                quantize,
                nonzero_mask,
                h264_scan_mask_4x4: $crate::codec_txfm::h264_levels::scalar_scan_mask,
            }
        }

        $(#[$attr])*
        unsafe fn nonzero_mask(levels: &[i16]) -> u64 {
            g::nonzero_mask(levels)
        }

        $crate::codec_txfm::generic::codec_txfm_kernels!(@hevc [$(#[$attr])*]
            hevc_fdst4, hevc_idst4, HevcFdst4, HevcIdst4, $v4, 4, 2);
        $crate::codec_txfm::generic::codec_txfm_kernels!(@hevc [$(#[$attr])*]
            hevc_fdct4, hevc_idct4, HevcFdct4, HevcIdct4, $v4, 4, 2);
        $crate::codec_txfm::generic::codec_txfm_kernels!(@hevc [$(#[$attr])*]
            hevc_fdct8, hevc_idct8, HevcFdct8, HevcIdct8, $v8, 8, 3);
        $crate::codec_txfm::generic::codec_txfm_kernels!(@hevc [$(#[$attr])*]
            hevc_fdct16, hevc_idct16, $fdct16, HevcIdct16, $v8, 16, 4);
        $crate::codec_txfm::generic::codec_txfm_kernels!(@hevc [$(#[$attr])*]
            hevc_fdct32, hevc_idct32, $fdct32, HevcIdct32, $v8, 32, 5);

        $crate::codec_txfm::generic::codec_txfm_kernels!(@add [$(#[$attr])*] hevc_add_dst4, $v4, HevcIdst4, 4, false);
        $crate::codec_txfm::generic::codec_txfm_kernels!(@add [$(#[$attr])*] hevc_add_dct4, $v4, HevcIdct4, 4, true);
        $crate::codec_txfm::generic::codec_txfm_kernels!(@add [$(#[$attr])*] hevc_add_dct8, $v8, HevcIdct8, 8, true);
        $crate::codec_txfm::generic::codec_txfm_kernels!(@add [$(#[$attr])*] hevc_add_dct16, $v8, HevcIdct16, 16, true);
        $crate::codec_txfm::generic::codec_txfm_kernels!(@add [$(#[$attr])*] hevc_add_dct32, $v8, HevcIdct32, 32, true);

        $crate::codec_txfm::generic::codec_txfm_kernels!(@bounded [$(#[$attr])*] hevc_forward4_bounded, $v4, HevcFdct4, 4, 2);
        $crate::codec_txfm::generic::codec_txfm_kernels!(@bounded [$(#[$attr])*] hevc_forward8_bounded, $v8, HevcFdct8, 8, 3);
        $crate::codec_txfm::generic::codec_txfm_kernels!(@bounded [$(#[$attr])*] hevc_forward16_bounded, $v8, $fdct16, 16, 4);
        $crate::codec_txfm::generic::codec_txfm_kernels!(@bounded [$(#[$attr])*] hevc_forward32_bounded, $v8, $fdct32, 32, 5);

        $(#[$attr])*
        unsafe fn hevc_dequantize(levels: &[i16], q: &HevcQuantizer, out: &mut [i16]) {
            // SAFETY: see the module docs.
            unsafe { g::hevc_dequantize::<$v, i16>(levels, q, out) }
        }

        $(#[$attr])*
        unsafe fn vvc_dequantize(levels: &[i32], q: &HevcQuantizer, out: &mut [i16]) {
            // SAFETY: see the module docs.
            unsafe { g::hevc_dequantize::<$v, i32>(levels, q, out) }
        }

        $(#[$attr])*
        unsafe fn h264_forward_4x4(
            residual: &[i16],
            stride: usize,
            blocks_wide: usize,
            out: &mut [[i16; 16]],
        ) {
            // SAFETY: see the module docs.
            unsafe { g::h264_forward_4x4::<$v4>(residual, stride, blocks_wide, out) }
        }

        $(#[$attr])*
        unsafe fn h264_inverse_4x4(input: &[[i32; 16]], out: &mut [[i32; 16]]) {
            // SAFETY: see the module docs.
            unsafe { g::h264_inverse_4x4::<$v4>(input, out) }
        }

        $(#[$attr])*
        unsafe fn h264_hadamard_4x4(input: &[[i32; 16]], out: &mut [[i32; 16]]) {
            // SAFETY: see the module docs.
            unsafe { g::h264_hadamard_4x4::<$v4>(input, out) }
        }

        $(#[$attr])*
        unsafe fn h264_forward_8x8(residual: &[i16], stride: usize, out: &mut [i16; 64]) {
            // SAFETY: see the module docs.
            unsafe { g::h264_forward_8x8::<$v8>(residual, stride, out) }
        }

        $(#[$attr])*
        unsafe fn h264_forward_quantize_mb(
            residual: &[i16],
            stride: usize,
            zero_mask: u8,
            q: &$crate::codec_txfm::H264Quantizer,
            out: &mut [[i16; 64]; 4],
        ) -> [u32; 4] {
            // SAFETY: see the module docs.
            unsafe {
                g::h264_forward_quantize_mb::<g::LanesForward8x8<$v8>, $v>(
                    residual, stride, zero_mask, q, out,
                )
            }
        }

        $(#[$attr])*
        unsafe fn h264_quantize_8x8(
            coeffs: &mut [i16; 64],
            q: &$crate::codec_txfm::H264Quantizer,
        ) -> u32 {
            let (qbits, offset) = q.forward_terms(1);
            // SAFETY: see the module docs.
            unsafe {
                g::quantize::<$v, i16>(
                    coeffs, q.quant_mf_8x8(), offset, qbits, g::H264_MAX_LEVEL,
                )
            }
        }

        $(#[$attr])*
        unsafe fn h264_inverse_8x8(coeffs: &[i32; 64], out: &mut [i32; 64]) {
            // SAFETY: see the module docs.
            unsafe { g::h264_inverse_8x8::<$v8>(coeffs, out) }
        }

        $(#[$attr])*
        unsafe fn h264_add_inverse_4x4(
            levels: &[[i16; 16]],
            dc: &[i16],
            scale: (&[i32; 16], i32),
            blocks_wide: usize,
            dst: &mut [u8],
            stride: usize,
        ) {
            // SAFETY: see the module docs.
            unsafe { g::h264_add_inverse_4x4::<$v4, $v4>(levels, dc, scale, blocks_wide, dst, stride, g::H264AddAc4::single(g::add_inverse_4x4::<$v4>)) }
        }

        $(#[$attr])*
        unsafe fn h264_forward_quantize_chroma(
            residual: &[i16],
            stride: usize,
            q: &$crate::codec_txfm::H264Quantizer,
            ac: &mut [[i16; 16]; 4],
        ) -> ([i16; 4], u32) {
            // SAFETY: see the module docs.
            unsafe { g::h264_forward_quantize_chroma::<$v4, $v>(residual, stride, q, ac) }
        }

        $(#[$attr])*
        unsafe fn h264_add_scaled_4x4(
            coeffs: &[[i16; 16]],
            blocks_wide: usize,
            dst: &mut [u8],
            stride: usize,
        ) {
            // SAFETY: see the module docs.
            unsafe { g::h264_add_scaled_4x4::<$v4>(coeffs, blocks_wide, dst, stride, g::H264AddAc4::single(g::add_inverse_4x4::<$v4>)) }
        }

        $(#[$attr])*
        unsafe fn h264_add_scaled_mb(
            coeffs: &[[i16; 16]; 16],
            masks: (u16, u16),
            dst: &mut [u8],
            stride: usize,
        ) {
            // SAFETY: see the module docs.
            unsafe { g::h264_add_scaled_mb::<$v4>(coeffs, masks, dst, stride, g::H264AddAc4::single(g::add_inverse_4x4::<$v4>)) }
        }

        $(#[$attr])*
        unsafe fn h264_dequantize(levels: &[i16], ls: &[i32], shift: i32, out: &mut [i16]) {
            // SAFETY: see the module docs.
            unsafe { g::h264_dequantize::<$v>(levels, ls, shift, out) }
        }

        $(#[$attr])*
        unsafe fn hevc_quantize_from(coeffs: &[i16], q: &HevcQuantizer, out: &mut [i16]) -> u32 {
            // SAFETY: see the module docs.
            unsafe { g::hevc_quantize_from::<$v, i16>(coeffs, q, out) }
        }

        $(#[$attr])*
        unsafe fn hevc_quantize_scaled_from(
            coeffs: &[i16], q: &HevcQuantizer, factors: &[i32], out: &mut [i16],
        ) -> u32 {
            // SAFETY: see the module docs.
            unsafe { g::hevc_quantize_scaled_from::<$v>(coeffs, q, factors, out) }
        }

        $(#[$attr])*
        unsafe fn vvc_quantize_from(coeffs: &[i16], q: &HevcQuantizer, out: &mut [i32]) -> u32 {
            // SAFETY: see the module docs.
            unsafe { g::hevc_quantize_from::<$v, i32>(coeffs, q, out) }
        }

        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        $(#[$attr])*
        unsafe fn h264_quantize_luma(
            blocks: &mut [[i16; 16]],
            q: &$crate::codec_txfm::H264Quantizer,
        ) -> u32 {
            let (qbits, offset) = q.forward_terms(0);
            let mf = &$crate::codec_txfm::QUANT_MF_4X4_POS[q.rem];
            // SAFETY: see the module docs.
            unsafe { g::quantize::<$v, i16>(blocks.as_flattened_mut(), mf, offset, qbits, g::H264_MAX_LEVEL) }
        }

        $(#[$attr])*
        unsafe fn h264_quantize_luma_from(
            input: &[[i16; 16]; 16],
            out: &mut [[i16; 16]; 16],
            q: &$crate::codec_txfm::H264Quantizer,
        ) {
            // SAFETY: see the module docs.
            unsafe { g::h264_quantize_luma_from::<$v>(input, out, q) }
        }

        $(#[$attr])*
        unsafe fn quantize(
            coeffs: &mut [i16],
            mf: &[i32],
            offset: i32,
            qbits: u32,
            max_level: i32,
        ) -> u32 {
            // SAFETY: see the module docs.
            unsafe { g::quantize::<$v, i16>(coeffs, mf, offset, qbits, max_level) }
        }
    };
    ($(#[$attr:meta])*; $v4:ty, $v8:ty, $v:ty) => {
        $crate::codec_txfm::generic::codec_txfm_kernels!($(#[$attr])*; $v4, $v8, $v;
            $crate::codec_txfm::generic::HevcFdct16, $crate::codec_txfm::generic::HevcFdct32);
    };
    (@add [$(#[$attr:meta])*] $name:ident, $lanes:ty, $transform:ty, $n:literal, $dct:literal) => {
        $(#[$attr])*
        unsafe fn $name(coeffs: &[i16], extent: (usize, usize), dst: &mut [u8], stride: usize) {
            // SAFETY: validated buffers and supported ISA, as module docs.
            unsafe { $crate::codec_txfm::inverse_add::inverse_add::<$lanes, $transform, $n>(coeffs, extent, dst, stride, $dct) }
        }
    };
    (@bounded [$(#[$attr:meta])*] $name:ident, $lanes:ty, $transform:ty, $n:literal, $log2:literal) => {
        $(#[$attr])*
        unsafe fn $name(residual: &[i16], stride: usize, zero_limit: u32, out: &mut [i16], mode: $crate::codec_txfm::HevcForwardMode) -> bool {
            // SAFETY: see module docs.
            unsafe { g::hevc_forward_bounded::<$lanes, $transform, $n, $log2>(residual, stride, zero_limit, out, mode) }
        }
    };
    (@hevc [$(#[$attr:meta])*]
     $forward:ident, $inverse:ident, $f:ty, $i:ty, $lanes:ty, $n:literal, $log2:literal) => {
        $(#[$attr])*
        unsafe fn $forward(residual: &[i16], stride: usize, out: &mut [i16]) {
            // SAFETY: see the module docs.
            unsafe { g::hevc_forward::<$lanes, $f, $n, $log2>(residual, stride, out) }
        }

        $(#[$attr])*
        unsafe fn $inverse(coeffs: &[i16], out: &mut [i16]) {
            // SAFETY: see the module docs.
            unsafe { g::hevc_inverse::<$lanes, $i, $n>(coeffs, out) }
        }
    };
}

pub(crate) use codec_txfm_kernels;

/// Defines `install_bounded_inverse`, which puts this ISA's
/// [`hevc_inverse_bounded`] kernels (8 and 32 points on `$v` lanes) in
/// a table. Each ISA installs its own 16-point kernel. The scalar table
/// keeps the plain [`hevc_inverse`] as the oracle.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
macro_rules! hevc_bounded_inverse_kernels {
    ($(#[$attr:meta])*; $v:ty) => {
        $(#[$attr])*
        unsafe fn hevc_idct8_bounded(coeffs: &[i16], out: &mut [i16]) {
            use $crate::codec_txfm::generic as g;
            // SAFETY: see the module docs.
            unsafe { g::hevc_inverse_bounded::<$v, g::HevcIdct8, 8>(coeffs, out) }
        }

        $(#[$attr])*
        unsafe fn hevc_idct32_bounded(coeffs: &[i16], out: &mut [i16]) {
            use $crate::codec_txfm::generic as g;
            // SAFETY: see the module docs.
            unsafe { g::hevc_inverse_bounded::<$v, g::HevcIdct32, 32>(coeffs, out) }
        }

        /// Install the bounded 8- and 32-point HEVC inverses.
        pub(crate) fn install_bounded_inverse(table: &mut $crate::codec_txfm::CodecTxfmFns) {
            table.hevc_inverse[2] = hevc_idct8_bounded;
            table.hevc_inverse[4] = hevc_idct32_bounded;
        }
    };
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(crate) use hevc_bounded_inverse_kernels;

#[cfg(test)]
mod butterfly_tests {
    use super::{DCT32, hevc_fdct, hevc_idct};

    /// Scalar checkasm shares this graph, so keep an independent matrix
    /// oracle for the HEVC basis, the output and input cutoffs, and the
    /// wrapping arithmetic contract.
    fn check<const N: usize>() {
        let values = [0, 1, -1, 32640, -32640, i32::MIN, i32::MAX, 65535];
        // Entry (k, j) of the N-point matrix (H.265 eq. 8-319 onwards).
        let basis = |k: usize, j: usize| i32::from(DCT32[k * (32 / N)][j]);
        for rotation in 0..values.len() {
            let x: [i32; N] = core::array::from_fn(|i| values[(i + rotation) % values.len()]);
            for limit in 1..=N {
                let mut expected = [191; N];
                for (k, e) in expected.iter_mut().enumerate().take(limit) {
                    *e = (0..N).fold(0i32, |s, j| s.wrapping_add(x[j].wrapping_mul(basis(k, j))));
                }
                let mut got = [191; N];
                hevc_fdct::<i32, N>(&x, &mut got, limit);
                assert_eq!(
                    got[..limit],
                    expected[..limit],
                    "forward N={N} outputs={limit}"
                );
                let c: [i32; N] = core::array::from_fn(|k| if k < limit { x[k] } else { 0 });
                let expected: [i32; N] = core::array::from_fn(|j| {
                    (0..N).fold(0i32, |s, k| s.wrapping_add(c[k].wrapping_mul(basis(k, j))))
                });
                let mut got = [0; N];
                hevc_idct::<i32, N>(&c, &mut got, limit);
                assert_eq!(got, expected, "inverse N={N} inputs={limit}");
            }
        }
    }

    #[test]
    fn butterflies_match_the_hevc_matrix() {
        check::<4>();
        check::<8>();
        check::<16>();
        check::<32>();
    }
}
