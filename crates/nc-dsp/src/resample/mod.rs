//! Picture resampling: a separable Lanczos-3 polyphase filter that scales one
//! plane, or a region of it ([`Span`]), to any size: the source of a frame
//! coded at a reduced size (AV1 superres, resolution switching, spatial
//! scalability), and a decoded picture's region at the size a caller wants
//! (`nc_decoder::RegionScaler`).
//!
//! Not normative: no decoder predicts with it. Each plane is mapped
//! centre to centre (`in = (out + 0.5) * in_size / out_size - 0.5`), the
//! mapping the AV1 superres upscaler (§7.16) assumes for every plane. When
//! downscaling, the kernel is stretched by the ratio so it also low-passes
//! (no aliasing); upscaling uses the plain Lanczos-3 kernel. Taps are
//! fixed-point (`WEIGHT_BITS`) and normalised to sum exactly to one, so a
//! flat plane stays flat.
//!
//! [`Dsp::resample_plane`](crate::Dsp::resample_plane) and
//! [`Dsp::resample_plane_with`](crate::Dsp::resample_plane_with) dispatch
//! bit-identical AVX2, NEON and WASM SIMD128 kernels verified against the
//! scalar reference by `nc-checkasm`.
//!
//! The filter runs in two passes, and a caller whose input exists only a few
//! rows at a time (interleaved NV12 chroma, split band by band) drives them
//! itself: the horizontal pass takes any band of input rows
//! ([`Dsp::resample_rows_with`](crate::Dsp::resample_rows_with)) and keeps
//! them, already at the output width, for the vertical pass over all of them
//! ([`Dsp::resample_finish_with`](crate::Dsp::resample_finish_with)).
//!
//! A plan for a region ([`PlaneResampler::of_region`]) that makes it lower
//! takes the vertical pass first instead: it filters whole vectors of the
//! source's own rows, and the horizontal pass, whose taps every sample gathers
//! anew, is left with the few output rows (1280x720 to 160x90 in I420: 9.9 M
//! instructions for 16.8 M). The two orders round differently, so
//! [`PlaneResampler::new`], on which coded streams depend, keeps the horizontal
//! pass first.

use nc_common::detmath::DetMath;
pub(crate) mod kernels;

use std::f64::consts::PI;

use nc_common::{PlaneView, PlaneViewMut};

/// Lanczos lobes on each side of the centre.
const LOBES: f64 = 3.0;
/// Fixed-point precision of the filter weights.
pub(crate) const WEIGHT_BITS: u32 = 14;
pub(crate) const WEIGHT_ONE: i32 = 1 << WEIGHT_BITS;

/// The part of a plane an output covers along one direction, in samples: it
/// starts at the left (or top) edge of sample `start` and may begin and end
/// inside one, as the chroma of an odd luma position does. It may end up to one
/// output sample past the plane, whose last sample then goes on (the chroma of
/// an odd output size).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    /// Where it begins.
    pub start: f64,
    /// How far it reaches.
    pub length: f64,
}

impl Span {
    /// All `length` samples of a direction.
    #[must_use]
    pub fn whole(length: usize) -> Self {
        Self {
            start: 0.0,
            length: length as f64,
        }
    }
}

/// The taps of one output sample along one direction: the first input
/// sample (possibly outside the plane: positions are clamped to its edge)
/// and its weights.
#[derive(Debug, Clone)]
struct Taps {
    first: isize,
    weights: Vec<i32>,
}

/// Precomputed SIMD-friendly horizontal polyphase layout: input rows are
/// edge-extended by `left_pad` and `right_pad`, and each output column's
/// weights are zero-padded to `groups` 8-tap chunks (`[i16; 8]`).
#[derive(Debug, Clone)]
pub(crate) struct HorizontalPlan {
    pub(crate) left_pad: usize,
    pub(crate) right_pad: usize,
    pub(crate) groups: usize,
    pub(crate) starts: Vec<usize>,
    pub(crate) padded_weights: Vec<[i16; 8]>,
    scalar: Vec<Taps>,
}

/// Precomputed vertical polyphase taps for one output row: clamped row pairs
/// `(row_a, weight_a, row_b, weight_b)`.
#[derive(Debug, Clone)]
pub(crate) struct VerticalTap {
    pub(crate) pairs: Vec<(usize, i16, usize, i16)>,
    scalar: Taps,
}

