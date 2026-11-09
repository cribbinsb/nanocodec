//! Decoder for the VP9 subset this encoder emits (VP9 §8; structure after
//! libvpx `vp9_decodeframe.c` `decode_partition` / `decode_block` and
//! `vp9_decodemv.c`, BSD-3-Clause, see `THIRD_PARTY.md`).
//!
//! It shares prediction, reference vectors, transforms, contexts and the
//! loop filter with the encoder backend, and rejects every syntax element
//! outside the subset (see `header.rs`) with a clean error.

use std::rc::Rc;

use nc_common::decode::{DecodeError, Result};
use nc_common::{Picture, PlaneIndex};

use crate::bool_coder::BoolReader;
use crate::coeff::{self, Model, PlaneType};
use crate::contexts::{self, EntropyContexts};
use crate::header::FrameHeader;
use crate::inter_pred::BlockPosition;
use crate::probs::{Counts, FrameContext};
use crate::recon::{self, TxBlock};
use crate::segmentation::{self, SegmentFeatures, SegmentMap};
use crate::tables;
use crate::transform::TxSize;
use crate::tree;
use crate::types::{
    InterMode, IntraMode, MI_LOG2, MI_PER_SUPERBLOCK, MI_SIZE, MIN_BLOCK_LOG2, ModeInfo,
    ModeInfoGrid, Mv, SUPERBLOCK_LOG2, max_tx_size, size_group, uv_tx_size,
};
use crate::{loopfilter, motion, mvref};

/// Reference slots (`REF_FRAMES`).
const SLOTS: usize = 8;
/// Largest vector component (`MV_UPP`, exclusive), 1/8 samples.
const MV_LIMIT: i32 = 1 << 14;

/// A reference slot: the picture (shared between the slots a frame
/// refreshes) and its visible size.
type Slot = Option<(Rc<Picture>, (usize, usize))>;

/// Stateful decoder: eight reference slots refreshed as each frame says,
/// the adapted probability context and the previous frame's mode info.
#[derive(Debug, Default)]
pub struct Decoder {
    /// Each slot's reconstruction (whole 8x8 units) and visible size.
    /// Shared, so a key frame refreshing all eight slots stores one picture
    /// rather than eight copies.
    slots: [Slot; SLOTS],
    context: FrameContext,
    /// The previous frame's mode info and whether it was a key frame.
    previous: Option<(ModeInfoGrid, bool)>,
    /// Segment features after the last decoded frame.
    segment_features: SegmentFeatures,
    /// Segment ids of the last segmented frame.
    segment_map: SegmentMap,
    dsp: nc_dsp::Dsp,
}

