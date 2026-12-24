//! Scalar reference prediction, written out per sample as the specs state
//! it: AV1 always runs both passes (an identity filter folds away exactly);
//! HEVC and H.264 follow their equations case by case.

use nc_common::{BitDepth, Sample};

use super::{
    Av1Family, BiFn, CompoundFns, H264_TAPS, HevcChromaTaps, HevcLumaTaps, McFns, PrepFn, Regular,
    SeparableTaps, Sharp, Smooth, TAPS, VvcAffineLumaTaps, VvcChromaTaps, VvcLumaTaps,
};

pub(crate) fn mc_fns() -> McFns {
    McFns {
        compound: CompoundFns {
            prep: [
                prep_family::<Regular>(),
                prep_family::<Smooth>(),
                prep_family::<Sharp>(),
            ],
            average: [
                av1_average::<4>,
                av1_average::<8>,
                av1_average::<16>,
                av1_average::<32>,
                av1_average::<64>,
            ],
            hevc_average: [
                hevc_average::<4>,
                hevc_average::<8>,
                hevc_average::<16>,
                hevc_average::<32>,
                hevc_average::<64>,
            ],
            hevc_prep: hevc_prep_fns(),
            hevc_bi: hevc_bi_fns(),
        },
        av1: av1_family::<Regular>(),
        av1_smooth: av1_family::<Smooth>(),
        av1_sharp: av1_family::<Sharp>(),
        hevc_luma: separable_family::<HevcLumaTaps, 8>(),
        hevc_chroma: separable_family::<HevcChromaTaps, 4>(),
        h264_luma: [
            h264_luma::<4>,
            h264_luma::<8>,
            h264_luma::<16>,
            h264_luma::<32>,
            h264_luma::<64>,
        ],
        h264_chroma: [
            h264_chroma::<4>,
            h264_chroma::<8>,
            h264_chroma::<16>,
            h264_chroma::<32>,
            h264_chroma::<64>,
        ],
        vvc_luma: separable_family::<VvcLumaTaps, 8>(),
        vvc_affine_luma: separable_family::<VvcAffineLumaTaps, 8>(),
        vvc_chroma: separable_family::<VvcChromaTaps, 4>(),
        vp9: crate::mc::vp9::simd::families(crate::Isa::Scalar),
        h264_phases: None,
        av1_mixed: None,
    }
}

/// The kernels of separable table `T` by width class.
fn separable_family<T: SeparableTaps<N>, const N: usize>() -> [super::ConvolveFn; 5] {
    [
        separable::<T, N, 4>,
        separable::<T, N, 8>,
        separable::<T, N, 16>,
        separable::<T, N, 32>,
        separable::<T, N, 64>,
    ]
}

/// `InterRound0` and `InterRound1` for 8-bit, non-compound prediction.
const ROUND0: u32 = 3;
const ROUND1: u32 = 11;
/// `InterRound1` for compound prediction, and `InterPostRound` of the
/// equal-weight average (AV1 §7.11.3.15: `Round2(p0 + p1, 1 + 4)`).
const ROUND1_COMPOUND: u32 = 7;
const AVERAGE_ROUND: u32 = 5;

fn round2(value: i32, bits: u32) -> i32 {
    (value + (1 << (bits - 1))) >> bits
}

/// The AV1 kernels of filter family `F` by width class.
fn av1_family<F: Av1Family>() -> [super::ConvolveFn; 5] {
    [
        av1_convolve::<4, F>,
        av1_convolve::<8, F>,
        av1_convolve::<16, F>,
        av1_convolve::<32, F>,
        av1_convolve::<64, F>,
    ]
}

fn av1_convolve<const W: usize, F: Av1Family>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    av1_passes::<W, F>(src, src_stride, h, (frac_x, frac_y), ROUND1, |r, c, v| {
        dst[r * dst_stride + c] = clip_u8(v);
    });
}

/// The AV1 compound-precision kernels of filter family `F` by width class.
fn prep_family<F: Av1Family>() -> [PrepFn; 5] {
    [
        av1_prep::<4, F>,
        av1_prep::<8, F>,
        av1_prep::<16, F>,
        av1_prep::<32, F>,
        av1_prep::<64, F>,
    ]
}

