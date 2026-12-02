//! Transform-tree syntax (HEVC §7.3.8.8 to §7.3.8.12): the transform tree and
//! units, chroma QP offsets, cross-component prediction, `cu_qp_delta` and each
//! residual block's coefficients.

use super::super::cabac::Engine;
use super::super::ctx;
use super::super::params::qp_bd_offset;
use super::super::picture::{Edges, flag};
use super::super::residual::{LOG2_TRANSFORM_RANGE, RangeOptions};
use super::reconstruct::{CrossComponent, ResidualSource};
use super::{
    Cu, MAX_LOG_RES_SCALE, Part, QP_DELTA_ABOVE, QP_DELTA_BELOW, QP_DELTA_PREFIX, ResidualPath,
    SUBSAMPLED_CHROMA_MIN_LOG2, SegmentDecoder,
};
use crate::predict;
use crate::scan::ScanKind;
use nc_common::decode::DecodeError;
use nc_dsp::Pixel;

/// A node of the transform tree (§7.3.8.8).
#[derive(Debug, Clone, Copy)]
pub(super) struct TuNode {
    pub(super) x: usize,
    pub(super) y: usize,
    /// `xBase`, `yBase`: the parent's position (for 4x4 chroma).
    base: (usize, usize),
    pub(super) log2: u8,
    pub(super) depth: u8,
    pub(super) blk_idx: usize,
    /// The parent's `cbf_cb`, `cbf_cr`.
    parent_cbf: ChromaCbf,
}

/// `cbf_cb` and `cbf_cr` of a transform node: per component, its top and
/// (4:2:2 only) bottom chroma block.
type ChromaCbf = [[bool; 2]; 2];

/// Whether any chroma block of a node is coded.
#[inline]
fn any_chroma(cbf: ChromaCbf) -> bool {
    cbf[0][0] || cbf[0][1] || cbf[1][0] || cbf[1][1]
}

impl<T: Pixel> SegmentDecoder<'_, '_, T> {
    /// The transform tree of a coding unit (§7.3.8.8).
    pub(super) fn transform_root(
        &mut self,
        e: &mut Engine<'_>,
        cu: &Cu,
    ) -> Result<(), DecodeError> {
        let node = TuNode {
            x: cu.x,
            y: cu.y,
            base: (cu.x, cu.y),
            log2: cu.log2,
            depth: 0,
            blk_idx: 0,
            parent_cbf: [[true, false]; 2],
        };
        self.transform_tree(e, cu, node)
    }

    fn transform_tree(
        &mut self,
        e: &mut Engine<'_>,
        cu: &Cu,
        node: TuNode,
    ) -> Result<(), DecodeError> {
        let sps = self.cx.sps;
        let intra_split = cu.intra && cu.part == Part::PNxN;
        let max_depth = if cu.intra {
            sps.max_depth_intra + u8::from(intra_split)
        } else {
            sps.max_depth_inter
        };
        let inter_split =
            sps.max_depth_inter == 0 && !cu.intra && cu.part != Part::P2Nx2N && node.depth == 0;
        let log2 = node.log2;
        let split = if log2 <= sps.log2_max_tb
            && log2 > sps.log2_min_tb
            && node.depth < max_depth
            && !(intra_split && node.depth == 0)
        {
            e.bin(self.ctx.at(ctx::SPLIT_TRANSFORM, usize::from(5 - log2)))
        } else {
            log2 > sps.log2_max_tb || (intra_split && node.depth == 0) || inter_split
        };
        let mut cbf: ChromaCbf = [[false; 2]; 2];
        let layout = &self.cx.chroma;
        if log2 >= layout.own_min_log2 {
            // 4:2:2 codes the bottom block's flag where its blocks are
            // coded: unsplit, or split into 4x4 luma blocks (§7.3.8.8).
            let two = layout.blocks == 2 && (!split || log2 == SUBSAMPLED_CHROMA_MIN_LOG2);
            let inc = usize::from(node.depth);
            for (f, parent) in cbf.iter_mut().zip(node.parent_cbf) {
                if node.depth == 0 || parent[0] || parent[1] {
                    f[0] = e.bin(self.ctx.at(ctx::CBF_CHROMA, inc));
                    f[1] = two && e.bin(self.ctx.at(ctx::CBF_CHROMA, inc));
                }
            }
        } else if layout.format.is_some() {
            // 4x4 luma blocks: their chroma is their parent's.
            cbf = node.parent_cbf;
        }
        if split {
            let half = 1usize << (log2 - 1);
            for (i, (dx, dy)) in [(0, 0), (half, 0), (0, half), (half, half)]
                .into_iter()
                .enumerate()
            {
                let child = TuNode {
                    x: node.x + dx,
                    y: node.y + dy,
                    base: (node.x, node.y),
                    log2: log2 - 1,
                    depth: node.depth + 1,
                    blk_idx: i,
                    parent_cbf: cbf,
                };
                self.transform_tree(e, cu, child)?;
            }
            return Ok(());
        }
        let luma_cbf = if cu.intra || node.depth != 0 || any_chroma(cbf) {
            e.bin(self.ctx.at(ctx::CBF_LUMA, usize::from(node.depth == 0)))
        } else {
            true
        };
        self.transform_unit(e, cu, node, luma_cbf, cbf)
    }

