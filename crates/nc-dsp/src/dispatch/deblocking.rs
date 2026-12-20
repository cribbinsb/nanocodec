//! [`Dsp`] deblocking filters of every codec (VP9, AV1, AV2, H.264, HEVC, VVC):
//! edge, line and run entry points with the bounds checks the kernels require.

use super::Dsp;
use crate::cpu::Isa;
use crate::deblock;
use crate::deblock::av1::{AV1_EDGE_LINES, Av1EdgeFilter};
use crate::deblock::av2::{
    AV2_DECIDE_REACH, AV2_DECIDE_SEGMENTS, AV2_EDGE_LINES, Av2EdgeFilter, Av2Segments,
};
use crate::deblock::{
    Edge, H264EdgeParams, H264MbEdges, HEVC_LINES, HEVC_REACH, HevcEdge, h264_mb,
};
use nc_common::{BitDepth, PlaneViewMut, Sample};

impl Dsp {
    /// VP9 deblocking with the same arguments as [`crate::vp9_filter_edge`].
    /// The full SIMD footprint is checked up front. If it does not fit, use
    /// the scalar function so that its lazy outer-tap access remains unchanged.
    /// Zero lines do nothing. Arbitrary strides and short tails use the oracle.
    pub fn vp9_filter_edge(
        &self,
        data: &mut [u8],
        edge: usize,
        step: usize,
        along: usize,
        lines: usize,
        width: crate::Vp9FilterWidth,
        limits: crate::Vp9FilterLimits,
    ) {
        if lines == 0 {
            return;
        }
        let reach: usize = if width == crate::Vp9FilterWidth::Sixteen {
            8
        } else {
            4
        };
        let before = reach.checked_mul(step).is_some_and(|before| edge >= before);
        let last = (lines - 1)
            .checked_mul(along)
            .and_then(|x| edge.checked_add(x))
            .and_then(|x| (reach - 1).checked_mul(step).and_then(|y| x.checked_add(y)))
            .is_some_and(|last| last < data.len());
        if !before || !last {
            crate::vp9_filter_edge(data, edge, step, along, lines, width, limits);
            return;
        }
        // SAFETY: construction checked the ISA; the checks above cover every tap.
        unsafe {
            (self.vp9_filter)(data, edge, step, along, lines, width, limits);
        }
    }

    /// Filter masked eight-line VP9 segments along one edge (VP9 §8.8).
    /// The final active segment clips to the picture's along-edge extent;
    /// empty and entirely masked lines do nothing. The codec schedules edges.
    ///
    /// # Panics
    /// If an active segment starts outside the picture or its across-edge
    /// footprint leaves the picture.
    pub fn vp9_loop_filter_line(
        &self,
        dst: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        vertical: bool,
        segments: &[Option<crate::Vp9EdgeFilter>],
    ) {
        let mut reach = 0;
        let mut end = 0;
        for (i, filter) in segments.iter().enumerate() {
            if let Some(filter) = filter {
                reach = reach.max(if filter.width == crate::Vp9FilterWidth::Sixteen {
                    8
                } else {
                    4
                });
                end = i + 1;
            }
        }
        if end == 0 {
            return;
        }
        let span = end
            .checked_mul(crate::VP9_EDGE_LINES)
            .expect("VP9 edge length");
        let (across_pos, across_len, along_pos, along_len) = if vertical {
            (x, dst.width(), y, dst.height())
        } else {
            (y, dst.height(), x, dst.width())
        };
        assert!(
            across_pos >= reach
                && across_pos
                    .checked_add(reach)
                    .is_some_and(|v| v <= across_len)
                && along_pos
                    .checked_add(span - crate::VP9_EDGE_LINES)
                    .is_some_and(|v| v < along_len),
            "VP9 loop filter line reads outside the plane"
        );
        let lines = span.min(along_len - along_pos);
        let stride = dst.stride();
        let (across, along) = if vertical { (1, stride) } else { (stride, 1) };
        // SAFETY: all active starts and their across-edge reach are validated;
        // the clipped line count bounds the final tail. The table enables its ISA.
        unsafe {
            (self.vp9_line)(
                dst.data_mut(),
                y * stride + x,
                across,
                along,
                lines,
                &segments[..end],
            );
        }
    }
}

impl Dsp {
    /// Filter an AV1 loop-filter edge (§7.14.6): the `lines` lines (a
    /// multiple of [`AV1_EDGE_LINES`]) across the edge whose first q0
    /// sample is (`x`, `y`) of `dst`, all with `filter`. `vertical` edges
    /// separate horizontally adjacent samples. The kernel processes lines
    /// in batches of 16-bit lanes (portable code the compiler vectorises).
    ///
    /// # Panics
    ///
    /// If a sample the filter reads (its length's reach on each side) lies
    /// outside the plane.
    pub fn av1_loop_filter_edge(
        &self,
        dst: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        vertical: bool,
        lines: usize,
        filter: Av1EdgeFilter,
    ) {
        assert!(
            lines.is_multiple_of(AV1_EDGE_LINES),
            "AV1 edges filter 4-line segments"
        );
        let reach = filter.length.reach();
        let stride = dst.stride();
        let (across, along) = if vertical { (1, stride) } else { (stride, 1) };
        let (lines_x, lines_y) = if vertical {
            (x + reach, y + lines)
        } else {
            (x + lines, y + reach)
        };
        assert!(
            (if vertical { x } else { y }) >= reach
                && lines_x <= dst.width()
                && lines_y <= dst.height(),
            "AV1 loop filter edge at ({x}, {y}) reads outside the plane"
        );
        // SAFETY: the table matches a supported ISA; the assertion above
        // covers the filter's reach on every line.
        unsafe {
            (self.deblock.av1_edge)(dst.data_mut(), y * stride + x, across, along, lines, filter);
        }
    }

