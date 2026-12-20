//! [`Dsp`] intra prediction of every codec: AV1 / AV2 directional, filter and
//! palette prediction, VP9, H.264 4x4 / 8x8 (with their SATD searches), HEVC
//! angular and planar, and VVC.

use super::{Dsp, MEDIUM_RECT_SAMPLES, RECT_PREDICTION_SAMPLES, SMALL_RECT_SAMPLES, check_covers};
use crate::block::BlockSize;
use crate::cpu::Isa;
use nc_common::{BitDepth, PlaneView, PlaneViewMut, Sample};

impl Dsp {
    /// Fill a checked destination from an eight-colour palette.
    ///
    /// Each byte index or packed nibble must be in 0..8.
    /// # Panics
    /// If the index rows do not cover `dst` or a packed row has odd width.
    pub fn palette_predict<T: Sample>(
        &self,
        dst: &mut PlaneViewMut<'_, T>,
        colors: &[T; 8],
        indices: crate::PaletteIndices<'_>,
    ) {
        crate::intra::palette::expand(self.isa, dst, colors, indices);
    }

    /// AV2 intra prediction of a `side`×`side` raster `dst` from `edges`,
    /// as [`Av2IntraEdges::predict`] but with this ISA's run and smooth
    /// kernels.
    ///
    /// # Panics
    ///
    /// As [`Av2IntraEdges::predict`].
    ///
    /// [`Av2IntraEdges::predict`]: crate::intra::shared::av2::Av2IntraEdges::predict
    pub fn av2_intra_predict(
        &self,
        edges: &mut crate::intra::shared::av2::Av2IntraEdges,
        predictor: crate::intra::shared::av2::Av2Predictor,
        side: usize,
        dst: &mut [u8],
    ) {
        edges.predict_with(&self.av2_intra, predictor, side, dst);
    }

    /// AV2 intra prediction that the intra edge filter or bi-prediction
    /// changes, from the transform [`Av2ToolEdges::start`] began, with
    /// this ISA's kernels.
    ///
    /// # Panics
    ///
    /// Before a start, if `dst` is not the transform's `side * side`, or a
    /// directional angle is outside (0, 270) or is 90 or 180.
    ///
    /// [`Av2ToolEdges::start`]: crate::intra::shared::av2::Av2ToolEdges::start
    pub fn av2_intra_predict_tools(
        &self,
        edges: &mut crate::intra::shared::av2::Av2ToolEdges,
        predictor: crate::intra::shared::av2::Av2ToolPredictor,
        dst: &mut [u8],
    ) {
        edges.predict_with(&self.av2_intra, predictor, dst);
    }

    /// AV1 filter intra prediction, as
    /// [`IntraEdges::predict_filter`](crate::intra::shared::IntraEdges::predict_filter)
    /// but with this ISA's patch kernel.
    ///
    /// # Panics
    ///
    /// As `IntraEdges::predict_filter`.
    pub fn av1_intra_predict_filter(
        &self,
        edges: &crate::intra::shared::IntraEdges,
        mode: crate::intra::shared::filter::FilterIntraMode,
        dst: &mut nc_common::PlaneViewMut<'_>,
    ) {
        #[cfg(target_arch = "aarch64")]
        if self.isa.has_neon()
            && crate::intra::av1::neon_filter::try_predict(
                (edges.above_row(), edges.left_column(), edges.corner()),
                (edges.size(), edges.size()),
                mode.symbol(),
                dst,
            )
        {
            return;
        }
        #[cfg(target_arch = "x86_64")]
        if self.isa == Isa::Avx512 {
            // SAFETY: the table was built for the full Ice Lake feature set.
            if unsafe {
                crate::intra::av1::avx512_filter::try_predict(
                    (edges.above_row(), edges.left_column(), edges.corner()),
                    (edges.size(), edges.size()),
                    mode.symbol(),
                    dst,
                )
            } {
                return;
            }
        }
        let kernel = self.av1_filter_intra;
        edges.predict_filter_with(
            // SAFETY: the table was built for a supported ISA; the kernel
            // indexes the grid, whose side `predict_filter_with` checked.
            |grid, width, height, mode| unsafe { kernel(grid, width, height, mode) },
            mode,
            dst,
        );
    }

