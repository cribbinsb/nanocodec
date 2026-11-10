//! Shared p3..q3 plane access for HEVC and VVC deblocking kernels.
//! Horizontal edges load contiguous lines; vertical edges transpose eight
//! positions into lanes. Partial calls touch only their declared lines.

use crate::simd::I16x8Shuffles;

pub(crate) const LANES: usize = 8;
pub(crate) const POSITIONS: usize = 8;
const HALF_LANES: usize = LANES / 2;
pub(crate) const REACH: usize = POSITIONS / 2;

/// Geometry of independent lines crossing an edge, starting at q0.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Edge {
    pub base: usize,
    pub across: usize,
    pub along: usize,
    pub lines: usize,
}

/// Index of sample `pos` across the edge (p3 = −4 … q3 = 3) of line `line`.
#[allow(clippy::inline_always)]
#[inline(always)]
fn index(e: &Edge, line: usize, pos: isize) -> usize {
    (e.base + line * e.along)
        .checked_add_signed(pos * e.across as isize)
        .expect("deblocking sample inside the plane")
}

/// The 8x8 transpose of `rows` (three rounds of interleaving row `k` with
/// row `k + 4`).
#[allow(clippy::inline_always)]
#[inline(always)]
pub(crate) fn transpose<V: I16x8Shuffles>(rows: [V; LANES]) -> [V; LANES] {
    let mut m = rows;
    for _ in 0..3 {
        let mut next = m;
        for k in 0..LANES / 2 {
            next[2 * k] = m[k].zip_lo(m[k + 4]);
            next[2 * k + 1] = m[k].zip_hi(m[k + 4]);
        }
        m = next;
    }
    m
}

/// Positions p3..q3 of the edge's lines, one vector per position (lanes
/// past `e.lines` are unspecified).
#[allow(clippy::inline_always)]
#[inline(always)]
pub(crate) fn load<V: I16x8Shuffles>(plane: &[u8], e: &Edge) -> [V; POSITIONS] {
    let mut out = [V::splat(0); POSITIONS];
    if e.along == 1 {
        for (k, v) in out.iter_mut().enumerate() {
            let at = index(e, 0, k as isize - REACH as isize);
            *v = if e.lines == LANES {
                V::load_u8(&plane[at..])
            } else {
                let mut bytes = [0u8; LANES];
                // A four-line chroma batch can use a word load instead
                // of a runtime memcpy when its copy size is constant.
                if e.lines == HALF_LANES {
                    bytes[..HALF_LANES].copy_from_slice(&plane[at..at + HALF_LANES]);
                } else {
                    bytes[..e.lines].copy_from_slice(&plane[at..at + e.lines]);
                }
                V::load_u8(&bytes)
            };
        }
    } else {
        for (line, v) in out.iter_mut().enumerate().take(e.lines) {
            *v = V::load_u8(&plane[index(e, line, -(REACH as isize))..]);
        }
        out = transpose(out);
    }
    out
}

/// Store positions p3..q3 (clamped to 8 bits) of the edge's lines; for a
/// horizontal edge only positions `from..to` are written.
#[allow(clippy::inline_always)]
#[inline(always)]
pub(crate) fn store<V: I16x8Shuffles>(
    plane: &mut [u8],
    e: &Edge,
    values: [V; POSITIONS],
    (from, to): (usize, usize),
) {
    if e.along == 1 {
        for (k, v) in values.iter().enumerate().take(to).skip(from) {
            let at = index(e, 0, k as isize - REACH as isize);
            if e.lines == LANES {
                v.store_u8_sat(&mut plane[at..]);
            } else {
                let mut bytes = [0u8; LANES];
                v.store_u8_sat(&mut bytes);
                if e.lines == HALF_LANES {
                    plane[at..at + HALF_LANES].copy_from_slice(&bytes[..HALF_LANES]);
                } else {
                    plane[at..at + e.lines].copy_from_slice(&bytes[..e.lines]);
                }
            }
        }
    } else {
        let rows = transpose(values);
        for (line, v) in rows.iter().enumerate().take(e.lines) {
            v.store_u8_sat(&mut plane[index(e, line, -(REACH as isize))..]);
        }
    }
}