impl Decoder {
    /// A decoder awaiting a key frame.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Decode one frame packet and return the displayed picture. A failed
    /// packet leaves every reference slot unchanged.
    ///
    /// # Errors
    ///
    /// Truncated or malformed data, syntax outside the emitted subset, or
    /// an inter frame without its reference.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Picture> {
        let slot_size = |slot: u8| self.slots[usize::from(slot)].as_ref().map(|s| s.1);
        let (header, compressed, tile) =
            FrameHeader::parse(packet, slot_size, self.segment_features)?;
        if !header.width.is_multiple_of(2) || !header.height.is_multiple_of(2) {
            return Err(DecodeError::Unsupported("VP9 odd frame dimensions"));
        }
        let reference = if header.key {
            None
        } else {
            Some(
                &*self.slots[usize::from(header.reference_slot)]
                    .as_ref()
                    .ok_or(DecodeError::Malformed("VP9 missing reference"))?
                    .0,
            )
        };
        let default_context = FrameContext::default();
        // Key and error-resilient frames start from the default
        // probabilities (`vp9_setup_past_independence`).
        let past_independent = header.key || header.error_resilient;
        let context = if past_independent {
            &default_context
        } else {
            &self.context
        };
        // The frame decodes with the forward updates; adaptation starts from
        // the context before them.
        let mut frame_context = context.clone();
        header.read_compressed(compressed, &mut frame_context.coef)?;
        // `use_prev_frame_mvs`: an inter frame after an inter frame.
        let previous = self
            .previous
            .as_ref()
            .filter(|(_, key)| !past_independent && !key)
            .map(|(grid, _)| grid);
        let after_key = !header.key && self.previous.as_ref().is_some_and(|(_, key)| *key);
        // `vp9_setup_past_independence` clears the last segment map.
        let cleared = SegmentMap::cleared(
            header.width.div_ceil(MI_SIZE),
            header.height.div_ceil(MI_SIZE),
        );
        let segment_map = if past_independent {
            &cleared
        } else {
            &self.segment_map
        };
        let mut frame = FrameDecoder::new(
            &header,
            reference,
            &frame_context,
            (previous, segment_map),
            &self.dsp,
            tile,
        )?;
        frame.decode_tile()?;
        let FrameDecoder {
            mut recon,
            grid,
            counts,
            ..
        } = frame;
        loopfilter::apply(
            &self.dsp,
            &mut recon,
            &grid,
            (header.filter_level, header.sharpness),
            header
                .segmentation
                .active_filter_levels(header.filter_level),
        );
        self.segment_features = header.segmentation.features;
        if past_independent {
            self.segment_map = cleared;
        }
        if header.segmentation.enabled {
            self.segment_map.update(&grid);
        }
        // Error-resilient frames do not adapt (`refresh_frame_context` 0)
        // and leave every context at the default.
        self.context = if header.error_resilient {
            FrameContext::default()
        } else {
            context.adapted(&counts, !header.key, after_key, !header.lossless())
        };
        self.previous = Some((grid, header.key));
        let visible = (header.width, header.height);
        let output = visible_part(&recon, visible)?;
        if header.refresh != 0 {
            let saved = Rc::new(recon);
            for (slot, entry) in self.slots.iter_mut().enumerate() {
                if header.refresh & (1 << slot) != 0 {
                    *entry = Some((Rc::clone(&saved), visible));
                }
            }
        }
        Ok(output)
    }
}

/// The visible `width` x `height` part of a reconstruction that covers
/// whole 8x8 units (the picture a VP9 decoder outputs).
fn visible_part(recon: &Picture, (width, height): (usize, usize)) -> Result<Picture> {
    if (recon.width(), recon.height()) == (width, height) {
        return Ok(recon.clone());
    }
    let mut picture = Picture::new(width, height, 0)?;
    for plane in PlaneIndex::ALL {
        let source = recon.plane(plane).view();
        let target = picture.plane_mut(plane);
        let (w, h) = (target.width(), target.height());
        let mut view = target.view_mut();
        for y in 0..h {
            view.row_mut(y)[..w].copy_from_slice(&source.row(y)[..w]);
        }
    }
    Ok(picture)
}

/// Decoding state of one frame.
struct FrameDecoder<'a> {
    header: &'a FrameHeader,
    reference: Option<&'a Picture>,
    context: &'a FrameContext,
    previous: Option<&'a ModeInfoGrid>,
    /// The last segment map (`last_frame_seg_map`).
    segment_map: &'a SegmentMap,
    dsp: &'a nc_dsp::Dsp,
    counts: Counts,
    reader: BoolReader<'a>,
    recon: Picture,
    grid: ModeInfoGrid,
    contexts: EntropyContexts,
    levels: [i32; 32 * 32],
    /// Token energies of the block being read (`coeff::read` scratch).
    token_cache: [u8; 32 * 32],
    buffers: Box<recon::ResidualBuffers>,
    inter: recon::InterScratch,
}

impl<'a> FrameDecoder<'a> {
    fn new(
        header: &'a FrameHeader,
        reference: Option<&'a Picture>,
        context: &'a FrameContext,
        (previous, segment_map): (Option<&'a ModeInfoGrid>, &'a SegmentMap),
        dsp: &'a nc_dsp::Dsp,
        tile: &'a [u8],
    ) -> Result<Self> {
        // `mi_cols`/`mi_rows`: the frame decodes in whole 8x8 units.
        let (cols, rows) = (
            header.width.div_ceil(MI_SIZE),
            header.height.div_ceil(MI_SIZE),
        );
        Ok(Self {
            header,
            reference,
            context,
            previous,
            segment_map,
            dsp,
            counts: Counts {
                high_precision: header.allow_hp,
                ..Counts::default()
            },
            reader: BoolReader::new(tile)?,
            recon: Picture::new(cols * MI_SIZE, rows * MI_SIZE, 0)?,
            grid: ModeInfoGrid::new(cols, rows),
            contexts: EntropyContexts::new(cols),
            levels: [0; 32 * 32],
            token_cache: [0; 32 * 32],
            buffers: recon::ResidualBuffers::new(dsp),
            inter: recon::InterScratch::new(),
        })
    }