    /// Filter consecutive four-line segments along one AV1 edge (AV1 §7.14).
    /// `None` leaves its segment untouched. The codec supplies thresholds and
    /// schedules distinct edges; adjacent equal filters may share SIMD lanes.
    /// Empty or entirely masked lines do nothing.
    ///
    /// # Panics
    /// If any active segment's filter footprint leaves the picture.
    pub fn av1_loop_filter_line(
        &self,
        dst: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        vertical: bool,
        segments: &[Option<Av1EdgeFilter>],
    ) {
        let mut reach = 0;
        let mut end = 0;
        for (i, filter) in segments.iter().enumerate() {
            if let Some(filter) = filter {
                reach = reach.max(filter.length.reach());
                end = i + 1;
            }
        }
        if end == 0 {
            return;
        }
        let lines = end.checked_mul(AV1_EDGE_LINES).expect("AV1 edge length");
        let (across_pos, across_len, along_pos, along_len) = if vertical {
            (x, dst.width(), y, dst.height())
        } else {
            (y, dst.height(), x, dst.width())
        };
        assert!(
            across_pos >= reach
                && across_pos
                    .checked_add(reach)
                    .is_some_and(|v| v <= across_len)
                && along_pos.checked_add(lines).is_some_and(|v| v <= along_len),
            "AV1 loop filter line reads outside the plane"
        );
        let stride = dst.stride();
        let (across, along) = if vertical { (1, stride) } else { (stride, 1) };
        // SAFETY: every active descriptor's reach and last line were checked;
        // the table matches the supported ISA. Trailing masked entries are omitted.
        unsafe {
            (self.deblock.av1_line)(
                dst.data_mut(),
                y * stride + x,
                across,
                along,
                &segments[..end],
            );
        }
    }

    /// Filter a row-major grid of AV1 four-line edge descriptors.
    /// Entry `segments[y4 * stride + x4]` describes the left (vertical) or
    /// top (horizontal) edge of the corresponding four-pixel unit. `rows`
    /// selects unit rows; padding entries beyond the plane width are ignored.
    /// Final units clip to the picture. Distinct edges retain increasing
    /// across-edge order; the codec schedules vertical/horizontal passes.
    ///
    /// # Panics
    /// If the selected grid rows, descriptor storage or any active filter
    /// footprint are invalid. Validation finishes before any picture writes.
    pub fn av1_loop_filter_grid(
        &self,
        dst: &mut PlaneViewMut<'_>,
        vertical: bool,
        rows: core::ops::Range<usize>,
        segments: &[Option<Av1EdgeFilter>],
        stride: usize,
    ) {
        let grid = deblock::av1_grid::Grid::new(
            dst.width(),
            dst.height(),
            dst.stride(),
            vertical,
            rows,
            segments,
            stride,
        );
        // SAFETY: Grid::new validates descriptor storage and every active
        // picture footprint, including clipped final units; ISA is supported.
        unsafe { (self.deblock.av1_grid)(dst.data_mut(), &grid) };
    }

    /// Filter sparse AV1 edge runs, including final scalar tails in supplied order.
    /// Empty runs are ignored. Adjacent equal filters may share a kernel call.
    /// The caller schedules codec-specific passes; no dense grid is allocated.
    /// `lanes` is the reusable entry table of the lane kernels (kept by the
    /// caller between passes and frames).
    ///
    /// # Panics
    /// Invalid run lengths or footprints panic when consumed. Earlier runs may
    /// already have modified the picture; there is no separate validation sweep.
    pub fn av1_loop_filter_runs(
        &self,
        dst: &mut PlaneViewMut<'_>,
        vertical: bool,
        runs: &[crate::EdgeRun<Av1EdgeFilter>],
        lanes: &mut crate::LoopFilterLanes,
    ) {
        let plane = deblock::runs::Plane {
            width: dst.width(),
            height: dst.height(),
            stride: dst.stride(),
            vertical,
        };
        if self.deblock.av1_lanes.is_some() && lanes.fill_av1(&plane, runs).is_some() {
            self.av1_loop_filter_lanes(dst, vertical, lanes);
            return;
        }
        // SAFETY: the instance selected a supported ISA; the run traversal
        // checks each footprint against the valid view before calling a kernel.
        unsafe {
            (self.deblock.av1_runs)(dst.data_mut(), plane, runs);
        }
    }

    /// Begin an AV1 pass (all vertical or all horizontal edges of `dst`)
    /// whose edges the caller writes into `lanes` as it finds them
    /// ([`crate::LoopFilterLanes::set_av1`], `chroma`: the plane's filters
    /// are chroma's), then filters with [`Dsp::av1_loop_filter_lanes`].
    /// `false` when this ISA has no lane kernels or the plane does not fit
    /// them: then use [`Dsp::av1_loop_filter_runs`].
    #[must_use]
    pub fn av1_lane_pass(
        &self,
        dst: &PlaneViewMut<'_>,
        vertical: bool,
        chroma: bool,
        lanes: &mut crate::LoopFilterLanes,
    ) -> bool {
        self.deblock.av1_lanes.is_some()
            && lanes.start_av1((dst.width(), dst.height(), dst.stride()), vertical, chroma)
    }

    /// Filter the entries of the pass in `lanes` (begun by
    /// [`Dsp::av1_lane_pass`] or filled from runs), clearing them.
    pub fn av1_loop_filter_lanes(
        &self,
        dst: &mut PlaneViewMut<'_>,
        vertical: bool,
        lanes: &mut crate::LoopFilterLanes,
    ) {
        let kernel = self
            .deblock
            .av1_lanes
            .expect("a lane pass needs lane kernels");
        let stride = dst.stride();
        let chroma = lanes.chroma;
        // SAFETY: the instance selected a supported ISA; the kernel checks
        // every group's tile against the view.
        unsafe { kernel(dst.data_mut(), stride, vertical, chroma, lanes) };
    }

    /// Filter sparse HEVC luma runs whose lengths are multiples of four in supplied order.
    /// Empty runs are ignored. Adjacent equal filters may share a kernel call.
    /// The caller schedules codec-specific passes; no dense grid is allocated.
    ///
    /// # Panics
    /// Invalid run lengths or footprints panic when consumed. Earlier runs may
    /// already have modified the picture; there is no separate validation sweep.
    pub fn hevc_deblock_luma_runs(
        &self,
        dst: &mut PlaneViewMut<'_>,
        vertical: bool,
        runs: &[crate::EdgeRun<crate::HevcLumaFilter>],
    ) {
        let plane = deblock::runs::Plane {
            width: dst.width(),
            height: dst.height(),
            stride: dst.stride(),
            vertical,
        };
        // SAFETY: the instance selected a supported ISA; the run traversal
        // checks each footprint against the valid view before calling a kernel.
        unsafe {
            (self.deblock.hevc_luma_runs)(dst.data_mut(), plane, runs);
        }
    }

