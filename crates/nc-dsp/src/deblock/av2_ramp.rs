//! AV2 deblocking ramps ([`Av2Ramps`]) generic over [`I32Lanes`]: the
//! decisions stay scalar (`deblock::av2`), the sample updates run in
//! vectors.
//!
//! - Horizontal edge: the four lines are four consecutive bytes of each
//!   row, so one 4-lane vector per moved row applies every line at once.
//! - Vertical edge: each line's moved samples are consecutive; one window
//!   of [`AV2_MAX_RAMP`] samples on each side of the edge is updated with
//!   per-position factors that are zero beyond the ramp width (a zero
//!   offset rounds to zero, so those samples are rewritten unchanged).
//!   Lines whose window would leave the plane use the scalar line.
//!
//! - A decided chunk ([`Av2ChunkRamps`]) runs on 16-bit lanes: every
//!   offset is one rounding Q15 multiply of the line's clamped step by a
//!   scaled `weight · (width − i)`, exact (`deblock::av2`). On a horizontal
//!   edge all its segments' lines are consecutive bytes of each row: one
//!   pass per moved row applies every line of every segment, with per-line
//!   factors `max(width − i, 0)` (zero for segments without a ramp). On a
//!   vertical edge each line's eight samples per side are one vector.
//!
//! The functions are `unsafe` only because `V`'s instructions need its ISA
//! (see the `simd` module docs).

#![allow(clippy::inline_always)]

use super::av2::{
    AV2_DECIDE_SEGMENTS, AV2_MAX_RAMP, AV2_RAMP_SHIFT, Av2ChunkRamps, Av2Ramps, q15_ramp_factor,
    q15_ramp_weight, ramp_line,
};
use crate::deblock::av2::AV2_EDGE_LINES;
#[cfg(doc)]
use crate::deblock::av2::AV2_Q15_RAMP_SCALE;
use crate::simd::{I16Lanes, I32Lanes};

/// Ramps of a horizontal edge (`along == 1`); `V` has one lane per line.
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn horizontal<V: I32Lanes>(plane: &mut [u8], ramps: &Av2Ramps) {
    debug_assert!(V::LANES == AV2_EDGE_LINES && ramps.along == 1);
    let (width_neg, width_pos) = ramps.widths;
    let scaled_neg = V::load(&ramps.scaled.map(|(neg, _)| neg));
    let scaled_pos = V::load(&ramps.scaled.map(|(_, pos)| pos));
    for i in 0..width_neg {
        let offset = scaled_neg
            .mul_scalar((width_neg - i) as i32)
            .round_shift(AV2_RAMP_SHIFT);
        offset.add_to_u8(&mut plane[ramps.q0 - (i + 1) * ramps.across..]);
    }
    for i in 0..width_pos {
        let offset = scaled_pos
            .mul_scalar((width_pos - i) as i32)
            .round_shift(AV2_RAMP_SHIFT);
        V::splat(0)
            .sub(offset)
            .add_to_u8(&mut plane[ramps.q0 + i * ramps.across..]);
    }
}

/// Ramps of a vertical edge (`across == 1`), `V::LANES` positions of a
/// line per step (a divisor of [`AV2_MAX_RAMP`]).
///
/// # Safety
///
/// `V`'s ISA must be available.
#[inline(always)]
pub(crate) unsafe fn vertical<V: I32Lanes>(plane: &mut [u8], ramps: &Av2Ramps) {
    debug_assert!(ramps.across == 1 && AV2_MAX_RAMP.is_multiple_of(V::LANES));
    let (width_neg, width_pos) = ramps.widths;
    // Window position k on the p side is sample p(AV2_MAX_RAMP − 1 − k); on
    // the q side, sample q(k). The factor is the ramp's `width − i`, or 0.
    let factors_neg: [i32; AV2_MAX_RAMP] =
        core::array::from_fn(|k| (width_neg + k + 1).saturating_sub(AV2_MAX_RAMP) as i32);
    let factors_pos: [i32; AV2_MAX_RAMP] =
        core::array::from_fn(|k| width_pos.saturating_sub(k) as i32);
    for (line, &(scaled_neg, scaled_pos)) in ramps.scaled.iter().enumerate() {
        let q0 = ramps.q0 + line * ramps.along;
        if q0 < AV2_MAX_RAMP || q0 + AV2_MAX_RAMP > plane.len() {
            ramp_line(
                plane,
                q0,
                ramps.across,
                ramps.widths,
                (scaled_neg, scaled_pos),
            );
            continue;
        }
        let window = &mut plane[q0 - AV2_MAX_RAMP..q0 + AV2_MAX_RAMP];
        let (neg, pos) = window.split_at_mut(AV2_MAX_RAMP);
        for k in (0..AV2_MAX_RAMP).step_by(V::LANES) {
            let offset = V::load(&factors_neg[k..])
                .mul(V::splat(scaled_neg))
                .round_shift(AV2_RAMP_SHIFT);
            offset.add_to_u8(&mut neg[k..]);
            let offset = V::load(&factors_pos[k..])
                .mul(V::splat(scaled_pos))
                .round_shift(AV2_RAMP_SHIFT);
            V::splat(0).sub(offset).add_to_u8(&mut pos[k..]);
        }
    }
}

