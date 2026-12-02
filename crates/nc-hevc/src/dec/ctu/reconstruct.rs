//! Reconstruction of residual blocks (HEVC §8.6): scaling of levels (narrow
//! and extended-range), the inverse transform or transform bypass, residual
//! DPCM and cross-component paths, and intra prediction.

use super::super::params::{FLAT_SCALE, Sps, chroma_qp, qp_bd_offset};
use super::super::picture::flag;
use super::super::residual::{Coded, LOG2_TRANSFORM_RANGE};
use super::{
    CROSS_COMPONENT_SHIFT, Cu, LEVEL_SCALE, RESIDUAL_BITS, ROTATED_SIZE, SCALING_SHIFT_ABOVE,
    SCALING_SHIFT_BELOW, SegmentDecoder, TRANSFORM_SKIP_SHIFT_BELOW,
};
use crate::predict;
use crate::predict::Sides;
use crate::quant::MAX_CHROMA_QPI;
use nc_common::PlaneIndex;
use nc_dsp::Pixel;

/// What a block's residual has to do with cross-component prediction
/// (§7.3.8.12): nothing, kept for the chroma blocks of its transform unit
/// (luma, when the PPS enables the tool), or scaled into a chroma
/// residual (`ResScaleVal`, not 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CrossComponent {
    None,
    KeepLuma,
    Scale(i32),
}

/// Where a block's residual comes from in [`SegmentDecoder::reconstruct_general`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResidualSource {
    /// No coded residual (a chroma block of cross-component prediction).
    Zero,
    /// `cu_transquant_bypass_flag`: the levels.
    Bypass,
    TransformSkip,
    Transform(nc_dsp::HevcTransform),
}

/// The direction RDPCM accumulates an untransformed residual in (§8.6.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rdpcm {
    Horizontal,
    Vertical,
}

/// Residual arithmetic beyond the 16-bit kernels (§7.4.9.11, §8.6.2 to
/// §8.6.4): with `extended_precision_processing_flag`, or samples deeper
/// than 12 bits. Levels are `i32` and the inverse transform is the 64-bit
/// normative one ([`crate::transform::inverse_extended`]).
#[derive(Debug, Clone, Copy)]
pub(in crate::dec) struct WideRange {
    /// `extended_precision_processing_flag`.
    pub(super) extended: bool,
    /// `log2TransformRange` of luma and chroma: `CoeffMin = −2^range`.
    pub(super) log2_range: [u32; 2],
    /// The inverse transform's second shift of luma and chroma: `Max(20 −
    /// BitDepth, extended ? 11 : 0)`.
    second_shift: [u32; 2],
}

/// The deepest samples the 16-bit residual path takes (the depth its
/// kernels and transform-skip shifts are sized for).
const NARROW_MAX_BIT_DEPTH: u32 = 12;

/// `log2TransformRange = Max(15, BitDepth + EXTENDED_RANGE_ABOVE_DEPTH)`
/// with extended precision (§7.4.9.11).
const EXTENDED_RANGE_ABOVE_DEPTH: u32 = 6;

/// The smallest second inverse-transform shift with extended precision
/// (§8.6.4.2).
const EXTENDED_MIN_SECOND_SHIFT: u32 = 11;

impl WideRange {
    /// The wide arithmetic of `sps`, `None` when the 16-bit path holds it.
    pub fn of(sps: &Sps) -> Option<Self> {
        let depths = [sps.depths.luma, sps.depths.chroma];
        let extended = sps.range.extended_precision;
        if !extended && depths.iter().all(|d| d.bits() <= NARROW_MAX_BIT_DEPTH) {
            return None;
        }
        Some(Self {
            extended,
            log2_range: depths.map(|d| {
                if extended {
                    LOG2_TRANSFORM_RANGE.max(d.bits() + EXTENDED_RANGE_ABOVE_DEPTH)
                } else {
                    LOG2_TRANSFORM_RANGE
                }
            }),
            second_shift: depths.map(|d| {
                let min = if extended {
                    EXTENDED_MIN_SECOND_SHIFT
                } else {
                    0
                };
                (RESIDUAL_BITS - d.bits()).max(min)
            }),
        })
    }

    /// `CoeffMin`, `CoeffMax` of component `c`.
    fn coeff_range(self, c: usize) -> (i32, i32) {
        let range = self.log2_range[usize::from(c > 0)];
        (-(1 << range), (1 << range) - 1)
    }

    /// `tsShift` and `bdShift` of a transform-skip block of side `2^log2`
    /// in component `c` (§8.6.4.2).
    fn transform_skip_shifts(self, c: usize, log2: u8) -> (u32, u32) {
        let second = self.second_shift[usize::from(c > 0)];
        let base = if self.extended {
            TRANSFORM_SKIP_SHIFT_BELOW.min(second - 2)
        } else {
            TRANSFORM_SKIP_SHIFT_BELOW
        };
        (base + u32::from(log2), second)
    }
}