    /// Filter ordered VVC luma runs (multiples of four lines). Consecutive
    /// independent short tiles may share a SIMD call. Long/narrow tiles keep
    /// their original kernels and position in the sequence. Empty runs skip.
    /// # Panics
    /// Invalid thresholds, reaches, lengths or footprints panic when consumed;
    /// earlier runs may already have modified the picture. The scalar reference
    /// reads p7..q7, so every active run requires that complete footprint.
    pub fn vvc_deblock_luma_runs(
        &self,
        dst: &mut PlaneViewMut<'_>,
        vertical: bool,
        runs: &[crate::EdgeRun<crate::VvcLumaFilter>],
    ) {
        let plane = deblock::runs::Plane {
            width: dst.width(),
            height: dst.height(),
            stride: dst.stride(),
            vertical,
        };
        // SAFETY: dispatch enabled this ISA; consumption validates each run.
        unsafe {
            (self.deblock.vvc_luma_runs)(dst.data_mut(), plane, runs);
        }
    }

    /// Filter sparse HEVC chroma runs whose lengths are multiples of two in supplied order.
    /// Empty runs are ignored. Adjacent equal filters may share a kernel call.
    /// The caller schedules codec-specific passes; no dense grid is allocated.
    ///
    /// # Panics
    /// Invalid run lengths or footprints panic when consumed. Earlier runs may
    /// already have modified the picture; there is no separate validation sweep.
    pub fn hevc_deblock_chroma_runs(
        &self,
        dst: &mut PlaneViewMut<'_>,
        vertical: bool,
        runs: &[crate::EdgeRun<crate::HevcChromaFilter>],
    ) {
        let plane = deblock::runs::Plane {
            width: dst.width(),
            height: dst.height(),
            stride: dst.stride(),
            vertical,
        };
        // SAFETY: the instance selected a supported ISA; the run traversal
        // checks each footprint against the valid view before calling a kernel.
        unsafe {
            (self.deblock.hevc_chroma_runs)(dst.data_mut(), plane, runs);
        }
    }

    /// Filter one AV2 deblocking edge segment (AVM
    /// `avm_lpf_{vertical,horizontal}_generic`): the [`AV2_EDGE_LINES`]
    /// lines across the edge whose first q0 sample is (`x`, `y`) of `dst`.
    /// `vertical` edges separate horizontally adjacent samples. Scalar on
    /// every ISA.
    ///
    /// # Panics
    ///
    /// If a sample the filter reads ([`Av2EdgeFilter::reach`]) lies outside
    /// the plane.
    pub fn av2_deblock_edge(
        &self,
        dst: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        vertical: bool,
        filter: Av2EdgeFilter,
    ) {
        let (q0, across, along) = av2_edge_steps(dst, (x, y), vertical, filter);
        let plane = dst.data_mut();
        if let Some(ramps) = deblock::av2::segment_ramps(plane, q0, across, along, filter) {
            // SAFETY: the table matches a supported ISA (checked in
            // `with_isa`); the kernel indexes the plane, and the reach check
            // in `av2_edge_steps` covers every sample the ramps move.
            unsafe { (self.deblock.av2_ramps)(plane, &ramps) };
        }
    }

    /// [`Dsp::av2_deblock_edge`] leaving the p side (`keep.0`) and/or the q
    /// side (`keep.1`) unchanged, as AV2 leaves a lossless block's side
    /// (dav2d `deblock`'s `neg_lossless`, `pos_lossless`); the decision
    /// still reads both sides. Scalar on every ISA: only frames with
    /// lossless segments take it.
    ///
    /// # Panics
    ///
    /// As [`Dsp::av2_deblock_edge`].
    pub fn av2_deblock_edge_keeping(
        &self,
        dst: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        vertical: bool,
        filter: Av2EdgeFilter,
        keep: (bool, bool),
    ) {
        let (q0, across, along) = av2_edge_steps(dst, (x, y), vertical, filter);
        let plane = dst.data_mut();
        if let Some(mut ramps) = deblock::av2::segment_ramps(plane, q0, across, along, filter) {
            // A zero scaled step moves no sample of its side.
            for (neg, pos) in &mut ramps.scaled {
                if keep.0 {
                    *neg = 0;
                }
                if keep.1 {
                    *pos = 0;
                }
            }
            deblock::av2::apply_ramps(plane, &ramps);
        }
    }

    /// [`Dsp::av2_deblock_edge_keeping`] for samples of `depth` (the
    /// general AV2 decoder's 10- and 12-bit pictures): the scalar reference,
    /// clipping to the depth.
    ///
    /// # Panics
    ///
    /// As [`Dsp::av2_deblock_edge`].
    pub fn av2_deblock_edge_at<T: Sample>(
        dst: &mut PlaneViewMut<'_, T>,
        (x, y): (usize, usize),
        vertical: bool,
        (filter, keep): (Av2EdgeFilter, (bool, bool)),
        depth: BitDepth,
    ) {
        let (q0, across, along) = av2_edge_steps(dst, (x, y), vertical, filter);
        let plane = dst.data_mut();
        if let Some(mut ramps) = deblock::av2::segment_ramps(plane, q0, across, along, filter) {
            // A zero scaled step moves no sample of its side.
            for (neg, pos) in &mut ramps.scaled {
                if keep.0 {
                    *neg = 0;
                }
                if keep.1 {
                    *pos = 0;
                }
            }
            deblock::av2::apply_ramps_at(plane, &ramps, depth);
        }
    }