    /// AV1 directional prediction of a square, as
    /// [`IntraEdges::predict_angle`](crate::intra::shared::IntraEdges::predict_angle)
    /// but with this ISA's kernels.
    ///
    /// # Panics
    ///
    /// As `IntraEdges::predict_angle`.
    pub fn av1_intra_predict_angle(
        &self,
        edges: &crate::intra::shared::IntraEdges,
        angle: u16,
        dst: &mut nc_common::PlaneViewMut<'_>,
    ) {
        #[cfg(target_arch = "x86_64")]
        {
            use crate::intra::shared::{
                IntraMode,
                directional::{HORIZONTAL, VERTICAL},
            };
            if matches!(self.isa, Isa::Avx2 | Isa::Avx512) && matches!(angle, VERTICAL | HORIZONTAL)
            {
                let mode = if angle == VERTICAL {
                    IntraMode::Vertical
                } else {
                    IntraMode::Horizontal
                };
                // SAFETY: this is an axial mode and the checked table supports AVX2.
                unsafe { edges.predict_byte_axis(mode, dst) };
                return;
            }
        }
        // SAFETY: the table was built for a supported ISA; the kernel
        // checks the angle and the destination as the scalar code does.
        unsafe { (self.av1_directional)(edges, angle, dst) }
    }

    /// AV1 intra prediction of a square in `mode`, as
    /// [`IntraEdges::predict`](crate::intra::shared::IntraEdges::predict)
    /// but with this ISA's directional, smooth and Paeth kernels.
    ///
    /// # Panics
    ///
    /// As `IntraEdges::predict`.
    pub fn av1_intra_predict(
        &self,
        edges: &crate::intra::shared::IntraEdges,
        mode: crate::intra::shared::IntraMode,
        dst: &mut nc_common::PlaneViewMut<'_>,
    ) {
        use crate::intra::shared::IntraMode;
        match mode {
            IntraMode::Paeth
            | IntraMode::Smooth
            | IntraMode::SmoothVertical
            | IntraMode::SmoothHorizontal => {
                // SAFETY: the table was built for a supported ISA; the
                // kernel checks the destination as the scalar code does.
                unsafe { (self.av1_smooth_paeth)(edges, mode, dst) }
            }
            IntraMode::D45
            | IntraMode::D135
            | IntraMode::D113
            | IntraMode::D157
            | IntraMode::D203
            | IntraMode::D67 => {
                let angle = mode.nominal_angle().expect("oblique modes have an angle");
                self.av1_intra_predict_angle(edges, angle, dst);
            }
            IntraMode::Dc | IntraMode::Vertical | IntraMode::Horizontal => {
                #[cfg(target_arch = "x86_64")]
                if matches!(self.isa, Isa::Avx2 | Isa::Avx512) {
                    // SAFETY: the match picked an axial mode and the table supports AVX2.
                    unsafe { edges.predict_byte_axis(mode, dst) };
                    return;
                }
                edges.predict(mode, dst);
            }
        }
    }