/// Which pass of a plan goes first (module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FirstPass {
    Horizontal,
    /// Over source rows this many samples apart, for which the vertical taps'
    /// offsets are.
    Vertical {
        stride: usize,
    },
}

/// Precomputed Lanczos-3 polyphase filter tables and reusable intermediate
/// scratch buffers for scaling planes from `(in_w, in_h)` to `(out_w, out_h)`
/// across many frames with zero per-call heap allocations.
#[derive(Debug, Clone)]
pub struct PlaneResampler {
    /// Where the input window lies in the plane.
    origin: (usize, usize),
    in_size: (usize, usize),
    out_size: (usize, usize),
    pub(crate) horizontal: Option<HorizontalPlan>,
    pub(crate) vertical: Option<Vec<VerticalTap>>,
    first: FirstPass,
    pub(crate) scratch_rows: Vec<u8>,
    pub(crate) scratch_padded: Vec<u8>,
}

impl PlaneResampler {
    /// Precompute Lanczos-3 polyphase taps and reusable scratch buffers from
    /// `in_size` to `out_size`.
    ///
    /// # Panics
    ///
    /// If any width or height is zero.
    #[must_use]
    pub fn new(in_size: (usize, usize), out_size: (usize, usize)) -> Self {
        let whole = [Span::whole(in_size.0), Span::whole(in_size.1)];
        Self::build(in_size, whole, out_size, FirstPass::Horizontal)
    }

    /// A plan for [`Dsp::resample_region`](crate::Dsp::resample_region) of a `plane`-sized plane that spans
    /// `[across, down]`. The input is then the window of the plane at
    /// [`Self::origin`] of [`Self::in_size`]: the region and the samples around
    /// it that the filter reaches, up to the plane's edges.
    ///
    /// # Panics
    ///
    /// If any width or height is zero, or a span is empty or leaves the plane by
    /// more than [`Span`] allows.
    #[must_use]
    pub fn of_region(plane: (usize, usize), spans: [Span; 2], output: (usize, usize)) -> Self {
        let first = if spans[1].length > output.1 as f64 {
            // The source's stride comes with it.
            FirstPass::Vertical { stride: 0 }
        } else {
            FirstPass::Horizontal
        };
        Self::build(plane, spans, output, first)
    }

    fn build(
        (plane_w, plane_h): (usize, usize),
        [across, down]: [Span; 2],
        (out_w, out_h): (usize, usize),
        first: FirstPass,
    ) -> Self {
        assert!(
            plane_w > 0 && plane_h > 0 && out_w > 0 && out_h > 0,
            "PlaneResampler dimensions ({plane_w}x{plane_h} -> {out_w}x{out_h}) must be non-zero"
        );
        let across = Direction::new(plane_w, across, out_w);
        let down = Direction::new(plane_h, down, out_h);
        let (in_w, in_h) = (across.window, down.window);
        let horizontal = across.taps.map(|taps| build_horizontal(taps, in_w));
        let vertical = down.taps.map(|taps| build_vertical(taps, in_h, out_w));
        let scratch_rows = match first {
            FirstPass::Vertical { .. } if horizontal.is_some() => vec![0u8; in_w * out_h],
            FirstPass::Horizontal if vertical.is_some() => vec![0u8; out_w * in_h],
            _ => Vec::new(),
        };
        let scratch_padded = match &horizontal {
            Some(h) => vec![0u8; h.left_pad + in_w + h.right_pad],
            None => Vec::new(),
        };
        Self {
            origin: (across.origin, down.origin),
            in_size: (in_w, in_h),
            out_size: (out_w, out_h),
            horizontal,
            vertical,
            first,
            scratch_rows,
            scratch_padded,
        }
    }

    /// Heap bytes of the plan's sample scratch: the rows of the first pass
    /// awaiting the second (the horizontally resampled ones: output width x input
    /// height, only when the height changes) and one padded input row.
    #[must_use]
    pub fn scratch_bytes(&self) -> usize {
        self.scratch_rows.capacity() + self.scratch_padded.capacity()
    }

    /// Where the input lies in the plane: its first column and row.
    #[must_use]
    pub const fn origin(&self) -> (usize, usize) {
        self.origin
    }

    /// Whether the output is the input itself, sample for sample.
    #[must_use]
    pub const fn is_copy(&self) -> bool {
        self.horizontal.is_none() && self.vertical.is_none()
    }