    /// `transform_unit()` (§7.3.8.10) with its reconstruction.
    fn transform_unit(
        &mut self,
        e: &mut Engine<'_>,
        cu: &Cu,
        node: TuNode,
        luma_cbf: bool,
        cbf: ChromaCbf,
    ) -> Result<(), DecodeError> {
        let size = 1usize << node.log2;
        let chroma_cbf = any_chroma(cbf);
        if (luma_cbf || chroma_cbf) && self.cx.pps.cu_qp_delta_depth.is_some() && !self.qg.coded {
            self.cu_qp_delta(e)?;
        }
        if self.cx.header.chroma_qp_offsets
            && chroma_cbf
            && !cu.bypass
            && !self.chroma_qp_offset_coded
        {
            self.cu_chroma_qp_offset(e);
        }
        if node.depth > 0 {
            // The root's edges are its coding block's, already marked.
            self.pic
                .mark_edges((node.x, node.y), (size, size), Edges::Transform);
        }
        if luma_cbf {
            self.pic
                .fill((node.x, node.y), (size, size), |b| b.flags |= flag::CODED);
        }
        let quadrant = usize::from(node.x - cu.x >= (1 << cu.log2) / 2)
            + 2 * usize::from(node.y - cu.y >= (1 << cu.log2) / 2);
        let luma_mode = cu
            .intra
            .then(|| cu.luma_modes[if cu.part == Part::PNxN { quadrant } else { 0 }]);
        #[cfg(feature = "analysis")]
        if self.s.stats.is_some() {
            self.start_tu(e);
        }
        let cross_component = self.cx.pps.range.cross_component_prediction;
        let keep_luma = if cross_component {
            CrossComponent::KeepLuma
        } else {
            CrossComponent::None
        };
        self.block(
            e,
            cu,
            (node.x, node.y),
            node.log2,
            0,
            luma_mode,
            (luma_cbf, keep_luma),
        )?;
        let layout = &self.cx.chroma;
        if layout.format.is_some() {
            let chroma_mode = cu
                .intra
                .then(|| cu.chroma_modes[if cu.part == Part::PNxN { quadrant } else { 0 }]);
            let (sx, sy) = (layout.sx, layout.sy);
            // Chroma blocks of 4x4 luma blocks (4:2:0, 4:2:2) are coded
            // with the last of the four, at their parent's position.
            let at = if node.log2 >= layout.own_min_log2 {
                Some(((node.x >> sx, node.y >> sy), node.log2 - sx as u8))
            } else {
                (node.blk_idx == 3).then_some(((node.base.0 >> sx, node.base.1 >> sy), 2))
            };
            if let Some(((xc, yc), log2c)) = at {
                let blocks = layout.blocks;
                // §7.3.8.10: luma coded, and inter or DM chroma.
                let predicted = cross_component
                    && luma_cbf
                    && (!cu.intra
                        || cu.chroma_dm[if cu.part == Part::PNxN { quadrant } else { 0 }]);
                for c in 1..3 {
                    let cross = if predicted {
                        match self.cross_component_scale(e, c - 1) {
                            0 => CrossComponent::None,
                            scale => CrossComponent::Scale(scale),
                        }
                    } else {
                        CrossComponent::None
                    };
                    for (t, &flag) in cbf[c - 1][..blocks].iter().enumerate() {
                        let y = yc + (t << log2c);
                        let coded = (flag, cross);
                        self.block(e, cu, (xc, y), log2c, c, chroma_mode, coded)?;
                    }
                }
            }
        }
        #[cfg(feature = "analysis")]
        if self.s.stats.is_some() {
            let coded = cbf.map(|f| f.contains(&true));
            self.tu_record(e, cu, node, (luma_cbf, coded));
        }
        Ok(())
    }