    /// Filter every segment of one AV2 edge line of `dst`: the vertical edge
    /// with q0 in column `coordinate` (`vertical`), or the horizontal edge
    /// with q0 in row `coordinate`. Segment `k` covers the
    /// [`AV2_EDGE_LINES`] lines from `k * AV2_EDGE_LINES` along the edge and
    /// is filtered with `filters[k]` (`None`: left alone). Equal to
    /// [`Dsp::av2_deblock_edge`] on each filtered segment in turn: segments
    /// of one edge line share no sample, so their decisions run batched.
    ///
    /// # Panics
    ///
    /// If the segments extend past the plane, or a filtered segment reads
    /// outside it (as [`Dsp::av2_deblock_edge`]).
    // A hint to inline into each picture filter (the encoder's and
    // decoders'): once the general decoder called it too, our own decode's
    // deblocking took 2.2M more instructions without it, 1.2M with it (of
    // 726M, 60 frames of 360p); `#[inline(always)]` cost more.
    #[inline]
    pub fn av2_deblock_line(
        &self,
        dst: &mut PlaneViewMut<'_>,
        coordinate: usize,
        vertical: bool,
        filters: &[Option<Av2EdgeFilter>],
    ) {
        let stride = dst.stride();
        let (across, along, extent, along_extent) = if vertical {
            (1, stride, dst.width(), dst.height())
        } else {
            (stride, 1, dst.height(), dst.width())
        };
        assert!(
            filters.len() * AV2_EDGE_LINES <= along_extent,
            "AV2 deblocking line at {coordinate} extends past the plane"
        );
        // Batches read AV2_DECIDE_REACH samples on each side of every line;
        // lines nearer the border, and a short last batch, go one by one.
        let batched = coordinate >= AV2_DECIDE_REACH && coordinate + AV2_DECIDE_REACH <= extent;
        let (chunks, remainder) = filters.as_chunks::<AV2_DECIDE_SEGMENTS>();
        for (chunk, first) in chunks.iter().zip((0..).step_by(AV2_DECIDE_SEGMENTS)) {
            if chunk.iter().all(Option::is_none) {
                // Nothing to decide.
            } else if batched
                && let Some(segments) = Av2Segments::new(
                    coordinate * across + first * AV2_EDGE_LINES * along,
                    across,
                    along,
                    chunk,
                )
            {
                // SAFETY: the table matches a supported ISA (checked in
                // `with_isa`); the kernel indexes the plane, and the checks
                // above keep AV2_DECIDE_REACH samples on each side of every
                // line inside it.
                unsafe { (self.deblock.av2_chunk)(dst.data_mut(), &segments) };
            } else {
                self.av2_deblock_segments(dst, coordinate, vertical, first, chunk);
            }
        }
        let first = chunks.len() * AV2_DECIDE_SEGMENTS;
        if remainder.iter().all(Option::is_none) {
            return;
        }
        // A short last chunk goes batched as the last full chunk's span,
        // the segments already filtered masked off (segments of one line
        // share no sample, so the order between them does not matter).
        if batched && let Some(start) = filters.len().checked_sub(AV2_DECIDE_SEGMENTS) {
            let mut tail = [None; AV2_DECIDE_SEGMENTS];
            let fresh = AV2_DECIDE_SEGMENTS - remainder.len();
            tail[fresh..].copy_from_slice(remainder);
            if let Some(segments) = Av2Segments::new(
                coordinate * across + start * AV2_EDGE_LINES * along,
                across,
                along,
                &tail,
            ) {
                // SAFETY: as for the chunks above; the span ends with the
                // line's last segment, inside the plane (checked above).
                unsafe { (self.deblock.av2_chunk)(dst.data_mut(), &segments) };
                return;
            }
        }
        self.av2_deblock_segments(dst, coordinate, vertical, first, remainder);
    }

    /// [`Dsp::av2_deblock_edge`] on segments `first..` of an edge line
    /// (arguments as [`Dsp::av2_deblock_line`]).
    fn av2_deblock_segments(
        &self,
        dst: &mut PlaneViewMut<'_>,
        coordinate: usize,
        vertical: bool,
        first: usize,
        filters: &[Option<Av2EdgeFilter>],
    ) {
        for (segment, filter) in (first..).zip(filters) {
            if let Some(filter) = *filter {
                let along = segment * AV2_EDGE_LINES;
                let position = if vertical {
                    (coordinate, along)
                } else {
                    (along, coordinate)
                };
                self.av2_deblock_edge(dst, position, vertical, filter);
            }
        }
    }

    /// Filter one H.264 luma edge of a macroblock (§8.7.2.3, §8.7.2.4): the
    /// 16 lines across the edge whose first q0 sample is (`x`, `y`) of the
    /// plane `dst`. `vertical` edges separate horizontally adjacent samples
    /// (lines run down the edge). `bs` is the boundary strength of each
    /// group of 4 lines, `tc0` the matching `tC0` (ignored where bS is 0 or
    /// 4), and `alpha` / `beta` the edge thresholds. Samples outside 0..255
    /// are clamped as the standard requires.
    ///
    /// # Panics
    ///
    /// If a sample the edge reads (p3..q3) lies outside the plane, or a bS
    /// exceeds 4.
    pub fn h264_deblock_luma_edge(
        &self,
        dst: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        vertical: bool,
        bs: [u8; 4],
        tc0: [u8; 4],
        (alpha, beta): (u8, u8),
    ) {
        let edge = deblock_edge(dst, (x, y), vertical, 4, 16, bs, tc0, (alpha, beta));
        // SAFETY: the table matches this CPU; `deblock_edge` checked that
        // every sample the edge reads lies inside `dst`.
        unsafe { (self.deblock.luma)(dst.data_mut(), &edge) }
    }

    /// Filter ordered H.264 luma edges, each with exactly sixteen lines.
    /// Consecutive independent edges may share a SIMD call. Empty runs skip.
    /// Vertical/horizontal pass scheduling belongs to the codec caller.
    /// # Panics
    /// Invalid lengths, bS or p3..q3 footprints panic when consumed; preceding
    /// edges may already have modified the picture.
    pub fn h264_deblock_luma_runs(
        &self,
        dst: &mut PlaneViewMut<'_>,
        vertical: bool,
        runs: &[crate::EdgeRun<crate::H264EdgeParams>],
    ) {
        let plane = deblock::runs::Plane {
            width: dst.width(),
            height: dst.height(),
            stride: dst.stride(),
            vertical,
        };
        // SAFETY: supported ISA dispatch; each footprint is checked before IO.
        unsafe {
            (self.deblock.h264_luma_runs)(dst.data_mut(), plane, runs);
        }
    }

    /// Filter every edge of one H.264 luma macroblock (16x16 at (`x`,
    /// `y`)) that `edges` marks, in the standard's order (§8.7): one call
    /// per macroblock instead of per edge.
    ///
    /// # Panics
    ///
    /// As [`Self::h264_deblock_luma_edge`] for each marked edge.
    pub fn h264_deblock_mb_luma(
        &self,
        plane: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        edges: &H264MbEdges,
    ) {
        let wide = matches!(self.isa, Isa::Avx2 | Isa::Avx512);
        for (direction, row) in edges.edges.iter().enumerate() {
            let vertical = direction == 0;
            let mut mask = (edges.mask >> (4 * direction)) & 0b1111;
            while mask != 0 {
                let first = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let at = if vertical {
                    (x + 4 * first, y)
                } else {
                    (x, y + 4 * first)
                };
                let filter = row[first];
                let a = deblock_edge(
                    plane,
                    at,
                    vertical,
                    4,
                    16,
                    filter.bs,
                    filter.tc0,
                    (filter.alpha, filter.beta),
                );
                // A gap of eight samples makes both full p3..q3 footprints
                // disjoint. Do not skip across a dependent intervening edge.
                if wide && mask != 0 && mask.trailing_zeros() as usize - first >= 2 {
                    let second = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    let at = if vertical {
                        (x + 4 * second, y)
                    } else {
                        (x, y + 4 * second)
                    };
                    let filter = row[second];
                    let b = deblock_edge(
                        plane,
                        at,
                        vertical,
                        4,
                        16,
                        filter.bs,
                        filter.tc0,
                        (filter.alpha, filter.beta),
                    );
                    // SAFETY: validated disjoint footprints; supported ISA table.
                    unsafe {
                        (self.deblock.luma_pair)(plane.data_mut(), &[a, b]);
                    }
                } else {
                    // SAFETY: validated footprint and supported ISA table.
                    unsafe {
                        (self.deblock.luma)(plane.data_mut(), &a);
                    }
                }
            }
        }
    }

