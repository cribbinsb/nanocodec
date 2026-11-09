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
//! - A decided chunk ([`Av2ChunkRamps`]) of a horizontal edge has all its
//!   segments' lines as consecutive bytes of each row: one pass per moved
//!   row applies every line of every segment, with per-line factors
//!   `max(width − i, 0)` (zero for segments without a ramp). Vertical edges
//!   apply the segments one by one.
//!
//! The functions are `unsafe` only because `V`'s instructions need its ISA
//! (see the `simd` module docs).

#![allow(clippy::inline_always)]

use super::av2::{
    AV2_DECIDE_SEGMENTS, AV2_MAX_RAMP, AV2_RAMP_SHIFT, Av2ChunkRamps, Av2Ramps, ramp_line,
};
use crate::deblock::av2::AV2_EDGE_LINES;
use crate::simd::I32Lanes;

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

/// Ramps of a decided chunk of a horizontal edge (`along == 1`), `V::LANES`
/// lines per step.
///
/// # Safety
///
/// `V`'s ISA must be available; every moved row holds the chunk's lines.
#[inline(always)]
pub(crate) unsafe fn chunk_horizontal<V: I32Lanes>(plane: &mut [u8], ramps: &Av2ChunkRamps) {
    debug_assert!(ramps.along == 1 && CHUNK_LINES.is_multiple_of(V::LANES));
    // Per line of the chunk: its segment's widths and its scaled steps.
    let segment = |line: usize| line / AV2_EDGE_LINES;
    let widths_neg: [i32; CHUNK_LINES] =
        core::array::from_fn(|l| ramps.widths[segment(l)].0 as i32);
    let widths_pos: [i32; CHUNK_LINES] =
        core::array::from_fn(|l| ramps.widths[segment(l)].1 as i32);
    let scaled_neg: [i32; CHUNK_LINES] =
        core::array::from_fn(|l| ramps.scaled[segment(l)][l % AV2_EDGE_LINES].0);
    let scaled_pos: [i32; CHUNK_LINES] =
        core::array::from_fn(|l| ramps.scaled[segment(l)][l % AV2_EDGE_LINES].1);
    let max_neg = ramps.widths.iter().map(|w| w.0).max().unwrap_or(0);
    let max_pos = ramps.widths.iter().map(|w| w.1).max().unwrap_or(0);
    let zero = V::splat(0);
    for i in 0..max_neg {
        let row = ramps.q0 - (i + 1) * ramps.across;
        for first in (0..CHUNK_LINES).step_by(V::LANES) {
            let factor = V::load(&widths_neg[first..])
                .sub(V::splat(i as i32))
                .max(zero);
            let offset = V::load(&scaled_neg[first..])
                .mul(factor)
                .round_shift(AV2_RAMP_SHIFT);
            offset.add_to_u8(&mut plane[row + first..]);
        }
    }
    for i in 0..max_pos {
        let row = ramps.q0 + i * ramps.across;
        for first in (0..CHUNK_LINES).step_by(V::LANES) {
            let factor = V::load(&widths_pos[first..])
                .sub(V::splat(i as i32))
                .max(zero);
            let offset = V::load(&scaled_pos[first..])
                .mul(factor)
                .round_shift(AV2_RAMP_SHIFT);
            zero.sub(offset).add_to_u8(&mut plane[row + first..]);
        }
    }
}

/// Ramps of a decided chunk of a vertical edge (`across == 1`): each
/// segment through [`vertical`].
///
/// # Safety
///
/// As [`vertical`].
#[inline(always)]
pub(crate) unsafe fn chunk_vertical<V: I32Lanes>(plane: &mut [u8], ramps: &Av2ChunkRamps) {
    for s in 0..AV2_DECIDE_SEGMENTS {
        if let Some(segment) = ramps.segment(s) {
            // SAFETY: forwarded contract.
            unsafe { vertical::<V>(plane, &segment) };
        }
    }
}
