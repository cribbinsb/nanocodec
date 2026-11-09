//! Independent decoder for nanocodec's bounded HEVC Main-profile packet subset,
//! including temporal sub-layers and streams with upper sub-layers removed.
use crate::{
    collocated::Collocated,
    contexts::{Contexts, SliceKind},
    deblock,
    decoder_cabac::Reader,
    decoder_dpb::Dpb,
    decoder_headers as headers, decoder_residual,
    grid::{self, Cell, Grid},
    inter, mvpred, predict, quant, sao,
    scan::{ScanKind, Scans},
    syntax,
};
use nc_common::decode::{DecodeError, annex_b_units, unescape_rbsp};
use nc_common::{Picture, PlaneIndex};
use nc_dsp::{Dsp, HevcQuantizer};
use nc_encoder::{Block, Mv};

/// NAL unit types decoded (HEVC Table 7-1).
const NAL_TRAIL_N: u8 = 0;
const NAL_TRAIL_R: u8 = 1;
const NAL_IDR_W_RADL: u8 = 19;
const NAL_VPS: u8 = 32;
const NAL_SPS: u8 = 33;
const NAL_PPS: u8 = 34;

/// log2 of the smallest (4x4) transform block.
const MIN_TB_LOG2: u8 = 2;
/// z-order index of the fourth quadrant, which carries a 4x4 luma
/// quartet's chroma (§7.3.8.10, `blkIdx == 3`).
const LAST_QUADRANT: usize = 3;

/// The intra modes of a CU.
#[derive(Debug, Clone, Copy, Default)]
struct IntraModes {
    /// Luma mode of each 4x4 quadrant of the CU's 8x8 cells, z order (all
    /// equal unless `PART_NxN`).
    luma: [u8; 4],
    /// `IntraPredModeC`.
    chroma: u8,
    /// `IntraSplitFlag`.
    split: bool,
}

/// What a CU's whole transform tree shares.
#[derive(Debug, Clone, Copy)]
struct TreeContext {
    /// The intra modes, `None` for inter.
    intra: Option<IntraModes>,
    /// Smallest transform log2 the tree may split to.
    min_log2: u8,
}

/// One node of a transform tree being read.
#[derive(Debug, Clone, Copy)]
struct TuNode {
    block: Block,
    /// `trafoDepth`.
    depth: usize,
    /// The parent's `cbf_cb` / `cbf_cr`.
    parent_chroma: (bool, bool),
    /// `blkIdx`: z-order index among its siblings.
    index: usize,
}

/// Stateful single-reference decoder. Each packet contains one Annex-B access unit.
pub struct Decoder {
    sequence: Option<headers::Sequence>,
    parameters: Option<headers::Parameters>,
    dpb: Dpb,
    dsp: Dsp,
}
impl std::fmt::Debug for Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decoder")
            .field("sequence", &self.sequence)
            .field("parameters", &self.parameters)
            .field("dpb", &self.dpb)
            .finish_non_exhaustive()
    }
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
        self.dpb.corrupt_pictures(value);
    }
    /// Construct an empty decoder; the first packet must carry parameter sets and an IDR.
    #[must_use]
    pub fn new() -> Self {
        Self {
            sequence: None,
            parameters: None,
            dpb: Dpb::default(),
            dsp: Dsp::new(),
        }
    }
    /// Colour signalling of the active SPS (`None` before the first one).
    #[must_use]
    pub fn colour(&self) -> Option<nc_common::ColourInfo> {
        self.sequence.as_ref().map(|s| s.colour)
    }
    /// Parse and reconstruct one packet without consulting encoder decisions.
    /// # Errors
    /// Rejects malformed/truncated packets and syntax outside the supported subset.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Picture, DecodeError> {
        let units = annex_b_units(packet)?;
        let mut picture = None;
        let mut sequence = self.sequence;
        let mut parameters = self.parameters;
        for nal in units {
            if nal.len() < 2 {
                return Err(DecodeError::Truncated);
            }
            if nal[0] & 0x81 != 0 || nal[1] == 0 || nal[1] > 7 {
                return Err(DecodeError::Unsupported("NAL layer or temporal id"));
            }
            let kind = (nal[0] >> 1) & 63;
            let temporal_id = u32::from(nal[1] - 1);
            let rbsp = unescape_rbsp(&nal[2..])?;
            if temporal_id != 0 && !matches!(kind, NAL_TRAIL_N | NAL_TRAIL_R) {
                return Err(DecodeError::Malformed(
                    "parameter set or IDR above sub-layer 0",
                ));
            }
            match kind {
                NAL_VPS => headers::vps(&rbsp)?,
                NAL_SPS => sequence = Some(headers::sequence(&rbsp)?),
                NAL_PPS => parameters = Some(headers::parameters(&rbsp)?),
                NAL_TRAIL_N | NAL_TRAIL_R | NAL_IDR_W_RADL => {
                    if picture.is_some() {
                        return Err(DecodeError::Unsupported("multiple pictures in packet"));
                    }
                    let sequence = sequence.ok_or(DecodeError::Malformed("missing SPS"))?;
                    let parameters = parameters.ok_or(DecodeError::Malformed("missing PPS"))?;
                    if temporal_id >= sequence.sub_layers {
                        return Err(DecodeError::Malformed(
                            "temporal id above the SPS sub-layers",
                        ));
                    }
                    let idr = kind == NAL_IDR_W_RADL;
                    let slice = headers::slice(&rbsp, idr, parameters, &sequence)?;
                    // TRAIL_N is a sub-layer non-reference picture; only
                    // TemporalId 0 reference pictures anchor POC (§8.3.1).
                    let tid0 = temporal_id == 0 && kind != NAL_TRAIL_N;
                    picture = Some(self.decode_slice(sequence, parameters, &slice, idr, tid0)?);
                }
                _ => return Err(DecodeError::Unsupported("NAL type")),
            }
        }
        let recon = picture.ok_or(DecodeError::Malformed("packet has no picture"))?;
        self.sequence = sequence;
        self.parameters = parameters;
        Ok(recon)
    }

    /// Decode one picture: POC, reference picture set, reconstruction, and
    /// keeping it for later pictures.
    fn decode_slice(
        &mut self,
        sequence: headers::Sequence,
        parameters: headers::Parameters,
        slice: &headers::Slice<'_>,
        idr: bool,
        tid0: bool,
    ) -> Result<Picture, DecodeError> {
        let poc = self.dpb.picture_order_count(idr, slice.poc_lsb);
        let (decoded, motion_distance) = if idr {
            (
                decode_picture(sequence, parameters, slice, None, None, &self.dsp)?,
                1,
            )
        } else {
            let set = match slice.explicit_set.as_ref() {
                Some(set) => set,
                None => sequence
                    .reference_set(slice.reference_set)
                    .ok_or(DecodeError::Malformed("reference set index"))?,
            };
            let reference = self.dpb.apply_set(poc, set.entries())?;
            if reference.picture.width() != sequence.width
                || reference.picture.height() != sequence.height
            {
                return Err(DecodeError::Malformed("missing matching reference picture"));
            }
            let distance = reference.collocated.cur_distance;
            let decoded = decode_picture(
                sequence,
                parameters,
                slice,
                Some(reference.picture),
                slice.temporal_mvp.then_some(reference.collocated),
                &self.dsp,
            )?;
            (decoded, distance)
        };
        let (mut recon, grid) = decoded;
        recon.extend_borders();
        let output = cropped(&recon, sequence.visible)?;
        self.dpb
            .store(poc, slice.poc_lsb, (recon, grid), motion_distance, tid0);
        Ok(output)
    }
}
/// The display window of a decoded picture (its top-left `visible` part).
fn cropped(picture: &Picture, (width, height): (usize, usize)) -> Result<Picture, DecodeError> {
    let mut out = Picture::new(width, height, 0)?;
    for plane in PlaneIndex::ALL {
        let source = picture.plane(plane).view();
        let mut dest = out.plane_mut(plane).view_mut();
        for y in 0..dest.height() {
            let w = dest.width();
            dest.row_mut(y).copy_from_slice(&source.row(y)[..w]);
        }
    }
    Ok(out)
}

