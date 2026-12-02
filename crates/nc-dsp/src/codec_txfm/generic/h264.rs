//! The H.264 transforms generic over [`I32Lanes`]: the 4x4, Hadamard and 8x8
//! forward and inverse transforms, dequantisation, the reconstruction adds, and
//! the fused forward-quantize paths of a macroblock and its chroma.

use super::super::{H264Quantizer, QUANT_MF_4X4_POS};
use super::quantize::{H264_MAX_LEVEL, quantize};
use super::{Line, Pass, rows_then_columns};
use crate::codec_txfm::generic::Element;
use crate::simd::I32Lanes;
use core::marker::PhantomData;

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
pub(in crate::codec_txfm) unsafe fn h264_forward_luma_pixels(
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
pub(in crate::codec_txfm) fn add_constant<V: I32Lanes>(
    value: i32,
    n: usize,
    dst: &mut [u8],
    stride: usize,
) {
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
pub(in crate::codec_txfm) fn scale_h264_lanes<V: I32Lanes>(levels: V, factors: V, shift: i32) -> V {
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
    let dc = h264_quantize_chroma_dc(q, ac);
    let (qbits, offset) = q.forward_terms(0);
    let mf = &QUANT_MF_4X4_POS[q.rem];
    // SAFETY: forwarded contract.
    let nonzero =
        unsafe { quantize::<V, i16>(ac.as_flattened_mut(), mf, offset, qbits, H264_MAX_LEVEL) };
    (dc, nonzero)
}

/// The DC half of [`h264_quantize_chroma`], shared by every ISA's chroma
/// quantiser: the 2x2 Hadamard of the blocks' DC terms (§8.5.11.1),
/// quantised with one more bit of precision; the blocks' DC positions are
/// cleared, to be quantised (as zeros) with the AC.
#[inline(always)]
pub(crate) fn h264_quantize_chroma_dc(q: &H264Quantizer, ac: &mut [[i16; 16]; 4]) -> [i16; 4] {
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
    dc
}

/// An ISA's H.264 8x8 forward transform, as a type so that drivers inline
/// it ([`h264_forward_quantize_mb`]).
pub(crate) trait H264Forward8x8 {
    /// The transform, as [`crate::codec_txfm::H264Forward8Fn`].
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