fn av1_prep<const W: usize, F: Av1Family>(
    src: &[u8],
    src_stride: usize,
    dst: &mut [i16],
    dst_stride: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    av1_passes::<W, F>(
        src,
        src_stride,
        h,
        (frac_x, frac_y),
        ROUND1_COMPOUND,
        |r, c, v| {
            dst[r * dst_stride + c] = v as i16;
        },
    );
}

fn av1_average<const W: usize>(
    p0: &[i16],
    p1: &[i16],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    h: usize,
) {
    for r in 0..h {
        for c in 0..W {
            let at = r * src_stride + c;
            let sum = i32::from(p0[at]) + i32::from(p1[at]);
            dst[r * dst_stride + c] = clip_u8(round2(sum, AVERAGE_ROUND));
        }
    }
}

/// HEVC default bi-prediction of two centred predictions (eq. 8-251 at 8-bit
/// depth, `shift2` 7).
fn hevc_average<const W: usize>(
    p0: &[i16],
    p1: &[i16],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    h: usize,
) {
    const SHIFT2: u32 = 7;
    for r in 0..h {
        for c in 0..W {
            let at = r * src_stride + c;
            let sum =
                i32::from(p0[at]) + i32::from(p1[at]) + 2 * i32::from(super::HEVC_PREP_OFFSET);
            dst[r * dst_stride + c] = clip_u8(round2(sum, SHIFT2));
        }
    }
}

/// Both AV1 filter passes of a `W`-wide block (AV1 §7.11.3.4), the
/// vertical one rounded by `round1`, handing `store` each output.
fn av1_passes<const W: usize, F: Av1Family>(
    src: &[u8],
    src_stride: usize,
    h: usize,
    (frac_x, frac_y): (usize, usize),
    round1: u32,
    mut store: impl FnMut(usize, usize, i32),
) {
    let fx = F::taps(W, frac_x);
    let fy = F::taps(h, frac_y);
    let rows = h + TAPS - 1;
    let mut intermediate = vec![0i32; rows * W];
    for r in 0..rows {
        let row = &src[r * src_stride..];
        for c in 0..W {
            let sum: i32 = (0..TAPS)
                .map(|t| i32::from(fx[t]) * i32::from(row[c + t]))
                .sum();
            intermediate[r * W + c] = round2(sum, ROUND0);
        }
    }
    for r in 0..h {
        for c in 0..W {
            let sum: i32 = (0..TAPS)
                .map(|t| i32::from(fy[t]) * intermediate[(r + t) * W + c])
                .sum();
            store(r, c, round2(sum, round1));
        }
    }
}

fn clip_u8(value: i32) -> u8 {
    value.clamp(0, 255) as u8
}

/// The uni-prediction kernel of separable table `T` (HEVC luma and chroma,
/// VVC): the 8-bit instance of [`separable_at`].
fn separable<T: SeparableTaps<N>, const N: usize, const W: usize>(
    src: &[u8],
    ss: usize,
    dst: &mut [u8],
    ds: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    separable_at::<u8, T, N, W>(src, ss, dst, ds, h, (frac_x, frac_y), BitDepth::EIGHT);
}

/// HEVC §8.5.3.3.3 at `depth` followed by uni-prediction rounding
/// (§8.5.3.3.4.2: `(predSamples + offset1) >> shift1`, `shift1 = 14 −
/// BitDepth`), for samples of any type.
#[allow(clippy::inline_always, reason = "inlined into the ISA instances")]
#[inline(always)]
pub(crate) fn separable_at<S: Sample, T: SeparableTaps<N>, const N: usize, const W: usize>(
    src: &[S],
    ss: usize,
    dst: &mut [S],
    ds: usize,
    h: usize,
    frac: (usize, usize),
    depth: BitDepth,
) {
    let mut pred = [[0i16; W]; MAX_PREP_ROWS];
    hevc_prep_at::<S, T, N, W>(src, ss, pred.as_flattened_mut(), W, h, frac, depth);
    let offset = i32::from(super::HEVC_PREP_OFFSET);
    let shift = PREDICTION_BITS - depth.bits();
    for (out, row) in dst.chunks_mut(ds).take(h).zip(&pred) {
        for (o, &v) in out[..W].iter_mut().zip(row) {
            *o = depth.clip_to((i32::from(v) + offset + (1 << (shift - 1))) >> shift);
        }
    }
}