    /// Filter every edge of one H.264 4:2:0 chroma macroblock (8x8 at
    /// (`x`, `y`) of both chroma planes, which share bS and thresholds)
    /// that `edges` marks, in the standard's order (§8.7).
    ///
    /// # Panics
    ///
    /// As [`Self::h264_deblock_chroma_edge`] for each marked edge.
    pub fn h264_deblock_mb_chroma(
        &self,
        u: &mut PlaneViewMut<'_>,
        v: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        edges: &H264MbEdges,
    ) {
        let (width, height, stride) = (u.width(), u.height(), u.stride());
        let same_geometry = (width, height, stride) == (v.width(), v.height(), v.stride());
        if same_geometry {
            #[cfg(target_arch = "x86_64")]
            {
                // Standard 4:2:0 edges lie at offsets zero and four. One
                // footprint test covers both interior edges and the marked
                // outer edges on both planes.
                const STANDARD_CHROMA_EDGES: u8 = 0x55;
                let full_block = edges.mask & !STANDARD_CHROMA_EDGES == 0
                    && x.checked_add(8).is_some_and(|end| end <= width)
                    && y.checked_add(8).is_some_and(|end| end <= height)
                    && (edges.mask & 0x01 == 0 || x >= 4)
                    && (edges.mask & 0x10 == 0 || y >= 2);
                if full_block {
                    let base = y * stride + x;
                    let pair = self.deblock.chroma_pair;
                    let [vertical, horizontal] = &edges.edges;
                    let u = u.data_mut();
                    let v = v.data_mut();
                    // SAFETY: the macroblock check covers every marked edge
                    // of both planes and the selected table matches this CPU.
                    unsafe {
                        if edges.mask & 0x01 != 0 {
                            filter_h264_chroma_pair(pair, u, v, (base, 1, stride), &vertical[0]);
                        }
                        if edges.mask & 0x04 != 0 {
                            filter_h264_chroma_pair(
                                pair,
                                u,
                                v,
                                (base + 4, 1, stride),
                                &vertical[2],
                            );
                        }
                        if edges.mask & 0x10 != 0 {
                            filter_h264_chroma_pair(pair, u, v, (base, stride, 1), &horizontal[0]);
                        }
                        if edges.mask & 0x40 != 0 {
                            filter_h264_chroma_pair(
                                pair,
                                u,
                                v,
                                (base + 4 * stride, stride, 1),
                                &horizontal[2],
                            );
                        }
                    }
                    return;
                }
            }
            self.h264_deblock_mb_chroma_checked_pair(u, v, (x, y), edges);
            return;
        }
        self.h264_deblock_mb_chroma_plane(u, (x, y), edges);
        self.h264_deblock_mb_chroma_plane(v, (x, y), edges);
    }