impl<T: Pixel> SegmentDecoder<'_, '_, T> {
    /// Scaling and transformation of the parsed levels (§8.6.2–§8.6.4),
    /// added to the prediction in the picture. DCT and DST blocks go
    /// through the DSP's fused inverse-and-add (all-zero, DC-only and
    /// zero-region shortcuts inside); transform skip, lossless bypass and
    /// residuals that cross-component prediction reads or changes, all
    /// rare, build the residual first ([`Self::reconstruct_general`]).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn reconstruct(
        &mut self,
        cu: &Cu,
        (x, y): (usize, usize),
        log2: u8,
        c: usize,
        parsed: Coded,
        intra_mode: Option<u8>,
        cross: CrossComponent,
    ) {
        let n = 1usize << log2;
        let count = n * n;
        let intra = intra_mode.is_some();
        let transform_skip = parsed.transform_skip;
        let wide = self.cx.wide;
        let extent = if cu.bypass {
            (n, n)
        } else if let Some(wide) = wide {
            self.scale_wide_levels(log2, c, (intra, transform_skip), wide);
            (n, n)
        } else {
            self.scale_levels(log2, c, intra, transform_skip)
        };
        let source = if cu.bypass {
            ResidualSource::Bypass
        } else if transform_skip {
            ResidualSource::TransformSkip
        } else {
            let kind =
                crate::transform::kind(log2, intra && c == 0).expect("transform sizes 4..32");
            if cross == CrossComponent::None && wide.is_none() {
                let depth = self.cx.depths.plane(c);
                let mut dst = self
                    .pic
                    .samples
                    .plane_mut(PlaneIndex::ALL[c])
                    .region_mut(x as isize, y as isize, n, n)
                    .expect("transform blocks lie inside the picture");
                self.cx.dsp.at(depth).hevc_inverse_add(
                    kind,
                    &self.s.levels[..count],
                    extent,
                    &mut dst,
                );
                return;
            }
            ResidualSource::Transform(kind)
        };
        // RDPCM of untransformed residuals (§8.6.2): implicit for intra
        // modes 10 and 26, explicit for inter blocks.
        let range = &self.cx.sps.range;
        let rdpcm = if source == ResidualSource::Bypass || source == ResidualSource::TransformSkip {
            match intra_mode {
                Some(predict::HORIZONTAL) if range.implicit_rdpcm => Some(Rdpcm::Horizontal),
                Some(predict::VERTICAL) if range.implicit_rdpcm => Some(Rdpcm::Vertical),
                Some(_) => None,
                None => parsed.explicit_rdpcm.map(|vertical| {
                    if vertical {
                        Rdpcm::Vertical
                    } else {
                        Rdpcm::Horizontal
                    }
                }),
            }
        } else {
            None
        };
        self.reconstruct_general(cu, (x, y), log2, c, source, rdpcm, cross);
    }

    /// The residual of a block built in full, then added (`Clip1`):
    /// transform skip (`tsShift = 5 + Log2(nTbS)`, `bdShift = 20 −
    /// BitDepth`, §8.6.4.2), lossless bypass, or the inverse transform of
    /// a block whose residual cross-component prediction reads; then the
    /// 180° rotation of 4x4 intra residuals
    /// (`transform_skip_rotation_enabled_flag`), RDPCM (§8.6.2) and
    /// cross-component prediction (§8.6.6). Kept out of line: inlined
    /// into the block decoder it pushed the residual parser out of it (+1 %
    /// decode instructions, callgrind on a 720p stream of ours,
    /// 2026-11-15).
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn reconstruct_general(
        &mut self,
        cu: &Cu,
        (x, y): (usize, usize),
        log2: u8,
        c: usize,
        source: ResidualSource,
        rdpcm: Option<Rdpcm>,
        cross: CrossComponent,
    ) {
        let n = 1usize << log2;
        let count = n * n;
        let depth = self.cx.depths.plane(c);
        let wide = self.cx.wide;
        let levels = &self.s.levels[..count];
        let wide_levels = &self.s.wide_levels[..count];
        let residual = &mut self.s.residual[..count];
        match source {
            ResidualSource::Zero => residual.fill(0),
            ResidualSource::Bypass | ResidualSource::TransformSkip => {
                let rotate =
                    self.cx.sps.range.transform_skip_rotation && n == ROTATED_SIZE && cu.intra;
                let shifts = (source == ResidualSource::TransformSkip).then(|| match wide {
                    Some(wide) => wide.transform_skip_shifts(c, log2),
                    None => (
                        TRANSFORM_SKIP_SHIFT_BELOW + u32::from(log2),
                        RESIDUAL_BITS - depth.bits(),
                    ),
                });
                if wide.is_some() {
                    untransformed(wide_levels, residual, rotate, shifts);
                } else {
                    untransformed(levels, residual, rotate, shifts);
                }
            }
            ResidualSource::Transform(kind) => {
                if let Some(wide) = wide {
                    let shift = wide.second_shift[usize::from(c > 0)];
                    let range = wide.coeff_range(c);
                    crate::transform::inverse_extended(kind, wide_levels, residual, range, shift);
                } else {
                    let transformed = &mut self.s.transformed[..count];
                    self.cx
                        .dsp
                        .at(depth)
                        .hevc_inverse(kind, levels, transformed);
                    for (r, &t) in residual.iter_mut().zip(transformed.iter()) {
                        *r = i32::from(t);
                    }
                }
            }
        }
        match rdpcm {
            Some(Rdpcm::Horizontal) => {
                for row in residual.chunks_exact_mut(n) {
                    for i in 1..n {
                        row[i] += row[i - 1];
                    }
                }
            }
            Some(Rdpcm::Vertical) => {
                for i in n..count {
                    residual[i] += residual[i - n];
                }
            }
            None => {}
        }
        match cross {
            CrossComponent::None => {}
            CrossComponent::KeepLuma => self.s.luma_residual[..count].copy_from_slice(residual),
            CrossComponent::Scale(scale) => {
                // rC += (ResScaleVal · ((rY << BitDepthC) >> BitDepthY)) >> 3.
                let (luma_bits, chroma_bits) =
                    (self.cx.depths.luma.bits(), self.cx.depths.chroma.bits());
                // In 64 bits: a 16-bit residual shifted by 16 leaves i32.
                for (r, &luma) in residual.iter_mut().zip(&self.s.luma_residual[..count]) {
                    let aligned = (i64::from(luma) << chroma_bits) >> luma_bits;
                    *r += ((i64::from(scale) * aligned) >> CROSS_COMPONENT_SHIFT) as i32;
                }
            }
        }
        let mut dst = self
            .pic
            .samples
            .plane_mut(PlaneIndex::ALL[c])
            .region_mut(x as isize, y as isize, n, n)
            .expect("transform blocks lie inside the picture");
        for (row, line) in residual.chunks_exact(n).enumerate() {
            for (s, &r) in dst.row_mut(row).iter_mut().zip(line) {
                *s = depth.clip_to(s.to_i32() + r);
            }
        }
    }

    /// Scale the parsed levels in place (§8.6.3, `scaling_list_enabled`
    /// factors or the flat 16), visiting only the coded positions. Returns
    /// the rows and columns that hold them, for the inverse transform.
    fn scale_levels(
        &mut self,
        log2: u8,
        c: usize,
        intra: bool,
        transform_skip: bool,
    ) -> (usize, usize) {
        let depths = self.cx.depths;
        let qp = self.component_qp(c);
        let factors = self.cx.scaling_factors(log2, c, (intra, transform_skip));
        // bdShift = BitDepth + log2(nTbS) + 10 − 15 (§8.6.3).
        let shift = depths.plane(c).bits() + u32::from(log2) - SCALING_SHIFT_BELOW;
        let (level_scale, per) = (LEVEL_SCALE[(qp % 6) as usize], (qp / 6) as u32);
        let (mut rows, mut columns) = (0, 0);
        for &p in &self.s.positions {
            let p = usize::from(p);
            rows = rows.max((p >> log2) + 1);
            columns = columns.max((p & ((1 << log2) - 1)) + 1);
            let m = factors.map_or(i32::from(FLAT_SCALE), |f| i32::from(f[p]));
            let level = i32::from(self.s.levels[p]);
            self.s.levels[p] = nc_dsp::scale_coefficient(level, m, level_scale, per, shift);
        }
        (rows, columns)
    }

    /// [`Self::scale_levels`] of the wide levels (§8.6.3 with
    /// `log2TransformRange`): `bdShift = BitDepth + Log2(nTbS) + 10 −
    /// log2TransformRange`, clipped to `CoeffMin..=CoeffMax`, in 64 bits.
    fn scale_wide_levels(&mut self, log2: u8, c: usize, kind: (bool, bool), wide: WideRange) {
        let qp = self.component_qp(c);
        let factors = self.cx.scaling_factors(log2, c, kind);
        let range = wide.log2_range[usize::from(c > 0)];
        let shift = self.cx.depths.plane(c).bits() + u32::from(log2) + SCALING_SHIFT_ABOVE - range;
        let level_scale = i64::from(LEVEL_SCALE[(qp % 6) as usize]);
        let per = (qp / 6) as u32;
        let (min, max) = wide.coeff_range(c);
        for &p in &self.s.positions {
            let p = usize::from(p);
            let m = factors.map_or(i64::from(FLAT_SCALE), |f| i64::from(f[p]));
            let level = i64::from(self.s.wide_levels[p]);
            let scaled = (((level * m * level_scale) << per) + (1 << (shift - 1))) >> shift;
            self.s.wide_levels[p] = scaled.clamp(i64::from(min), i64::from(max)) as i32;
        }
    }

    /// `qP` of component `c` (§8.6.1): `Qp′Y`, `Qp′Cb` or `Qp′Cr`, the QP
    /// plus the component's `QpBdOffset`.
    fn component_qp(&self, c: usize) -> i32 {
        let depths = self.cx.depths;
        if c == 0 {
            self.qp + qp_bd_offset(depths.luma)
        } else {
            let offset = if c == 1 {
                self.cx.pps.cb_qp_offset + self.cx.header.cb_qp_offset
            } else {
                self.cx.pps.cr_qp_offset + self.cx.header.cr_qp_offset
            } + self.chroma_qp_offset[c - 1];
            let chroma_offset = qp_bd_offset(depths.chroma);
            let qpi = (self.qp + offset).clamp(-chroma_offset, MAX_CHROMA_QPI);
            let format = self.cx.sps.chroma.expect("chroma blocks only with chroma");
            chroma_qp(format, qpi) + chroma_offset
        }
    }

    /// The subsampling `(sx, sy)` of component `c` (log2 `SubWidthC`,
    /// `SubHeightC`; 0 for luma).
    pub(super) fn subsampling(&self, c: usize) -> (usize, usize) {
        if c > 0 {
            (self.cx.chroma.sx, self.cx.chroma.sy)
        } else {
            (0, 0)
        }
    }

    /// Intra sample prediction of an `n`x`n` block of component `c`
    /// (§8.4.4.2) written into the picture.
    pub(super) fn intra_predict(
        &mut self,
        cu: &Cu,
        (x, y): (usize, usize),
        n: usize,
        c: usize,
        mode: u8,
    ) {
        let (sx, sy) = self.subsampling(c);
        let plane = PlaneIndex::ALL[c];
        let constrained = self.cx.pps.constrained_intra_pred;
        let pic = &*self.pic;
        let cur = (x << sx, y << sy);
        // Without constrained intra prediction, availability is uniform
        // along each side of the block (see `Refs::gather`).
        let sides = if constrained {
            Sides::PerUnit
        } else {
            Sides::Uniform
        };
        let depth = self.cx.depths.plane(c);
        self.s.refs.gather_into(
            pic.samples.plane(plane),
            (x, y),
            n,
            // Availability is uniform over 4x4 luma blocks: the finer
            // subsampled axis sets the run.
            4 >> sx.max(sy),
            sides,
            depth,
            |xn, yn| {
                let nb = ((xn << sx) as isize, (yn << sy) as isize);
                pic.available(cur, nb, self.cx.slice)
                    && (!constrained
                        || pic.info[pic.block(nb.0 as usize, nb.1 as usize)].flags & flag::INTRA
                            != 0)
            },
        );
        let mut filters = self.cx.chroma.intra_filters[usize::from(c > 0)];
        // disableIntraBoundaryFilter (§8.4.4.2.6).
        filters.angular_edges &= !(cu.bypass && self.cx.sps.range.implicit_rdpcm);
        let mut view = self
            .pic
            .samples
            .plane_mut(plane)
            .region_mut(x as isize, y as isize, n, n)
            .expect("intra block inside the picture");
        predict::predict_smoothed_into(
            self.cx.dsp.at(depth),
            &self.s.refs,
            (mode, filters),
            &mut self.s.pred,
            &mut view,
        );
    }
}

/// The untransformed residual of `levels` into `residual`: lossless
/// (`shifts` `None`) or transform skip (`(tsShift, bdShift)`: `r = (d <<
/// tsShift + 2^(bdShift − 1)) >> bdShift`, §8.6.4.2), read rotated by 180°
/// when `rotate` (§8.6.2). Computed in 64 bits; the results fit `i32`:
/// `|d| <= 2^22` and `tsShift - bdShift <= 2`.
fn untransformed<L: Copy + Into<i64>>(
    levels: &[L],
    residual: &mut [i32],
    rotate: bool,
    shifts: Option<(u32, u32)>,
) {
    let last = levels.len() - 1;
    for (i, r) in residual.iter_mut().enumerate() {
        let level: i64 = levels[if rotate { last - i } else { i }].into();
        *r = match shifts {
            None => level,
            Some((ts_shift, bd_shift)) => ((level << ts_shift) + (1 << (bd_shift - 1))) >> bd_shift,
        } as i32;
    }
}