/// Precision of `predSamplesLX` (§8.5.3.3.3: 14 bits at every depth).
const PREDICTION_BITS: u32 = 14;
/// `shift2` of §8.5.3.3.3.1: the second pass of a 2-D interpolation.
pub(super) const SECOND_PASS_SHIFT: u32 = 6;
/// The largest `shift1`: `Min(4, BitDepth − 8)`.
const MAX_FIRST_PASS_SHIFT: u32 = 4;
/// The smallest `shift3`: `Max(2, 14 − BitDepth)`.
const MIN_WHOLE_SAMPLE_SHIFT: u32 = 2;

/// `shift1` (the first pass's) and `shift3` (whole samples') of
/// §8.5.3.3.3.1 at `depth`; 0 and 6 at 8 bits.
pub(super) fn interpolation_shifts(depth: BitDepth) -> (u32, u32) {
    let above = depth.above_eight();
    (
        above.min(MAX_FIRST_PASS_SHIFT),
        (PREDICTION_BITS - depth.bits()).max(MIN_WHOLE_SAMPLE_SHIFT),
    )
}

/// The HEVC compound-precision kernels (luma, chroma) by width class: the
/// scalar reference of every ISA's `CompoundFns::hevc_prep`.
pub(crate) fn hevc_prep_fns() -> [[PrepFn; 5]; 2] {
    [
        [
            hevc_prep::<HevcLumaTaps, 8, 4>,
            hevc_prep::<HevcLumaTaps, 8, 8>,
            hevc_prep::<HevcLumaTaps, 8, 16>,
            hevc_prep::<HevcLumaTaps, 8, 32>,
            hevc_prep::<HevcLumaTaps, 8, 64>,
        ],
        [
            hevc_prep::<HevcChromaTaps, 4, 4>,
            hevc_prep::<HevcChromaTaps, 4, 8>,
            hevc_prep::<HevcChromaTaps, 4, 16>,
            hevc_prep::<HevcChromaTaps, 4, 32>,
            hevc_prep::<HevcChromaTaps, 4, 64>,
        ],
    ]
}

/// The HEVC default bi-prediction kernels (luma, chroma) by width class:
/// the scalar reference of every ISA's `CompoundFns::hevc_bi`.
pub(crate) fn hevc_bi_fns() -> [[BiFn; 5]; 2] {
    [
        [
            hevc_bi::<HevcLumaTaps, 8, 4>,
            hevc_bi::<HevcLumaTaps, 8, 8>,
            hevc_bi::<HevcLumaTaps, 8, 16>,
            hevc_bi::<HevcLumaTaps, 8, 32>,
            hevc_bi::<HevcLumaTaps, 8, 64>,
        ],
        [
            hevc_bi::<HevcChromaTaps, 4, 4>,
            hevc_bi::<HevcChromaTaps, 4, 8>,
            hevc_bi::<HevcChromaTaps, 4, 16>,
            hevc_bi::<HevcChromaTaps, 4, 32>,
            hevc_bi::<HevcChromaTaps, 4, 64>,
        ],
    ]
}

/// HEVC default bi-prediction, 8-bit: [`hevc_bi_at`].
#[allow(clippy::too_many_arguments)]
fn hevc_bi<T: SeparableTaps<N>, const N: usize, const W: usize>(
    src: &[u8],
    ss: usize,
    first: &[i16],
    fs: usize,
    dst: &mut [u8],
    ds: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    hevc_bi_at::<u8, T, N, W>(
        src,
        ss,
        (first, fs),
        dst,
        ds,
        h,
        (frac_x, frac_y),
        BitDepth::EIGHT,
    );
}