    #[cfg_attr(target_arch = "x86_64", cold, inline(never))]
    #[cfg_attr(
        not(target_arch = "x86_64"),
        allow(clippy::inline_always, reason = "retain the existing checked dispatch"),
        inline(always)
    )]
    fn h264_deblock_mb_chroma_checked_pair(
        &self,
        u: &mut PlaneViewMut<'_>,
        v: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        edges: &H264MbEdges,
    ) {
        // Filtering both planes at each edge preserves both planes' order.
        h264_mb::for_each_edge(edges, true, |vertical, offset, e| {
            let pos = if vertical {
                (x + offset, y)
            } else {
                (x, y + offset)
            };
            let edge = h264_chroma_edge(u, pos, vertical, e);
            // SAFETY: the table matches this CPU; the caller checked that
            // both planes share dimensions and stride.
            unsafe { (self.deblock.chroma_pair)(u.data_mut(), v.data_mut(), &edge) }
        });
    }

    /// Filter every edge of one H.264 4:2:0 chroma macroblock (8x8 at
    /// (`x`, `y`)) of one plane that `edges` marks, in the standard's
    /// order (§8.7): for planes whose thresholds differ (Cb and Cr with
    /// different QP offsets).
    ///
    /// # Panics
    ///
    /// As [`Self::h264_deblock_chroma_edge`] for each marked edge.
    pub fn h264_deblock_mb_chroma_plane(
        &self,
        plane: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        edges: &H264MbEdges,
    ) {
        h264_mb::for_each_edge(edges, true, |vertical, offset, e| {
            let pos = if vertical {
                (x + offset, y)
            } else {
                (x, y + offset)
            };
            self.h264_deblock_chroma_edge(plane, pos, vertical, e.bs, e.tc0, (e.alpha, e.beta));
        });
    }

    /// Filter one H.264 4:2:0 chroma edge (§8.7.2.3, §8.7.2.4): the 8 lines
    /// across the edge whose first q0 sample is (`x`, `y`). `bs` and `tc0`
    /// apply to pairs of lines (chroma line `k` uses entry `k / 2`). As
    /// [`Self::h264_deblock_luma_edge`] otherwise.
    ///
    /// # Panics
    ///
    /// If a sample the edge reads lies outside the plane (p1..q1, or p3..q3
    /// for a vertical edge, whose lines are transposed 8 samples at a time),
    /// or a bS exceeds 4.
    pub fn h264_deblock_chroma_edge(
        &self,
        dst: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        vertical: bool,
        bs: [u8; 4],
        tc0: [u8; 4],
        (alpha, beta): (u8, u8),
    ) {
        let params = H264EdgeParams {
            bs,
            tc0,
            alpha,
            beta,
        };
        let edge = h264_chroma_edge(dst, (x, y), vertical, &params);
        // SAFETY: as for `h264_deblock_luma_edge`.
        unsafe { (self.deblock.chroma)(dst.data_mut(), &edge) }
    }

    /// Deblock 8 HEVC luma lines (§8.7.2.5.3, .6, .7): the two 4-line
    /// segments of the edge whose first q0 sample is (`x`, `y`) of `dst`.
    /// `vertical` edges separate horizontally adjacent samples. `tc` is each
    /// segment's `tC` (0 leaves the segment unfiltered: bS 0, or a `tC` of 0
    /// which changes nothing), `beta` the edge's `β`.
    ///
    /// # Panics
    ///
    /// If a sample the lines read (p3..q3) lies outside the plane.
    pub fn hevc_deblock_luma_edge(
        &self,
        dst: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        vertical: bool,
        tc: [u8; 2],
        beta: u8,
    ) {
        self.hevc_deblock_luma_edge_i16(dst, (x, y), vertical, tc.map(i16::from), i16::from(beta));
    }

    /// [`Self::hevc_deblock_luma_edge`] with the thresholds as the kernels
    /// take them (`Dsp::at`'s 8-bit route, without a narrowing per edge).
    #[inline]
    pub(crate) fn hevc_deblock_luma_edge_i16(
        &self,
        dst: &mut PlaneViewMut<'_>,
        at: (usize, usize),
        vertical: bool,
        tc: [i16; 2],
        beta: i16,
    ) {
        let edge = hevc_edge_at(dst, at, vertical, HEVC_LINES, [tc[0], tc[1], 0, 0], beta);
        // SAFETY: the table matches this CPU; `hevc_edge_at` checked that
        // every sample the lines read lies inside `dst`.
        unsafe { (self.deblock.hevc_luma)(dst.data_mut(), &edge) }
    }

    /// Deblock `lines` (4 or 8) HEVC 4:2:0 chroma lines (§8.7.2.5.5) across
    /// the edge whose first q0 sample is (`x`, `y`); `tc` applies to pairs of
    /// lines (line `k` uses entry `k / 2`; 0 leaves the pair unfiltered).
    ///
    /// # Panics
    ///
    /// If `lines` is not 4 or 8, or a sample within 4 of the edge on a line
    /// lies outside the plane.
    pub fn hevc_deblock_chroma_edge(
        &self,
        dst: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        vertical: bool,
        lines: usize,
        tc: [u8; 4],
    ) {
        self.hevc_deblock_chroma_edge_i16(dst, (x, y), vertical, lines, tc.map(i16::from));
    }

    /// [`Self::hevc_deblock_chroma_edge`] with `tC` as the kernels take it.
    #[inline]
    pub(crate) fn hevc_deblock_chroma_edge_i16(
        &self,
        dst: &mut PlaneViewMut<'_>,
        at: (usize, usize),
        vertical: bool,
        lines: usize,
        tc: [i16; 4],
    ) {
        assert!(
            lines == HEVC_LINES || lines == HEVC_LINES / 2,
            "HEVC chroma edges are 4 or 8 lines"
        );
        let edge = hevc_edge_at(dst, at, vertical, lines, tc, 0);
        // SAFETY: as for `hevc_deblock_luma_edge`.
        unsafe { (self.deblock.hevc_chroma)(dst.data_mut(), &edge) }
    }
}

/// side of the edge, `lines` lines along it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn deblock_edge<T: nc_common::Sample>(
    dst: &PlaneViewMut<'_, T>,
    (x, y): (usize, usize),
    vertical: bool,
    reach: usize,
    lines: usize,
    bs: [u8; 4],
    tc0: [u8; 4],
    (alpha, beta): (u8, u8),
) -> Edge {
    validate_h264_strengths(bs);
    // Selects and non-short-circuit tests: callers alternate vertical and
    // horizontal edges, which made the direction a mispredicted branch.
    let (w, h) = (dst.width(), dst.height());
    let pick = |a: usize, b: usize| select_usize(vertical, a, b);
    let (across_at, across_end, along_at, along_end) =
        (pick(x, y), pick(w, h), pick(y, x), pick(h, w));
    #[allow(
        clippy::needless_bitwise_bool,
        reason = "one combined test, no branch per term"
    )]
    let inside = (across_at >= reach)
        & across_at
            .checked_add(reach)
            .is_some_and(|end| end <= across_end)
        & along_at
            .checked_add(lines)
            .is_some_and(|end| end <= along_end);
    assert!(inside, "deblocking edge reads outside the plane");
    let stride = dst.stride();
    let (across, along) = if vertical { (1, stride) } else { (stride, 1) };
    Edge {
        base: y * stride + x,
        across,
        along,
        bs,
        alpha: i16::from(alpha),
        beta: i16::from(beta),
        tc0: tc0.map(i16::from),
    }
}

#[cfg(target_arch = "x86_64")]
/// Filter one chroma edge after validating the complete macroblock footprint.
///
/// # Safety
/// The caller must supply the validated footprint and a supported table.
#[allow(
    clippy::inline_always,
    reason = "avoid reconstructing the plane slices per edge"
)]
#[inline(always)]
unsafe fn filter_h264_chroma_pair(
    pair: crate::deblock::ChromaPairFn,
    u: &mut [u8],
    v: &mut [u8],
    (base, across, along): (usize, usize, usize),
    e: &H264EdgeParams,
) {
    validate_h264_strengths(e.bs);
    let edge = Edge {
        base,
        across,
        along,
        bs: e.bs,
        alpha: i16::from(e.alpha),
        beta: i16::from(e.beta),
        tc0: e.tc0.map(i16::from),
    };
    // SAFETY: the caller guarantees both footprints and the table.
    unsafe { pair(u, v, &edge) }
}

fn validate_h264_strengths(bs: [u8; 4]) {
    const HIGH_BITS: u32 = u32::from_ne_bytes([0xf8; 4]);
    const STRENGTH_BIAS: u32 = u32::from_ne_bytes([3; 4]);
    let packed = u32::from_ne_bytes(bs);
    // An input byte >= 8 already has a high bit. Otherwise adding three
    // to each byte never carries and sets a high bit exactly at 5..=7.
    assert!(
        (packed | packed.wrapping_add(STRENGTH_BIAS)) & HIGH_BITS == 0,
        "bS above 4"
    );
}

/// `if cond { a } else { b }` by mask, with no branch: the deblocking
/// edge checks alternate the direction from call to call.
fn select_usize(cond: bool, a: usize, b: usize) -> usize {
    let mask = 0usize.wrapping_sub(usize::from(cond));
    (a & mask) | (b & !mask)
}