    /// AV1 intra prediction of any block shape, as
    /// [`BlockEdges::predict`](crate::intra::shared::av1_block::BlockEdges::predict)
    /// but with this ISA's kernels for square blocks.
    ///
    /// # Panics
    ///
    /// As `BlockEdges::predict`.
    pub fn av1_intra_predict_block(
        &self,
        edges: &crate::intra::shared::av1_block::BlockEdges,
        kind: crate::intra::shared::av1_block::IntraKind,
        dst: &mut nc_common::PlaneViewMut<'_>,
    ) {
        use crate::intra::shared::av1_block::{Square, ZoneBlock};
        #[cfg(target_arch = "x86_64")]
        if matches!(self.isa, Isa::Avx2 | Isa::Avx512)
            // SAFETY: the checked table supports AVX2.
            && unsafe { edges.try_byte_axis(kind, dst) }
        {
            return;
        }
        let intra = &self.high.av1_intra;
        let zones = intra.zones_u8.map(|kernel| {
            move |block: &ZoneBlock<'_, u8>, dst: &mut nc_common::PlaneViewMut<'_>| {
                // SAFETY: `self.high` matches this CPU's supported ISA; the
                // kernel checks that the block fits.
                unsafe { kernel(block, dst) }
            }
        });
        edges.predict_full(
            |square, prediction, dst| match prediction {
                Square::Angle(angle) => self.av1_intra_predict_angle(square, angle, dst),
                Square::Mode(mode) => self.av1_intra_predict(square, mode, dst),
            },
            // SAFETY: `self.high` matches this CPU's supported ISA.
            |e, dst| unsafe { (intra.paeth_u8)(e, dst) },
            // SAFETY: `self.high` matches this CPU's supported ISA.
            |e, k, dst| unsafe { (intra.smooth_u8)(e, k, dst) },
            // SAFETY: `self.high` matches this CPU's supported ISA.
            |win, weight, out| unsafe { (intra.run_u8)(win, weight, out) },
            |_, _, _| false,
            zones.as_ref().map(|kernel| kernel as _),
            kind,
            dst,
        );
    }

    /// AV1 filter intra of any block shape up to 32x32, as
    /// [`BlockEdges::predict_filter`](crate::intra::shared::av1_block::BlockEdges::predict_filter)
    /// but with this ISA's patch kernel.
    ///
    /// # Panics
    ///
    /// As `BlockEdges::predict_filter`.
    pub fn av1_intra_predict_filter_block(
        &self,
        edges: &crate::intra::shared::av1_block::BlockEdges,
        mode: crate::intra::shared::filter::FilterIntraMode,
        dst: &mut nc_common::PlaneViewMut<'_>,
    ) {
        #[cfg(target_arch = "aarch64")]
        if self.isa.has_neon() {
            let (above, left, corner) = edges.edges();
            if crate::intra::av1::neon_filter::try_predict(
                (above, left, corner),
                edges.shape(),
                mode.symbol(),
                dst,
            ) {
                return;
            }
        }
        #[cfg(target_arch = "x86_64")]
        if self.isa == Isa::Avx512 {
            let (above, left, corner) = edges.edges();
            // SAFETY: the table was built for the full Ice Lake feature set.
            if unsafe {
                crate::intra::av1::avx512_filter::try_predict(
                    (above, left, corner),
                    edges.shape(),
                    mode.symbol(),
                    dst,
                )
            } {
                return;
            }
        }
        let kernel = self.av1_filter_intra;
        edges.predict_filter_with(
            // SAFETY: the table was built for a supported ISA; the kernel
            // indexes the grid, whose sides `predict_filter_with` checked.
            |grid, width, height, mode| unsafe { kernel(grid, width, height, mode) },
            mode,
            dst,
        );
    }
}

impl Dsp {
    /// VP9 intra prediction of a `side`x`side` transform block (4, 8, 16 or
    /// 32) from its gathered `edges` into `out` (row stride `side`).
    ///
    /// # Panics
    ///
    /// If `side` is not a VP9 transform side or `out` is shorter than
    /// `side * side`.
    pub fn vp9_intra_predict(
        &self,
        mode: crate::Vp9IntraMode,
        side: usize,
        edges: &crate::Vp9IntraEdges,
        out: &mut [u8],
    ) {
        assert!(matches!(side, 4 | 8 | 16 | 32), "VP9 transform side {side}");
        debug_assert!(
            side == 4
                || edges.above[side + 1..=2 * side]
                    .iter()
                    .all(|&s| s == edges.above[side]),
            "VP9 above-right samples must repeat the last above sample past 4x4"
        );
        let out = &mut out[..side * side];
        // SAFETY: the table matches the checked CPU ISA; kernels index only
        // within `out` and the fixed-size edge arrays.
        unsafe { (self.vp9_intra)(mode, side, edges, out) }
    }

