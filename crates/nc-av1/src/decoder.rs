//! Safe subset AV1 decoder. Compressed syntax is parsed independently; only
//! normative prediction, inverse transform and filtering kernels are shared.
//! Reference slots (§7.20) carry each frame's picture and CDFs, so layered
//! (hierarchical-P) streams and their lower operating points decode.
use super::{
    ANGLE_DELTA_SYMBOLS, Av1Mv, Block, BlockMode, CdfContext, Dsp, FrameHeader, FrameKind,
    HORZ_ALIKE, INTRA_MODE_CONTEXT, INTRA_MODES, IntraMode, ModeInfo, ModeInfoGrid, MvStack,
    Picture, PlaneIndex, PlaneType, QuantSteps, SINGLE_REF_SYMBOLS_FOR_LAST, TxSize, TxbContext,
    UV_CFL_PRED, UV_DC_PRED, VERT_ALIKE, cdef, coeff_cdf_q_ctx, dc_value, entropy_context,
    find_mv_stack, gather, inter, intra_inter_context, inverse_dct_add_eob, single_ref_context,
    size_group, skip_context, uv_mode_alphabet,
};
use crate::decoder_range::SymbolReader;
use crate::intra::{
    FILTER_INTRA_MODES, LumaIntra, MAX_ANGLE_DELTA, filter_intra_allowed, filter_intra_size_context,
};
use crate::loopfilter;
use crate::predict::FilterIntraMode;
use crate::txsize::{self, TX_4X4_LOG2, TxSplit, TxfmContexts};
use nc_common::PictureRecycler;
use nc_common::decode::DecodeError;
use std::rc::Rc;

/// Luma border of reconstructed (reference) pictures: motion vectors may
/// point this far outside the frame.
const RECON_BORDER: usize = 64;
#[path = "decoder_headers.rs"]
mod headers;

/// `NUM_REF_FRAMES` (AV1 §3).
const NUM_REF_FRAMES: usize = 8;
/// OBU types decoded (AV1 §6.2.2).
const OBU_SEQUENCE_HEADER: u8 = 1;
const OBU_TEMPORAL_DELIMITER: u8 = 2;
const OBU_FRAME: u8 = 6;

/// A decoded frame as kept in reference slots: its picture and final CDFs.
#[derive(Debug)]
struct SavedFrame {
    picture: Picture,
    cdfs: CdfContext,
}