    /// Input dimensions `(width, height)` this plan expects.
    #[must_use]
    pub const fn in_size(&self) -> (usize, usize) {
        self.in_size
    }

    /// Output dimensions `(width, height)` this plan produces.
    #[must_use]
    pub const fn out_size(&self) -> (usize, usize) {
        self.out_size
    }

    /// Whether the vertical pass goes first.
    pub(crate) fn is_vertical_first(&self) -> bool {
        self.first != FirstPass::Horizontal
    }

    /// Have the vertical taps' offsets for source rows `stride` apart, when the
    /// vertical pass goes first.
    pub(crate) fn set_source_stride(&mut self, stride: usize) {
        let (FirstPass::Vertical { stride: held }, Some(vertical)) =
            (&mut self.first, &mut self.vertical)
        else {
            return;
        };
        if *held != stride {
            *held = stride;
            for tap in vertical {
                tap.pairs = tap.scalar.row_pairs(self.in_size.1, stride);
            }
        }
    }

    /// The scalar reference of
    /// [`Dsp::resample_region`](crate::Dsp::resample_region) for a plan whose
    /// vertical pass goes first.
    pub(crate) fn scalar_vertical_first(
        &mut self,
        src: &PlaneView<'_>,
        dst: &mut PlaneViewMut<'_>,
    ) {
        let vertical = self.vertical.as_deref().unwrap_or(&[]);
        let ((in_w, _), (out_w, _)) = (self.in_size, self.out_size);
        for (y, tap) in vertical.iter().enumerate() {
            let filtered = |x: usize| to_sample(tap.scalar.apply(src.height(), |i| src.row(i)[x]));
            let out = &mut dst.row_mut(y)[..out_w];
            match &self.horizontal {
                None => (0..).zip(out).for_each(|(x, out)| *out = filtered(x)),
                Some(horizontal) => {
                    let row = &mut self.scratch_rows[..in_w];
                    (0..)
                        .zip(row.iter_mut())
                        .for_each(|(x, out)| *out = filtered(x));
                    for (out, taps) in out.iter_mut().zip(&horizontal.scalar) {
                        *out = to_sample(taps.apply(in_w, |i| row[i]));
                    }
                }
            }
        }
    }

    /// The scalar reference of
    /// [`Dsp::resample_rows_with`](crate::Dsp::resample_rows_with).
    ///
    /// # Panics
    ///
    /// As it does.
    pub fn scalar_rows(
        &mut self,
        band: &PlaneView<'_>,
        first_row: usize,
        dst: &mut PlaneViewMut<'_>,
    ) {
        self.check_rows(band, first_row, dst);
        rows_scalar(self, band, first_row, dst);
    }

    /// The scalar reference of
    /// [`Dsp::resample_finish_with`](crate::Dsp::resample_finish_with).
    ///
    /// # Panics
    ///
    /// As it does.
    pub fn scalar_finish(&self, dst: &mut PlaneViewMut<'_>) {
        self.check_output(dst);
        finish_scalar(self, dst);
    }

    /// The kernel contract of a rows pass: `band` holds whole input rows
    /// `first_row..` inside the plan's input, and `dst` covers its output.
    pub(crate) fn check_rows(
        &self,
        band: &PlaneView<'_>,
        first_row: usize,
        dst: &PlaneViewMut<'_>,
    ) {
        let (in_w, in_h) = self.in_size;
        assert!(
            band.width() == in_w && first_row + band.height() <= in_h,
            "resample rows {first_row}.. of a {}x{} band do not lie in the plan's {in_w}x{in_h} input",
            band.width(),
            band.height()
        );
        self.check_output(dst);
    }

    /// The kernel contract of the output: `dst` covers the plan's output.
    pub(crate) fn check_output(&self, dst: &PlaneViewMut<'_>) {
        let (out_w, out_h) = self.out_size;
        assert!(
            dst.width() >= out_w && dst.height() >= out_h,
            "resample destination {}x{} is smaller than the plan's {out_w}x{out_h} output",
            dst.width(),
            dst.height()
        );
    }
}

/// How the output reads the input along one direction.
struct Direction {
    /// First input sample read, in the plane.
    origin: usize,
    /// Input samples read, from `origin` on.
    window: usize,
    /// The taps of every output sample, counted from `origin`; `None` when the
    /// output is the window's samples as they are.
    taps: Option<Vec<Taps>>,
}