    /// `cu_chroma_qp_offset_flag` and `cu_chroma_qp_offset_idx`
    /// (§7.3.8.10, semantics §7.4.9.14): `CuQpOffsetCb`, `CuQpOffsetCr`.
    fn cu_chroma_qp_offset(&mut self, e: &mut Engine<'_>) {
        let list = &self
            .cx
            .pps
            .range
            .chroma_qp_offsets
            .as_ref()
            .expect("the slice enables chroma QP offsets with the PPS lists")
            .list;
        self.chroma_qp_offset = if e.bin(self.ctx.at(ctx::CU_CHROMA_QP_OFFSET_FLAG, 0)) {
            // Truncated unary, every bin on one context.
            let mut index = 0;
            while index + 1 < list.len() && e.bin(self.ctx.at(ctx::CU_CHROMA_QP_OFFSET_IDX, 0)) {
                index += 1;
            }
            list[index]
        } else {
            [0; 2]
        };
        self.chroma_qp_offset_coded = true;
    }

    /// `cross_comp_pred(x0, y0, c)` (§7.3.8.12): `ResScaleVal` of chroma
    /// component `c` (0: Cb, 1: Cr).
    fn cross_component_scale(&mut self, e: &mut Engine<'_>, c: usize) -> i32 {
        let mut log_plus1 = 0;
        while log_plus1 < MAX_LOG_RES_SCALE
            && e.bin(
                self.ctx
                    .at(ctx::LOG_RES_SCALE_ABS, 4 * c + log_plus1 as usize),
            )
        {
            log_plus1 += 1;
        }
        if log_plus1 == 0 {
            return 0;
        }
        let magnitude = 1 << (log_plus1 - 1);
        if e.bin(self.ctx.at(ctx::RES_SCALE_SIGN, c)) {
            -magnitude
        } else {
            magnitude
        }
    }

    /// `cu_qp_delta_abs` and `cu_qp_delta_sign_flag` (§7.3.8.14).
    fn cu_qp_delta(&mut self, e: &mut Engine<'_>) -> Result<(), DecodeError> {
        let mut magnitude = 0u32;
        while magnitude < QP_DELTA_PREFIX
            && e.bin(self.ctx.at(ctx::CU_QP_DELTA, usize::from(magnitude > 0)))
        {
            magnitude += 1;
        }
        if magnitude == QP_DELTA_PREFIX {
            magnitude = magnitude
                .checked_add(e.exp_golomb(0)?)
                .ok_or(DecodeError::Malformed("cu_qp_delta_abs"))?;
        }
        let mut delta =
            i32::try_from(magnitude).map_err(|_| DecodeError::Malformed("cu_qp_delta_abs"))?;
        if delta != 0 && e.bypass() {
            delta = -delta;
        }
        let half_offset = qp_bd_offset(self.cx.depths.luma) / 2;
        if !(-(QP_DELTA_BELOW + half_offset)..=QP_DELTA_ABOVE + half_offset).contains(&delta) {
            return Err(DecodeError::Malformed("CuQpDeltaVal"));
        }
        self.qg.delta = delta;
        self.qg.coded = true;
        #[cfg(feature = "analysis")]
        {
            self.analysis.qp_delta = Some(delta as i8);
        }
        self.update_qp();
        Ok(())
    }