/// Stateful decoder for nc-av1's shown 8-bit 4:2:0 single-tile packets.
/// Each packet is one raw OBU temporal unit, as returned by the encoder.
#[derive(Debug)]
pub struct Decoder {
    sequence: Option<headers::Sequence>,
    /// Reference slots; a key frame fills all eight with one frame.
    slots: [Option<Rc<SavedFrame>>; NUM_REF_FRAMES],
    dsp: Dsp,
    /// Released pictures: replaced references and outputs the caller
    /// returns ([`Decoder::recycle`]) become later reconstructions and
    /// outputs. Decoding writes every sample of the coded area before
    /// reading it, so their stale samples never reach the output.
    pictures: PictureRecycler,
}
impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}
impl Decoder {
    /// Test hook: overwrite every reference picture with `value`, as a
    /// decoder that lost a frame would hold wrong references.
    #[cfg(test)]
    pub(crate) fn corrupt_references(&mut self, value: u8) {
        for slot in self.slots.iter_mut().flatten() {
            let mut picture = slot.picture.clone();
            for plane in PlaneIndex::ALL {
                picture.plane_mut(plane).view_mut().fill(value);
            }
            picture.extend_borders();
            *slot = Rc::new(SavedFrame {
                picture,
                cdfs: slot.cdfs.clone(),
            });
        }
    }
    /// Start without sequence information or reference pictures.
    #[must_use]
    pub fn new() -> Self {
        Self {
            sequence: None,
            slots: std::array::from_fn(|_| None),
            dsp: Dsp::new(),
            pictures: PictureRecycler::default(),
        }
    }
    /// Return a picture [`Decoder::decode`] produced once the caller is done
    /// with it, so a later frame reuses its buffer instead of allocating.
    pub fn recycle(&mut self, picture: Picture) {
        self.pictures.give(picture);
    }
    /// Colour signalling of the active sequence header (`None` before the
    /// first one).
    #[must_use]
    pub fn colour(&self) -> Option<nc_common::ColourInfo> {
        self.sequence.as_ref().map(|s| s.colour)
    }
    /// Decode one encoded frame. Unsupported tools and invalid/truncated data
    /// return errors; a failed packet never replaces the previous reference.
    ///
    /// # Errors
    /// Returns [`DecodeError`] for malformed, truncated or unsupported syntax,
    /// missing references, or dimensions beyond the supported allocation limit.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Picture, DecodeError> {
        if packet.len() > 256 * 1024 * 1024 {
            return Err(DecodeError::Unsupported("AV1 packet size limit"));
        }
        let mut sequence = self.sequence;
        let mut frame = None;
        for obu in headers::packets(packet)? {
            match obu.kind {
                OBU_SEQUENCE_HEADER => {
                    if frame.is_some() {
                        return Err(DecodeError::Malformed("sequence after AV1 frame"));
                    }
                    sequence = Some(headers::sequence(obu.payload)?);
                }
                OBU_TEMPORAL_DELIMITER if obu.payload.is_empty() => {}
                OBU_FRAME => {
                    let layers = sequence.map_or(1, |s| s.temporal_layers);
                    if obu.temporal_id >= layers {
                        return Err(DecodeError::Malformed("AV1 temporal id above the layers"));
                    }
                    if frame.replace(obu.payload).is_some() {
                        return Err(DecodeError::Unsupported("multiple AV1 frames per packet"));
                    }
                }
                _ => return Err(DecodeError::Unsupported("AV1 OBU type")),
            }
        }
        let seq = sequence.ok_or(DecodeError::Malformed("AV1 frame before sequence"))?;
        let (header, tile) =
            headers::frame(frame.ok_or(DecodeError::Truncated)?, seq.width, seq.height)?;
        let reference = if header.kind == FrameKind::Key {
            None
        } else {
            let saved = self.slots[usize::from(header.references.reference)]
                .as_ref()
                .filter(|_| self.sequence == sequence)
                .ok_or(DecodeError::Malformed(
                    "AV1 inter frame without matching reference",
                ))?;
            Some(Rc::clone(saved))
        };
        let cdfs = Box::new(match &reference {
            None => CdfContext::new(coeff_cdf_q_ctx(header.base_q_idx)),
            Some(saved) => saved.cdfs.clone(),
        });
        // Blocks cover whole 8x8 units beyond the frame size (§7.21).
        let (coded_width, coded_height) = super::coded_picture_size(header.width, header.height);
        let coded = FrameHeader {
            width: coded_width,
            height: coded_height,
            ..header
        };
        let recon = self
            .pictures
            .take(coded_width, coded_height, RECON_BORDER)?;
        let mut state = FrameDecoder::new(
            coded,
            cdfs,
            &self.dsp,
            reference.as_ref().map(|saved| &saved.picture),
            recon,
            seq.filter_intra,
        );
        let mut reader = SymbolReader::new(tile)?.adapting(!header.disable_cdf_update);
        state.tiles(&mut reader)?;
        state.loop_filters(&header);
        // References clamp to the frame size (§7.11.3.3).
        if (coded_width, coded_height) != (header.width, header.height) {
            state.recon.replicate_beyond(header.width, header.height);
        }
        state.recon.extend_borders();
        let FrameDecoder { recon, cdfs, .. } = state;
        let mut output = self.pictures.take(header.width, header.height, 0)?;
        copy_visible(&recon, &mut output);
        // Key frames refresh every slot (refresh_frame_flags = 0xFF implied).
        let refresh = if header.kind == FrameKind::Key {
            u8::MAX
        } else {
            header.references.refresh
        };
        self.store_references(recon, &cdfs, refresh);
        self.sequence = sequence;
        Ok(output)
    }
    /// Keep the reconstruction and final CDFs in the slots `refresh` names
    /// (§7.20); pictures no slot holds any more are released for reuse.
    fn store_references(&mut self, recon: Picture, cdfs: &CdfContext, refresh: u8) {
        if refresh == 0 {
            self.pictures.give(recon);
            return;
        }
        let saved = Rc::new(SavedFrame {
            picture: recon,
            cdfs: cdfs.saved(),
        });
        for (slot, held) in self.slots.iter_mut().enumerate() {
            if refresh & (1 << slot) != 0
                && let Some(replaced) = held.replace(Rc::clone(&saved))
                && let Ok(frame) = Rc::try_unwrap(replaced)
            {
                self.pictures.give(frame.picture);
            }
        }
    }
}

/// Copy the top-left `output`-sized part of a decoded picture into `output`.
fn copy_visible(picture: &Picture, output: &mut Picture) {
    for plane in PlaneIndex::ALL {
        let source = picture.plane(plane).view();
        let mut dest = output.plane_mut(plane).view_mut();
        for y in 0..dest.height() {
            let w = dest.width();
            dest.row_mut(y).copy_from_slice(&source.row(y)[..w]);
        }
    }
}

/// The temporal layer of an emitted temporal unit: its frame OBU's
/// `temporal_id` (0 without an extension header), what operating-point
/// selection (§7.18) compares against the layers it keeps.
///
/// # Errors
///
/// Malformed OBU framing, or a temporal unit without a frame.
pub fn temporal_unit_layer(temporal_unit: &[u8]) -> Result<u8, DecodeError> {
    headers::packets(temporal_unit)?
        .into_iter()
        .find(|obu| obu.kind == OBU_FRAME)
        .map(|obu| obu.temporal_id)
        .ok_or(DecodeError::Malformed("temporal unit without a frame"))
}