/// Check an H.264 4:2:0 chroma edge against `dst` and resolve it to kernel
/// form. A vertical edge's lines may be transposed through 8-sample loads
/// (p3..q3), so its reach is checked as for luma; a horizontal one reads
/// only p1..q1.
pub(crate) fn h264_chroma_edge<T: nc_common::Sample>(
    dst: &PlaneViewMut<'_, T>,
    (x, y): (usize, usize),
    vertical: bool,
    e: &H264EdgeParams,
) -> Edge {
    let reach = if vertical { 4 } else { 2 };
    deblock_edge(
        dst,
        (x, y),
        vertical,
        reach,
        8,
        e.bs,
        e.tc0,
        (e.alpha, e.beta),
    )
}

/// Check an HEVC edge of `lines` lines (reading p3..q3) against `dst` and
/// resolve it to kernel form.
/// The kernel description of an HEVC deblocking edge of any sample type,
/// with thresholds already scaled to the depth.
#[inline]
pub(crate) fn hevc_edge_at<T: nc_common::Sample>(
    dst: &PlaneViewMut<'_, T>,
    (x, y): (usize, usize),
    vertical: bool,
    lines: usize,
    tc: [i16; 4],
    beta: i16,
) -> HevcEdge {
    let (w, h) = (dst.width(), dst.height());
    let inside = if vertical {
        x >= HEVC_REACH
            && x.checked_add(HEVC_REACH).is_some_and(|end| end <= w)
            && y.checked_add(lines).is_some_and(|end| end <= h)
    } else {
        y >= HEVC_REACH
            && y.checked_add(HEVC_REACH).is_some_and(|end| end <= h)
            && x.checked_add(lines).is_some_and(|end| end <= w)
    };
    assert!(inside, "deblocking edge reads outside the plane");
    let stride = dst.stride();
    let (across, along) = if vertical { (1, stride) } else { (stride, 1) };
    HevcEdge {
        base: y * stride + x,
        across,
        along,
        lines,
        tc,
        beta,
    }
}

/// The first q0 index of the AV2 edge segment at (`x`, `y`) of `dst` and
/// its steps across and along the edge.
///
/// # Panics
///
/// If a sample `filter` reads ([`Av2EdgeFilter::reach`]) lies outside the
/// plane.
fn av2_edge_steps<T: Sample>(
    dst: &PlaneViewMut<'_, T>,
    (x, y): (usize, usize),
    vertical: bool,
    filter: Av2EdgeFilter,
) -> (usize, usize, usize) {
    let (reach_p, reach_q) = filter.reach();
    let stride = dst.stride();
    let (across, along) = if vertical { (1, stride) } else { (stride, 1) };
    let (edge, extent, lines_end, lines_extent) = if vertical {
        (x, dst.width(), y + AV2_EDGE_LINES, dst.height())
    } else {
        (y, dst.height(), x + AV2_EDGE_LINES, dst.width())
    };
    assert!(
        edge >= reach_p && edge + reach_q <= extent && lines_end <= lines_extent,
        "AV2 deblocking edge at ({x}, {y}) reads outside the plane"
    );
    (y * stride + x, across, along)
}

impl Dsp {
    /// VVC luma deblocking across four lines, each p7..p0,q0..q7.
    /// # Panics
    /// If beta/tc are outside 8-bit ranges or a reach is neither 3 nor 7.
    pub fn vvc_deblock_luma(
        &self,
        edge: &mut [[u8; 16]; 4],
        beta: i32,
        tc: i32,
        lengths: [usize; 2],
    ) {
        assert!((0..=88).contains(&beta) && (0..=100).contains(&tc));
        if !lengths.iter().all(|&n| n == 3 || n == 7) {
            // Affine and narrow reaches: the scalar reference only.
            crate::deblock::vvc::vvc_deblock_luma(edge, beta, tc, lengths);
            return;
        }
        // SAFETY: per-instance table uses the supported ISA; buffers have fixed sizes.
        unsafe {
            (self.vvc_deblock.luma)(edge, beta, tc, lengths);
        }
    }

    /// Deblock one 4-line VVC luma segment in place (§8.8.3.6) whose first
    /// q0 sample is (`x`, `y`) of `dst`, at any reaches
    /// [`crate::vvc_deblock_luma`] accepts: for segments whose strength or
    /// reaches differ from the other half of their 8-line edge (affine
    /// sub-blocks).
    /// # Panics
    /// If a sample the lines read (p7..q7) lies outside the plane, or
    /// `beta`, `tc` or the reaches are out of range.
    pub fn vvc_deblock_luma_segment(
        &self,
        dst: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        vertical: bool,
        beta: i32,
        tc: i32,
        lengths: [usize; 2],
    ) {
        self.vvc_luma_lines(dst, (x, y), vertical, 4, beta, tc, lengths);
    }

    /// Deblock 8 VVC luma lines in place (§8.8.3.6): the two 4-line
    /// segments of the edge whose first q0 sample is (`x`, `y`) of `dst`,
    /// both between the same two coded blocks (one `β`, `tC` and pair of
    /// reaches). `vertical` edges separate horizontally adjacent samples.
    /// Each segment decides its own filter. All legal reaches run the ISA
    /// kernels, including five-sample affine reaches and narrow edges.
    /// # Panics
    /// If a sample the lines read (p7..q7) lies outside the plane, or
    /// `beta`, `tc` or a reach is out of range.
    pub fn vvc_deblock_luma_edge(
        &self,
        dst: &mut PlaneViewMut<'_>,
        (x, y): (usize, usize),
        vertical: bool,
        beta: i32,
        tc: i32,
        lengths: [usize; 2],
    ) {
        self.vvc_luma_lines(
            dst,
            (x, y),
            vertical,
            crate::deblock::vvc::EDGE_LINES,
            beta,
            tc,
            lengths,
        );
    }

    fn vvc_luma_lines(
        &self,
        dst: &mut PlaneViewMut<'_>,
        at: (usize, usize),
        vertical: bool,
        lines: usize,
        beta: i32,
        tc: i32,
        lengths: [usize; 2],
    ) {
        assert!((0..=88).contains(&beta) && (0..=100).contains(&tc));
        let edge = vvc_luma_edge_at(dst, at, vertical, lines, beta, tc, lengths);
        let kernel = if lines == 4 {
            self.vvc_deblock.luma_segment
        } else if lengths.iter().all(|&n| n == 3 || n == 7) {
            self.vvc_deblock.luma_edge
        } else {
            self.vvc_deblock.luma_extended
        };
        // SAFETY: the table matches this CPU; every sample the lines read
        // lies inside `dst` (checked by `vvc_luma_edge_at`), and the kernels
        // index slices.
        unsafe { kernel(dst.data_mut(), &edge) }
    }

