//! Lane-parallel quantisation of HEVC and H.264 coefficients: the shared
//! factor quantiser with its zero-lane counts and nonzero masks, and the
//! codecs' entry points.

use super::super::{H264Quantizer, HevcQuantizer, QUANT_MF_4X4_POS};
use super::Element;
use crate::simd::I32Lanes;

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