/// HEVC default bi-prediction (eq. 8-251: `shift2 = 15 − BitDepth`,
/// `offset2 = 1 << (shift2 − 1)`): [`hevc_prep_at`] of the second list, then
/// `Clip1((first + second + offset2) >> shift2)` with both predictions
/// restored from their centring.
#[allow(clippy::too_many_arguments, clippy::inline_always)]
#[inline(always)]
pub(crate) fn hevc_bi_at<S: Sample, T: SeparableTaps<N>, const N: usize, const W: usize>(
    src: &[S],
    ss: usize,
    (first, fs): (&[i16], usize),
    dst: &mut [S],
    ds: usize,
    h: usize,
    frac: (usize, usize),
    depth: BitDepth,
) {
    let mut second = [[0i16; W]; MAX_PREP_ROWS];
    hevc_prep_at::<S, T, N, W>(src, ss, second.as_flattened_mut(), W, h, frac, depth);
    let offset = i32::from(super::HEVC_PREP_OFFSET);
    let shift = PREDICTION_BITS + 1 - depth.bits();
    for (r, out) in dst.chunks_mut(ds).take(h).enumerate() {
        for (c, o) in out[..W].iter_mut().enumerate() {
            let sum = i32::from(first[r * fs + c]) + i32::from(second[r][c]) + 2 * offset;
            *o = depth.clip_to((sum + (1 << (shift - 1))) >> shift);
        }
    }
}

/// HEVC `predSamplesLX`, 8-bit: [`hevc_prep_at`].
fn hevc_prep<T: SeparableTaps<N>, const N: usize, const W: usize>(
    src: &[u8],
    ss: usize,
    dst: &mut [i16],
    ds: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    hevc_prep_at::<u8, T, N, W>(src, ss, dst, ds, h, (frac_x, frac_y), BitDepth::EIGHT);
}

/// HEVC `predSamplesLX` (§8.5.3.3.3) at `depth`, centered by 8192: samples
/// before weighted sample prediction, for bi-prediction and explicit
/// weights. The 14-bit precision is the same at every depth (`shift1`
/// scales the first pass down), so the range proof below holds for all.
///
/// Written tap by tap over whole rows (`W` sums per row), so a vector ISA
/// can compile it into lane-parallel multiply-adds
/// (`crate::high_depth`'s vector tiers instantiate it under their target
/// features); the sums are the same as tap-inner order.
#[allow(clippy::inline_always, reason = "inlined into the ISA instances")]
#[inline(always)]
pub(crate) fn hevc_prep_at<S: Sample, T: SeparableTaps<N>, const N: usize, const W: usize>(
    src: &[S],
    ss: usize,
    dst: &mut [i16],
    ds: usize,
    h: usize,
    (frac_x, frac_y): (usize, usize),
    depth: BitDepth,
) {
    let (fx, fy) = (&T::TABLE[frac_x], &T::TABLE[frac_y]);
    let (shift1, shift3) = interpolation_shifts(depth);
    let centre = N / 2 - 1;
    // Unbiased 2-D overshoot can reach 33150. Center before narrowing.
    match (frac_x, frac_y) {
        (0, 0) => {
            for (r, out) in dst.chunks_mut(ds).take(h).enumerate() {
                let line = &src[(r + centre) * ss + centre..];
                for (o, &s) in out[..W].iter_mut().zip(line) {
                    *o = center_hevc_sample(s.to_i32() << shift3);
                }
            }
        }
        (_, 0) => {
            for (r, out) in dst.chunks_mut(ds).take(h).enumerate() {
                let base = (r + centre) * ss;
                let sums = taps_rows::<N, W>(fx, |t, o| widen(&src[base + t..], o));
                store_centred(out, sums, shift1);
            }
        }
        (0, _) => {
            for (r, out) in dst.chunks_mut(ds).take(h).enumerate() {
                let sums = taps_rows::<N, W>(fy, |t, o| widen(&src[(r + t) * ss + centre..], o));
                store_centred(out, sums, shift1);
            }
        }
        _ => {
            let mut rows = [[0i32; W]; MAX_PREP_ROWS];
            for (r, row) in rows[..h + N - 1].iter_mut().enumerate() {
                let sums = taps_rows::<N, W>(fx, |t, o| widen(&src[r * ss + t..], o));
                for (d, v) in row.iter_mut().zip(sums) {
                    *d = v >> shift1;
                }
            }
            for (r, out) in dst.chunks_mut(ds).take(h).enumerate() {
                let sums = taps_rows::<N, W>(fy, |t, o| *o = rows[r + t]);
                store_centred(out, sums, SECOND_PASS_SHIFT);
            }
        }
    }
}