    /// Predict (intra), parse and reconstruct one transform block of
    /// component `c` at plane position `(x, y)`; `cross`: its part in
    /// cross-component prediction.
    #[allow(clippy::too_many_arguments)]
    fn block(
        &mut self,
        e: &mut Engine<'_>,
        cu: &Cu,
        (x, y): (usize, usize),
        log2: u8,
        c: usize,
        intra_mode: Option<u8>,
        (coded, cross): (bool, CrossComponent),
    ) -> Result<(), DecodeError> {
        let n = 1usize << log2;
        if let Some(mode) = intra_mode {
            self.intra_predict(cu, (x, y), n, c, mode);
        }
        if !coded {
            if let CrossComponent::Scale(_) = cross {
                // The chroma residual is the luma one's scaled share.
                let source = ResidualSource::Zero;
                self.reconstruct_general(cu, (x, y), log2, c, source, None, cross);
            }
            return Ok(());
        }
        // 4:4:4 chroma takes luma's mode-dependent scans (4x4 and 8x8,
        // §7.4.9.11).
        let luma_scans = c == 0 || self.cx.chroma.full;
        let scan_kind = intra_mode.map_or(ScanKind::Diagonal, |m| {
            ScanKind::for_intra(m, log2, luma_scans)
        });
        let scan = self.cx.scans.get(log2, scan_kind);
        let pps = self.cx.pps;
        let options = super::super::residual::Options {
            luma: c == 0,
            sign_hiding: pps.sign_hiding && !cu.bypass,
            transform_skip: !cu.bypass && log2 <= self.cx.transform_skip_log2,
        };
        self.s.positions.clear();
        let count = n * n;
        let parsed = if self.cx.residual == ResidualPath::Wide {
            let range = self.range_options(cu, c, intra_mode);
            super::super::residual::read::<T, true, i32>(
                e,
                &mut self.ctx,
                scan,
                (options, &range),
                &mut self.s.wide_levels[..count],
                &mut self.s.positions,
            )
        } else if self.cx.residual == ResidualPath::Range {
            let range = self.range_options(cu, c, intra_mode);
            super::super::residual::read::<T, true, i16>(
                e,
                &mut self.ctx,
                scan,
                (options, &range),
                &mut self.s.levels[..count],
                &mut self.s.positions,
            )
        } else {
            super::super::residual::read::<T, false, i16>(
                e,
                &mut self.ctx,
                scan,
                (options, &RangeOptions::NONE),
                &mut self.s.levels[..count],
                &mut self.s.positions,
            )
        };
        let Ok(parsed) = parsed else {
            self.clear_levels();
            return parsed.map(|_| ());
        };
        #[cfg(feature = "analysis")]
        if self.s.stats.is_some() {
            self.note_block(parsed.transform_skip);
        }
        self.reconstruct(cu, (x, y), log2, c, parsed, intra_mode, cross);
        self.clear_levels();
        Ok(())
    }

    /// The range extension tools of a block of component `c` (intra with
    /// `intra_mode`, else inter).
    fn range_options(&self, cu: &Cu, c: usize, intra_mode: Option<u8>) -> RangeOptions {
        let range = &self.cx.sps.range;
        RangeOptions {
            bypass: cu.bypass,
            explicit_rdpcm: !cu.intra && range.explicit_rdpcm,
            implicit_rdpcm: range.implicit_rdpcm
                && matches!(intra_mode, Some(predict::HORIZONTAL | predict::VERTICAL)),
            skip_context: range.transform_skip_context,
            persistent_rice: range.persistent_rice_adaptation,
            align: range.cabac_bypass_alignment,
            limited_prefix: self.cx.wide.is_some_and(|w| w.extended),
            log2_range: self
                .cx
                .wide
                .map_or(LOG2_TRANSFORM_RANGE, |w| w.log2_range[usize::from(c > 0)]),
        }
    }

    /// Keep the all-zero invariant of the level buffers for the next block.
    fn clear_levels(&mut self) {
        if self.cx.residual == ResidualPath::Wide {
            for &p in &self.s.positions {
                self.s.wide_levels[usize::from(p)] = 0;
            }
        } else {
            for &p in &self.s.positions {
                self.s.levels[usize::from(p)] = 0;
            }
        }
    }
}
