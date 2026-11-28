//! The H.264 4:2:0 chroma edge of both planes in one pass of the byte-lane
//! filter (`h264_bytes`): U's eight lines in lanes 0..8, V's in 8..16.
//!
//! Only the AVX2 and NEON tables use it. SIMD128 filters the two planes one
//! after the other instead, because `WebKit`'s optimizing WebAssembly tier
//! miscompiled this function (see `deblock::simd128::chroma_pair`), so the
//! module, and the IO below that only it needs, is not built for wasm32.

use super::{Edge, H264Bytes, LANES, PLANE_LANES, STRONG_BS, chroma_style, index};

/// Chroma lines per bS / tC0 entry.
const CHROMA_LINES_PER_ENTRY: usize = 2;

/// The IO of a chroma pair beyond [`H264Bytes`].
pub(crate) trait ChromaPairBytes: H264Bytes {
    /// Bytes `0..8` from `lo`, `8..16` from `hi`; inverse of
    /// [`H264Bytes::store_halves`].
    unsafe fn load_halves(lo: *const u8, hi: *const u8) -> Self;
    /// As [`H264Bytes::load_rows_8`] for four bytes of each row.
    unsafe fn load_rows_4(rows: [*const u8; LANES]) -> [Self; 4];
    /// Inverse of [`Self::load_rows_4`].
    unsafe fn store_rows_4(columns: [Self; 4], rows: [*mut u8; LANES]);
}

/// Multiplier copying a byte into the low 2 bytes of a word.
const REPEAT_2: u64 = 0x0101;

/// Per-lane bS and tC0 of a chroma edge in both planes: lane `i` takes
/// entry `(i % 8) / 2`.
#[allow(clippy::inline_always)]
#[inline(always)]
fn chroma_lanes<B: H264Bytes>(values: [i16; 4]) -> B {
    const _: () = assert!(CHROMA_LINES_PER_ENTRY == 2);
    let v = values.map(|x| u64::from(x as u8) * REPEAT_2);
    let half = v[0] | (v[1] << 16) | (v[2] << 32) | (v[3] << 48);
    B::from_halves(half, half)
}

/// The filterSamplesFlag mask (§8.7.2.2).
#[allow(clippy::inline_always)]
#[inline(always)]
fn filter_flag<B: H264Bytes>(e: &Edge, bs: B, [p1, p0, q0, q1]: [B; 4]) -> B {
    let (alpha, beta) = (B::splat(e.alpha as u8), B::splat(e.beta as u8));
    let zero = B::splat(0);
    zero.less(bs)
        .and(p0.abs_diff(q0).less(alpha))
        .and(p1.abs_diff(p0).less(beta))
        .and(q1.abs_diff(q0).less(beta))
}

/// Filter one H.264 4:2:0 chroma edge in both planes (8 lines each): `u`
/// and `v` share the edge's geometry (same stride) and parameters.
///
/// # Safety
///
/// The ISA of `B` is enabled; in both planes every sample p1..q1 of every
/// line lies inside the plane (for a vertical edge, p3..q3: checked by
/// [`crate::Dsp`]).
#[allow(clippy::inline_always)]
#[inline(always)]
pub(crate) unsafe fn chroma_pair<B: ChromaPairBytes>(u: &mut [u8], v: &mut [u8], e: &Edge) {
    // Every access below is to a sample p1..q1 of one of the 8 lines of
    // either plane, which the caller guarantees lie inside it.
    let (pu, pv) = (u.as_mut_ptr(), v.as_mut_ptr());
    let positions: [B; 4] = if e.along == 1 {
        let mut rows = [B::splat(0); 4];
        for (k, row) in rows.iter_mut().enumerate() {
            let at = index(e, 0, k as isize - 2);
            // SAFETY: position k − 2 of the 8 lines in both planes.
            *row = unsafe { B::load_halves(pu.add(at), pv.add(at)) };
        }
        rows
    } else {
        let rows = chroma_rows(pu, pv, e);
        // SAFETY: p1..q1 of each line of both planes (see above).
        unsafe { B::load_rows_4(rows.map(<*mut u8>::cast_const)) }
    };
    let Some([p0, q0]) = chroma_filter(e, positions) else {
        return;
    };
    if e.along == 1 {
        for (k, row) in [(-1, p0), (0, q0)] {
            let at = index(e, 0, k);
            // SAFETY: position k of the 8 lines in both planes.
            unsafe { row.store_halves(pu.add(at), pv.add(at)) };
        }
    } else {
        let rows = chroma_rows(pu, pv, e);
        // SAFETY: p1..q1 of each line of both planes (see above); p1 and q1
        // are written back unchanged.
        unsafe { B::store_rows_4([positions[0], p0, q0, positions[3]], rows) }
    }
}

/// The first sample (p1) of each line of a vertical chroma edge: U's lines
/// in lanes 0..8, V's in 8..16.
#[allow(clippy::inline_always)]
#[inline(always)]
fn chroma_rows(u: *mut u8, v: *mut u8, e: &Edge) -> [*mut u8; LANES] {
    core::array::from_fn(|lane| {
        let plane = if lane < PLANE_LANES { u } else { v };
        plane.wrapping_add(index(e, lane % PLANE_LANES, -2))
    })
}

/// The filtered p0 and q0 of chroma lines whose samples p1..q1 are
/// `positions` (§8.7.2.3, §8.7.2.4 with chromaStyleFilteringFlag), or
/// `None` when no line is filtered.
#[allow(clippy::inline_always)]
#[inline(always)]
fn chroma_filter<B: H264Bytes>(e: &Edge, [p1, p0, q0, q1]: [B; 4]) -> Option<[B; 2]> {
    let bs = chroma_lanes::<B>(e.bs.map(i16::from));
    let flag = filter_flag(e, bs, [p1, p0, q0, q1]);
    if !flag.any() {
        return None;
    }
    // Uniform strength avoids running both schedules. Keep the existing
    // activity test first, so unchanged edges still return immediately.
    let strengths = u32::from_le_bytes(e.bs);
    let strong = u32::from_le_bytes([STRONG_BS; 4]);
    if strengths == strong {
        return Some([
            flag.select(chroma_style(p1, p0, q1), p0),
            flag.select(chroma_style(q1, q0, p1), q0),
        ]);
    }

    let tc = chroma_lanes::<B>(e.tc0).add_sat(B::splat(1));
    let delta = B::normal_delta(p1, p0, q0, q1).clip_signed(tc).and(flag);
    let normal = [p0.add_signed(delta), q0.sub_signed(delta)];
    // Every valid strength is 0–4. A set bit marks a strong segment.
    if strengths & strong == 0 {
        return Some(normal);
    }
    let four = B::splat(STRONG_BS - 1).less(bs).and(flag);
    Some([
        four.select(chroma_style(p1, p0, q1), normal[0]),
        four.select(chroma_style(q1, q0, p1), normal[1]),
    ])
}