/// `taps` applied to `N` rows (or columns) of `W` samples, `line(t, out)`
/// writing the `t`-th as i32: one multiply-add per tap over the whole row.
#[allow(clippy::inline_always, reason = "inlined into the ISA instances")]
#[inline(always)]
fn taps_rows<const N: usize, const W: usize>(
    taps: &[i16; N],
    line: impl Fn(usize, &mut [i32; W]),
) -> [i32; W] {
    let mut acc = [0i32; W];
    let mut samples = [0i32; W];
    for (t, &tap) in taps.iter().enumerate() {
        line(t, &mut samples);
        for (a, &v) in acc.iter_mut().zip(&samples) {
            *a += i32::from(tap) * v;
        }
    }
    acc
}

/// `W` samples widened to i32.
#[allow(clippy::inline_always, reason = "inlined into the ISA instances")]
#[inline(always)]
fn widen<S: Sample, const W: usize>(row: &[S], out: &mut [i32; W]) {
    for (o, &v) in out.iter_mut().zip(&row[..W]) {
        *o = v.to_i32();
    }
}

/// `sums >> shift`, centred, into the first `W` of `out`.
#[allow(clippy::inline_always, reason = "inlined into the ISA instances")]
#[inline(always)]
fn store_centred<const W: usize>(out: &mut [i16], sums: [i32; W], shift: u32) {
    for (o, v) in out[..W].iter_mut().zip(sums) {
        *o = center_hevc_sample(v >> shift);
    }
}

/// Store the full HEVC filter range in signed lanes without losing overshoot.
#[inline]
fn center_hevc_sample(sample: i32) -> i16 {
    let centered = sample - i32::from(super::HEVC_PREP_OFFSET);
    debug_assert!((i32::from(i16::MIN)..=i32::from(i16::MAX)).contains(&centered));
    centered as i16
}

/// Rows of horizontal sums a 2-D prep needs at most: a 64-row block and
/// the 8-tap filter's 7 extra rows.
const MAX_PREP_ROWS: usize = 64 + 7;

/// H.264 luma (§8.4.2.2.1): `src` starts 2 up and 2 left of the block.
fn h264_luma<const W: usize>(
    src: &[u8],
    ss: usize,
    dst: &mut [u8],
    ds: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    h264_luma_at::<u8, W>(src, ss, dst, ds, h, (frac_x, frac_y), BitDepth::EIGHT);
}

/// [`h264_luma`] at any sample type and depth (`Clip1Y` to `depth`, eqs.
/// 8-243..8-261: the intermediate sums are the same at every depth).
pub(crate) fn h264_luma_at<T: Sample, const W: usize>(
    src: &[T],
    ss: usize,
    dst: &mut [T],
    ds: usize,
    h: usize,
    (frac_x, frac_y): (usize, usize),
    depth: BitDepth,
) {
    let depth = depth.of::<T>();
    let px = |r: usize, c: usize| src[r * ss + c].to_i32();
    let six =
        |f: &dyn Fn(usize) -> i32| -> i32 { (0..6).map(|t| i32::from(H264_TAPS[t]) * f(t)).sum() };
    let clip1 = |v: i32| v.clamp(0, depth.max());
    for r in 0..h {
        for c in 0..W {
            // Integer samples G (and its right / lower neighbours).
            let g = |dx: usize, dy: usize| px(r + 2 + dy, c + 2 + dx);
            // Horizontal half samples b (row offset dy) and vertical h (column dx).
            let b1 = |row: usize| six(&|t| px(row, c + t));
            let b = |dy: usize| clip1((b1(r + 2 + dy) + 16) >> 5);
            let hh = |dx: usize| clip1((six(&|t| px(r + t, c + 2 + dx)) + 16) >> 5);
            let j = || clip1((six(&|t| b1(r + t)) + 512) >> 10);
            let avg = |p: i32, q: i32| (p + q + 1) >> 1;
            let value = match (frac_x, frac_y) {
                (0, 0) => g(0, 0),
                (1, 0) => avg(g(0, 0), b(0)),
                (2, 0) => b(0),
                (3, 0) => avg(g(1, 0), b(0)),
                (0, 1) => avg(g(0, 0), hh(0)),
                (0, 2) => hh(0),
                (0, 3) => avg(g(0, 1), hh(0)),
                (1, 1) => avg(b(0), hh(0)),
                (3, 1) => avg(b(0), hh(1)),
                (1, 3) => avg(hh(0), b(1)),
                (3, 3) => avg(hh(1), b(1)),
                (2, 1) => avg(b(0), j()),
                (2, 3) => avg(j(), b(1)),
                (1, 2) => avg(hh(0), j()),
                (3, 2) => avg(j(), hh(1)),
                _ => j(),
            };
            dst[r * ds + c] = T::from_i32(value);
        }
    }
}