    fn decode_tile(&mut self) -> Result<()> {
        for row in (0..self.grid.rows).step_by(MI_PER_SUPERBLOCK) {
            self.contexts.reset_left();
            for col in (0..self.grid.cols).step_by(MI_PER_SUPERBLOCK) {
                self.decode_partition(row, col, SUPERBLOCK_LOG2)?;
            }
        }
        Ok(())
    }

    fn decode_partition(&mut self, row: usize, col: usize, log2: u8) -> Result<()> {
        if row >= self.grid.rows || col >= self.grid.cols {
            return Ok(());
        }
        let half = if log2 == MIN_BLOCK_LOG2 {
            0
        } else {
            1usize << (log2 - MI_LOG2 - 1)
        };
        let ctx = self.contexts.partition(row, col, log2);
        let probs = if self.header.key {
            &tables::KF_PARTITION[ctx]
        } else {
            &self.context.partition[ctx]
        };
        let has_rows = row + half < self.grid.rows;
        let has_cols = col + half < self.grid.cols;
        let partition = match (has_rows, has_cols) {
            (true, true) => tree::read(&mut self.reader, tree::PARTITION, probs)?,
            (false, true) | (true, false) => {
                let prob = if has_cols { probs[1] } else { probs[2] };
                if self.reader.read(prob)? {
                    tree::PARTITION_SPLIT
                } else {
                    usize::MAX
                }
            }
            (false, false) => tree::PARTITION_SPLIT,
        };
        if let Some(count) = self.counts.partition[ctx].get_mut(partition) {
            *count += 1;
        }
        match partition {
            tree::PARTITION_NONE => {
                self.decode_block(row, col, log2)?;
                self.contexts.set_partition(row, col, log2);
                Ok(())
            }
            tree::PARTITION_SPLIT if log2 > MIN_BLOCK_LOG2 => {
                for (dr, dc) in [(0, 0), (0, half), (half, 0), (half, half)] {
                    self.decode_partition(row + dr, col + dc, log2 - 1)?;
                }
                Ok(())
            }
            _ => Err(DecodeError::Unsupported(
                "VP9 rectangular or sub-8x8 partition",
            )),
        }
    }

    /// `read_intra_segment_id` / `read_inter_segment_id` (map updated
    /// every enabled frame): the id and whether it was predicted from the
    /// last map; 0 when the frame codes no ids.
    fn read_segment_id(&mut self, row: usize, col: usize, log2: u8) -> Result<(u8, bool)> {
        let segmentation = &self.header.segmentation;
        if !segmentation.enabled {
            return Ok((0, false));
        }
        if let Some(pred_probs) = segmentation.temporal {
            let ctx = segmentation::prediction_context(&self.grid, row, col);
            if self.reader.read(pred_probs[ctx])? {
                let units = 1 << (log2 - MI_LOG2);
                return Ok((self.segment_map.predicted(row, col, units), true));
            }
        }
        let id = tree::read(
            &mut self.reader,
            segmentation::SEGMENT_TREE,
            &segmentation.tree_probs,
        )?;
        Ok((id as u8, false))
    }

    /// A coded transform size no larger than `max` (`read_selected_tx_size`).
    fn read_tx_size(&mut self, row: usize, col: usize, max: TxSize) -> Result<TxSize> {
        let ctx = contexts::tx_size(&self.grid, row, col, max);
        let probs = self.context.tx_probs(max, ctx);
        let mut size = usize::from(self.reader.read(probs[0])?);
        if size != 0 && max >= TxSize::Tx16 {
            size += usize::from(self.reader.read(probs[1])?);
            if size != 1 && max >= TxSize::Tx32 {
                size += usize::from(self.reader.read(probs[2])?);
            }
        }
        let tx = TxSize::from_log2(size as u8 + 2);
        self.counts.count_tx(max, ctx, tx);
        Ok(tx)
    }

