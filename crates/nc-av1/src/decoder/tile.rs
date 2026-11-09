//! Tile decoding of the subset the block layer supports so far: block
//! syntax, prediction, residuals and the loop filters of one tile (AV1
//! §5.11, §7.11–7.15). Frame headers outside it are rejected earlier by
//! `subset`.
use crate::backend::{
    ANGLE_DELTA_SYMBOLS, Av1Mv, Block, BlockMode, CdfContext, Dsp, FrameHeader, FrameKind,
    HORZ_ALIKE, INTRA_MODE_CONTEXT, INTRA_MODES, IntraMode, ModeInfo, ModeInfoGrid, MvStack,
    Picture, PlaneIndex, PlaneType, QuantSteps, SINGLE_REF_SYMBOLS_FOR_LAST, TxSize, TxbContext,
    UV_CFL_PRED, UV_DC_PRED, VERT_ALIKE, cdef, dc_value, entropy_context, find_mv_stack, gather,
    inter, intra_inter_context, inverse_dct_add_eob, single_ref_context, size_group, skip_context,
    uv_mode_alphabet,
};
use crate::decoder_range::SymbolReader;
use crate::intra::{
    FILTER_INTRA_MODES, LumaIntra, MAX_ANGLE_DELTA, filter_intra_allowed, filter_intra_size_context,
};
use crate::loopfilter;
use crate::predict::FilterIntraMode;
use crate::txsize::{self, TX_4X4_LOG2, TxSplit, TxfmContexts};
use nc_common::decode::DecodeError;

pub(super) struct FrameDecoder<'a> {
    header: FrameHeader,
    /// Boxed so the frame state stays small to move (about 16 KiB).
    pub(super) cdfs: Box<CdfContext>,
    mode_info: ModeInfoGrid,
    above: [Vec<u8>; 3],
    left: [Vec<u8>; 3],
    pub(super) recon: Picture,
    reference: Option<&'a Picture>,
    dsp: &'a Dsp,
    cdef_selection: Vec<bool>,
    cdef_seen: Vec<bool>,
    /// Transform-size contexts (frames with `TX_MODE_SELECT`).
    txfm: TxfmContexts,
    /// The sequence enables filter intra (`use_filter_intra` is coded).
    filter_intra: bool,
    /// Per-transform-block scratch, reused rather than zeroed per block: the
    /// coefficient reader clears the block's coded area itself and
    /// dequantisation writes all of it (zeroing two 4 KiB arrays per block
    /// was the largest single cost of native AV1 decode).
    coefficients: Box<CoefficientScratch>,
}

/// Coded coefficients of the largest coded transform area (32x32).
const MAX_CODED_COEFFICIENTS: usize = 1024;