impl Direction {
    /// `span` of a direction of `plane` samples, to `output` samples.
    #[allow(
        clippy::float_cmp,
        reason = "only a region of exactly the output's length is copied"
    )]
    fn new(plane: usize, span: Span, output: usize) -> Self {
        let end = span.start + span.length;
        assert!(
            (0.0..plane as f64).contains(&span.start)
                && span.length > 0.0
                && end <= plane as f64 + span.length / output as f64,
            "resampled region {span:?} leaves a plane of {plane} samples"
        );
        if span.start.fract() == 0.0 && span.length == output as f64 && end <= plane as f64 {
            return Self {
                origin: span.start as usize,
                window: output,
                taps: None,
            };
        }
        let mut taps = direction_taps(span, output);
        let end = |t: &Taps| t.first + t.weights.len() as isize;
        // Both ends move right with the output sample.
        let origin = taps[0].first.max(0);
        let window = end(&taps[output - 1]).min(plane as isize) - origin;
        for t in &mut taps {
            t.first -= origin;
        }
        Self {
            origin: origin as usize,
            window: window as usize,
            taps: Some(taps),
        }
    }
}

fn build_horizontal(scalar: Vec<Taps>, in_w: usize) -> HorizontalPlan {
    let max_len = scalar.iter().map(|t| t.weights.len()).max().unwrap_or(0);
    let groups = max_len.div_ceil(8).max(1);
    let stride = groups * 8;
    let left_pad = scalar
        .iter()
        .map(|t| (-t.first).max(0) as usize)
        .max()
        .unwrap_or(0);
    let starts: Vec<usize> = scalar
        .iter()
        .map(|t| (t.first + left_pad as isize) as usize)
        .collect();
    let max_end = starts.iter().map(|&s| s + stride).max().unwrap_or(0);
    let right_pad = max_end.saturating_sub(left_pad + in_w);
    let mut padded_weights = vec![[0i16; 8]; scalar.len() * groups];
    for (x, t) in scalar.iter().enumerate() {
        let chunks = &mut padded_weights[x * groups..(x + 1) * groups];
        for (k, &w) in t.weights.iter().enumerate() {
            chunks[k / 8][k % 8] = i16::try_from(w).expect("Lanczos-3 Q14 tap fits in i16");
        }
    }
    HorizontalPlan {
        left_pad,
        right_pad,
        groups,
        starts,
        padded_weights,
        scalar,
    }
}

fn build_vertical(taps: Vec<Taps>, in_h: usize, stride: usize) -> Vec<VerticalTap> {
    taps.into_iter()
        .map(|scalar| VerticalTap {
            pairs: scalar.row_pairs(in_h, stride),
            scalar,
        })
        .collect()
}

impl Taps {
    /// The taps as pairs of rows among `rows` that lie `stride` apart: each row's
    /// offset and weight.
    fn row_pairs(&self, rows: usize, stride: usize) -> Vec<(usize, i16, usize, i16)> {
        let last = rows as isize - 1;
        let tap = |k: usize| {
            let row = (self.first + k as isize).clamp(0, last) as usize;
            let weight = i16::try_from(self.weights[k]).expect("Lanczos-3 Q14 tap fits in i16");
            (row * stride, weight)
        };
        let count = self.weights.len();
        (0..count)
            .step_by(2)
            .map(|k| {
                let (a, weight_a) = tap(k);
                let (b, weight_b) = if k + 1 < count { tap(k + 1) } else { (0, 0) };
                (a, weight_a, b, weight_b)
            })
            .collect()
    }

    /// Their sum over the samples `sample(i)` (`i` clamped to `0..len`).
    fn apply(&self, len: usize, sample: impl Fn(usize) -> u8) -> i32 {
        let last = len as isize - 1;
        self.weights
            .iter()
            .enumerate()
            .map(|(k, &w)| w * i32::from(sample((self.first + k as isize).clamp(0, last) as usize)))
            .sum()
    }
}

/// `sinc(x) * sinc(x / LOBES)` for `|x| < LOBES`.
fn lanczos(x: f64) -> f64 {
    if x.abs() < 1e-9 {
        return 1.0;
    }
    if x.abs() >= LOBES {
        return 0.0;
    }
    let px = PI * x;
    LOBES * px.det_sin() * (px / LOBES).det_sin() / (px * px)
}