struct Frame<'a> {
    seq: headers::Sequence,
    pps: headers::Parameters,
    kind: SliceKind,
    qp: i32,
    grid: Grid,
    col: Option<Collocated<'a>>,
    reference: Option<&'a Picture>,
    recon: Picture,
    dsp: &'a Dsp,
    scans: Scans,
    next_cu: u32,
    next_tu: u32,
    /// Per-transform-block buffers, reused instead of four heap vectors per
    /// block.
    scratch: Box<BlockScratch>,
}

/// Samples of the largest transform block (32x32).
const MAX_BLOCK_SAMPLES: usize = 32 * 32;

/// One transform block's levels, prediction and residual stages.
struct BlockScratch {
    levels: [i32; MAX_BLOCK_SAMPLES],
    pred: [u8; MAX_BLOCK_SAMPLES],
    scaled: [i32; MAX_BLOCK_SAMPLES],
    residual: [i32; MAX_BLOCK_SAMPLES],
}
fn decode_picture<'a>(
    seq: headers::Sequence,
    pps: headers::Parameters,
    slice: &headers::Slice<'_>,
    reference: Option<&'a Picture>,
    col: Option<Collocated<'a>>,
    dsp: &'a Dsp,
) -> Result<(Picture, Grid), DecodeError> {
    let mut f = Frame {
        seq,
        pps,
        kind: slice.kind,
        qp: slice.qp,
        grid: Grid::new(seq.width, seq.height),
        col: if slice.kind == SliceKind::Intra {
            None
        } else {
            col
        },
        reference,
        recon: Picture::new(seq.width, seq.height, 64)?,
        dsp,
        scans: Scans::new(),
        next_cu: 0,
        next_tu: 0,
        scratch: Box::new(BlockScratch {
            levels: [0; MAX_BLOCK_SAMPLES],
            pred: [0; MAX_BLOCK_SAMPLES],
            scaled: [0; MAX_BLOCK_SAMPLES],
            residual: [0; MAX_BLOCK_SAMPLES],
        }),
    };
    let mut r = Reader::new(slice.data)?;
    let mut ctx = Contexts::for_slice(slice.kind, slice.qp);
    let mut offsets = sao::PictureSao {
        cols: seq.width.div_ceil(64),
        ctbs: Vec::new(),
    };
    let rows = seq.height.div_ceil(64);
    for cy in 0..rows {
        for cx in 0..offsets.cols {
            read_sao(&mut r, &mut ctx, &mut offsets, cx, cy, slice.sao)?;
            f.node(
                &mut r,
                &mut ctx,
                Block {
                    x: cx * 64,
                    y: cy * 64,
                    log2_size: 6,
                },
            )?;
            let end = r.terminate()?;
            if end != (cy + 1 == rows && cx + 1 == offsets.cols) {
                return Err(DecodeError::Malformed("slice termination"));
            }
        }
    }
    if let Some((beta_offset_div2, tc_offset_div2)) = slice.deblock {
        deblock::deblock(
            &mut f.recon,
            &f.grid,
            &deblock::Strength {
                qp: f.qp,
                chroma_qp_offset: pps.chroma_offset,
                beta_offset_div2,
                tc_offset_div2,
            },
        );
    }
    sao::apply(&mut f.recon, &offsets);
    Ok((f.recon, f.grid))
}
fn read_sao(
    r: &mut Reader<'_>,
    ctx: &mut Contexts,
    pic: &mut sao::PictureSao,
    x: usize,
    y: usize,
    enabled: (bool, bool),
) -> Result<(), DecodeError> {
    let active = enabled.0 || enabled.1;
    let (value, signal) = if active && x > 0 && r.bin(&mut ctx.sao_merge_flag)? {
        (pic.ctbs[y * pic.cols + x - 1].0, sao::Signal::MergeLeft)
    } else if active && y > 0 && r.bin(&mut ctx.sao_merge_flag)? {
        (pic.ctbs[(y - 1) * pic.cols + x].0, sao::Signal::MergeUp)
    } else {
        let mut value = sao::CtbSao::default();
        for (luma, on) in [(true, enabled.0), (false, enabled.1)] {
            if !on || !r.bin(&mut ctx.sao_type_idx)? {
                continue;
            }
            let band = !r.bypass()?; // sao_type_idx 1 (band) or 2 (edge)
            let mut params = sao::ComponentSao {
                kind: if band {
                    sao::SaoKind::Band([0; 2])
                } else {
                    sao::SaoKind::Edge(0)
                },
                offsets: [[0; 4]; 2],
            };
            for plane in 0..if luma { 1 } else { 2 } {
                let mut magnitudes = [0i8; 4];
                for magnitude in &mut magnitudes {
                    while i32::from(*magnitude) < sao::MAX_OFFSET && r.bypass()? {
                        *magnitude += 1;
                    }
                }
                let offsets = &mut params.offsets[plane];
                match &mut params.kind {
                    sao::SaoKind::Band(positions) => {
                        for (offset, magnitude) in offsets.iter_mut().zip(magnitudes) {
                            let negative = magnitude != 0 && r.bypass()?;
                            *offset = if negative { -magnitude } else { magnitude };
                        }
                        positions[plane] = r.bypass_bits(5)? as u8;
                    }
                    sao::SaoKind::Edge(class) => {
                        // Categories 1 and 2 add, 3 and 4 subtract (§7.4.9.3.2).
                        for (cat, (offset, magnitude)) in
                            offsets.iter_mut().zip(magnitudes).enumerate()
                        {
                            *offset = if cat < 2 { magnitude } else { -magnitude };
                        }
                        if plane == 0 {
                            *class = r.bypass_bits(2)? as u8;
                        }
                    }
                }
            }
            if luma {
                value.luma = Some(params);
            } else {
                value.chroma = Some(params);
            }
        }
        (value, sao::Signal::Explicit)
    };
    pic.ctbs.push((value, signal));
    Ok(())
}
impl Frame<'_> {
    fn node(
        &mut self,
        r: &mut Reader<'_>,
        ctx: &mut Contexts,
        b: Block,
    ) -> Result<(), DecodeError> {
        if b.x >= self.seq.width || b.y >= self.seq.height {
            return Ok(());
        }
        let inside = b.is_inside(self.seq.width, self.seq.height);
        let split = if b.log2_size <= 3 {
            false
        } else if !inside {
            true
        } else {
            let i = syntax::split_ctx_inc(&self.grid, &b);
            r.bin(&mut ctx.split_cu_flag[i])?
        };
        if split {
            for child in b.quadrants() {
                self.node(r, ctx, child)?;
            }
            return Ok(());
        }
        if !inside {
            return Err(DecodeError::Malformed("partial minimum CU"));
        }
        self.cu(r, ctx, b)
    }
    /// The luma modes (one per 4x4 quadrant, z order) and `IntraPredModeC`
    /// of an intra CU (§7.3.8.5, §8.4.2, §8.4.3). `PART_NxN` 8x8 CUs code
    /// four luma modes; each unit's candidate list sees the units before it,
    /// so the CU's cell is updated as they are derived.
    fn intra_modes(
        &mut self,
        r: &mut Reader<'_>,
        ctx: &mut Contexts,
        b: &Block,
    ) -> Result<IntraModes, DecodeError> {
        let quarters = b.log2_size == 3 && !r.bin(&mut ctx.part_mode)?;
        let units = if quarters { 4 } else { 1 };
        let mut from_list = [false; 4];
        for flag in &mut from_list[..units] {
            *flag = r.bin(&mut ctx.prev_intra_luma_pred_flag)?;
        }
        let mut luma = [0u8; 4];
        let half = b.size() / 2;
        for unit in 0..units {
            let (x, y) = (b.x + (unit & 1) * half, b.y + (unit >> 1) * half);
            let (left, above) = self.grid.neighbour_intra_modes(x, y);
            let mpm = predict::most_probable(left, above);
            let mode = if from_list[unit] {
                let index = if r.bypass()? {
                    1 + usize::from(r.bypass()?)
                } else {
                    0
                };
                mpm[index]
            } else {
                let mut mode = r.bypass_bits(5)? as u8;
                let mut sorted = mpm;
                sorted.sort_unstable();
                for m in sorted {
                    if mode >= m {
                        mode += 1;
                    }
                }
                mode
            };
            if mode > 34 {
                return Err(DecodeError::Malformed("intra prediction mode"));
            }
            if quarters {
                luma[unit] = mode;
                self.grid.set_intra_cell(b.x, b.y, luma);
            } else {
                luma = [mode; 4];
            }
        }
        let chroma = if r.bin(&mut ctx.intra_chroma_pred_mode)? {
            r.bypass_bits(2)? as u8
        } else {
            predict::CHROMA_DM
        };
        Ok(IntraModes {
            luma,
            // 4:2:0 chroma follows the first unit's luma mode (§8.4.3).
            chroma: predict::chroma_mode(chroma, luma[0]),
            split: quarters,
        })
    }
    fn cu(&mut self, r: &mut Reader<'_>, ctx: &mut Contexts, b: Block) -> Result<(), DecodeError> {
        let neighbour_skip =
            |x: isize, y: isize| self.grid.available(b.x, b.y, x, y).is_some_and(|c| c.skip);
        let skip_index = usize::from(neighbour_skip(b.x as isize - 1, b.y as isize))
            + usize::from(neighbour_skip(b.x as isize, b.y as isize - 1));
        let skip = self.kind == SliceKind::Predicted && r.bin(&mut ctx.cu_skip_flag[skip_index])?;
        let intra = !skip && (self.kind == SliceKind::Intra || r.bin(&mut ctx.pred_mode_flag)?);
        let mut cell = Cell {
            skip,
            depth: 6 - b.log2_size,
            cu: self.next_cu,
            // Skipped/root-CBF-zero CUs have no parsed transform tree. Keep
            // their inferred zero-residual region distinct from coded TU0;
            // otherwise deblocking can lose bS1 against its first coded neighbour.
            tu: u32::MAX,
            ..Cell::default()
        };
        self.next_cu += 1;
        let mut residual = true;
        let mut modes = IntraModes::default();
        if intra {
            modes = self.intra_modes(r, ctx, &b)?;
            cell.intra = true;
            cell.intra_modes = modes.luma;
        } else {
            let merge = skip || {
                if !r.bin(&mut ctx.part_mode)? {
                    return Err(DecodeError::Unsupported("inter non-square partition"));
                }
                r.bin(&mut ctx.merge_flag)?
            };
            cell.mv = if merge {
                let index = usize::from(r.bin(&mut ctx.merge_idx)?);
                mvpred::merge_candidates(&self.grid, self.col.as_ref(), b.x, b.y, b.size())[index]
            } else {
                let (mv, coded) = self.amvp_vector(r, ctx, &b)?;
                residual = coded;
                mv
            };
            if skip {
                residual = false;
            }
            self.inter_prediction(&b, cell.mv)?;
        }
        let mut tus = Vec::new();
        if residual {
            let depth = if intra {
                self.seq.intra_depth + u8::from(modes.split)
            } else {
                self.seq.inter_depth
            };
            let tree = TreeContext {
                intra: intra.then_some(modes),
                min_log2: syntax::min_transform_log2(b.log2_size, depth, self.seq.max_tu),
            };
            let node = TuNode {
                block: b,
                depth: 0,
                parent_chroma: (true, true),
                index: 0,
            };
            self.tu(r, ctx, tree, node, &mut tus)?;
        }
        self.grid.fill(b.x, b.y, b.size(), cell);
        for (tu, coded) in tus {
            self.grid
                .set_transform(tu.x, tu.y, tu.size(), self.next_tu, coded);
            self.next_tu += 1;
        }
        Ok(())
    }
    /// An AMVP-coded vector (`mvd_coding()` §7.3.8.9, `mvp_l0_flag`) and
    /// the CU's `rqt_root_cbf`.
    fn amvp_vector(
        &self,
        r: &mut Reader<'_>,
        ctx: &mut Contexts,
        b: &Block,
    ) -> Result<(Mv, bool), DecodeError> {
        let mut nonzero = [false; 2];
        for n in &mut nonzero {
            *n = r.bin(&mut ctx.abs_mvd_greater0)?;
        }
        let mut greater = [false; 2];
        for (i, g) in greater.iter_mut().enumerate() {
            if nonzero[i] {
                *g = r.bin(&mut ctx.abs_mvd_greater1)?;
            }
        }
        let mut delta = [0i32; 2];
        for i in 0..2 {
            if nonzero[i] {
                let mag = if greater[i] {
                    r.eg(1)?
                        .checked_add(2)
                        .ok_or(DecodeError::Malformed("motion delta"))?
                } else {
                    1
                };
                delta[i] =
                    i32::try_from(mag).map_err(|_| DecodeError::Malformed("motion delta"))?;
                if r.bypass()? {
                    delta[i] = -delta[i];
                }
            }
        }
        let index = usize::from(r.bin(&mut ctx.mvp_flag)?);
        let pred =
            mvpred::amvp_candidates(&self.grid, self.col.as_ref(), b.x, b.y, b.size())[index];
        let residual = r.bin(&mut ctx.rqt_root_cbf)?;
        let mv = Mv {
            x: i16::try_from(i32::from(pred.x) + delta[0])
                .map_err(|_| DecodeError::Malformed("motion vector"))?,
            y: i16::try_from(i32::from(pred.y) + delta[1])
                .map_err(|_| DecodeError::Malformed("motion vector"))?,
        };
        Ok((mv, residual))
    }
    fn inter_prediction(&mut self, b: &Block, mv: Mv) -> Result<(), DecodeError> {
        let reference = self
            .reference
            .ok_or(DecodeError::Malformed("missing reference"))?;
        for plane in PlaneIndex::ALL {
            let shift = usize::from(plane != PlaneIndex::Y);
            let (x, y, n) = (b.x >> shift, b.y >> shift, b.size() >> shift);
            let mut pred = vec![0; n * n];
            if shift == 0 {
                inter::predict_luma(self.dsp, reference.plane(plane), x, y, n, n, mv, &mut pred);
            } else {
                inter::predict_chroma(self.dsp, reference.plane(plane), x, y, n, n, mv, &mut pred);
            }
            let mut view = self.recon.plane_mut(plane).view_mut();
            for row in 0..n {
                view.row_mut(y + row)[x..x + n].copy_from_slice(&pred[row * n..(row + 1) * n]);
            }
        }
        Ok(())
    }
    /// `transform_tree()` (§7.3.8.8) and its `transform_unit()`s
    /// (§7.3.8.10): reads, predicts (intra) and reconstructs every block.
    fn tu(
        &mut self,
        r: &mut Reader<'_>,
        ctx: &mut Contexts,
        tree: TreeContext,
        node: TuNode,
        tus: &mut Vec<(Block, bool)>,
    ) -> Result<(), DecodeError> {
        let TuNode {
            block: b,
            depth,
            parent_chroma,
            index,
        } = node;
        let forced_first = tree.intra.is_some_and(|m| m.split);
        let split = if b.log2_size > self.seq.max_tu || (forced_first && depth == 0) {
            true
        } else if syntax::split_transform_flag_present(
            b.log2_size,
            depth,
            tree.min_log2,
            self.seq.max_tu,
            forced_first,
        ) {
            r.bin(&mut ctx.transform_split[usize::from(5 - b.log2_size)])?
        } else {
            false
        };
        // A 4x4 luma block carries no chroma flags: its chroma is the 8x8
        // parent's, coded after the fourth block.
        let (cb, cr) = if b.log2_size > MIN_TB_LOG2 {
            let cb = if depth == 0 || parent_chroma.0 {
                r.bin(&mut ctx.cbf_chroma[depth])?
            } else {
                false
            };
            let cr = if depth == 0 || parent_chroma.1 {
                r.bin(&mut ctx.cbf_chroma[depth])?
            } else {
                false
            };
            (cb, cr)
        } else {
            parent_chroma
        };
        if split {
            if b.log2_size == MIN_TB_LOG2 + 1 && tree.intra.is_none() {
                return Err(DecodeError::Unsupported("4x4 inter luma TU"));
            }
            if b.log2_size == MIN_TB_LOG2 {
                return Err(DecodeError::Malformed("split below 4x4"));
            }
            for (index, child) in b.quadrants().into_iter().enumerate() {
                let child = TuNode {
                    block: child,
                    depth: depth + 1,
                    parent_chroma: (cb, cr),
                    index,
                };
                self.tu(r, ctx, tree, child, tus)?;
            }
            return Ok(());
        }
        let intra = tree.intra.is_some();
        let y = if intra || depth != 0 || cb || cr {
            r.bin(&mut ctx.cbf_luma[usize::from(depth == 0)])?
        } else {
            true
        };
        let luma_mode = tree.intra.map_or(0, |m| m.luma[grid::quadrant(b.x, b.y)]);
        self.residual_block(r, ctx, &b, PlaneIndex::Y, tree.intra.map(|_| luma_mode), y)?;
        // 4x4 luma blocks: chroma covers the 8x8 parent, after the last one.
        let chroma_block = if b.log2_size > MIN_TB_LOG2 {
            Some(b)
        } else {
            (index == LAST_QUADRANT).then(|| Block {
                x: b.x - (1 << MIN_TB_LOG2),
                y: b.y - (1 << MIN_TB_LOG2),
                log2_size: MIN_TB_LOG2 + 1,
            })
        };
        if let Some(chroma_block) = chroma_block {
            let chroma_mode = tree.intra.map(|m| m.chroma);
            self.residual_block(r, ctx, &chroma_block, PlaneIndex::U, chroma_mode, cb)?;
            self.residual_block(r, ctx, &chroma_block, PlaneIndex::V, chroma_mode, cr)?;
        }
        if tus.len() >= syntax::MAX_TUS {
            return Err(DecodeError::Malformed("too many transform units"));
        }
        tus.push((b, y));
        Ok(())
    }

    /// Read (when `coded`) and reconstruct one plane's block of the luma
    /// area `b`; `intra_mode` is the plane's intra mode, `None` for inter.
    fn residual_block(
        &mut self,
        r: &mut Reader<'_>,
        ctx: &mut Contexts,
        b: &Block,
        plane: PlaneIndex,
        intra_mode: Option<u8>,
        coded: bool,
    ) -> Result<(), DecodeError> {
        let luma = plane == PlaneIndex::Y;
        let log2 = b.log2_size - u8::from(!luma);
        let scan = intra_mode.map_or(ScanKind::Diagonal, |mode| {
            ScanKind::for_intra(mode, log2, luma)
        });
        if coded {
            decoder_residual::read(
                r,
                ctx,
                self.scans.get(log2, scan),
                luma,
                self.pps.sign_hiding,
                &mut self.scratch.levels,
            )?;
        }
        self.reconstruct(b, plane, intra_mode, coded)
    }
    /// Predict (intra) and add the residual of the levels in the scratch
    /// (when `coded`) to one plane's block of `b`. Inter prediction is
    /// already in `recon`, so an uncoded inter block is complete.
    fn reconstruct(
        &mut self,
        b: &Block,
        plane: PlaneIndex,
        intra_mode: Option<u8>,
        coded: bool,
    ) -> Result<(), DecodeError> {
        if intra_mode.is_none() && !coded {
            return Ok(());
        }
        let shift = usize::from(plane != PlaneIndex::Y);
        let (x, y, n) = (b.x >> shift, b.y >> shift, b.size() >> shift);
        let area = n * n;
        let BlockScratch {
            levels,
            pred,
            scaled,
            residual,
        } = &mut *self.scratch;
        let pred = &mut pred[..area];
        if let Some(mode) = intra_mode {
            let (lx, ly) = (x << shift, y << shift);
            let refs =
                predict::Refs::gather(self.recon.plane(plane), (x, y), n, 4 >> shift, |xn, yn| {
                    self.grid
                        .available(lx, ly, (xn << shift) as isize, (yn << shift) as isize)
                        .is_some()
                });
            predict::predict(self.dsp, &refs, mode, shift == 0, pred);
        } else {
            let view = self.recon.plane(plane).view();
            for (row, out) in pred.chunks_exact_mut(n).enumerate() {
                out.copy_from_slice(&view.row(y + row)[x..x + n]);
            }
        }
        let mut view = self.recon.plane_mut(plane).view_mut();
        if !coded {
            for (row, samples) in pred.chunks_exact(n).enumerate() {
                view.row_mut(y + row)[x..x + n].copy_from_slice(samples);
            }
            return Ok(());
        }
        let qp = if shift == 0 {
            self.qp
        } else {
            quant::chroma_qp(self.qp + self.pps.chroma_offset)
        };
        let log2 = n.trailing_zeros() as u8;
        let quantizer = HevcQuantizer::with_rounding(qp as u8, log2, 0);
        let residual = &mut residual[..area];
        self.dsp
            .hevc_dequantize(&levels[..area], &quantizer, &mut scaled[..area]);
        let transform = crate::transform::kind(log2, intra_mode.is_some() && shift == 0)
            .ok_or(DecodeError::Unsupported("transform size"))?;
        self.dsp.hevc_inverse(transform, &scaled[..area], residual);
        for (row, (samples, deltas)) in pred
            .chunks_exact(n)
            .zip(residual.chunks_exact(n))
            .enumerate()
        {
            let out = &mut view.row_mut(y + row)[x..x + n];
            for ((out, &p), &d) in out.iter_mut().zip(samples).zip(deltas) {
                *out = (i32::from(p) + d).clamp(0, 255) as u8;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HevcBackend;
    use nc_encoder::{Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides};
    fn compare(a: &Picture, b: &Picture) {
        for p in PlaneIndex::ALL {
            let av = a.plane(p).view();
            let bv = b.plane(p).view();
            for (y, (x, z)) in av.rows().zip(bv.rows()).enumerate() {
                assert_eq!(x, z, "{p:?} row{y}");
            }
        }
    }
    #[test]
    fn actual_encoder_packets_reconstruct_exactly() {
        for (width, height) in [(16, 16), (64, 64), (72, 40)] {
            for qp in [0, 28, 51] {
                let config = EncoderConfig {
                    codec: Codec::Hevc,
                    width,
                    height,
                    frame_rate: FrameRate { num: 30, den: 1 },
                    quantizer: qp,
                    intra_period: 3,
                    block_log2: 6,
                    key_qp_offset: None,
                    temporal_layers: 1,
                    signal: nc_encoder::StreamSignal::default(),
                    params: ParamOverrides::default(),
                };
                let mut encoder = Encoder::<HevcBackend>::new(config).unwrap();
                let mut decoder = Decoder::new();
                for frame in 0..4 {
                    let mut source = Picture::new(width, height, 0).unwrap();
                    for p in PlaneIndex::ALL {
                        let mut v = source.plane_mut(p).view_mut();
                        for y in 0..v.height() {
                            for (x, s) in v.row_mut(y).iter_mut().enumerate() {
                                *s = ((x * 17 + y * 29 + x * y + frame * 7 + p as usize * 31) % 256)
                                    as u8;
                            }
                        }
                    }
                    let packet = encoder.encode(&source);
                    let decoded = decoder
                        .decode(&packet.data)
                        .unwrap_or_else(|e| panic!("{width}x{height} qp{qp} frame{frame}: {e}"));
                    compare(&decoded, encoder.reconstruction());
                }
            }
        }
    }

    #[test]
    fn colour_signalling_reaches_the_decoder() {
        use nc_encoder::{ColourDescription, ColourInfo};
        for colour in [
            ColourInfo::default(),
            ColourInfo {
                description: Some(ColourDescription::BT601_525),
                full_range: false,
            },
            ColourInfo {
                description: None,
                full_range: true,
            },
        ] {
            let config = EncoderConfig {
                codec: Codec::Hevc,
                width: 64,
                height: 64,
                frame_rate: FrameRate { num: 30, den: 1 },
                quantizer: 30,
                intra_period: 3,
                block_log2: 6,
                key_qp_offset: None,
                temporal_layers: 1,
                signal: nc_encoder::StreamSignal {
                    colour,
                    ..Default::default()
                },
                params: ParamOverrides::default(),
            };
            let mut encoder = Encoder::<HevcBackend>::new(config).unwrap();
            let mut decoder = Decoder::new();
            for frame in 0..3 {
                let packet = encoder.encode(&moving(64, 64, frame));
                compare(
                    &decoder.decode(&packet.data).unwrap(),
                    encoder.reconstruction(),
                );
            }
            assert_eq!(decoder.colour(), Some(colour));
        }
    }

    #[test]
    fn streams_with_dropped_frames_decode_exactly() {
        for layers in [1u8, 2, 3] {
            let config = EncoderConfig {
                codec: Codec::Hevc,
                width: 64,
                height: 64,
                frame_rate: FrameRate { num: 30, den: 1 },
                quantizer: 30,
                intra_period: 30,
                block_log2: 6,
                key_qp_offset: None,
                temporal_layers: layers,
                signal: nc_encoder::StreamSignal::default(),
                params: ParamOverrides::default(),
            };
            let mut encoder = Encoder::<HevcBackend>::new(config).unwrap();
            let mut rate = nc_encoder::RateControlConfig::new(2_000);
            rate.peak_bps = Some(2_000);
            rate.frame_drop = true;
            encoder.set_rate_control(rate).unwrap();
            let mut decoder = Decoder::new();
            let mut dropped = 0;
            for frame in 0..16 {
                let packet = encoder.encode(&moving(64, 64, frame));
                if packet.metadata.dropped {
                    assert_eq!(packet.data, Vec::<u8>::new());
                    dropped += 1;
                    continue;
                }
                let decoded = decoder
                    .decode(&packet.data)
                    .unwrap_or_else(|e| panic!("{layers} layers, frame {frame}: {e}"));
                compare(&decoded, encoder.reconstruction());
            }
            assert!(dropped > 0, "{layers} layers: nothing dropped");
        }
    }

    /// A non-repeating texture panning left by 20 samples per frame: motion
    /// vectors point right, towards intra refresh's dirty region.
    fn panning(width: usize, height: usize, frame: usize) -> Picture {
        let mut p = Picture::new(width, height, 0).unwrap();
        for plane in PlaneIndex::ALL {
            let mut view = p.plane_mut(plane).view_mut();
            let shift = if plane == PlaneIndex::Y { 20 } else { 10 };
            for y in 0..view.height() {
                for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                    let gx = x + shift * frame;
                    *v = ((gx * gx * 7 + y * y * 3 + gx * y + plane as usize * 50) % 251) as u8;
                }
            }
        }
        p
    }

    /// A long-term reference every 4 frames in `temporal_layers` fixed
    /// layers; the receiver loses `lost`, reports it, and decodes every
    /// other frame exactly, with no key frame after the first.
    fn long_term_recovery(temporal_layers: u8, lost: &[u64], frames: u64) {
        let mut params = ParamOverrides::default();
        params.set("ltr.interval", 4.0);
        params.set("layers.adaptive", 0.0);
        let config = EncoderConfig {
            codec: Codec::Hevc,
            width: 128,
            height: 64,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 30,
            intra_period: 1000,
            block_log2: 4,
            key_qp_offset: None,
            temporal_layers,
            signal: nc_encoder::StreamSignal::default(),
            params,
        };
        let mut encoder = Encoder::<HevcBackend>::new(config).unwrap();
        let mut decoder = Decoder::new();
        for index in 0..frames {
            let packet = encoder.encode(&panning(128, 64, index as usize));
            assert_eq!(
                packet.metadata.frame_type == nc_encoder::FrameType::Key,
                index == 0
            );
            if lost.contains(&index) {
                encoder.report_loss(index);
                continue;
            }
            let decoded = decoder
                .decode(&packet.data)
                .unwrap_or_else(|e| panic!("frame {index}: {e}"));
            compare(&decoded, encoder.reconstruction());
            encoder.acknowledge(index);
        }
    }

    #[test]
    fn resolution_changes_decode_exactly() {
        let sizes = [(128, 64), (72, 40), (128, 64)];
        let config = EncoderConfig {
            codec: Codec::Hevc,
            width: 128,
            height: 64,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 30,
            intra_period: 1000,
            block_log2: 4,
            key_qp_offset: None,
            temporal_layers: 1,
            signal: nc_encoder::StreamSignal::default(),
            params: ParamOverrides::default(),
        };
        let mut encoder = Encoder::<HevcBackend>::new(config).unwrap();
        let mut decoder = Decoder::new();
        for &(width, height) in &sizes {
            encoder.set_resolution(width, height).unwrap();
            for index in 0..4 {
                let packet = encoder.encode(&panning(width, height, index));
                let key = packet.metadata.frame_type == nc_encoder::FrameType::Key;
                assert_eq!(key, index == 0);
                compare(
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

    #[test]
    fn intra_refresh_recovers_from_wrong_references() {
        const PERIOD: u32 = 3;
        let config = EncoderConfig {
            codec: Codec::Hevc,
            width: 256,
            height: 64,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 30,
            intra_period: 4,
            block_log2: 4,
            key_qp_offset: None,
            temporal_layers: 1,
            signal: nc_encoder::StreamSignal::default(),
            params: ParamOverrides::default(),
        };
        let mut encoder = Encoder::<HevcBackend>::new(config).unwrap();
        encoder
            .set_intra_refresh(Some(nc_encoder::IntraRefresh { period: PERIOD }))
            .unwrap();
        let mut dec = Decoder::new();
        let corrupt_after = 5;
        let mut mismatched = false;
        for index in 0..20u64 {
            let frame = encoder.encode(&panning(256, 64, index as usize));
            assert_eq!(
                frame.metadata.frame_type == nc_encoder::FrameType::Key,
                index == 0
            );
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
        let mut encoder = Encoder::<HevcBackend>::new(settings).unwrap();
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
            packets.push(encoder.encode(&moving(width, height, frame)).data);
            recons.push(encoder.reconstruction().clone());
        }
        (packets, recons, encoder.rate_control_stats())
    }

    /// The recode contract (`CodecBackend::RECODE`): coding every frame
    /// twice (`debug.recode_identity`) leaves the stream and the
    /// reconstruction unchanged, across keys, a requested key, layers, the
    /// long-term reference and rate control.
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
                let mut settings = super::browser_tests::config(64, 64, 30, false);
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
                compare(a, b);
            }
        }
    }

    /// `rate.recode_overflow`: frames that would overflow a small buffer
    /// are coded again, coarser, and still decode to the reconstruction.
    #[test]
    fn overflowing_frames_are_recoded_and_decode_exactly() {
        let mut settings = super::browser_tests::config(64, 64, 30, false);
        settings.params.set("rate.recode_overflow", 1.);
        let (packets, recons, stats) = coded_sequence(settings, Some(20_000), 16);
        assert!(stats.unwrap().recoded_frames > 0);
        let mut decoder = Decoder::new();
        for (packet, recon) in packets.iter().zip(&recons) {
            compare(&decoder.decode(packet).unwrap(), recon);
        }
    }

    #[test]
    fn layered_streams_and_their_sub_layers_decode_exactly() {
        for layers in [2u8, 3] {
            let config = EncoderConfig {
                codec: Codec::Hevc,
                width: 128,
                height: 64,
                frame_rate: FrameRate { num: 30, den: 1 },
                quantizer: 30,
                intra_period: 11,
                block_log2: 6,
                key_qp_offset: None,
                temporal_layers: layers,
                signal: nc_encoder::StreamSignal::default(),
                // The fixed patterns (adaptive structure choice off).
                params: {
                    let mut params = ParamOverrides::default();
                    params.set("layers.adaptive", 0.0);
                    params
                },
            };
            let mut encoder = Encoder::<HevcBackend>::new(config).unwrap();
            let mut packets = Vec::new();
            for frame in 0..30 {
                if frame == 17 {
                    encoder.request_keyframe();
                }
                let packet = encoder.encode(&moving(128, 64, frame));
                let layer = crate::access_unit_layer(&packet.data).unwrap();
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
                        compare(&decoded, recon);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod browser_tests {
    use super::*;
    use crate::HevcBackend;
    use nc_encoder::{Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides};
    fn fast_parameters() -> ParamOverrides {
        let mut p = ParamOverrides::default();
        for line in include_str!("../../../presets/hevc-fast.toml").lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if let Some((key, value)) = line.split_once('=') {
                p.set(key.trim(), value.trim().parse().unwrap());
            }
        }
        p
    }
    pub(super) fn config(width: usize, height: usize, qp: u32, fast: bool) -> EncoderConfig {
        EncoderConfig {
            codec: Codec::Hevc,
            width,
            height,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: qp,
            intra_period: 3,
            block_log2: 6,
            key_qp_offset: None,
            temporal_layers: 1,
            signal: nc_encoder::StreamSignal::default(),
            params: if fast {
                fast_parameters()
            } else {
                ParamOverrides::default()
            },
        }
    }
    pub(super) fn pixels_equal(a: &Picture, b: &Picture) {
        for plane in PlaneIndex::ALL {
            for (y, (a, b)) in a
                .plane(plane)
                .view()
                .rows()
                .zip(b.plane(plane).view().rows())
                .enumerate()
            {
                assert_eq!(a, b, "{plane:?} row{y}");
            }
        }
    }
    #[test]
    fn all_qps_and_actual_fast_preset() {
        for qp in 0..=51 {
            for fast in [false, true] {
                let mut encoder = Encoder::<HevcBackend>::new(config(16, 16, qp, fast)).unwrap();
                let mut decoder = Decoder::new();
                for frame in 0..3 {
                    let mut source = Picture::new(16, 16, 0).unwrap();
                    for p in PlaneIndex::ALL {
                        let mut v = source.plane_mut(p).view_mut();
                        for y in 0..v.height() {
                            for (x, s) in v.row_mut(y).iter_mut().enumerate() {
                                *s = ((x * 17 + y * 31 + frame * 7) % 256) as u8;
                            }
                        }
                    }
                    let packet = encoder.encode(&source);
                    let decoded = decoder.decode(&packet.data).unwrap();
                    pixels_equal(&decoded, encoder.reconstruction());
                }
            }
        }
    }
    /// Planned key CUs with `PART_NxN`, intra transform splits down to 4x4
    /// (DST, chroma after the fourth block) and inter transform trees, in
    /// key and P frames (P-frame intra CUs try them with the full intra
    /// search), decode exactly at every QP band.
    #[test]
    fn intra_and_inter_coding_tools_decode_exactly() {
        let tools = [
            ("hevc.intra_leaf_cost", 1.0),
            ("hevc.intra_nxn", 1.0),
            ("hevc.intra_tu_depth", 2.0),
            ("hevc.inter_tu_split", 1.0),
            ("hevc.coarse_inter_intra", 0.0),
        ];
        let (w, h) = (96, 64);
        for qp in [4, 22, 32, 44] {
            let mut config = config(w, h, qp, false);
            for (name, value) in tools {
                config.params.set(name, value);
            }
            let mut encoder = Encoder::<HevcBackend>::new(config).unwrap();
            let mut decoder = Decoder::new();
            for frame in 0..4 {
                let mut source = Picture::new(w, h, 0).unwrap();
                for p in PlaneIndex::ALL {
                    let mut v = source.plane_mut(p).view_mut();
                    for y in 0..v.height() {
                        for (x, s) in v.row_mut(y).iter_mut().enumerate() {
                            // Fine texture with a moving edge: detail for
                            // NxN and splits, motion for inter trees.
                            let texture = ((x * 37) ^ (y * 59)) % 97;
                            let edge = if x + 3 * frame > w / 2 { 120 } else { 0 };
                            *s = ((texture + edge + y * 2) % 256) as u8;
                        }
                    }
                }
                let packet = encoder.encode(&source);
                let decoded = decoder.decode(&packet.data).unwrap();
                pixels_equal(&decoded, encoder.reconstruction());
            }
        }
    }
    #[test]
    fn browser_resolutions_and_fast_preset() {
        for (w, h) in [(384, 216), (640, 360), (1280, 720)] {
            for qp in [0, 28, 51] {
                for fast in [false, true] {
                    let mut encoder = Encoder::<HevcBackend>::new(config(w, h, qp, fast)).unwrap();
                    let mut decoder = Decoder::new();
                    for frame in 0..3 {
                        let mut source = Picture::new(w, h, 0).unwrap();
                        for p in PlaneIndex::ALL {
                            let mut v = source.plane_mut(p).view_mut();
                            for y in 0..v.height() {
                                for (x, s) in v.row_mut(y).iter_mut().enumerate() {
                                    *s = (((x + frame) * 13
                                        + y * 7
                                        + (x / 64 + y / 64) * 19
                                        + p as usize * 31)
                                        % 256) as u8;
                                }
                            }
                        }
                        let packet = encoder.encode(&source);
                        let decoded = decoder.decode(&packet.data).unwrap_or_else(|e| {
                            panic!("{w}x{h} qp{qp} fast{fast} frame{frame}: {e}")
                        });
                        pixels_equal(&decoded, encoder.reconstruction());
                    }
                }
            }
        }
    }
    #[test]
    fn truncated_and_mutated_packets_never_panic() {
        let mut encoder = Encoder::<HevcBackend>::new(config(16, 16, 28, true)).unwrap();
        let source = Picture::new(16, 16, 0).unwrap();
        let packet = encoder.encode(&source).data;
        for n in 0..packet.len() {
            let result = std::panic::catch_unwind(|| Decoder::new().decode(&packet[..n]));
            assert!(result.is_ok(), "truncation {n}");
            if n < packet.len() / 2 {
                assert!(result.unwrap().is_err());
            }
        }
        let mut random = 17u32;
        for _ in 0..500 {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let mut bytes = packet.clone();
            let index = random as usize % bytes.len();
            bytes[index] ^= 1 << (random >> 29);
            assert!(std::panic::catch_unwind(|| Decoder::new().decode(&bytes)).is_ok());
        }
    }
}

#[cfg(test)]
mod external_fixture {
    use super::browser_tests::{config, pixels_equal};
    use super::*;
    use crate::HevcBackend;
    use nc_encoder::Encoder;
    use std::io::Write;
    #[test]
    #[ignore = "requires explicitly provided 720p TRAIN I420 fixture and output directory"]
    fn real_train_round_trip() {
        let input = std::env::var_os("NC_HEVC_DECODER_SOURCE").expect("TRAIN source");
        let output = std::path::PathBuf::from(
            std::env::var_os("NC_HEVC_DECODER_OUTPUT").expect("output directory"),
        );
        std::fs::create_dir_all(&output).unwrap();
        for fast in [false, true] {
            let label = if fast { "fast" } else { "default" };
            let mut reader = std::io::BufReader::new(std::fs::File::open(&input).unwrap());
            let mut stream = std::fs::File::create(output.join(format!("{label}.hevc"))).unwrap();
            let mut raw = std::fs::File::create(output.join(format!("{label}.yuv"))).unwrap();
            let mut encoder = Encoder::<HevcBackend>::new(config(1280, 720, 28, fast)).unwrap();
            let mut decoder = Decoder::new();
            for frame in 0..3 {
                let mut source = Picture::new(1280, 720, 0).unwrap();
                assert!(nc_common::yuv::read_frame(&mut reader, &mut source).unwrap());
                let packet = encoder.encode(&source);
                stream.write_all(&packet.data).unwrap();
                let decoded = decoder
                    .decode(&packet.data)
                    .unwrap_or_else(|e| panic!("{label} frame{frame}: {e}"));
                pixels_equal(&decoded, encoder.reconstruction());
                nc_common::yuv::write_frame(&mut raw, &decoded).unwrap();
            }
        }
    }
}

#[cfg(test)]
mod skipped_transform_regression {
    use super::*;
    use crate::HevcBackend;
    use nc_encoder::{Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides};
    #[test]
    fn skipped_region_does_not_alias_first_coded_transform() {
        // Before the uncoded-TU sentinel this two-frame stream differs in69
        // luma samples: the first residual TU aliases the preceding skipped CU.
        let config = EncoderConfig {
            codec: Codec::Hevc,
            width: 64,
            height: 64,
            frame_rate: FrameRate { num: 30, den: 1 },
            quantizer: 39,
            intra_period: 300,
            block_log2: 4,
            key_qp_offset: None,
            temporal_layers: 1,
            signal: nc_encoder::StreamSignal::default(),
            params: ParamOverrides::default(),
        };
        let mut encoder = Encoder::<HevcBackend>::new(config).unwrap();
        let mut decoder = Decoder::new();
        let mut first = Picture::new(64, 64, 0).unwrap();
        for plane in PlaneIndex::ALL {
            let mut view = first.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                view.row_mut(y).fill(128);
            }
        }
        decoder.decode(&encoder.encode(&first).data).unwrap();
        let mut second = encoder.reconstruction().clone();
        {
            let mut view = second.plane_mut(PlaneIndex::Y).view_mut();
            for y in 0..64 {
                view.row_mut(y)[16..64].fill(152);
            }
        }
        let packet = encoder.encode(&second);
        let decoded = decoder.decode(&packet.data).unwrap();
        for plane in PlaneIndex::ALL {
            for (a, b) in decoded
                .plane(plane)
                .view()
                .rows()
                .zip(encoder.reconstruction().plane(plane).view().rows())
            {
                assert_eq!(a, b);
            }
        }
    }
}