    /// Prepare the adjacent averages shared by H.264 4×4 intra modes.
    #[must_use]
    #[inline]
    pub fn h264_intra_4x4_prepare(
        &self,
        edges: crate::H264Intra4x4Edges,
    ) -> crate::H264Intra4x4Refs {
        self.h264_intra_4x4.prepare(edges)
    }

    /// Predict an H.264 4×4 intra block from its prepared border.
    ///
    /// The caller checks which modes have the required neighbours.
    #[must_use]
    #[inline]
    pub fn h264_intra_4x4(&self, refs: &crate::H264Intra4x4Refs, mode: u8) -> [u8; 16] {
        self.h264_intra_4x4.predict(refs, mode)
    }

    /// The SATD of all nine H.264 4×4 intra predictions against the 4×4
    /// source `src`, by `Intra4x4PredMode`: each equals [`Self::satd`] of
    /// the mode's prediction ([`Self::h264_intra_4x4`]). One call per
    /// block shares the border and the transform work across the modes.
    /// Modes the neighbours do not allow get a value to ignore.
    ///
    /// # Panics
    ///
    /// If `src` is smaller than 4×4.
    #[must_use]
    #[inline]
    pub fn h264_intra_4x4_satd_all(
        &self,
        src: &PlaneView<'_>,
        refs: &crate::H264Intra4x4Refs,
    ) -> [u32; 9] {
        self.h264_intra_4x4.satd_all(src, refs)
    }

    /// Predict one H.264 4×4 intra mode from its raw border.
    ///
    /// The caller checks which modes have the required neighbours.
    #[must_use]
    #[inline]
    pub fn h264_intra_4x4_single(&self, edges: crate::H264Intra4x4Edges, mode: u8) -> [u8; 16] {
        self.h264_intra_4x4.single(edges, mode)
    }

    /// H.264 `Intra_8x8` prediction (§8.3.2.2) in `Intra8x8PredMode` `mode`
    /// from the filtered references `refs` into `out` (raster, stride 8).
    ///
    /// # Panics
    ///
    /// If `refs` lacks samples `mode` reads ([`crate::H264Intra8x8Refs::allows`]).
    #[inline]
    pub fn h264_intra_8x8(&self, refs: &crate::H264Intra8x8Refs, mode: u8, out: &mut [u8; 64]) {
        assert!(
            refs.allows(mode),
            "Intra_8x8 mode {mode} without its samples"
        );
        // SAFETY: the table matches the checked CPU ISA; kernels index only
        // within the fixed-size border and output.
        unsafe { (self.h264_intra_8x8)(refs, mode, out) }
    }

    /// The 8x8 SATD ([`Self::satd`]) of each H.264 `Intra_8x8` mode's
    /// prediction from `refs` against `src`, indexed by `Intra8x8PredMode`,
    /// in one call: the encoder's mode ranking. Modes `refs` does not allow
    /// ([`crate::H264Intra8x8Refs::allows`]) get unspecified values.
    ///
    /// # Panics
    ///
    /// If `src` is smaller than 8x8.
    #[must_use]
    pub fn h264_intra_8x8_satd(
        &self,
        refs: &crate::H264Intra8x8Refs,
        src: &PlaneView<'_>,
    ) -> [u32; 9] {
        check_covers(
            BlockSize::new(8, 8).expect("8x8 is a kernel size"),
            src,
            "source",
        );
        // SAFETY: the view covers 8x8 (checked above) and the table matches
        // the checked CPU ISA.
        unsafe { (self.h264_intra_8x8_satd)(refs, src.data().as_ptr(), src.stride()) }
    }

