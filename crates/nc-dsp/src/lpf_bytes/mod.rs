//! Packed-byte lanes for loop filters (VP9 `vp9_loop_filter`, AV1
//! `deblock::av1_packed`): one byte vector per edge position holds eight
//! independent lines, with libvpx/libaom's byte masks and narrow filter
//! (BSD-3-Clause / BSD-2-Clause; attribution in `THIRD_PARTY.md`) and a
//! widening to 16-bit words for the smoothing filters. Vertical edges
//! transpose 8x8 byte tiles in registers.
#![allow(clippy::inline_always)]
#[cfg(target_arch = "x86_64")]
pub(crate) mod avx2;
#[cfg(target_arch = "aarch64")]
pub(crate) mod neon;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
pub(crate) mod simd128;

/// Lines per vector.
pub(crate) const LANES: usize = 8;
/// Taps per side of the 4/8-tap filters (p3..q3).
pub(crate) const INNER: usize = 4;
/// Offset between unsigned samples and the narrow filter's signed bytes.
const SIGN: u8 = 128;

/// Eight 16-bit lanes (widened bytes).
pub(crate) trait Words: Copy {
    fn splat(v: i16) -> Self;
    fn add(self, b: Self) -> Self;
    fn sub(self, b: Self) -> Self;
    fn shr<const N: i32>(self) -> Self;
}

/// Eight byte lanes, one per edge line.
pub(crate) trait Bytes: Copy {
    type W: Words;
    fn splat(v: u8) -> Self;
    unsafe fn load(p: *const u8) -> Self;
    unsafe fn store(self, p: *mut u8);
    fn max(self, b: Self) -> Self;
    fn sub_sat(self, b: Self) -> Self;
    fn add_sat(self, b: Self) -> Self;
    fn signed_add(self, b: Self) -> Self;
    fn signed_sub(self, b: Self) -> Self;
    fn and(self, b: Self) -> Self;
    fn xor(self, b: Self) -> Self;
    fn eq(self, b: Self) -> Self;
    fn shr<const N: i32>(self) -> Self;
    fn signed_shr<const N: i32>(self) -> Self;
    fn zip_lo(self, b: Self) -> Self;
    fn zip_hi(self, b: Self) -> Self;
    fn any(self) -> bool;
    fn widen(self) -> Self::W;
    fn narrow(v: Self::W) -> Self;
    /// The 8x8 byte transpose of `rows` (vector `i`'s byte `j` becomes
    /// vector `j`'s byte `i`; bytes beyond the eight lanes are unspecified).
    /// The default interleaves with [`Bytes::zip_lo`]/[`Bytes::zip_hi`];
    /// an ISA overrides it where wider interleaves are cheaper.
    #[inline(always)]
    fn transpose(rows: [Self; LANES]) -> [Self; LANES] {
        let mut rows = rows;
        for _ in 0..3 {
            let mut next = rows;
            for i in 0..LANES / 2 {
                next[2 * i] = rows[i].zip_lo(rows[i + LANES / 2]);
                next[2 * i + 1] = rows[i].zip_hi(rows[i + LANES / 2]);
            }
            rows = next;
        }
        rows
    }
}

#[inline(always)]
pub(crate) fn difference<B: Bytes>(a: B, b: B) -> B {
    a.sub_sat(b).max(b.sub_sat(a))
}
#[inline(always)]
pub(crate) fn select<B: Bytes>(old: B, new: B, mask: B) -> B {
    old.xor(old.xor(new).and(mask))
}
#[inline(always)]
pub(crate) fn within<B: Bytes>(v: B, limit: u8) -> B {
    v.sub_sat(B::splat(limit)).eq(B::splat(0))
}

#[inline(always)]
pub(crate) fn transpose<B: Bytes>(rows: [B; LANES]) -> [B; LANES] {
    B::transpose(rows)
}

/// Load a tile as positions (each vector holds the independent edge lines).
#[inline(always)]
pub(crate) unsafe fn load<B: Bytes>(
    data: *const u8,
    edge: usize,
    step: usize,
    along: usize,
    before: usize,
) -> [B; LANES] {
    // SAFETY: dispatch validated the complete edge footprint and eight lines.
    unsafe {
        let values = core::array::from_fn(|i| {
            if along == 1 {
                B::load(data.add(edge - before * step + i * step))
            } else {
                B::load(data.add(edge - before + i * along))
            }
        });
        if along == 1 {
            values
        } else {
            transpose(values)
        }
    }
}

#[inline(always)]
pub(crate) unsafe fn store<B: Bytes>(
    data: *mut u8,
    edge: usize,
    step: usize,
    along: usize,
    before: usize,
    values: [B; LANES],
    changed: core::ops::Range<usize>,
) {
    let rows = if along == 1 {
        values
    } else {
        transpose(values)
    };
    // SAFETY: dispatch validated every byte in this eight-line tile.
    unsafe {
        for (i, value) in rows.into_iter().enumerate() {
            if along == 1 && !changed.contains(&i) {
                continue;
            }
            let at = if along == 1 {
                edge - before * step + i * step
            } else {
                edge - before + i * along
            };
            value.store(data.add(at));
        }
    }
}

#[inline(always)]
pub(crate) fn narrow<B: Bytes>(p: &mut [B; LANES], q: &mut [B; LANES], mask: B, hev: B) {
    let sign = B::splat(SIGN);
    let (p1, p0, q0, q1) = (
        p[1].xor(sign),
        p[0].xor(sign),
        q[0].xor(sign),
        q[1].xor(sign),
    );
    let delta = q0.signed_sub(p0);
    // Three equal-sign saturated additions equal one clamp after 3*delta.
    let f = p1
        .signed_sub(q1)
        .and(hev)
        .signed_add(delta)
        .signed_add(delta)
        .signed_add(delta)
        .and(mask);
    let f1 = f.signed_add(B::splat(4)).signed_shr::<3>();
    let f2 = f.signed_add(B::splat(3)).signed_shr::<3>();
    q[0] = q0.signed_sub(f1).xor(sign);
    p[0] = p0.signed_add(f2).xor(sign);
    let outer = f1
        .signed_add(B::splat(1))
        .signed_shr::<1>()
        .and(hev.xor(B::splat(255)));
    q[1] = q1.signed_sub(outer).xor(sign);
    p[1] = p1.signed_add(outer).xor(sign);
}
