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

use core::marker::PhantomData;
use core::mem::MaybeUninit;

use super::butterfly::{self, DctBasis, odd_matrix};
use super::{
    DCT32, DST4, H264Quantizer, HevcForwardMode, HevcForwardStaging, HevcQuantizer,
    QUANT_MF_4X4_POS,
};
use crate::simd::I32Lanes;
use crate::txfm::generic::{store_pass, store_pass_sat16};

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
fn hevc_fdst4<V: I32Lanes>(x: &[V], y: &mut [V]) {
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
fn hevc_idst4<V: I32Lanes>(c: &[V], y: &mut [V]) {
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

// ----------------------------------------------------------------- H.264

/// Fused subtraction and transform of the four 4x4 blocks in an 8x8 tile.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
type H264ForwardFourPixels =
    unsafe fn((*const u8, usize), (*const u8, usize), [&mut [[i16; 16]; 2]; 2]);

/// Apply the four-block kernel to each quadrant, storing the outputs in
/// macroblock raster order so the same indexing serves luma DC and trellis.
///
/// # Safety
/// Both views cover 16x16 and the kernel's ISA is available.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[inline(always)]
pub(super) unsafe fn h264_forward_luma_pixels(
    src: &nc_common::PlaneView<'_>,
    pred: &nc_common::PlaneView<'_>,
    out: &mut [[i16; 16]; 16],
    kernel: H264ForwardFourPixels,
) {
    let (s, p) = (src.data().as_ptr(), pred.data().as_ptr());
    let (ss, ps) = (src.stride(), pred.stride());
    for (i, band) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let [top_left, top_right, bottom_left, bottom_right] =
            <&mut [_; 4]>::try_from(band.as_chunks_mut::<2>().0).expect("eight blocks");
        let y = i * 8;
        // SAFETY: each pointer is at the origin of one 8x8 tile inside
        // the checked 16x16 views.
        unsafe {
            kernel(
                (s.add(y * ss), ss),
                (p.add(y * ps), ps),
                [top_left, bottom_left],
            );
            kernel(
                (s.add(y * ss + 8), ss),
                (p.add(y * ps + 8), ps),
                [top_right, bottom_right],
            );
        }
    }
}

/// H.264 4x4 forward core transform rows of `Cf`.
pub(crate) struct H264Fdct4;
impl<V: I32Lanes> Line<V> for H264Fdct4 {
    #[inline(always)]
    fn apply(x: &[V], y: &mut [V]) {
        let (s03, d03) = (x[0].add(x[3]), x[0].sub(x[3]));
        let (s12, d12) = (x[1].add(x[2]), x[1].sub(x[2]));
        y[0] = s03.add(s12);
        y[1] = d03.shl(1).add(d12);
        y[2] = s03.sub(s12);
        y[3] = d03.sub(d12.shl(1));
    }
}

/// H.264 4x4 inverse transform (eq. 8-338..8-353).
pub(crate) struct H264Idct4;

impl H264Idct4 {
    #[inline(always)]
    pub(crate) fn butterfly<V: I32Lanes>([c0, c1, c2, c3]: [V; 4]) -> [V; 4] {
        let e0 = c0.add(c2);
        let e1 = c0.sub(c2);
        let e2 = c1.sra(1).sub(c3);
        let e3 = c1.add(c3.sra(1));
        [e0.add(e3), e1.add(e2), e1.sub(e2), e0.sub(e3)]
    }
}

impl<V: I32Lanes> Line<V> for H264Idct4 {
    #[inline(always)]
    fn apply(c: &[V], y: &mut [V]) {
        y[..4].copy_from_slice(&Self::butterfly([c[0], c[1], c[2], c[3]]));
    }
}

/// The 4-point Hadamard of H.264 eq. 8-320.
pub(crate) struct H264Hadamard4;
impl<V: I32Lanes> Line<V> for H264Hadamard4 {
    #[inline(always)]
    fn apply(x: &[V], y: &mut [V]) {
        let (s01, d01) = (x[0].add(x[1]), x[0].sub(x[1]));
        let (s23, d23) = (x[2].add(x[3]), x[2].sub(x[3]));
        y[0] = s01.add(s23);
        y[1] = s01.sub(s23);
        y[2] = d01.sub(d23);
        y[3] = d01.add(d23);
    }
}

/// H.264 8-point forward transform: the exact product with `F`, whose row
/// `k` is 8 times the inverse transform's basis vector `k`.
pub(crate) struct H264Fdct8;
impl<V: I32Lanes> Line<V> for H264Fdct8 {
    #[inline(always)]
    fn apply(x: &[V], y: &mut [V]) {
        let d = h264_fdct8_even(x, y);
        y[1] = dot4(&d, H264_FDCT8_ODD[0]);
        y[3] = dot4(&d, H264_FDCT8_ODD[1]);
        y[5] = dot4(&d, H264_FDCT8_ODD[2]);
        y[7] = dot4(&d, H264_FDCT8_ODD[3]);
    }
}

const H264_FDCT8_ODD: [[i32; 4]; 4] = [
    [12, 10, 6, 3],
    [10, -3, -12, -6],
    [6, -12, 3, 10],
    [3, -6, 10, -12],
];

/// The same transform with two signed-word dot products per odd output.
/// Both the input samples and first pass coefficients are bounded by
/// 16320 in magnitude, so their pairwise differences fit signed words.
#[cfg(target_arch = "x86_64")]
pub(crate) struct H264Fdct8Paired;

#[cfg(target_arch = "x86_64")]
impl<V: crate::simd::WordPairLanes> Line<V> for H264Fdct8Paired {
    #[inline(always)]
    fn apply(x: &[V], y: &mut [V]) {
        Self::apply_with_dot(x, y, paired_dot4::<V>);
    }
}

#[cfg(target_arch = "x86_64")]
impl H264Fdct8Paired {
    #[inline(always)]
    pub(crate) fn apply_with_dot<V: crate::simd::WordPairLanes>(
        x: &[V],
        y: &mut [V],
        dot: impl Fn(V::Pairs, V::Pairs, [i32; 4]) -> V,
    ) {
        let d = h264_fdct8_even(x, y);
        let low = V::word_pairs(d[0], d[1]);
        let high = V::word_pairs(d[2], d[3]);
        y[1] = dot(low, high, H264_FDCT8_ODD[0]);
        y[3] = dot(low, high, H264_FDCT8_ODD[1]);
        y[5] = dot(low, high, H264_FDCT8_ODD[2]);
        y[7] = dot(low, high, H264_FDCT8_ODD[3]);
    }
}

/// `Σ w[i] · d[i]` as two signed-word pair dot products: `low` holds the word pairs
/// (d0, d1), `high` (d2, d3).
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn paired_dot4<V: crate::simd::WordPairLanes>(
    low: V::Pairs,
    high: V::Pairs,
    [w0, w1, w2, w3]: [i32; 4],
) -> V {
    use crate::simd::packed_pair;
    V::pair_dot(low, packed_pair(w0 as i16, w1 as i16))
        .add(V::pair_dot(high, packed_pair(w2 as i16, w3 as i16)))
}

/// The 8-point forward transform's even outputs (`y[0, 2, 4, 6]`), returning the odd
/// half's inputs `d[i] = x[i] - x[7 - i]` for the caller's odd outputs.
#[inline(always)]
fn h264_fdct8_even<V: I32Lanes>(x: &[V], y: &mut [V]) -> [V; 4] {
    let s = [
        x[0].add(x[7]),
        x[1].add(x[6]),
        x[2].add(x[5]),
        x[3].add(x[4]),
    ];
    let d = [
        x[0].sub(x[7]),
        x[1].sub(x[6]),
        x[2].sub(x[5]),
        x[3].sub(x[4]),
    ];
    let (e0, e1) = (s[0].add(s[3]), s[1].add(s[2]));
    let (e2, e3) = (s[0].sub(s[3]), s[1].sub(s[2]));
    y[0] = e0.add(e1).shl(3);
    y[4] = e0.sub(e1).shl(3);
    y[2] = e2.shl(3).add(e3.shl(2));
    y[6] = e2.shl(2).sub(e3.shl(3));
    d
}

/// `Σ w[i] · d[i]`.
#[inline(always)]
fn dot4<V: I32Lanes>(d: &[V; 4], w: [i32; 4]) -> V {
    d[0].mul_scalar(w[0])
        .add(d[1].mul_scalar(w[1]))
        .add(d[2].mul_scalar(w[2]))
        .add(d[3].mul_scalar(w[3]))
}

/// H.264 8-point inverse transform (eq. 8-355..8-370).
pub(crate) struct H264Idct8;
impl<V: I32Lanes> Line<V> for H264Idct8 {
    #[inline(always)]
    fn apply(d: &[V], y: &mut [V]) {
        let a0 = d[0].add(d[4]);
        let a4 = d[0].sub(d[4]);
        let a2 = d[2].sra(1).sub(d[6]);
        let a6 = d[2].add(d[6].sra(1));
        let (b0, b2, b4, b6) = (a0.add(a6), a4.add(a2), a4.sub(a2), a0.sub(a6));
        let a1 = d[5].sub(d[3]).sub(d[7]).sub(d[7].sra(1));
        let a3 = d[1].add(d[7]).sub(d[3]).sub(d[3].sra(1));
        let a5 = d[7].sub(d[1]).add(d[5]).add(d[5].sra(1));
        let a7 = d[3].add(d[5]).add(d[1]).add(d[1].sra(1));
        let b1 = a1.add(a7.sra(2));
        let b7 = a7.sub(a1.sra(2));
        let b3 = a3.add(a5.sra(2));
        let b5 = a3.sra(2).sub(a5);
        y[0] = b0.add(b7);
        y[1] = b2.add(b5);
        y[2] = b4.add(b3);
        y[3] = b6.add(b1);
        y[4] = b6.sub(b1);
        y[5] = b4.sub(b3);
        y[6] = b2.sub(b5);
        y[7] = b0.sub(b7);
    }
}

const NO_ROUNDING: Pass = Pass {
    shift: 0,
    clamp: false,
};
/// The final `(x + 32) >> 6` of the H.264 inverse transforms (and the
/// forward 8x8's `1/64` scale).
const ROUND_6: Pass = Pass {
    shift: 6,
    clamp: false,
};

/// H.264 forward 4x4 of every block of a region, blocks in raster order.
/// The coefficients are stored in 16 bits: for `|r| <= 255` (module docs)
/// the largest is `6 · 6 · 255 = 9180` (row L1 norms 4 and 6), so the
/// store's saturation never acts.
///
/// # Safety
///
/// `V`'s ISA must be available (module docs); `V::LANES <= 4`.
#[inline(always)]
pub(crate) unsafe fn h264_forward_4x4<V: I32Lanes>(
    residual: &[i16],
    stride: usize,
    blocks_wide: usize,
    out: &mut [[i16; 16]],
) {
    for (b, block) in out.iter_mut().enumerate() {
        let origin = (b / blocks_wide) * 4 * stride + (b % blocks_wide) * 4;
        // SAFETY: forwarded contract.
        unsafe {
            rows_then_columns::<V, i16, H264Fdct4, H264Fdct4, _, 4>(
                &residual[origin..],
                stride,
                NO_ROUNDING,
                NO_ROUNDING,
                block,
            );
        }
    }
}

/// A 4x4 transform `T` (rows, then columns, then `last`) of every block.
///
/// # Safety
///
/// `V`'s ISA must be available (module docs); `V::LANES <= 4`.
#[inline(always)]
pub(crate) unsafe fn h264_blocks_4x4<V: I32Lanes, T: Line<V>>(
    input: &[[i32; 16]],
    last: Pass,
    out: &mut [[i32; 16]],
) {
    for (block, result) in input.iter().zip(out.iter_mut()) {
        // SAFETY: forwarded contract.
        unsafe { rows_then_columns::<V, i32, T, T, _, 4>(block, 4, NO_ROUNDING, last, result) };
    }
}

/// H.264 inverse 4x4 of every block.
///
/// # Safety
///
/// As [`h264_blocks_4x4`].
#[inline(always)]
pub(crate) unsafe fn h264_inverse_4x4<V: I32Lanes>(input: &[[i32; 16]], out: &mut [[i32; 16]]) {
    // SAFETY: forwarded contract.
    unsafe { h264_blocks_4x4::<V, H264Idct4>(input, ROUND_6, out) }
}

/// H.264 4x4 Hadamard of every block.
///
/// # Safety
///
/// As [`h264_blocks_4x4`].
#[inline(always)]
pub(crate) unsafe fn h264_hadamard_4x4<V: I32Lanes>(input: &[[i32; 16]], out: &mut [[i32; 16]]) {
    // SAFETY: forwarded contract.
    unsafe { h264_blocks_4x4::<V, H264Hadamard4>(input, NO_ROUNDING, out) }
}

/// H.264 forward 8x8: `(F · X · Fᵀ + 32) >> 6`, stored in 16 bits. The
/// largest output is the DC of a flat ±255 block, `64 · 64 · 255 / 64 =
/// 16320` (the row L1 norms are at most 64), so the store's saturation
/// never acts.
///
/// # Safety
///
/// `V`'s ISA must be available (module docs); `V::LANES <= 8`.
#[inline(always)]
pub(crate) unsafe fn h264_forward_8x8<V: I32Lanes>(
    residual: &[i16],
    stride: usize,
    out: &mut [i16; 64],
) {
    // SAFETY: forwarded contract.
    unsafe {
        rows_then_columns::<V, i16, H264Fdct8, H264Fdct8, _, 8>(
            residual,
            stride,
            NO_ROUNDING,
            ROUND_6,
            out,
        );
    }
}

/// H.264 inverse 8x8 (§8.5.13.2).
///
/// # Safety
///
/// As [`h264_forward_8x8`].
#[inline(always)]
pub(crate) unsafe fn h264_inverse_8x8<V: I32Lanes>(coeffs: &[i32; 64], out: &mut [i32; 64]) {
    // SAFETY: forwarded contract.
    unsafe {
        rows_then_columns::<V, i32, H264Idct8, H264Idct8, _, 8>(
            coeffs,
            8,
            NO_ROUNDING,
            ROUND_6,
            out,
        );
    }
}

/// H.264 scaling: `l · ls[i % ls.len()]`, then `<< shift` (`shift >= 0`)
/// or a rounding shift right by `-shift`, computed in 32 bits and stored
/// saturated into 16 bits. The saturation is our decoder's clamp of the
/// scaled values (§8.5.12.1: a conforming stream keeps them within 16 bits),
/// so the encoder's reconstruction stays our decoder's; it never acts on
/// the levels of 8-bit residuals (`scaled_ac_fits_i16` in the tests).
/// Vectors run from level 0, two at a time (one 128-bit load and one
/// narrowing 128-bit store of eight levels on NEON and SIMD128).
///
/// # Safety
///
/// `V`'s ISA must be available (module docs).
#[inline(always)]
pub(crate) unsafe fn h264_dequantize<V: I32Lanes>(
    levels: &[i16],
    ls: &[i32],
    shift: i32,
    out: &mut [i16],
) {
    let step = 2 * V::LANES;
    let period = ls.len();
    let done = if period.is_multiple_of(step) {
        levels.len() / step * step
    } else {
        0
    };
    let scale = |l: V, ls: V| scale_h264_lanes(l, ls, shift);
    // The wide AVX2 tables benefit from eliminating per-vector division.
    if V::LANES == 8 {
        let blocks = levels[..done].chunks_exact(step);
        let output = out[..done].chunks_exact_mut(step);
        if period == step && done != 0 {
            let (ls_low, ls_high) = i32::load_pair::<V>(ls);
            for (levels, out) in blocks.zip(output) {
                let (low, high) = V::load_i16_pair(levels);
                V::store_sat16_pair(scale(low, ls_low), scale(high, ls_high), out);
            }
        } else {
            let factors = ls.chunks_exact(step).cycle();
            for ((levels, ls), out) in blocks.zip(factors).zip(output) {
                let (low, high) = V::load_i16_pair(levels);
                let (ls_low, ls_high) = i32::load_pair::<V>(ls);
                V::store_sat16_pair(scale(low, ls_low), scale(high, ls_high), out);
            }
        }
    } else {
        for i in (0..done).step_by(step) {
            let (low, high) = V::load_i16_pair(&levels[i..]);
            let (ls_low, ls_high) = i32::load_pair::<V>(&ls[i % period..]);
            V::store_sat16_pair(scale(low, ls_low), scale(high, ls_high), &mut out[i..]);
        }
    }
    for i in done..levels.len() {
        out[i] = i16::saturate(scale_level(i32::from(levels[i]), ls[i % period], shift));
    }
}

/// Add `value` to every sample of the `n` x `n` block of `dst` (rows
/// `stride` apart), clamped to 8 bits: the inverse of a block whose only
/// non-zero coefficient is its DC, which every H.264 inverse transform
/// spreads evenly (`(d + 32) >> 6` at every position, §8.5.12.2 and
/// §8.5.13.2 with all other inputs zero).
#[inline(always)]
pub(super) fn add_constant<V: I32Lanes>(value: i32, n: usize, dst: &mut [u8], stride: usize) {
    V::add_constant_u8(value, n, dst, stride);
}

/// Add the `n` x `n` residual `block` (raster) to the block of `dst`,
/// clamped to 8 bits.
#[inline(always)]
fn add_block<V: I32Lanes>(block: &[i32], n: usize, dst: &mut [u8], stride: usize) {
    for r in 0..n {
        for c in (0..n).step_by(V::LANES) {
            V::load(&block[r * n + c..]).add_to_u8(&mut dst[r * stride + c..]);
        }
    }
}

/// Inverse and add one already-scaled H.264 4x4 block containing AC.
type H264AddAc4Fn = unsafe fn(&[i16; 16], &mut [u8], usize);
type H264AddAcPairFn = unsafe fn([&[i16; 16]; 2], &mut [u8], usize);

/// The register inverse and optional two-block kernel for already-scaled AC.
#[derive(Clone, Copy)]
pub(crate) struct H264AddAc4 {
    pub single: H264AddAc4Fn,
    pub pair: Option<H264AddAcPairFn>,
}

impl H264AddAc4 {
    pub(crate) const fn single(kernel: H264AddAc4Fn) -> Self {
        Self {
            single: kernel,
            pair: None,
        }
    }
}

#[inline(always)]
fn has_ac(block: &[i16; 16]) -> bool {
    block[1..].iter().fold(0, |any, &c| any | c) != 0
}

#[inline(always)]
unsafe fn h264_scaled_ac<V: I32Lanes>(
    block: &[i16; 16],
    scale: (&[i32; 16], i32),
    dc: Option<i16>,
) -> [i16; 16] {
    let mut scaled = [0; 16];
    // SAFETY: forwarded ISA contract.
    unsafe { h264_dequantize::<V>(block, scale.0, scale.1, &mut scaled) };
    if let Some(d) = dc {
        scaled[0] = d;
    }
    scaled
}

/// H.264 residual reconstruction of 4x4 blocks in place: each block of
/// `levels` (raster order, `blocks_wide` per row of blocks) is scaled
/// (§8.5.12.1 as [`h264_dequantize`] with `ls` and `shift`), its position 0
/// replaced by `dc[b]` (the separately scaled DC of §8.5.10 / §8.5.11)
/// when `dc` is not empty, inverse transformed (§8.5.12.2) and added to its
/// 4x4 block of `dst`, which holds the prediction. A block with no
/// non-zero input leaves its samples as they are; one with only a DC adds
/// the DC's constant inverse, without a transform.
///
/// # Safety
///
/// `V` and `S`'s ISA must be available (module docs); `V::LANES <= 4`.
#[inline(always)]
pub(crate) unsafe fn h264_add_inverse_4x4<V: I32Lanes, S: I32Lanes>(
    levels: &[[i16; 16]],
    dc: &[i16],
    scale: (&[i32; 16], i32),
    blocks_wide: usize,
    dst: &mut [u8],
    stride: usize,
    add_ac: H264AddAc4,
) {
    let mut blocks = levels.iter().enumerate();
    while let Some((b, block)) = blocks.next() {
        let col = b % blocks_wide;
        let origin = (b / blocks_wide) * 4 * stride + col * 4;
        let dst = &mut dst[origin..];
        let dc_level = dc.get(b).copied();
        if !has_ac(block) {
            let d = dc_level.unwrap_or_else(|| {
                i16::saturate(scale_level(i32::from(block[0]), scale.0[0], scale.1))
            });
            if d != 0 {
                add_constant::<V>(
                    I32Lanes::round_shift(i32::from(d), ROUND_6.shift),
                    4,
                    dst,
                    stride,
                );
            }
            continue;
        }
        // SAFETY: forwarded ISA and destination contract.
        unsafe {
            let scaled = h264_scaled_ac::<S>(block, scale, dc_level);
            if let Some(pair) = add_ac.pair
                && col + 1 < blocks_wide
                && has_ac(&levels[b + 1])
            {
                let right = h264_scaled_ac::<S>(&levels[b + 1], scale, dc.get(b + 1).copied());
                blocks.next();
                pair([&scaled, &right], dst, stride);
                continue;
            }
            (add_ac.single)(&scaled, dst, stride);
        }
    }
}

/// H.264 reconstruction of 4x4 blocks whose coefficients are already
/// scaled (a decoder's, scaled with any scaling matrix while parsing): as
/// [`h264_add_inverse_4x4`] with unit scale factors and no separate DCs,
/// without the scaling pass.
///
/// # Safety
///
/// As [`h264_add_inverse_4x4`].
#[inline(always)]
pub(crate) unsafe fn h264_add_scaled_4x4<V: I32Lanes>(
    coeffs: &[[i16; 16]],
    blocks_wide: usize,
    dst: &mut [u8],
    stride: usize,
    add_ac: H264AddAc4,
) {
    let mut blocks = coeffs.iter().enumerate();
    while let Some((b, block)) = blocks.next() {
        let col = b % blocks_wide;
        let origin = (b / blocks_wide) * 4 * stride + col * 4;
        let dst = &mut dst[origin..];
        if !has_ac(block) {
            if block[0] != 0 {
                add_constant::<V>(
                    I32Lanes::round_shift(i32::from(block[0]), ROUND_6.shift),
                    4,
                    dst,
                    stride,
                );
            }
            continue;
        }
        // SAFETY: forwarded ISA and destination contract.
        unsafe {
            if let Some(pair) = add_ac.pair
                && col + 1 < blocks_wide
                && has_ac(&coeffs[b + 1])
            {
                blocks.next();
                pair([block, &coeffs[b + 1]], dst, stride);
            } else {
                (add_ac.single)(block, dst, stride);
            }
        }
    }
}

/// H.264 reconstruction of the 16 luma 4x4 blocks of a macroblock
/// (raster order, already scaled) whose coded and AC blocks the caller
/// knows: block `b` is skipped unless bit `b` of `coded` is set, gets its
/// DC's constant inverse unless bit `b` of `ac` is set too, else the full
/// inverse transform. As [`h264_add_scaled_4x4`] with four blocks per row,
/// without scanning the coefficients for zeros: a decoder knows which
/// blocks it parsed (openh264's reconstruction is driven by its non-zero
/// counts the same way).
///
/// # Safety
///
/// As [`h264_add_inverse_4x4`] for a 16x16 region of `dst`.
#[inline(always)]
pub(crate) unsafe fn h264_add_scaled_mb<V: I32Lanes>(
    coeffs: &[[i16; 16]; 16],
    (coded, ac): (u16, u16),
    dst: &mut [u8],
    stride: usize,
    add_ac: H264AddAc4,
) {
    let mut remaining = coded;
    while remaining != 0 {
        let b = remaining.trailing_zeros() as usize;
        remaining &= remaining - 1;
        let origin = (b / 4) * 4 * stride + (b % 4) * 4;
        let dst = &mut dst[origin..];
        if (ac >> b) & 1 == 0 {
            add_constant::<V>(
                I32Lanes::round_shift(i32::from(coeffs[b][0]), ROUND_6.shift),
                4,
                dst,
                stride,
            );
        } else {
            // SAFETY: both blocks of a pair lie on this destination row.
            unsafe {
                if let Some(pair) = add_ac.pair
                    && b % 4 != 3
                    && (remaining & ac) & (2 << b) != 0
                {
                    remaining &= !(2 << b);
                    pair([&coeffs[b], &coeffs[b + 1]], dst, stride);
                } else {
                    (add_ac.single)(&coeffs[b], dst, stride);
                }
            }
        }
    }
}

/// Inverse transform the scaled 4x4 block (§8.5.12.2) and add it to `dst`.
///
/// # Safety
///
/// As [`h264_add_inverse_4x4`].
#[inline(always)]
pub(crate) unsafe fn add_inverse_4x4<V: I32Lanes>(
    scaled: &[i16; 16],
    dst: &mut [u8],
    stride: usize,
) {
    let mut residual = [0i32; 16];
    // SAFETY: forwarded contract.
    unsafe {
        rows_then_columns::<V, i16, H264Idct4, H264Idct4, _, 4>(
            scaled,
            4,
            NO_ROUNDING,
            ROUND_6,
            &mut residual,
        );
    }
    add_block::<V>(&residual, 4, dst, stride);
}

/// A vector of H.264 levels, scaled with one factor per lane before saturation.
#[inline(always)]
pub(super) fn scale_h264_lanes<V: I32Lanes>(levels: V, factors: V, shift: i32) -> V {
    let scaled = levels.mul(factors);
    if shift >= 0 {
        scaled.shl(shift.unsigned_abs())
    } else {
        scaled.round_shift(shift.unsigned_abs())
    }
}

/// One level of [`h264_dequantize`], before its saturation.
#[inline(always)]
pub(crate) fn scale_level(level: i32, ls: i32, shift: i32) -> i32 {
    let d = level.wrapping_mul(ls);
    if shift >= 0 {
        d << shift
    } else {
        I32Lanes::round_shift(d, shift.unsigned_abs())
    }
}

/// H.264 4:2:0 chroma residual of one component, transformed and
/// quantised: the four 4x4 forward transforms of the 8x8 `residual` (at
/// `stride`, blocks in raster order), the 2x2 Hadamard of their DCs (eq.
/// 8-328, which serves the forward transform too) quantised with one more
/// bit (as `quantize_dc`), and the AC levels in `ac` with each block's
/// position 0 zero (its DC is coded in `ChromaDCLevel`). Returns the DC
/// levels and the number of non-zero AC levels.
///
/// # Safety
///
/// `V4`'s and `V`'s ISAs must be available (module docs); `V4::LANES <= 4`.
/// `residual` covers 8 rows of 8 at `stride`.
#[inline(always)]
pub(crate) unsafe fn h264_forward_quantize_chroma<V4: I32Lanes, V: I32Lanes>(
    residual: &[i16],
    stride: usize,
    q: &H264Quantizer,
    ac: &mut [[i16; 4 * 4]; 4],
) -> ([i16; 4], u32) {
    // SAFETY: forwarded contract.
    unsafe { h264_forward_4x4::<V4>(residual, stride, 2, ac) };
    // SAFETY: forwarded contract.
    unsafe { h264_quantize_chroma::<V>(q, ac) }
}

/// Quantise the four raster-order 4x4 blocks of an already transformed
/// 8x8 chroma residual, with their DC terms coded separately.
///
/// # Safety
/// V's ISA is enabled. The transform coefficients are from 8-bit pixels.
#[inline(always)]
pub(crate) unsafe fn h264_quantize_chroma<V: I32Lanes>(
    q: &H264Quantizer,
    ac: &mut [[i16; 16]; 4],
) -> ([i16; 4], u32) {
    // Each block's DC is at most 16 · 255 = 4080, so their 2x2 Hadamard
    // is at most 16320 and the DC levels fit 16 bits.
    let c: [i16; 4] = core::array::from_fn(|b| ac[b][0]);
    let mut dc = [
        c[0] + c[1] + c[2] + c[3],
        c[0] - c[1] + c[2] - c[3],
        c[0] + c[1] - c[2] - c[3],
        c[0] - c[1] - c[2] + c[3],
    ];
    let (dc_qbits, dc_offset) = q.forward_terms(1);
    let mf = &QUANT_MF_4X4_POS[q.rem];
    // SAFETY: the scalar lane type needs no ISA.
    unsafe { quantize::<i32, i16>(&mut dc, &mf[..1], dc_offset, dc_qbits, H264_MAX_LEVEL) };
    for block in ac.iter_mut() {
        block[0] = 0;
    }
    let (qbits, offset) = q.forward_terms(0);
    // SAFETY: forwarded contract.
    let nonzero =
        unsafe { quantize::<V, i16>(ac.as_flattened_mut(), mf, offset, qbits, H264_MAX_LEVEL) };
    (dc, nonzero)
}

/// An ISA's H.264 8x8 forward transform, as a type so that drivers inline
/// it ([`h264_forward_quantize_mb`]).
pub(crate) trait H264Forward8x8 {
    /// The transform, as [`super::H264Forward8Fn`].
    ///
    /// # Safety
    ///
    /// As [`h264_forward_8x8`], with the implementation's ISA available.
    unsafe fn forward(residual: &[i16], stride: usize, out: &mut [i16; 64]);
}

/// [`h264_forward_8x8`] on `V` lanes.
pub(crate) struct LanesForward8x8<V>(PhantomData<V>);

impl<V: I32Lanes> H264Forward8x8 for LanesForward8x8<V> {
    #[inline(always)]
    unsafe fn forward(residual: &[i16], stride: usize, out: &mut [i16; 64]) {
        // SAFETY: forwarded contract.
        unsafe { h264_forward_8x8::<V>(residual, stride, out) }
    }
}

/// Four inter 8x8 blocks, retaining the caller's proven-zero shortcuts.
/// Resolve the ISA and quantisation terms once per macroblock.
///
/// # Safety
///
/// The ISAs of `Q` and `F` must be available. `residual` covers a 16x16
/// block at `stride`.
#[inline(always)]
pub(crate) unsafe fn h264_forward_quantize_mb<F: H264Forward8x8, Q: I32Lanes>(
    residual: &[i16],
    stride: usize,
    zero_mask: u8,
    q: &H264Quantizer,
    out: &mut [[i16; 64]; 4],
) -> [u32; 4] {
    let (qbits, offset) = q.forward_terms(1);
    let mf = q.quant_mf_8x8();
    let mut counts = [0; 4];
    for (i, block) in out.iter_mut().enumerate() {
        if zero_mask & (1 << i) != 0 {
            block.fill(0);
            continue;
        }
        let start = (i / 2) * 8 * stride + (i % 2) * 8;
        // SAFETY: the caller covers all four quadrants and both ISAs.
        unsafe {
            F::forward(&residual[start..], stride, block);
            counts[i] = quantize::<Q, i16>(block, mf, offset, qbits, H264_MAX_LEVEL);
        }
    }
    counts
}

// ------------------------------------------------------------ quantiser

/// Quantise raw 16-bit HEVC coefficients into a separate level buffer
/// (levels stored as `O`: HEVC's `i16`, VVC's `i32`), preserving the
/// originals needed by sign-data hiding without a preliminary copy. Two
/// vectors per step from coefficient 0, as [`quantize`] (one 128-bit load
/// of eight `i16`, matching the forward column pass's paired stores,
/// `columns_bounded`).
///
/// # Safety
///
/// `V`'s ISA must be available (module docs).
#[inline(always)]
pub(crate) unsafe fn hevc_quantize_from<V: I32Lanes, O: Element>(
    coeffs: &[i16],
    q: &HevcQuantizer,
    out: &mut [O],
) -> u32 {
    let scale = V::splat(q.scale);
    quantize_from_factors(coeffs, q, out, core::iter::repeat((scale, scale)), |_| {
        q.scale
    })
}

/// Quantise one HEVC block with one multiplier per input coefficient.
///
/// The caller validated that the input, factors and output have the same
/// length. The scalar tail covers a factor span shorter than one vector pair.
///
/// # Safety
/// The ISA required by `V` must be available.
#[inline(always)]
pub(crate) unsafe fn hevc_quantize_scaled_from<V: I32Lanes>(
    coeffs: &[i16],
    q: &HevcQuantizer,
    factors: &[i32],
    out: &mut [i16],
) -> u32 {
    quantize_from_factors(
        coeffs,
        q,
        out,
        factors.chunks_exact(2 * V::LANES).map(i32::load_pair::<V>),
        |i| factors[i],
    )
}

#[inline(always)]
fn quantize_from_factors<V: I32Lanes, O: Element>(
    coeffs: &[i16],
    q: &HevcQuantizer,
    out: &mut [O],
    factors: impl Iterator<Item = (V, V)>,
    scalar_factor: impl Fn(usize) -> i32,
) -> u32 {
    let offset = V::splat(q.offset);
    // HEVC and VVC forward quantizers shift at least 15 bits. The
    // multipliers, including scaling-list entries, are at most 26214
    // and the offset is smaller than a step. Even |i16::MIN| stays
    // below the signed 16-bit level limit.
    let level = |raw: V, scale: V| {
        raw.abs()
            .mul(scale)
            .add(offset)
            .shr_logical(q.qbits)
            .with_sign_of(raw)
    };
    let mut zeros = V::splat(0);
    let step = 2 * V::LANES;
    let done = coeffs.len() / step * step;
    for ((input, output), (low_factor, high_factor)) in coeffs[..done]
        .chunks_exact(step)
        .zip(out[..done].chunks_exact_mut(step))
        .zip(factors)
    {
        let (low, high) = i16::load_pair::<V>(input);
        let (low, high) = (level(low, low_factor), level(high, high_factor));
        O::store_pair(low, high, output);
        zeros = count_zero_lanes(count_zero_lanes(zeros, low), high);
    }
    let mut nonzero = vector_nonzero(done, zeros);
    for i in done..coeffs.len() {
        let raw = i32::from(coeffs[i]);
        let magnitude = I32Lanes::shr_logical(
            raw.wrapping_abs()
                .wrapping_mul(scalar_factor(i))
                .wrapping_add(q.offset),
            q.qbits,
        );
        let level = I32Lanes::with_sign_of(magnitude, raw);
        out[i] = O::saturate(level);
        nonzero += u32::from(level != 0);
    }
    nonzero
}

/// Quantize a luma macroblock once, preserving the original coefficients for
/// trellis and rate trimming. The caller's subsequent level scan counts them.
///
/// # Safety
/// The ISA required by `V` must be available.
#[inline(always)]
pub(crate) unsafe fn h264_quantize_luma_from<V: I32Lanes>(
    input: &[[i16; 16]; 16],
    out: &mut [[i16; 16]; 16],
    q: &H264Quantizer,
) {
    let (qbits, offset) = q.forward_terms(0);
    let offset = V::splat(offset);
    let factors = &QUANT_MF_4X4_POS[q.rem];
    let step = 2 * V::LANES;
    // qbits is at least 15 and all multipliers are below i16::MAX.
    // Even a coefficient of -32768 and half a step round to a signed word.
    let level = |v: V, factor: V| {
        v.abs()
            .mul(factor)
            .add(offset)
            .shr_logical(qbits)
            .with_sign_of(v)
    };
    for (block, levels) in input.iter().zip(out) {
        for ((src, dst), scales) in block
            .chunks_exact(step)
            .zip(levels.chunks_exact_mut(step))
            .zip(factors.chunks_exact(step))
        {
            let (lo, hi) = i16::load_pair::<V>(src);
            let (mlo, mhi) = i32::load_pair::<V>(scales);
            i16::store_pair(level(lo, mlo), level(hi, mhi), dst);
        }
    }
}

/// Maximum lanes used by these quantisers (AVX2 `I32x8`). The AVX-512
/// table retains these AVX2 entries; its wider transform lanes are separate.
const MAX_I32_LANES: usize = 8;

/// `zeros` plus one in each lane where `level` is zero. The quantisers count
/// zero levels per lane and reduce once per call: a horizontal count per
/// vector (NEON `addv` and a transfer to a general register) serialised the
/// loop on its running total.
#[inline(always)]
fn count_zero_lanes<V: I32Lanes>(zeros: V, level: V) -> V {
    zeros.sub(level.eq(V::splat(0)))
}

/// Nonzero levels among the first `done` (a whole number of vectors), from
/// the per-lane zero counts of [`count_zero_lanes`].
#[inline(always)]
fn vector_nonzero<V: I32Lanes>(done: usize, zeros: V) -> u32 {
    let mut lanes = [0i32; MAX_I32_LANES];
    zeros.store(&mut lanes);
    let zero_total: i32 = lanes[..V::LANES].iter().sum();
    done as u32 - zero_total as u32
}

/// Largest H.264 level magnitude the quantisers emit: the 16-bit storage's
/// limit. It never binds for 8-bit residuals: the largest coefficient
/// (16320 for 8x8 and the halved Intra16x16 DC Hadamard, 32640) times the
/// largest multiplier over `2^qbits` stays below 8192 at qP 0.
pub(crate) const H264_MAX_LEVEL: i32 = i16::MAX as i32;

/// Dead-zone quantisation shared by HEVC and H.264 in place
/// (`ScaleQuantizeFn`): each coefficient's level computed in 32 bits, `S`
/// only being the storage (16-bit for both). Two vectors per step, from coefficient
/// 0 (one 128-bit load and one narrowing 128-bit store of eight `i16` on
/// NEON and SIMD128, matching the forward transforms' aligned stores).
///
/// # Safety
///
/// `V`'s ISA must be available (module docs).
#[inline(always)]
pub(crate) unsafe fn quantize<V: I32Lanes, S: Element>(
    coeffs: &mut [S],
    mf: &[i32],
    offset: i32,
    qbits: u32,
    max_level: i32,
) -> u32 {
    let step = 2 * V::LANES;
    let period = mf.len();
    let done = if period.is_multiple_of(step) {
        coeffs.len() / step * step
    } else {
        0
    };
    let offset_v = V::splat(offset);
    let max_v = V::splat(max_level);
    let mut zeros = V::splat(0);
    let level = |v: V, m: V| {
        v.abs()
            .mul(m)
            .add(offset_v)
            .shr_logical(qbits)
            .min(max_v)
            .with_sign_of(v)
    };
    // One period of coefficients at a time, zipped with the factors in
    // whole vectors: no per-vector index arithmetic or bounds checks (the
    // indexed form cost ~37 instructions per 8 coefficients).
    for block in coeffs[..done].chunks_exact_mut(period) {
        for (c, m) in block.chunks_exact_mut(step).zip(mf.chunks_exact(step)) {
            let (low, high) = S::load_pair::<V>(c);
            let (m_low, m_high) = i32::load_pair::<V>(m);
            let (low, high) = (level(low, m_low), level(high, m_high));
            S::store_pair(low, high, c);
            zeros = count_zero_lanes(count_zero_lanes(zeros, low), high);
        }
    }
    let mut nonzero = vector_nonzero(done, zeros);
    for i in done..coeffs.len() {
        let c = coeffs[i].widen();
        let magnitude = I32Lanes::shr_logical(
            c.wrapping_abs()
                .wrapping_mul(mf[i % period])
                .wrapping_add(offset),
            qbits,
        );
        let level = I32Lanes::with_sign_of(Ord::min(magnitude, max_level), c);
        coeffs[i] = S::saturate(level);
        nonzero += u32::from(level != 0);
    }
    nonzero
}

/// Bit `i` set where `levels[i]` is non-zero (at most 64 levels): the
/// scalar reference of `CodecTxfmFns::nonzero_mask`.
pub(crate) fn nonzero_mask(levels: &[i16]) -> u64 {
    levels
        .iter()
        .enumerate()
        .fold(0, |mask, (i, &level)| mask | (u64::from(level != 0) << i))
}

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