    /// HEVC angular intra lines (§8.4.4.2.6) of an `n`x`n` block: `refs[n +
    /// i]` is the main reference `ref[i]` for `i` in `−n..=2n`; line `j` of
    /// `out` (a row for vertical modes, a column for horizontal ones) is the
    /// main reference projected at `(j + 1) · angle / 32`.
    ///
    /// # Panics
    ///
    /// If `n` is not 4, 8, 16 or 32, `angle` is outside −32..=32, `refs` is
    /// not `3n + 1` samples long, or `out` is shorter than `n * n`.
    pub fn hevc_intra_angular(&self, refs: &[u8], n: usize, angle: i32, out: &mut [u8]) {
        use crate::intra::hevc::MAX_ANGLE;
        assert!(matches!(n, 4 | 8 | 16 | 32), "HEVC intra side {n}");
        assert!(
            (-MAX_ANGLE..=MAX_ANGLE).contains(&angle),
            "HEVC angle {angle}"
        );
        assert_eq!(refs.len(), 3 * n + 1, "HEVC main reference length");
        let out = &mut out[..n * n];
        // SAFETY: the table matches the checked CPU ISA; kernels index only
        // within the checked slices.
        unsafe { (self.hevc_intra.angular)(refs, n, angle, out) }
    }

    /// HEVC planar intra prediction (§8.4.4.2.4) of an `n`x`n` block into
    /// `out` (row stride `n`).
    ///
    /// # Panics
    ///
    /// If `n` is not 4, 8, 16 or 32, an edge is shorter than `n`, or `out`
    /// is shorter than `n * n`.
    pub fn hevc_intra_planar(&self, edges: &crate::HevcPlanarEdges<'_>, n: usize, out: &mut [u8]) {
        assert!(matches!(n, 4 | 8 | 16 | 32), "HEVC intra side {n}");
        let edges = crate::HevcPlanarEdges {
            above: &edges.above[..n],
            left: &edges.left[..n],
            ..*edges
        };
        let out = &mut out[..n * n];
        // SAFETY: as for `hevc_intra_angular`.
        unsafe { (self.hevc_intra.planar)(&edges, n, out) }
    }
}

impl Dsp {
    /// VVC planar/DC/angular prediction and PDPC using prepared (possibly smoothed)
    /// references. `top` and `left` exclude the corner and include the far
    /// endpoint at index `side`. Angular modes require `2*side` samples per edge;
    /// the codec must apply any required integer-slope reference smoothing.
    /// # Panics
    /// If side/direction is unsupported, buffers are short or references are not bytes.
    pub fn vvc_intra_predict(
        &self,
        side: usize,
        mode: crate::VvcIntraMode,
        top: &[i32],
        left: &[i32],
        corner: i32,
        out: &mut [u8],
    ) {
        self.vvc_intra_predict_checked(side, mode, top, left, corner, false, out);
    }