/// The taps of every output sample of a direction whose `input` span is scaled
/// to `output` samples.
fn direction_taps(input: Span, output: usize) -> Vec<Taps> {
    let ratio = input.length / output as f64;
    // Stretch the kernel when downscaling so that it band-limits to the
    // output's Nyquist frequency.
    let stretch = ratio.max(1.0);
    let reach = LOBES * stretch;
    (0..output)
        .map(|out| {
            let centre = input.start + (out as f64 + 0.5) * ratio - 0.5;
            let first = (centre - reach).ceil() as isize;
            let last = (centre + reach).floor() as isize;
            let real: Vec<f64> = (first..=last)
                .map(|i| lanczos((i as f64 - centre) / stretch))
                .collect();
            let total: f64 = real.iter().sum();
            let mut weights: Vec<i32> = real
                .iter()
                .map(|w| (w / total * f64::from(WEIGHT_ONE)).round() as i32)
                .collect();
            // Put the rounding remainder on the centre tap: weights sum to one.
            let remainder = WEIGHT_ONE - weights.iter().sum::<i32>();
            let centre_tap = (centre.round() as isize - first).clamp(0, weights.len() as isize - 1);
            weights[centre_tap as usize] += remainder;
            Taps { first, weights }
        })
        .collect()
}

/// Round a fixed-point filter sum back to a sample.
pub(crate) fn to_sample(sum: i32) -> u8 {
    ((sum + (WEIGHT_ONE >> 1)) >> WEIGHT_BITS).clamp(0, 255) as u8
}

/// The first pass of the scalar reference: input rows `first_row..` (the
/// rows of `band`) filtered horizontally, into the plan's intermediate rows
/// when a vertical pass follows, else straight into the same rows of `dst`.
pub(crate) fn rows_scalar(
    plan: &mut PlaneResampler,
    band: &PlaneView<'_>,
    first_row: usize,
    dst: &mut PlaneViewMut<'_>,
) {
    let (in_w, out_w) = (plan.in_size.0, plan.out_size.0);
    for (offset, y) in (first_row..first_row + band.height()).enumerate() {
        let src_row = &band.row(offset)[..in_w];
        let out_row = if plan.vertical.is_some() {
            &mut plan.scratch_rows[y * out_w..(y + 1) * out_w]
        } else {
            &mut dst.row_mut(y)[..out_w]
        };
        match &plan.horizontal {
            Some(horiz) => {
                for (out, t) in out_row.iter_mut().zip(&horiz.scalar) {
                    *out = to_sample(t.apply(in_w, |i| src_row[i]));
                }
            }
            None => out_row.copy_from_slice(src_row),
        }
    }
}

/// The second pass of the scalar reference: the intermediate rows
/// [`rows_scalar`] filled, filtered vertically into `dst` (nothing when the
/// height does not change: the first pass wrote `dst`).
pub(crate) fn finish_scalar(plan: &PlaneResampler, dst: &mut PlaneViewMut<'_>) {
    let Some(vert) = &plan.vertical else {
        return;
    };
    let (in_h, (out_w, out_h)) = (plan.in_size.1, plan.out_size);
    let rows = &plan.scratch_rows[..out_w * in_h];
    for (y, vtap) in vert.iter().enumerate().take(out_h) {
        let dst_row = &mut dst.row_mut(y)[..out_w];
        let t = &vtap.scalar;
        for (x, out) in dst_row.iter_mut().enumerate() {
            *out = to_sample(t.apply(in_h, |i| rows[i * out_w + x]));
        }
    }
}

/// Resample all of `src` into all of `dst` (horizontal pass, then
/// vertical) via the scalar reference implementation. A direction whose size
/// does not change is copied through.
pub fn resample_plane(src: &PlaneView<'_>, dst: &mut PlaneViewMut<'_>) {
    let mut plan = PlaneResampler::new((src.width(), src.height()), (dst.width(), dst.height()));
    plan.scalar_rows(src, 0, dst);
    plan.scalar_finish(dst);
}

#[cfg(test)]
mod tests {
    use super::*;
    use nc_common::Plane;