/// H.264 chroma (§8.4.2.2.2): bilinear at eighth-sample positions.
fn h264_chroma<const W: usize>(
    src: &[u8],
    ss: usize,
    dst: &mut [u8],
    ds: usize,
    h: usize,
    frac_x: usize,
    frac_y: usize,
) {
    h264_chroma_at::<u8, W>(src, ss, dst, ds, h, (frac_x, frac_y), BitDepth::EIGHT);
}

/// [`h264_chroma`] at any sample type and depth (eq. 8-266 needs no clip:
/// the weights sum to 64).
pub(crate) fn h264_chroma_at<T: Sample, const W: usize>(
    src: &[T],
    ss: usize,
    dst: &mut [T],
    ds: usize,
    h: usize,
    (frac_x, frac_y): (usize, usize),
    _depth: BitDepth,
) {
    let (dx, dy) = (frac_x as i32, frac_y as i32);
    let px = |r: usize, c: usize| src[r * ss + c].to_i32();
    for r in 0..h {
        for c in 0..W {
            let sum = (8 - dx) * (8 - dy) * px(r, c)
                + dx * (8 - dy) * px(r, c + 1)
                + (8 - dx) * dy * px(r + 1, c)
                + dx * dy * px(r + 1, c + 1);
            dst[r * ds + c] = T::from_i32((sum + 32) >> 6);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mc_fns;
    use crate::mc::Filter;

    /// Every filter of every codec preserves a flat block at every
    /// sub-sample position (each filter's taps sum to its unit gain).
    #[test]
    fn flat_blocks_stay_flat() {
        let fns = mc_fns();
        let stride = 16 + 8;
        let window = vec![77u8; stride * (16 + 8)];
        for filter in [
            Filter::Av1,
            Filter::Av1Smooth,
            Filter::Av1Sharp,
            Filter::HevcLuma,
            Filter::HevcChroma,
            Filter::H264Luma,
            Filter::H264Chroma,
            Filter::VvcLuma,
            Filter::VvcAffineLuma,
            Filter::VvcChroma,
            Filter::Vp9,
            Filter::Vp9Smooth,
            Filter::Vp9Sharp,
        ] {
            for fx in 0..filter.positions() {
                for fy in 0..filter.positions() {
                    let mut out = [0u8; 16 * 16];
                    let kernel = fns.table(filter)[2];
                    #[allow(unsafe_code)]
                    // SAFETY: the scalar table needs no CPU support and the
                    // window covers 16x16 plus every filter's taps.
                    unsafe {
                        kernel(&window, stride, &mut out, 16, 16, fx, fy);
                    }
                    assert!(out.iter().all(|&v| v == 77), "{filter:?} ({fx},{fy})");
                }
            }
        }
    }

    /// Whole-sample positions copy the sample under the block's corner.
    #[test]
    fn whole_sample_positions_copy() {
        let fns = mc_fns();
        let stride = 8 + 8;
        let window: Vec<u8> = (0..stride * (8 + 8)).map(|i| (i * 7 % 251) as u8).collect();
        for filter in [
            Filter::Av1,
            Filter::Av1Smooth,
            Filter::Av1Sharp,
            Filter::HevcLuma,
            Filter::HevcChroma,
            Filter::H264Luma,
            Filter::H264Chroma,
            Filter::VvcLuma,
            Filter::VvcAffineLuma,
            Filter::VvcChroma,
        ] {
            let mut out = [0u8; 64];
            #[allow(unsafe_code)]
            // SAFETY: as above.
            unsafe {
                (fns.table(filter)[1])(&window, stride, &mut out, 8, 8, 0, 0);
            }
            let b = filter.before();
            for r in 0..8 {
                assert_eq!(
                    &out[r * 8..r * 8 + 8],
                    &window[(r + b) * stride + b..(r + b) * stride + b + 8],
                    "{filter:?}"
                );
            }
        }
    }
}