    /// VVC rectangular prediction from substituted, optionally smoothed references.
    /// Each edge contains twice its block dimension, excluding `corner`.
    /// Square blocks retain the existing dispatched predictor.
    /// # Panics
    /// If dimensions are not powers of two in 2..=64, the direction is invalid,
    /// buffers are short, or reference samples are outside the byte range.
    pub fn vvc_intra_predict_rect(
        &self,
        (width, height): (usize, usize),
        mode: crate::VvcIntraMode,
        top: &[i32],
        left: &[i32],
        corner: i32,
        out: &mut [u8],
    ) {
        let (top, left) = crate::intra::vvc::check_rect(
            (width, height),
            mode,
            (top, left, corner),
            out.len(),
            BitDepth::EIGHT,
        );
        let large_core = width == 64
            && height == 64
            && self.isa() != Isa::Scalar
            && !matches!(mode, crate::VvcIntraMode::Angular { .. });
        if large_core || crate::intra::vvc::square_kernel_fits((width, height)) {
            // SAFETY: dimensions, direction, reference range and all buffer
            // lengths were checked above; the table matches the selected ISA.
            unsafe {
                (self.vvc_intra)(width, mode, top, left, corner, false, out);
            }
        } else if self.isa() == Isa::Scalar {
            crate::intra::vvc::rectangular::predict(
                width,
                height,
                mode,
                top,
                left,
                corner,
                out,
                BitDepth::EIGHT,
            );
        } else {
            // Rectangles have no 8-bit lane kernel: the 16-bit lane one
            // predicts at 8 bits (its samples fit a byte) and is narrowed.
            // The scalar reference cost 75 % of the extra instructions of
            // VVC's key shape search (docs/handoff/vvc.md "Intra multi-type
            // tree").
            let mut rect = |wide: &mut [u16]| {
                // SAFETY: `check_rect` validated dimensions, mode, reference
                // range and slice bounds; the table matches the selected ISA.
                unsafe {
                    (self.high.vvc_recon.intra_rect)(
                        width,
                        height,
                        mode,
                        top,
                        left,
                        corner,
                        wide,
                        BitDepth::EIGHT,
                    );
                }
                // The kernel clips to the 8-bit maximum: every value fits.
                for (sample, &value) in out.iter_mut().zip(wide.iter()) {
                    *sample = value as u8;
                }
            };
            // A buffer of the block's size class: zeroing the largest one
            // on every call cost more than the prediction (callgrind).
            let area = width * height;
            if area <= SMALL_RECT_SAMPLES {
                rect(&mut [0u16; SMALL_RECT_SAMPLES][..area]);
            } else if area <= MEDIUM_RECT_SAMPLES {
                rect(&mut [0u16; MEDIUM_RECT_SAMPLES][..area]);
            } else {
                rect(&mut [0u16; RECT_PREDICTION_SAMPLES][..area]);
            }
        }
    }

    /// [`Self::vvc_intra_predict`] in the kernel's natural orientation:
    /// horizontal angular directions (2..=33) may come out transposed,
    /// which the result reports. For costs that are transpose invariant
    /// (SATD of square blocks against the transposed source), this skips
    /// the transposing store.
    /// # Panics
    /// As [`Self::vvc_intra_predict`].
    #[must_use]
    pub fn vvc_intra_predict_oriented(
        &self,
        side: usize,
        mode: crate::VvcIntraMode,
        top: &[i32],
        left: &[i32],
        corner: i32,
        out: &mut [u8],
    ) -> bool {
        self.vvc_intra_predict_checked(side, mode, top, left, corner, true, out)
    }

    /// Predict in the natural orientation using validated edges borrowed
    /// across a VVC direction search.
    ///
    /// # Panics
    /// If the direction is invalid or `out` is shorter than one block.
    #[must_use]
    pub fn vvc_intra_predict_oriented_with_refs(
        &self,
        mode: crate::VvcIntraMode,
        refs: crate::VvcIntraRefs<'_>,
        out: &mut [u8],
    ) -> bool {
        if let crate::VvcIntraMode::Angular { direction, .. } = mode {
            crate::intra::vvc::check_direction(direction);
        }
        let (side, top, left, corner) = refs.parts();
        assert!(out.len() >= side * side);
        // SAFETY: the ISA, borrowed reference edges, direction and output
        // bounds have been checked.
        unsafe { (self.vvc_intra)(side, mode, top, left, corner, true, out) }
    }

    #[allow(clippy::too_many_arguments)]
    fn vvc_intra_predict_checked(
        &self,
        side: usize,
        mode: crate::VvcIntraMode,
        top: &[i32],
        left: &[i32],
        corner: i32,
        transposed_ok: bool,
        out: &mut [u8],
    ) -> bool {
        crate::intra::vvc::check_square(
            side,
            mode,
            (top, left, corner),
            out.len(),
            BitDepth::EIGHT,
        );
        // SAFETY: the table matches the supported ISA, all slice bounds checked above.
        unsafe { (self.vvc_intra)(side, mode, top, left, corner, transposed_ok, out) }
    }
}