    fn plane(width: usize, height: usize, value: impl Fn(usize, usize) -> u8) -> Plane {
        let mut p = Plane::new(width, height, 0).unwrap();
        let mut view = p.view_mut();
        for y in 0..height {
            for (x, s) in view.row_mut(y).iter_mut().enumerate().take(width) {
                *s = value(x, y);
            }
        }
        p
    }

    #[test]
    fn weights_sum_to_one() {
        for (input, output) in [(1280, 640), (1280, 854), (720, 360), (360, 720), (16, 16)] {
            for taps in direction_taps(Span::whole(input), output) {
                assert_eq!(taps.weights.iter().sum::<i32>(), WEIGHT_ONE);
            }
        }
    }

    #[test]
    fn flat_planes_stay_flat() {
        let src = plane(64, 32, |_, _| 77);
        let mut dst = Plane::new(40, 18, 0).unwrap();
        resample_plane(&src.view(), &mut dst.view_mut());
        assert!(dst.view().rows().all(|r| r.iter().all(|&s| s == 77)));
    }

    #[test]
    fn same_size_copies() {
        let src = plane(24, 10, |x, y| (x * 7 + y * 3) as u8);
        let mut dst = Plane::new(24, 10, 0).unwrap();
        resample_plane(&src.view(), &mut dst.view_mut());
        assert!(
            src.view()
                .rows()
                .zip(dst.view().rows())
                .all(|(a, b)| a == b)
        );
    }

    #[test]
    fn a_region_is_that_part_of_the_scaled_plane() {
        // Regions whose edges fall on whole output samples of the whole plane's
        // scaling give those samples, from the window they need alone.
        let scale = |src: &PlaneView<'_>, spans, output: (usize, usize)| {
            let mut plan = PlaneResampler::of_region((120, 90), spans, output);
            let ((left, top), (in_w, in_h)) = (plan.origin(), plan.in_size());
            let window = src.sub_view(left, top, in_w, in_h).unwrap();
            let mut dst = Plane::new(output.0, output.1, 0).unwrap();
            crate::Dsp::new().resample_region(&mut plan, &window, &mut dst.view_mut());
            (dst, (in_w, in_h))
        };
        let src = plane(120, 90, |x, y| (x * 7 + y * 13 + x * y / 5) as u8);
        for (ratio_in, ratio_out) in [(3, 1), (3, 2), (1, 1), (2, 3)] {
            let scaled = |n: usize| n * ratio_out / ratio_in;
            let spans = [Span::whole(120), Span::whole(90)];
            let (whole, _) = scale(&src.view(), spans, (scaled(120), scaled(90)));
            let (x, y, w, h) = (36, 24, 48, 30);
            let span = |start: usize, length: usize| Span {
                start: start as f64,
                length: length as f64,
            };
            let spans = [span(x, w), span(y, h)];
            let (part, (in_w, in_h)) = scale(&src.view(), spans, (scaled(w), scaled(h)));
            assert!(in_w < 120 && in_h < 90, "{in_w}x{in_h} read");
            let expected = whole
                .view()
                .sub_view(scaled(x), scaled(y), scaled(w), scaled(h));
            for (got, want) in part.view().rows().zip(expected.unwrap().rows()) {
                assert_eq!(got, want, "{ratio_in} to {ratio_out}");
            }
        }
    }

    #[test]
    fn extreme_ratios_build() {
        let src = plane(4096, 1, |_, _| 200);
        for (input, output) in [(4096, 1), (4096, 3), (1, 4096), (2, 1), (1, 1)] {
            let mut dst = Plane::new(output, 1, 0).unwrap();
            let window = src.view().sub_view(0, 0, input, 1).unwrap();
            resample_plane(&window, &mut dst.view_mut());
            assert!(dst.view().row(0).iter().all(|&s| s == 200));
        }
    }

    #[test]
    fn halving_a_ramp_keeps_the_ramp() {
        // A linear ramp resampled centre to centre stays the same ramp.
        let src = plane(128, 4, |x, _| (x + 40) as u8);
        let mut dst = Plane::new(64, 4, 0).unwrap();
        resample_plane(&src.view(), &mut dst.view_mut());
        for x in 8..56 {
            let expected = 2.0 * x as f64 + 0.5 + 40.0;
            let got = f64::from(dst.view().row(1)[x]);
            assert!((got - expected).abs() <= 1.0, "x {x}: {got} vs {expected}");
        }
    }
}