/// Lines of a decided chunk.
const CHUNK_LINES: usize = AV2_DECIDE_SEGMENTS * AV2_EDGE_LINES;

/// Ramps of a decided chunk of a horizontal edge (`along == 1`) on 16-bit
/// lanes, `V::LANES` lines per step: per moved row, each line's offset is
/// the rounding Q15 multiply of its clamped step by `weight · max(width −
/// i, 0)` scaled ([`AV2_Q15_RAMP_SCALE`]), exact for every input.
///
/// # Safety
///
/// `V`'s ISA must be available; every moved row holds the chunk's lines.
#[inline(always)]
pub(crate) unsafe fn chunk_horizontal<V: I16Lanes>(plane: &mut [u8], ramps: &Av2ChunkRamps) {
    debug_assert!(ramps.along == 1 && CHUNK_LINES.is_multiple_of(V::LANES));
    // Per line of the chunk: its segment's widths, weights and its step.
    let segment = |line: usize| line / AV2_EDGE_LINES;
    let widths_neg: [i16; CHUNK_LINES] =
        core::array::from_fn(|l| ramps.widths[segment(l)].0 as i16);
    let widths_pos: [i16; CHUNK_LINES] =
        core::array::from_fn(|l| ramps.widths[segment(l)].1 as i16);
    let weights_neg: [i16; CHUNK_LINES] =
        core::array::from_fn(|l| q15_ramp_weight(ramps.widths[segment(l)].0));
    let weights_pos: [i16; CHUNK_LINES] =
        core::array::from_fn(|l| q15_ramp_weight(ramps.widths[segment(l)].1));
    let steps: [i16; CHUNK_LINES] =
        core::array::from_fn(|l| ramps.steps[segment(l)][l % AV2_EDGE_LINES]);
    let max_neg = ramps.widths.iter().map(|w| w.0).max().unwrap_or(0);
    let max_pos = ramps.widths.iter().map(|w| w.1).max().unwrap_or(0);
    let zero = V::splat(0);
    // The offset of row `i` (counting away from the edge) of the lines
    // `first..first + V::LANES`.
    let offset = |widths: &[i16], weights: &[i16], first: usize, i: usize| {
        let factor = V::load(&widths[first..])
            .sub(V::splat(i as i16))
            .max(zero)
            .mul(V::load(&weights[first..]));
        V::load(&steps[first..]).mul_q15_round(factor)
    };
    for i in 0..max_neg {
        let row = ramps.q0 - (i + 1) * ramps.across;
        for first in (0..CHUNK_LINES).step_by(V::LANES) {
            let pixels = &mut plane[row + first..];
            V::load_u8(pixels)
                .add(offset(&widths_neg, &weights_neg, first, i))
                .store_u8_sat(pixels);
        }
    }
    for i in 0..max_pos {
        let row = ramps.q0 + i * ramps.across;
        for first in (0..CHUNK_LINES).step_by(V::LANES) {
            let pixels = &mut plane[row + first..];
            V::load_u8(pixels)
                .sub(offset(&widths_pos, &weights_pos, first, i))
                .store_u8_sat(pixels);
        }
    }
}

/// Ramps of a decided chunk of a vertical edge (`across == 1`) on 16-bit
/// lanes: each line's [`AV2_MAX_RAMP`] samples on either side are one
/// vector, scaled by per-position Q15 factors that are zero beyond the
/// ramp (as [`chunk_horizontal`]).
///
/// # Safety
///
/// `V`'s ISA must be available; [`AV2_MAX_RAMP`] samples on each side of
/// every line lie inside the plane.
#[inline(always)]
pub(crate) unsafe fn chunk_vertical<V: I16Lanes>(plane: &mut [u8], ramps: &Av2ChunkRamps) {
    debug_assert!(ramps.across == 1 && V::LANES == AV2_MAX_RAMP);
    for (s, (&(width_neg, width_pos), steps)) in ramps.widths.iter().zip(&ramps.steps).enumerate() {
        if (width_neg, width_pos) == (0, 0) {
            continue;
        }
        // Window position k on the p side is sample p(AV2_MAX_RAMP − 1 − k);
        // on the q side, sample q(k).
        let factors_neg: [i16; AV2_MAX_RAMP] =
            core::array::from_fn(|k| q15_ramp_factor(width_neg, AV2_MAX_RAMP - 1 - k));
        let factors_pos: [i16; AV2_MAX_RAMP] =
            core::array::from_fn(|k| q15_ramp_factor(width_pos, k));
        let (factors_neg, factors_pos) = (V::load(&factors_neg), V::load(&factors_pos));
        for (line, &step) in steps.iter().enumerate() {
            let q0 = ramps.q0 + (s * AV2_EDGE_LINES + line) * ramps.along;
            let step = V::splat(step);
            let neg = &mut plane[q0 - AV2_MAX_RAMP..];
            V::load_u8(neg)
                .add(step.mul_q15_round(factors_neg))
                .store_u8_sat(neg);
            let pos = &mut plane[q0..];
            V::load_u8(pos)
                .sub(step.mul_q15_round(factors_pos))
                .store_u8_sat(pos);
        }
    }
}