    /// The block's interpolation filter: coded when the frame is
    /// switchable (`read_switchable_interp_filter`), else the frame's.
    fn read_filter(&mut self, row: usize, col: usize) -> Result<nc_dsp::Vp9Filter> {
        if let Some(filter) = self.header.interp_filter {
            return Ok(filter);
        }
        let ctx = contexts::switchable_interp(&self.grid, row, col);
        let symbol = tree::read(
            &mut self.reader,
            tree::SWITCHABLE_INTERP,
            &self.context.switchable_interp[ctx],
        )?;
        self.counts.switchable_interp[ctx][symbol] += 1;
        Ok(contexts::symbol_filter(symbol))
    }

    fn decode_block(&mut self, row: usize, col: usize, log2: u8) -> Result<()> {
        let position = BlockPosition {
            row,
            col,
            size: 1 << (log2 - MI_LOG2),
            rows: self.grid.rows,
            cols: self.grid.cols,
            width: self.header.width,
            height: self.header.height,
        };
        let fc = self.context;
        let (segment_id, segment_predicted) = self.read_segment_id(row, col, log2)?;
        let skip_ctx = contexts::skip(&self.grid, row, col);
        let skip = self.reader.read(fc.skip[skip_ctx])?;
        self.counts.skip[skip_ctx][usize::from(skip)] += 1;
        let lossless = self.header.lossless();
        let tx = if lossless {
            TxSize::Tx4
        } else {
            max_tx_size(log2)
        };
        let mut info = ModeInfo {
            size_log2: log2,
            inter: None,
            y_mode: IntraMode::Dc,
            uv_mode: IntraMode::Dc,
            skip,
            tx_size: tx,
            segment_id,
            segment_predicted,
            filter: nc_dsp::Vp9Filter::Regular,
        };
        let is_inter = !self.header.key && {
            let ctx = contexts::intra_inter(&self.grid, row, col);
            let inter = self.reader.read(fc.intra_inter[ctx])?;
            self.counts.intra_inter[ctx][usize::from(inter)] += 1;
            inter
        };
        // `read_tx_size`: coded unless lossless or a skipped inter block.
        if !lossless && (!skip || !is_inter) && tx != TxSize::Tx4 {
            info.tx_size = self.read_tx_size(row, col, tx)?;
        }
        if is_inter {
            let reference = contexts::single_ref_p1(&self.grid, row, col);
            if self.reader.read(fc.single_ref[reference][0])? {
                return Err(DecodeError::Unsupported("VP9 reference other than LAST"));
            }
            self.counts.single_ref[reference][0][0] += 1;
            let allow_hp = self.header.allow_hp;
            let refs = mvref::find(&self.grid, self.previous, &position, log2, allow_hp);
            let mode = InterMode::from_index(tree::read(
                &mut self.reader,
                tree::INTER_MODE,
                &fc.inter_mode[refs.mode_context],
            )?);
            self.counts.inter_mode[refs.mode_context][mode as usize] += 1;
            info.filter = self.read_filter(row, col)?;
            let mv = match mode {
                InterMode::Zero => Mv::ZERO,
                InterMode::Nearest => refs.nearest,
                InterMode::Near => refs.near,
                InterMode::New => {
                    let usehp = allow_hp && motion::uses_high_precision(refs.nearest);
                    let (dr, dc) = motion::decode(&mut self.reader, fc, &mut self.counts, usehp)?;
                    Mv {
                        row: refs.nearest.row + dr,
                        col: refs.nearest.col + dc,
                    }
                }
            };
            if mv.row.abs() >= MV_LIMIT || mv.col.abs() >= MV_LIMIT {
                return Err(DecodeError::Malformed("VP9 motion vector range"));
            }
            info.inter = Some((mode, mv));
        } else {
            let y_probs = if self.header.key {
                let (above, left) = contexts::key_frame_modes(&self.grid, row, col);
                &tables::KF_Y_MODE[above as usize][left as usize]
            } else {
                &fc.y_mode[size_group(log2)]
            };
            info.y_mode = read_intra_mode(&mut self.reader, y_probs)?;
            let uv_probs = if self.header.key {
                &tables::KF_UV_MODE[info.y_mode as usize]
            } else {
                &fc.uv_mode[info.y_mode as usize]
            };
            info.uv_mode = read_intra_mode(&mut self.reader, uv_probs)?;
            // Key-frame modes use fixed tables and are not counted.
            if !self.header.key {
                self.counts.y_mode[size_group(log2)][info.y_mode as usize] += 1;
                self.counts.uv_mode[info.y_mode as usize][info.uv_mode as usize] += 1;
            }
        }
        if skip {
            self.contexts
                .clear_block(col * MI_SIZE, row * MI_SIZE, MI_SIZE << (log2 - MI_LOG2));
        }
        let coded = self.reconstruct(&info, &position)?;
        // An inter block whose coefficients are all zero counts as skipped.
        info.skip |= info.is_inter() && !coded;
        self.grid.fill(row, col, info);
        Ok(())
    }