    /// VVC chroma deblocking in place across 2, 4, 6 or 8 lines.
    /// Each two-line segment decides its own strong/weak filter; the edge
    /// shares `beta`, `tc`, block-size eligibility and CTU-boundary status.
    /// `at` is q0 of the first line; vertical edges cross a picture row.
    /// # Panics
    /// If p3..q3 of any declared line lies outside the plane, the line count
    /// is unsupported, or beta/tc are outside their 8-bit ranges.
    pub fn vvc_deblock_chroma_edge(
        &self,
        dst: &mut PlaneViewMut<'_>,
        at: (usize, usize),
        vertical: bool,
        lines: usize,
        beta: i32,
        tc: i32,
        large: bool,
        boundary: bool,
    ) {
        assert!((0..=88).contains(&beta) && (0..=100).contains(&tc));
        let edge = vvc_chroma_edge_at(dst, at, vertical, lines, beta, tc, (large, boundary));
        // Every correction clips to +/-tc, so zero cannot change a sample.
        if tc == 0 {
            return;
        }
        // SAFETY: the table matches this CPU, and every line's p3..q3
        // samples are inside dst (checked by `vvc_chroma_edge_at`); kernels
        // index slices.
        unsafe {
            (self.vvc_deblock.chroma_edge)(dst.data_mut(), &edge);
        }
    }

    /// Validated in-place four-line decisions for the depth-generic entry.
    pub(crate) fn vvc_deblock_chroma_quad_edge(
        &self,
        dst: &mut PlaneViewMut<'_>,
        (at, vertical): ((usize, usize), bool),
        lines: usize,
        (beta, tc): (i32, i32),
        (large, boundary): (bool, bool),
    ) {
        assert!(crate::deblock::vvc::thresholds_fit(
            beta,
            tc,
            BitDepth::EIGHT
        ));
        assert!(lines.is_multiple_of(crate::deblock::vvc::CHROMA_QUAD));
        let edge = vvc_chroma_edge_at(dst, at, vertical, lines, beta, tc, (large, boundary));
        if tc != 0 {
            // SAFETY: the supported ISA table and full groups of four lines
            // were checked before dispatch. The builder validated p3..q3.
            unsafe { (self.vvc_deblock.chroma_quad_edge)(dst.data_mut(), &edge) };
        }
    }

    /// VVC chroma deblocking across two lines, each p3..p0,q0..q3.
    /// # Panics
    /// If beta/tc are outside 8-bit ranges.
    pub fn vvc_deblock_chroma(
        &self,
        edge: &mut [[u8; 8]; 2],
        beta: i32,
        tc: i32,
        large: bool,
        boundary: bool,
    ) {
        assert!((0..=88).contains(&beta) && (0..=100).contains(&tc));
        // SAFETY: per-instance table uses the supported ISA; buffers have fixed sizes.
        unsafe {
            (self.vvc_deblock.chroma)(edge, beta, tc, large, boundary);
        }
    }
}

/// The [`crate::deblock::vvc::VvcLumaEdge`] of `lines` luma lines whose
/// first q0 sample is (`x`, `y`) of `dst`, after checking the reaches and
/// that every sample the lines read (p7..q7) lies inside the plane; `beta`
/// and `tc` are the caller's to check (their range depends on the depth).
#[allow(clippy::too_many_arguments)]
pub(crate) fn vvc_luma_edge_at<T: nc_common::Sample>(
    dst: &PlaneViewMut<'_, T>,
    (x, y): (usize, usize),
    vertical: bool,
    lines: usize,
    beta: i32,
    tc: i32,
    lengths: [usize; 2],
) -> crate::deblock::vvc::VvcLumaEdge {
    use crate::deblock::vvc::LUMA_REACH;
    assert!(
        lengths == [1, 1] || lengths == [2, 2] || lengths.iter().all(|&n| matches!(n, 3 | 5 | 7))
    );
    let (w, h) = (dst.width(), dst.height());
    let inside = if vertical {
        x >= LUMA_REACH
            && x.checked_add(LUMA_REACH).is_some_and(|end| end <= w)
            && y.checked_add(lines).is_some_and(|end| end <= h)
    } else {
        y >= LUMA_REACH
            && y.checked_add(LUMA_REACH).is_some_and(|end| end <= h)
            && x.checked_add(lines).is_some_and(|end| end <= w)
    };
    assert!(inside, "deblocking edge reads outside the plane");
    let stride = dst.stride();
    let (across, along) = if vertical { (1, stride) } else { (stride, 1) };
    crate::deblock::vvc::VvcLumaEdge {
        base: y * stride + x,
        lines,
        across,
        along,
        beta,
        tc,
        lengths,
    }
}

/// The [`crate::deblock::vvc::ChromaEdge`] of `lines` chroma lines whose
/// first q0 sample is (`x`, `y`) of `dst`, after checking the line count
/// and that p3..q3 of every line lies inside the plane; `beta` and `tc`
/// are the caller's to check (their range depends on the depth).
pub(crate) fn vvc_chroma_edge_at<T: nc_common::Sample>(
    dst: &PlaneViewMut<'_, T>,
    (x, y): (usize, usize),
    vertical: bool,
    lines: usize,
    beta: i32,
    tc: i32,
    (large, boundary): (bool, bool),
) -> crate::deblock::vvc::ChromaEdge {
    use crate::deblock::samples::{Edge, LANES, REACH};
    assert!(lines > 0 && lines <= LANES && lines.is_multiple_of(2));
    let (width, height) = (dst.width(), dst.height());
    let inside = if vertical {
        x >= REACH
            && x.checked_add(REACH).is_some_and(|end| end <= width)
            && y.checked_add(lines).is_some_and(|end| end <= height)
    } else {
        y >= REACH
            && y.checked_add(REACH).is_some_and(|end| end <= height)
            && x.checked_add(lines).is_some_and(|end| end <= width)
    };
    assert!(inside, "chroma deblocking edge reads outside the plane");
    let stride = dst.stride();
    let (across, along) = if vertical { (1, stride) } else { (stride, 1) };
    crate::deblock::vvc::ChromaEdge {
        samples: Edge {
            base: y * stride + x,
            across,
            along,
            lines,
        },
        beta,
        tc,
        large,
        boundary,
    }
}