struct FrameDecoder<'a> {
    header: FrameHeader,
    /// Boxed so the frame state stays small to move (about 16 KiB).
    cdfs: Box<CdfContext>,
    mode_info: ModeInfoGrid,
    above: [Vec<u8>; 3],
    left: [Vec<u8>; 3],
    recon: Picture,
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
    fn new(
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
    fn loop_filters(&mut self, header: &FrameHeader) {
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
    fn tiles(&mut self, r: &mut SymbolReader<'_>) -> Result<(), DecodeError> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Av1Backend;
    use crate::cdef::CdefParams;
    use nc_encoder::{
        BlockDecision, Codec, CodecBackend, Encoder, EncoderConfig, FramePlan, FrameRate,
        FrameType, ParamOverrides, PredictionMode,
    };
    fn config(width: usize, height: usize, quantizer: u32, block_log2: u8) -> EncoderConfig {
        EncoderConfig {
            codec: Codec::Av1,
            width,
            height,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer,
            intra_period: 3,
            block_log2,
            key_qp_offset: None,
            temporal_layers: 1,
            signal: nc_encoder::StreamSignal::default(),
            params: ParamOverrides::default(),
        }
    }
    fn source(width: usize, height: usize, frame: usize) -> Picture {
        let mut p = Picture::new(width, height, 64).unwrap();
        for plane in PlaneIndex::ALL {
            let mut v = p.plane_mut(plane).view_mut();
            for y in 0..v.height() {
                for x in 0..v.width() {
                    v.row_mut(y)[x] =
                        ((x * 13 + y * 7 + (x ^ y) * 3 + frame * 11 + plane as usize * 29) % 251)
                            as u8;
                }
            }
        }
        p.extend_borders();
        p
    }
    #[test]
    fn colour_signalling_reaches_the_decoder() {
        use nc_encoder::{ColourDescription, ColourInfo};
        for colour in [
            ColourInfo::default(),
            ColourInfo {
                description: Some(ColourDescription::BT709),
                full_range: true,
            },
            ColourInfo {
                description: None,
                full_range: true,
            },
        ] {
            let mut cfg = config(64, 64, 120, 4);
            cfg.signal.colour = colour;
            let mut encoder = Encoder::<Av1Backend>::new(cfg).unwrap();
            let mut decoder = Decoder::new();
            for frame in 0..3 {
                let packet = encoder.encode(&source(64, 64, frame));
                assert_picture(
                    &decoder.decode(&packet.data).unwrap(),
                    encoder.reconstruction(),
                );
            }
            assert_eq!(decoder.colour(), Some(colour));
        }
    }
    /// Packets of `frames` frames coded with `settings`, each checked
    /// against our decoder.
    fn overlay_packets(settings: &[(&str, f32)], frames: usize) -> Vec<Vec<u8>> {
        let mut cfg = config(256, 128, 160, 4);
        cfg.intra_period = 300;
        for &(name, value) in settings {
            cfg.params.set(name, value);
        }
        let mut encoder = Encoder::<Av1Backend>::new(cfg).unwrap();
        let mut decoder = Decoder::new();
        (0..frames)
            .map(|frame| {
                let packet = encoder.encode(&source(256, 128, frame));
                assert_picture(
                    &decoder.decode(&packet.data).unwrap(),
                    encoder.reconstruction(),
                );
                packet.data
            })
            .collect()
    }
    #[test]
    fn nonbase_overlay_changes_only_nonbase_frames() {
        const FRAMES: usize = 6;
        let plain = overlay_packets(&[], FRAMES);
        // Non-base values equal to the ordinary ones change nothing.
        let same = overlay_packets(
            &[
                ("nonbase.av1.loop_filter", 1.0),
                ("nonbase.decision.max_cheap_vectors", 16.0),
            ],
            FRAMES,
        );
        assert_eq!(plain, same);
        let cheap = overlay_packets(
            &[
                ("nonbase.av1.loop_filter", 0.0),
                ("nonbase.decision.max_cheap_vectors", 1.0),
            ],
            FRAMES,
        );
        // Frame 0 is key and base; frame 1 is the first non-base frame.
        assert_eq!(plain[0], cheap[0]);
        assert_ne!(plain[1], cheap[1]);
    }
    #[test]
    fn disposable_only_overlay_leaves_referenced_frames_unchanged() {
        const FRAMES: usize = 6;
        let layered = |settings: &[(&str, f32)]| {
            let mut cfg = config(256, 128, 160, 4);
            cfg.intra_period = 300;
            cfg.temporal_layers = 2;
            cfg.params.set("layers.adaptive", 0.0);
            for &(name, value) in settings {
                cfg.params.set(name, value);
            }
            let mut encoder = Encoder::<Av1Backend>::new(cfg).unwrap();
            let mut decoder = Decoder::new();
            (0..FRAMES)
                .map(|frame| {
                    let packet = encoder.encode(&source(256, 128, frame));
                    assert_picture(
                        &decoder.decode(&packet.data).unwrap(),
                        encoder.reconstruction(),
                    );
                    packet
                })
                .collect::<Vec<_>>()
        };
        let plain = layered(&[]);
        let cheap = layered(&[
            ("decision.nonbase_disposable_only", 1.0),
            ("nonbase.av1.loop_filter", 0.0),
            ("nonbase.decision.max_cheap_vectors", 1.0),
        ]);
        // T0 frames reference only T0 frames, and only the disposable T1
        // frames run the cheap settings.
        for (a, b) in plain.iter().zip(&cheap) {
            assert_eq!(a.data == b.data, a.metadata.temporal_layer == 0);
        }
    }
    #[test]
    fn frames_without_cdf_adaptation_decode() {
        const FRAMES: usize = 6;
        let adapted = overlay_packets(&[], FRAMES);
        // Every frame, key frames included, and non-base frames only.
        let frozen = overlay_packets(&[("av1.cdf_update", 0.0)], FRAMES);
        let nonbase = overlay_packets(&[("nonbase.av1.cdf_update", 0.0)], FRAMES);
        assert_ne!(adapted[0], frozen[0]);
        assert_eq!(adapted[0], nonbase[0]);
        assert_ne!(adapted[1], nonbase[1]);
    }
    #[test]
    fn nonbase_base_period_is_rejected() {
        let mut cfg = config(64, 64, 120, 4);
        cfg.params.set("nonbase.av1.base_period", 2.0);
        assert!(Encoder::<Av1Backend>::new(cfg).is_err());
    }
    #[test]
    fn intra_refresh_recovers_from_wrong_references() {
        const PERIOD: u32 = 3;
        let mut cfg = config(256, 64, 120, 4);
        cfg.intra_period = 4;
        let mut encoder = Encoder::<Av1Backend>::new(cfg).unwrap();
        encoder
            .set_intra_refresh(Some(nc_encoder::IntraRefresh { period: PERIOD }))
            .unwrap();
        let mut dec = Decoder::new();
        let corrupt_after = 5;
        let mut mismatched = false;
        for index in 0..20u64 {
            let frame = encoder.encode(&source(256, 64, index as usize + 1));
            assert_eq!(frame.metadata.frame_type == FrameType::Key, index == 0);
            let pic = dec.decode(&frame.data).unwrap();
            if index == corrupt_after {
                dec.corrupt_references(0);
            }
            let exact = PlaneIndex::ALL.iter().all(|&p| {
                let (a, b) = (
                    pic.plane(p).view(),
                    encoder.reconstruction().plane(p).view(),
                );
                (0..a.height()).all(|y| a.row(y) == b.row(y))
            });
            // Recovery takes at most two sweeps: one to start a new one,
            // one to complete it.
            if index > corrupt_after + 2 * u64::from(PERIOD) {
                assert!(exact, "frame {index} not recovered");
            } else if index > corrupt_after {
                mismatched |= !exact;
            } else {
                assert!(exact, "frame {index}");
            }
        }
        assert!(mismatched, "the corruption had no effect");
    }
    /// A long-term reference every 4 frames in `temporal_layers` fixed
    /// layers; the receiver loses `lost`, reports it, and decodes every
    /// other frame exactly, with no key frame after the first.
    fn long_term_recovery(temporal_layers: u8, lost: &[u64], frames: u64) {
        let mut cfg = config(128, 64, 120, 4);
        cfg.intra_period = 1000;
        cfg.temporal_layers = temporal_layers;
        cfg.params.set("ltr.interval", 4.0);
        cfg.params.set("layers.adaptive", 0.0);
        let mut encoder = Encoder::<Av1Backend>::new(cfg).unwrap();
        let mut decoder = Decoder::new();
        for index in 0..frames {
            let packet = encoder.encode(&source(128, 64, index as usize + 1));
            assert_eq!(packet.metadata.frame_type == FrameType::Key, index == 0);
            if lost.contains(&index) {
                // The receiver never sees this frame and says so.
                encoder.report_loss(index);
                continue;
            }
            let decoded = decoder.decode(&packet.data).unwrap();
            assert_picture(&decoded, encoder.reconstruction());
            encoder.acknowledge(index);
        }
    }
    #[test]
    fn resolution_changes_decode_exactly() {
        let sizes = [(128, 64), (72, 40), (128, 64)];
        let mut cfg = config(128, 64, 120, 4);
        cfg.intra_period = 1000;
        let mut encoder = Encoder::<Av1Backend>::new(cfg).unwrap();
        let mut decoder = Decoder::new();
        for &(width, height) in &sizes {
            encoder.set_resolution(width, height).unwrap();
            for index in 0..4 {
                let packet = encoder.encode(&source(width, height, index + 1));
                assert_eq!(packet.metadata.frame_type == FrameType::Key, index == 0);
                assert_picture(
                    &decoder.decode(&packet.data).unwrap(),
                    encoder.reconstruction(),
                );
            }
        }
    }
    #[test]
    fn long_term_reference_recovers_a_lost_frame() {
        long_term_recovery(1, &[9], 16);
    }
    #[test]
    fn long_term_reference_recovers_with_two_layers() {
        // Frame 10 is T0 (recovered from the LTR marked at 8); 14 is T1.
        long_term_recovery(2, &[10, 14], 20);
    }
    #[test]
    fn long_term_reference_recovers_with_three_layers() {
        // Frame 10 is T1 (recovered from the LTR marked at 8); 14 is T2.
        long_term_recovery(3, &[10, 14], 20);
    }
    fn assert_picture(a: &Picture, b: &Picture) {
        assert_eq!((a.width(), a.height()), (b.width(), b.height()));
        for plane in PlaneIndex::ALL {
            let a = a.plane(plane).view();
            let b = b.plane(plane).view();
            for y in 0..a.height() {
                assert_eq!(a.row(y), b.row(y), "plane={plane:?} row={y}");
            }
        }
    }

    /// A pattern scrolling by whole and half samples, so inter frames use
    /// real vectors.
    fn moving(width: usize, height: usize, frame: usize) -> Picture {
        let mut picture = Picture::new(width, height, 0).unwrap();
        for plane in PlaneIndex::ALL {
            let mut view = picture.plane_mut(plane).view_mut();
            let (plane_width, plane_height) = (view.width(), view.height());
            for row in 0..plane_height {
                for (col, sample) in view.row_mut(row).iter_mut().enumerate() {
                    let x = (col + 3 * frame) % plane_width;
                    let y = (row + frame) % plane_height;
                    *sample = ((x * 13 + y * 7 + (x * y) % 5) % 256) as u8;
                }
            }
        }
        picture
    }

    /// Packets and reconstructions of `frames` moving frames, under rate
    /// control at `bitrate` (bits/s, 200 ms buffer) if given, with a
    /// requested key at frame 9.
    fn coded_sequence(
        settings: EncoderConfig,
        bitrate: Option<u64>,
        frames: usize,
    ) -> (
        Vec<Vec<u8>>,
        Vec<Picture>,
        Option<nc_encoder::RateControlStats>,
    ) {
        let (width, height) = (settings.width, settings.height);
        let mut encoder = Encoder::<Av1Backend>::new(settings).unwrap();
        if let Some(bps) = bitrate {
            let mut rate = nc_encoder::RateControlConfig::new(bps);
            rate.buffer_ms = 200;
            encoder.set_rate_control(rate).unwrap();
        }
        let (mut packets, mut recons) = (Vec::new(), Vec::new());
        for frame in 0..frames {
            if frame == 9 {
                encoder.request_keyframe();
            }
            packets.push(encoder.encode(&source(width, height, frame)).data);
            recons.push(encoder.reconstruction().clone());
        }
        (packets, recons, encoder.rate_control_stats())
    }

    /// The recode contract (`CodecBackend::RECODE`): coding every frame
    /// twice (`debug.recode_identity`) leaves the stream and the
    /// reconstruction unchanged, across keys, a requested key, layers, the
    /// long-term reference, rate control and the CDEF choices reused
    /// between frames.
    #[test]
    fn recoding_every_frame_changes_nothing() {
        let cases: [(u8, f32, Option<u64>); 4] = [
            (1, 0., None),
            (3, 0., None),
            (1, 4., Some(150_000)),
            (2, 0., Some(150_000)),
        ];
        for (layers, ltr_interval, bitrate) in cases {
            let coded = |identity: f32| {
                // A coarse quantizer, so per-superblock CDEF is on, with
                // its choices reused between searched frames.
                let mut settings = config(256, 128, 200, 4);
                settings.params.set("av1.cdef_local_search_period", 4.);
                settings.params.set("av1.cdef_uv_search_primary", 7.);
                settings.params.set("av1.cdef_local_strong_luma", 0.);
                settings.params.set("debug.recode_identity", identity);
                settings.params.set("ltr.interval", ltr_interval);
                settings.intra_period = 7;
                settings.temporal_layers = layers;
                coded_sequence(settings, bitrate, 16)
            };
            let (once, once_recon, _) = coded(0.);
            let (twice, twice_recon, _) = coded(1.);
            assert_eq!(
                once, twice,
                "layers {layers} ltr {ltr_interval} rate {bitrate:?}"
            );
            for (a, b) in once_recon.iter().zip(&twice_recon) {
                assert_picture(a, b);
            }
        }
    }

    /// `rate.recode_overflow`: frames that would overflow a small buffer
    /// are coded again, coarser, and still decode to the reconstruction.
    #[test]
    fn overflowing_frames_are_recoded_and_decode_exactly() {
        let mut settings = config(64, 64, 120, 4);
        settings.params.set("rate.recode_overflow", 1.);
        let (packets, recons, stats) = coded_sequence(settings, Some(20_000), 16);
        assert!(stats.unwrap().recoded_frames > 0);
        let mut decoder = Decoder::new();
        for (packet, recon) in packets.iter().zip(&recons) {
            assert_picture(&decoder.decode(packet).unwrap(), recon);
        }
    }

    #[test]
    fn layered_streams_and_their_operating_points_decode_exactly() {
        for layers in [2u8, 3] {
            let mut settings = config(128, 64, 120, 4);
            settings.intra_period = 11;
            settings.temporal_layers = layers;
            // The fixed patterns (adaptive structure choice off).
            settings.params.set("layers.adaptive", 0.0);
            let mut encoder = Encoder::<Av1Backend>::new(settings).unwrap();
            let mut packets = Vec::new();
            for frame in 0..30 {
                if frame == 17 {
                    encoder.request_keyframe();
                }
                let packet = encoder.encode(&moving(128, 64, frame));
                let layer = temporal_unit_layer(&packet.data).unwrap();
                assert_eq!(layer, packet.metadata.temporal_layer);
                packets.push((packet, encoder.reconstruction().clone()));
            }
            for max_layer in (0..layers).rev() {
                let mut decoder = Decoder::new();
                for (packet, recon) in &packets {
                    if packet.metadata.temporal_layer <= max_layer {
                        let decoded = decoder.decode(&packet.data).unwrap_or_else(|e| {
                            panic!(
                                "L{layers} max {max_layer} frame {}: {e}",
                                packet.metadata.index
                            )
                        });
                        assert_picture(&decoded, recon);
                    }
                }
            }
        }
    }

    #[test]
    fn changing_noise_chroma_offsets_roundtrip_and_match_frame_headers() {
        let mut cfg = config(64, 64, 190, 6);
        cfg.params.set("av1.chroma_delta_q", -24.0);
        cfg.params.set("av1.chroma_noise_scale", 2.0);
        // The unscaled key offset, so the key frame carries the noise offset.
        cfg.params.set("av1.keyframe_chroma_scaled", 0.0);
        // This test drives blocks by hand and never calls `filter_frame`, so
        // per-superblock CDEF (whose choices are made there) stays off.
        cfg.params.set("av1.cdef_per_superblock", 0.0);
        let mut encoder = Av1Backend::new(&cfg).unwrap();
        let mut decoder = Decoder::new();
        let mut previous = None;
        for (index, sigma, delta) in [(0, 0.0, -24), (1, 1.0, -12), (2, 5.0, 0)] {
            encoder.set_noise_sigma(sigma);
            encoder.begin_frame(&FramePlan {
                index,
                frame_type: if index == 0 {
                    FrameType::Key
                } else {
                    FrameType::Inter
                },
                quantizer: cfg.quantizer,
                references: nc_encoder::FrameReferences::FLAT,
                lambda_scale: 1.0,
            });
            let input = source(64, 64, index as usize);
            let mut expected = Picture::new(64, 64, 64).unwrap();
            let block = Block {
                x: 0,
                y: 0,
                log2_size: 6,
            };
            encoder.begin_superblock(0, 0);
            encoder.write_partition(&block, false);
            encoder.encode_block(
                &block,
                &BlockDecision::new(PredictionMode::IntraDc),
                &input,
                previous.as_ref(),
                &mut expected,
            );
            let packet = encoder.end_frame();
            encoder.commit_frame();
            let units = headers::packets(&packet).unwrap();
            let frame = units
                .iter()
                .find(|obu| obu.kind == OBU_FRAME)
                .unwrap()
                .payload;
            assert_eq!(
                headers::frame(frame, 64, 64).unwrap().0.chroma_delta_q,
                delta
            );
            let decoded = decoder.decode(&packet).unwrap();
            assert_picture(&decoded, &expected);
            expected.extend_borders();
            previous = Some(expected);
        }
    }

    #[test]
    fn optional_intra_cfl_local_cdef_and_fast_controls_roundtrip() {
        for variant in 0..6 {
            let mut cfg = config(128, 72, 190, 5);
            if variant >= 4 {
                // Searched chroma and a strong candidate with a secondary strength.
                cfg.params.set("av1.cdef_uv_search_primary", 6.0);
                cfg.params.set("av1.cdef_local_strong_secondary", 2.0);
            }
            cfg.params.set("av1.keyframe_intra_modes", 2.0);
            cfg.params.set("av1.keyframe_cfl", 1.0);
            cfg.params.set(
                "av1.chroma_delta_q",
                if variant % 2 == 0 { -12.0 } else { 11.0 },
            );
            cfg.params.set("av1.cdef_per_superblock", 1.0);
            if variant >= 2 {
                cfg.params.set("av1.pre_tx_skip", 1.0);
                cfg.params.set("av1.pre_tx_skip_score", 70.0);
                cfg.params.set("av1.transform_rd_skip", 2.0);
                cfg.params.set("av1.transform_rd_skip_chroma", 1.0);
            }
            let mut encoder = Encoder::<Av1Backend>::new(cfg).unwrap();
            let mut decoder = Decoder::new();
            for frame in 0..6 {
                let mut input = source(128, 72, frame);
                if variant % 2 == 0 {
                    for plane in [PlaneIndex::U, PlaneIndex::V] {
                        let y = input.plane(PlaneIndex::Y).view();
                        let mut chroma = Vec::new();
                        for r in 0..36 {
                            for c in 0..64 {
                                chroma.push(y.row(2 * r)[2 * c]);
                            }
                        }
                        let mut p = input.plane_mut(plane).view_mut();
                        for r in 0..36 {
                            p.row_mut(r).copy_from_slice(&chroma[r * 64..(r + 1) * 64]);
                        }
                    }
                    input.extend_borders();
                }
                let packet = encoder.encode(&input);
                let decoded = decoder
                    .decode(&packet.data)
                    .unwrap_or_else(|e| panic!("variant{variant} frame{frame}: {e}"));
                assert_picture(&decoded, encoder.reconstruction());
            }
        }
    }
    #[test]
    fn full_key_intra_set_roundtrips() {
        // Oblique directions, angle deltas and filter intra on key frames
        // (filter intra also makes inter-frame intra blocks code the flag),
        // at a size whose last superblock row and column are partial.
        for (deltas, candidates) in [(1.0, 3.0), (2.0, 16.0)] {
            let mut cfg = config(200, 136, 150, 5);
            cfg.params.set("av1.keyframe_directional", 1.0);
            cfg.params.set("av1.keyframe_angle_deltas", deltas);
            cfg.params.set("av1.keyframe_filter_intra", 1.0);
            cfg.params.set("av1.keyframe_cfl", 1.0);
            cfg.params
                .set("av1.keyframe_intra_rd_candidates", candidates);
            let mut encoder = Encoder::<Av1Backend>::new(cfg).unwrap();
            let mut decoder = Decoder::new();
            for frame in 0..3 {
                let packet = encoder.encode(&moving(200, 136, frame));
                let decoded = decoder
                    .decode(&packet.data)
                    .unwrap_or_else(|e| panic!("deltas {deltas} frame {frame}: {e}"));
                assert_picture(&decoded, encoder.reconstruction());
            }
        }
    }

    #[test]
    fn mixed_cdef_indices_are_read_at_their_normative_block_position() {
        let mut cfg = config(128, 64, 240, 6);
        cfg.params.set("av1.cdef_per_superblock", 1.0);
        let mut encoder = Av1Backend::new(&cfg).unwrap();
        encoder.begin_frame(&FramePlan {
            index: 0,
            frame_type: FrameType::Key,
            quantizer: cfg.quantizer,
            references: nc_encoder::FrameReferences::FLAT,
            lambda_scale: 1.0,
        });
        let input = source(128, 64, 0);
        let mut expected = Picture::new(128, 64, 64).unwrap();
        for x in [0, 64] {
            let block = Block {
                x,
                y: 0,
                log2_size: 6,
            };
            encoder.begin_superblock(x, 0);
            encoder.write_partition(&block, false);
            encoder.encode_block(
                &block,
                &BlockDecision::new(PredictionMode::IntraDc),
                &input,
                None,
                &mut expected,
            );
        }
        let filter = CdefParams {
            damping_minus_3: 2,
            y_pri: 7,
            y_sec: 2,
            uv_pri: 2,
            uv_sec: 1,
        };
        encoder.finish_cdef_indices(filter, &[false, true]);
        cdef::apply_selected(&mut expected, &encoder.mode_info, filter, &[false, true]);
        let packet = encoder.end_frame();
        encoder.commit_frame();
        let frame = headers::packets(&packet)
            .unwrap()
            .into_iter()
            .find(|obu| obu.kind == OBU_FRAME)
            .unwrap()
            .payload;
        assert!(
            headers::frame(frame, 128, 64)
                .unwrap()
                .0
                .cdef_alternate
                .is_some()
        );
        assert_picture(&Decoder::new().decode(&packet).unwrap(), &expected);
    }
    #[test]
    fn truncated_packets_fail_without_losing_reference() {
        let mut encoder = Encoder::<Av1Backend>::new(config(32, 24, 190, 4)).unwrap();
        let key = encoder.encode(&source(32, 24, 0));
        let inter = encoder.encode(&source(32, 24, 1));
        let mut decoder = Decoder::new();
        decoder.decode(&key.data).unwrap();
        for n in 0..inter.data.len() {
            assert!(decoder.decode(&inter.data[..n]).is_err(), "prefix {n}");
        }
        assert_picture(
            &decoder.decode(&inter.data).unwrap(),
            encoder.reconstruction(),
        );
        for index in (0..key.data.len()).step_by((key.data.len() / 64).max(1)) {
            let mut corrupt = key.data.clone();
            corrupt[index] ^= 0xff;
            let _ = Decoder::new().decode(&corrupt);
        }
        assert!(Decoder::new().decode(&inter.data).is_err());
    }
    /// Flat frames alternating black and white make every inter residual
    /// ±255. At fine steps these need levels far above what a coarse step
    /// would (32768 for a 64x64 DC at step 8); a fixed level cap once halved
    /// them and reconstructed white as 128..255 (7 dB) at qindex 1-10.
    #[test]
    fn full_swing_inter_residuals_reconstruct_at_fine_steps() {
        const FRAMES: usize = 6;
        const MAX_ERROR: i32 = 2;
        let (w, h) = (128, 64);
        for q in [1, 5, 10] {
            let mut cfg = config(w, h, q, 6);
            cfg.intra_period = 300;
            let mut encoder = Encoder::<Av1Backend>::new(cfg).unwrap();
            let mut decoder = Decoder::new();
            for frame in 0..FRAMES {
                let luma = if frame % 2 == 0 { 0 } else { 255 };
                let mut src = Picture::new(w, h, 64).unwrap();
                for plane in PlaneIndex::ALL {
                    let value = if plane == PlaneIndex::Y { luma } else { 128 };
                    let mut v = src.plane_mut(plane).view_mut();
                    for y in 0..v.height() {
                        v.row_mut(y).fill(value);
                    }
                }
                src.extend_borders();
                let packet = encoder.encode(&src);
                let recon = encoder.reconstruction().plane(PlaneIndex::Y).view();
                for y in 0..recon.height() {
                    for &sample in recon.row(y) {
                        let error = (i32::from(sample) - i32::from(luma)).abs();
                        assert!(error <= MAX_ERROR, "q{q} frame{frame}: {sample} for {luma}");
                    }
                }
                let decoded = decoder.decode(&packet.data).unwrap();
                assert_picture(&decoded, encoder.reconstruction());
            }
        }
    }
    #[test]
    fn independent_decoder_matches_key_inter_and_key_refresh() {
        for (w, h, q, block) in [(64, 64, 100, 5), (128, 72, 190, 6), (32, 24, 240, 3)] {
            let mut encoder = Encoder::<Av1Backend>::new(config(w, h, q, block)).unwrap();
            let mut decoder = Decoder::new();
            for frame in 0..5 {
                let packet = encoder.encode(&source(w, h, frame));
                let decoded = decoder
                    .decode(&packet.data)
                    .unwrap_or_else(|e| panic!("{w}x{h} q{q} frame{frame}: {e}"));
                assert_picture(&decoded, encoder.reconstruction());
            }
        }
    }
}

#[cfg(test)]
mod rate_control_header_tests {
    use super::*;
    use crate::Av1Backend;
    use nc_encoder::{Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides, RateControlConfig};
    #[test]
    fn actual_frame_headers_honor_rc_bounds_and_restore_fixed_key_boost() {
        let config = EncoderConfig {
            codec: Codec::Av1,
            width: 16,
            height: 16,
            frame_rate: FrameRate { num: 15, den: 1 },
            quantizer: 180,
            intra_period: 30,
            block_log2: 4,
            key_qp_offset: None,
            temporal_layers: 1,
            signal: nc_encoder::StreamSignal::default(),
            params: ParamOverrides::default(),
        };
        let mut encoder = Encoder::<Av1Backend>::new(config).unwrap();
        let mut decoder = crate::Decoder::new();
        let mut source = Picture::new(16, 16, 0).unwrap();
        for plane in nc_common::PlaneIndex::ALL {
            let mut view = source.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                for (x, s) in view.row_mut(y).iter_mut().enumerate() {
                    *s = ((x * 13 + y * 7 + plane as usize * 31) % 256) as u8;
                }
            }
        }
        for (index, q) in [100, 140, 80].into_iter().enumerate() {
            let mut rc = RateControlConfig::new(200_000);
            rc.min_quantizer = Some(q);
            rc.max_quantizer = Some(q);
            encoder.set_rate_control(rc).unwrap();
            if index == 2 {
                encoder.request_keyframe();
            }
            let packet = encoder.encode(&source);
            let units = super::headers::packets(&packet.data).unwrap();
            let payload = units
                .iter()
                .find(|obu| obu.kind == OBU_FRAME)
                .unwrap()
                .payload;
            let (header, _) = super::headers::frame(payload, 16, 16).unwrap();
            assert_eq!(header.base_q_idx, q);
            assert_eq!(packet.metadata.quantizer, q);
            assert_eq!(encoder.rate_control_stats().unwrap().current_quantizer, q);
            assert_eq!(header.kind == FrameKind::Key, index != 1);
            let decoded = decoder.decode(&packet.data).unwrap();
            for plane in nc_common::PlaneIndex::ALL {
                assert!(
                    decoded
                        .plane(plane)
                        .view()
                        .rows()
                        .zip(encoder.reconstruction().plane(plane).view().rows())
                        .all(|(a, b)| a == b)
                );
            }
        }
        encoder.disable_rate_control();
        encoder.request_keyframe();
        let packet = encoder.encode(&source);
        let units = super::headers::packets(&packet.data).unwrap();
        let payload = units
            .iter()
            .find(|obu| obu.kind == OBU_FRAME)
            .unwrap()
            .payload;
        let (header, _) = super::headers::frame(payload, 16, 16).unwrap();
        assert_eq!(header.base_q_idx, super::super::scaled_qindex(180, 0.24));
        assert_eq!(packet.metadata.quantizer, 180);
        assert!(encoder.rate_control_stats().is_none());
    }
}