    /// Predict and add residuals; returns whether any coefficient was coded.
    fn reconstruct(&mut self, info: &ModeInfo, position: &BlockPosition) -> Result<bool> {
        let (x, y) = (position.col * MI_SIZE, position.row * MI_SIZE);
        let size = position.size * MI_SIZE;
        let lossless = self.header.lossless();
        if let Some((_, mv)) = info.inter {
            let reference = self
                .reference
                .ok_or(DecodeError::Malformed("VP9 inter block in key frame"))?;
            recon::predict_inter(
                self.dsp,
                &mut self.inter,
                &mut self.recon,
                (reference, position),
                (mv, info.filter),
                None,
            );
        }
        let mut coded = false;
        for plane in PlaneIndex::ALL {
            let tx = if plane == PlaneIndex::Y || lossless {
                info.tx_size
            } else {
                uv_tx_size(info.size_log2, info.tx_size)
            };
            let mode = if plane == PlaneIndex::Y {
                info.y_mode
            } else {
                info.uv_mode
            };
            let intra = (!info.is_inter()).then_some(mode);
            for block in recon::tx_blocks(plane, x, y, size, tx) {
                if let Some(mode) = intra {
                    recon::predict_intra(
                        self.dsp,
                        &mut self.recon,
                        &block,
                        mode,
                        position.row > 0,
                        position.col > 0,
                    );
                }
                if !info.skip {
                    coded |= self.residual(&block, intra, info.is_inter())?;
                }
            }
        }
        Ok(coded)
    }

    fn residual(&mut self, block: &TxBlock, intra: Option<IntraMode>, inter: bool) -> Result<bool> {
        let lossless = self.header.lossless();
        let ty = recon::tx_type(block.plane, intra, block.tx, lossless);
        let (ux, uy) = (block.x >> 2, block.y >> 2);
        let ctx = self.contexts.coefficient(block.plane, ux, uy, block.tx);
        let model = Model {
            tx: block.tx,
            ty,
            plane: if block.plane == PlaneIndex::Y {
                PlaneType::Y
            } else {
                PlaneType::Uv
            },
            inter,
        };
        let mut coder = coeff::Coder::new(model, self.context, &mut self.counts);
        let eob = coeff::read(
            &mut self.reader,
            &mut self.levels,
            &mut self.token_cache,
            model,
            &mut coder,
            ctx,
        )?;
        self.contexts
            .set_coefficient(block.plane, ux, uy, block.tx, eob > 0);
        if eob > 0 {
            self.buffers.add_residual(
                &mut self.recon,
                block,
                ty,
                lossless,
                &self.levels,
                self.header.steps(block.plane),
            );
        }
        Ok(eob > 0)
    }
}

fn read_intra_mode(reader: &mut BoolReader<'_>, probs: &[u8]) -> Result<IntraMode> {
    Ok(IntraMode::from_index(tree::read(
        reader,
        tree::INTRA_MODE,
        probs,
    )?))
}