/// Levels and dequantised coefficients of one transform block.
struct CoefficientScratch {
    levels: [i32; MAX_CODED_COEFFICIENTS],
    dequantized: [i32; MAX_CODED_COEFFICIENTS],
}
impl<'a> FrameDecoder<'a> {
    pub(super) fn new(
        header: FrameHeader,
        cdfs: Box<CdfContext>,
        dsp: &'a Dsp,
        reference: Option<&'a Picture>,
        recon: Picture,
        filter_intra: bool,
    ) -> Self {
        let (w, h) = (header.width, header.height);
        let units = w / 4;
        Self {
            header,
            cdfs,
            mode_info: ModeInfoGrid::new(w / 4, h / 4),
            above: [vec![0; units], vec![0; units / 2], vec![0; units / 2]],
            left: [vec![0; 16], vec![0; 8], vec![0; 8]],
            recon,
            reference,
            dsp,
            cdef_selection: vec![false; w.div_ceil(64) * h.div_ceil(64)],
            cdef_seen: vec![false; w.div_ceil(64) * h.div_ceil(64)],
            txfm: TxfmContexts::new(w / 4),
            filter_intra,
            coefficients: Box::new(CoefficientScratch {
                levels: [0; MAX_CODED_COEFFICIENTS],
                dequantized: [0; MAX_CODED_COEFFICIENTS],
            }),
        }
    }
    /// Deblocking, then CDEF (§7.14, §7.15), as `header` (with the true
    /// frame size) sets them.
    pub(super) fn loop_filters(&mut self, header: &FrameHeader) {
        loopfilter::apply(
            self.dsp,
            &mut self.recon,
            &self.mode_info,
            header.loop_filter,
            header.width,
            header.height,
        );
        if let Some(alternate) = header.cdef_alternate {
            cdef::apply_selected(
                &mut self.recon,
                &self.mode_info,
                alternate,
                &self.cdef_selection,
            );
        } else {
            cdef::apply(&mut self.recon, &self.mode_info, header.cdef, None);
        }
    }
    fn neighbours(&self, b: &Block) -> (Option<ModeInfo>, Option<ModeInfo>) {
        let (x, y) = (b.x / 4, b.y / 4);
        (
            (y > 0).then(|| *self.mode_info.at(y - 1, x)),
            (x > 0).then(|| *self.mode_info.at(y, x - 1)),
        )
    }
    pub(super) fn tiles(&mut self, r: &mut SymbolReader<'_>) -> Result<(), DecodeError> {
        for y in (0..self.header.height).step_by(64) {
            for left in &mut self.left {
                left.fill(0);
            }
            self.txfm.start_sb_row();
            for x in (0..self.header.width).step_by(64) {
                self.partition(r, Block { x, y, log2_size: 6 })?;
            }
        }
        Ok(())
    }
    fn partition(&mut self, r: &mut SymbolReader<'_>, b: Block) -> Result<(), DecodeError> {
        if b.x >= self.header.width || b.y >= self.header.height {
            return Ok(());
        }
        let size = b.size();
        let half = size / 2;
        let rows = b.y + half < self.header.height;
        let cols = b.x + half < self.header.width;
        let symbol = if rows && cols {
            let (a, l) = self.neighbours(&b);
            let smi = b.log2_size - 2;
            let ctx = usize::from(b.log2_size - 3) * 4
                + usize::from(l.is_some_and(|v| v.size_log2_mi < smi)) * 2
                + usize::from(a.is_some_and(|v| v.size_log2_mi < smi));
            r.symbol(
                &mut self.cdfs.partition[ctx],
                if b.log2_size == 3 { 4 } else { 10 },
            )?
        } else if !rows && !cols {
            3
        } else {
            let (a, l) = self.neighbours(&b);
            let smi = b.log2_size - 2;
            let ctx = usize::from(b.log2_size - 3) * 4
                + usize::from(l.is_some_and(|v| v.size_log2_mi < smi)) * 2
                + usize::from(a.is_some_and(|v| v.size_log2_mi < smi));
            let cdf = gather(
                &self.cdfs.partition[ctx].icdf,
                if rows { &HORZ_ALIKE } else { &VERT_ALIKE },
            );
            if r.fixed(&cdf, 2)? == 1 {
                3
            } else if rows {
                2
            } else {
                1
            }
        };
        match symbol {
            0 => {
                if b.x + size > self.header.width || b.y + size > self.header.height {
                    return Err(DecodeError::Malformed("AV1 block outside frame"));
                }
                self.block(r, b)
            }
            3 if b.log2_size > 3 => {
                for (dy, dx) in [(0, 0), (0, half), (half, 0), (half, half)] {
                    self.partition(
                        r,
                        Block {
                            x: b.x + dx,
                            y: b.y + dy,
                            log2_size: b.log2_size - 1,
                        },
                    )?;
                }
                Ok(())
            }
            _ => Err(DecodeError::Unsupported("AV1 nonsquare or sub8 partition")),
        }
    }
    fn block(&mut self, reader: &mut SymbolReader<'_>, block: Block) -> Result<(), DecodeError> {
        let (above, left) = self.neighbours(&block);
        let skip = reader.boolean(&mut self.cdfs.skip[skip_context(above, left)])?;
        let ci = block.y / 64 * self.header.width.div_ceil(64) + block.x / 64;
        if !skip && self.header.cdef_alternate.is_some() && !self.cdef_seen[ci] {
            self.cdef_selection[ci] = reader.literal(1)? != 0;
            self.cdef_seen[ci] = true;
        }
        let inter = self.header.kind == FrameKind::Inter
            && reader.boolean(&mut self.cdfs.intra_inter[intra_inter_context(above, left)])?;
        let mut info = ModeInfo {
            size_log2_mi: block.log2_size - 2,
            skip,
            tx_log2: block.log2_size,
            ..ModeInfo::default()
        };
        let mut luma = LumaIntra::DC;
        let mut alpha = None;
        if inter {
            for p in SINGLE_REF_SYMBOLS_FOR_LAST {
                if reader.boolean(&mut self.cdfs.single_ref[single_ref_context(above, left)][p])? {
                    return Err(DecodeError::Unsupported("AV1 reference other than LAST"));
                }
            }
            let stack = find_mv_stack(&self.mode_info, block.x, block.y, block.log2_size);
            let (mv, kind) = self.inter_mode(reader, &stack)?;
            info.mv = mv;
            info.mode = kind;
        } else {
            let symbol = if self.header.kind == FrameKind::Key {
                let ctx = |v: Option<ModeInfo>| {
                    v.map_or(0, |v| {
                        usize::from(INTRA_MODE_CONTEXT[usize::from(v.intra_mode)])
                    })
                };
                reader.symbol(&mut self.cdfs.kf_y_mode[ctx(above)][ctx(left)], INTRA_MODES)?
            } else {
                reader.symbol(&mut self.cdfs.y_mode[size_group(&block)], INTRA_MODES)?
            };
            let mode =
                IntraMode::from_symbol(symbol).ok_or(DecodeError::Malformed("AV1 intra mode"))?;
            luma = LumaIntra::plain(mode);
            if let Some(ctx) = mode.angle_context() {
                let delta = reader.symbol(&mut self.cdfs.angle_delta[ctx], ANGLE_DELTA_SYMBOLS)?;
                luma.angle_delta = delta as i8 - MAX_ANGLE_DELTA;
            }
            let (allowed, symbols) = uv_mode_alphabet(&block);
            let uv = reader.symbol(&mut self.cdfs.uv_mode[allowed][symbol], symbols)?;
            if uv == UV_CFL_PRED {
                alpha = Some(self.cfl_alpha(reader)?);
            } else if uv != UV_DC_PRED {
                return Err(DecodeError::Unsupported("AV1 chroma intra mode"));
            }
            // filter_intra_mode_info() (AV1 §5.11.24).
            if self.filter_intra && mode == IntraMode::Dc && filter_intra_allowed(block.log2_size) {
                let ctx = filter_intra_size_context(block.log2_size);
                if reader.boolean(&mut self.cdfs.filter_intra[ctx])? {
                    let filter =
                        reader.symbol(&mut self.cdfs.filter_intra_mode, FILTER_INTRA_MODES)?;
                    luma.filter = Some(FilterIntraMode::ALL[filter]);
                }
            }
            info.intra_mode = symbol as u8;
        }
        let split = if self.header.tx_mode_select {
            self.tx_size(reader, &block, inter, skip, above, left)?
        } else {
            TxSplit::NONE
        };
        let leaves = split.leaves(block.log2_size);
        for plane in PlaneIndex::ALL {
            let plane_leaves = if plane == PlaneIndex::Y {
                &leaves[..]
            } else {
                &[(0, 0, block.log2_size)][..]
            };
            self.plane(
                reader,
                &block,
                plane,
                &info,
                luma,
                alpha,
                skip,
                plane_leaves,
            )?;
        }
        self.mode_info.fill(block.y / 4, block.x / 4, info);
        for &(dx, dy, tx_log2) in &leaves {
            if tx_log2 != block.log2_size {
                let leaf = ModeInfo { tx_log2, ..info };
                self.mode_info.fill_square(
                    (block.y + dy) / 4,
                    (block.x + dx) / 4,
                    1 << (tx_log2 - 2),
                    leaf,
                );
            }
        }
        Ok(())
    }
    /// Transform-size syntax of a block in a `TX_MODE_SELECT` frame (AV1
    /// §5.11.15–17), updating the transform-size contexts.
    fn tx_size(
        &mut self,
        reader: &mut SymbolReader<'_>,
        block: &Block,
        inter: bool,
        skip: bool,
        above: Option<ModeInfo>,
        left: Option<ModeInfo>,
    ) -> Result<TxSplit, DecodeError> {
        let (mi_col, mi_row) = (block.x / 4, block.y / 4);
        let side_mi = block.size() / 4;
        let side = block.size() as u8;
        if inter && skip {
            self.txfm.fill(mi_col, mi_row, side_mi, side);
            return Ok(TxSplit::NONE);
        }
        if !inter {
            let category = txsize::tx_size_category(block.log2_size);
            let ctx =
                txsize::tx_size_context(&self.txfm, above, left, mi_col, mi_row, block.log2_size);
            let depth = reader.symbol(
                &mut self.cdfs.tx_depth[category][ctx],
                txsize::tx_depth_symbols(block.log2_size),
            )?;
            if depth != 0 {
                return Err(DecodeError::Unsupported("AV1 intra transform depth"));
            }
            self.txfm.fill(mi_col, mi_row, side_mi, side);
            return Ok(TxSplit::NONE);
        }
        let ctx =
            txsize::split_context(&self.txfm, mi_col, mi_row, block.log2_size, block.log2_size);
        let mut split = TxSplit::NONE;
        split.split = reader.boolean(&mut self.cdfs.txfm_split[ctx])?;
        if !split.split {
            self.txfm.fill(mi_col, mi_row, side_mi, side);
            return Ok(split);
        }
        let half = block.log2_size - 1;
        let half_mi = side_mi / 2;
        if half == TX_4X4_LOG2 {
            // An 8x8 block split into 4x4 transforms.
            self.txfm.fill(mi_col, mi_row, side_mi, 1 << half);
            return Ok(split);
        }
        for i in 0..4 {
            let (col, row) = (mi_col + (i % 2) * half_mi, mi_row + (i / 2) * half_mi);
            if TxSplit::flag_coded(1, half) {
                let ctx = txsize::split_context(&self.txfm, col, row, block.log2_size, half);
                split.quadrants[i] = reader.boolean(&mut self.cdfs.txfm_split[ctx])?;
            }
            if split.quadrants[i] {
                let quarter_mi = half_mi / 2;
                for j in 0..4 {
                    let (c, r) = (col + (j % 2) * quarter_mi, row + (j / 2) * quarter_mi);
                    self.txfm.fill(c, r, quarter_mi.max(1), 1 << (half - 1));
                }
            } else {
                self.txfm.fill(col, row, half_mi, 1 << half);
            }
        }
        Ok(split)
    }
    fn inter_mode(
        &mut self,
        r: &mut SymbolReader<'_>,
        stack: &MvStack,
    ) -> Result<(Av1Mv, BlockMode), DecodeError> {
        if !r.boolean(&mut self.cdfs.new_mv[stack.new_mv_context()])? {
            let index = self.drl_index(r, stack, 0)?;
            return Ok((self.cdfs.mv.read(r, stack.vector(index))?, BlockMode::New));
        }
        if !r.boolean(&mut self.cdfs.zero_mv[stack.zero_mv_context()])? {
            return Ok((Av1Mv::ZERO, BlockMode::Global));
        }
        if !r.boolean(&mut self.cdfs.ref_mv[stack.ref_mv_context()])? {
            return Ok((stack.vector(0), BlockMode::Nearest));
        }
        let index = self.drl_index(r, stack, 1)?;
        Ok((stack.vector(index), BlockMode::Near))
    }
    /// `RefMvIdx` from the `drl_mode` run starting at list position `first`
    /// (0 for `NEWMV`, 1 for `NEARMV`; AV1 §5.11.23 `read_drl_mode`).
    fn drl_index(
        &mut self,
        r: &mut SymbolReader<'_>,
        stack: &MvStack,
        first: usize,
    ) -> Result<usize, DecodeError> {
        let mut index = first;
        for position in first..first + 2 {
            if stack.count > position + 1 {
                if !r.boolean(&mut self.cdfs.drl[stack.drl_context(position)])? {
                    break;
                }
                index = position + 1;
            }
        }
        Ok(index)
    }
    fn cfl_alpha(&mut self, r: &mut SymbolReader<'_>) -> Result<[i8; 2], DecodeError> {
        let joint = r.symbol(&mut self.cdfs.cfl_sign, 8)? + 1;
        let signs = [joint / 3, joint % 3];
        let mut alpha = [0; 2];
        for p in 0..2 {
            if signs[p] != 0 {
                let ctx = signs[p] * 3 + signs[1 - p] - 3;
                let magnitude = r.symbol(&mut self.cdfs.cfl_alpha[ctx], 16)? as i8 + 1;
                alpha[p] = if signs[p] == 1 { -magnitude } else { magnitude };
            }
        }
        Ok(alpha)
    }
    #[allow(clippy::too_many_arguments)]
    fn plane(
        &mut self,
        reader: &mut SymbolReader<'_>,
        block: &Block,
        plane: PlaneIndex,
        info: &ModeInfo,
        luma: LumaIntra,
        alpha: Option<[i8; 2]>,
        skip: bool,
        leaves: &[(usize, usize, u8)],
    ) -> Result<(), DecodeError> {
        let plane_index = plane as usize;
        let shift = usize::from(plane_index > 0);
        let side = block.size() >> shift;
        let (x, y) = (block.x >> shift, block.y >> shift);
        if info.is_inter() {
            let reference = self
                .reference
                .ok_or(DecodeError::Malformed("AV1 missing reference"))?;
            let mut dst = self
                .recon
                .plane_mut(plane)
                .region_mut(x as isize, y as isize, side, side)
                .ok_or(DecodeError::Malformed("AV1 prediction rectangle"))?;
            inter::predict(
                self.dsp,
                reference.plane(plane),
                x,
                y,
                side,
                info.mv,
                shift != 0,
                &mut dst,
            );
        } else if plane_index > 0 && alpha.is_some() {
            self.predict_cfl(block, plane, alpha.unwrap()[plane_index - 1])?;
        } else {
            // Chroma intra is DC (or CfL, above) in our subset.
            let luma = if plane_index == 0 {
                luma
            } else {
                LumaIntra::DC
            };
            let edges = luma.edges(self.recon.plane(plane), x, y, side);
            let mut dst = self
                .recon
                .plane_mut(plane)
                .region_mut(x as isize, y as isize, side, side)
                .ok_or(DecodeError::Malformed("AV1 intra rectangle"))?;
            luma.predict(&edges, &mut dst);
        }
        for &(dx, dy, tx_log2) in leaves {
            let tx = TxSize::from_log2(tx_log2 - shift as u8)
                .ok_or(DecodeError::Unsupported("AV1 transform size"))?;
            let fills_block = tx_log2 == block.log2_size;
            let (tx_x, tx_y) = (x + (dx >> shift), y + (dy >> shift));
            self.transform_block(
                reader,
                plane,
                info,
                luma.intra_dir(),
                skip,
                tx,
                fills_block,
                (tx_x, tx_y),
            )?;
        }
        Ok(())
    }
    /// One transform block of `plane` at plane sample (`x`, `y`): its
    /// coefficients (with the neighbour contexts) and inverse transform.
    #[allow(clippy::too_many_arguments)]
    fn transform_block(
        &mut self,
        reader: &mut SymbolReader<'_>,
        plane: PlaneIndex,
        info: &ModeInfo,
        intra_dir: usize,
        skip: bool,
        tx: TxSize,
        fills_block: bool,
        (x, y): (usize, usize),
    ) -> Result<(), DecodeError> {
        let plane_index = plane as usize;
        let shift = usize::from(plane_index > 0);
        let side = tx.size();
        let units = side / 4;
        let x4 = x / 4;
        let y4 = (y / 4) % (16 >> shift);
        let area = tx.coded_size() * tx.coded_size();
        let CoefficientScratch {
            levels,
            dequantized,
        } = &mut *self.coefficients;
        let eob = if skip {
            0
        } else {
            let pt = if plane_index == 0 {
                PlaneType::Luma
            } else {
                PlaneType::Chroma
            };
            let ctx = TxbContext::derive(
                pt,
                fills_block,
                &self.above[plane_index][x4..x4 + units],
                &self.left[plane_index][y4..y4 + units],
            );
            self.cdfs.coeff.read(
                reader,
                tx,
                pt,
                info.is_inter(),
                intra_dir,
                ctx,
                &mut levels[..area],
            )?
        };
        // With `eob == 0` the context reads no level (stale scratch is fine).
        let context = entropy_context(tx, levels, eob);
        self.above[plane_index][x4..x4 + units].fill(context);
        self.left[plane_index][y4..y4 + units].fill(context);
        if eob > 0 {
            let qindex = if plane_index == 0 {
                self.header.base_q_idx
            } else {
                (self.header.base_q_idx as i32 + self.header.chroma_delta_q).clamp(0, 255) as u32
            };
            let quant = QuantSteps::for_qindex(qindex).quantizer(tx, 0);
            self.dsp
                .av1_dequantize(&levels[..area], &quant, &mut dequantized[..area]);
            let mut dst = self
                .recon
                .plane_mut(plane)
                .region_mut(x as isize, y as isize, side, side)
                .ok_or(DecodeError::Malformed("AV1 inverse rectangle"))?;
            inverse_dct_add_eob(self.dsp, tx, &dequantized[..area], eob, &mut dst);
        }
        Ok(())
    }
    fn predict_cfl(&mut self, b: &Block, plane: PlaneIndex, alpha: i8) -> Result<(), DecodeError> {
        if b.size() > 32 {
            return Err(DecodeError::Unsupported("AV1 CfL block size"));
        }
        let n = b.size() / 2;
        let (x, y) = (b.x / 2, b.y / 2);
        let dc = dc_value(self.recon.plane(plane), x, y, n, y > 0, x > 0);
        let mut ac = [0i16; 256];
        let luma = self.recon.plane(PlaneIndex::Y).view();
        for row in 0..n {
            for col in 0..n {
                let xx = b.x + 2 * col;
                let yy = b.y + 2 * row;
                ac[row * n + col] = 2
                    * (i16::from(luma.row(yy)[xx])
                        + i16::from(luma.row(yy)[xx + 1])
                        + i16::from(luma.row(yy + 1)[xx])
                        + i16::from(luma.row(yy + 1)[xx + 1]));
            }
        }
        let mean = (ac[..n * n].iter().map(|&v| i32::from(v)).sum::<i32>() + (n * n / 2) as i32)
            / (n * n) as i32;
        let mut dst = self
            .recon
            .plane_mut(plane)
            .region_mut(x as isize, y as isize, n, n)
            .ok_or(DecodeError::Malformed("AV1 CfL rectangle"))?;
        for row in 0..n {
            for col in 0..n {
                let value = (i32::from(ac[row * n + col]) - mean) * i32::from(alpha);
                let scaled = (value.abs() + 32) >> 6;
                dst.row_mut(row)[col] =
                    (i32::from(dc) + if value < 0 { -scaled } else { scaled }).clamp(0, 255) as u8;
            }
        }
        Ok(())
    }
}
